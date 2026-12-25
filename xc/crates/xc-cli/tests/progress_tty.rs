#![cfg(target_os = "linux")]

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const XC: &str = env!("CARGO_BIN_EXE_xc");
const XCT: &str = env!("CARGO_BIN_EXE_xct");

fn pty(columns: u16) -> (File, File) {
    pty_size(columns, 24)
}

fn pty_size(columns: u16, rows: u16) -> (File, File) {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty initializes these two descriptors; no terminal name or mode change is requested.
    let result = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &size,
        )
    };
    assert_eq!(result, 0, "openpty: {}", io::Error::last_os_error());
    // Programs that other tests start at the same time must not inherit them.
    for fd in [master, slave] {
        // SAFETY: openpty just opened both, and F_SETFD only changes this flag.
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
    }
    // SAFETY: openpty succeeded and each descriptor is now owned by exactly one File.
    let (master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
    (master, slave)
}

fn attach_terminal(child: &mut Command, master: &File, slave: &File) {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
        // SAFETY: these are exclusively owned test descriptors.
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
    }
    let fd = slave.as_raw_fd();
    // SAFETY: the child uses only system calls before exec. The slave
    // remains open in the parent while spawn runs its pre_exec hook.
    unsafe {
        child.pre_exec(move || {
            if libc::setsid() == -1 || libc::ioctl(fd, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

fn read_prompt(input: &mut (impl Read + std::os::fd::AsRawFd), expected: &[u8]) {
    let mut actual = Vec::with_capacity(expected.len());
    while actual.len() < expected.len() {
        let mut poll = libc::pollfd {
            fd: input.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll points to one initialized descriptor record.
        assert_eq!(unsafe { libc::poll(&mut poll, 1, 5000) }, 1, "{actual:?}");
        let mut buffer = [0; 64];
        let want = (expected.len() - actual.len()).min(buffer.len());
        let count = input.read(&mut buffer[..want]).unwrap();
        assert!(count > 0, "child closed after {actual:?}");
        actual.extend_from_slice(&buffer[..count]);
    }
    assert_eq!(actual, expected);
}

fn extract_fixture(root: &Path) {
    fs::create_dir(root.join("out")).unwrap();
    let mut tar = tar::Builder::new(File::create(root.join("backup.tar")).unwrap());
    for name in ["a.txt", "b.txt"] {
        fs::write(root.join("out").join(name), "old\n").unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(4);
        tar.append_data(&mut header, name, &b"new\n"[..]).unwrap();
    }
    tar.finish().unwrap();
}

fn read_until(terminal: &mut File, suffix: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut text = Vec::new();
    while !String::from_utf8_lossy(&text).contains(suffix) {
        assert!(
            Instant::now() < deadline,
            "{}",
            String::from_utf8_lossy(&text)
        );
        let mut fd = libc::pollfd {
            fd: terminal.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll points to one initialized descriptor record.
        if unsafe { libc::poll(&mut fd, 1, 100) } > 0 {
            let mut data = [0; 4096];
            let count = terminal.read(&mut data).unwrap();
            assert_ne!(count, 0);
            text.extend_from_slice(&data[..count]);
        }
    }
    String::from_utf8_lossy(&text).into_owned()
}

#[test]
fn xc_extract_can_show_a_diff_and_overwrite_all_on_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    extract_fixture(dir.path());
    let (mut master, slave) = pty(120);
    let mut command = Command::new(XC);
    attach_terminal(&mut command, &master, &slave);
    let mut child = command
        .current_dir(dir.path())
        .env("LC_ALL", "C.UTF-8")
        .env("TERM", "xterm-256color")
        .env("NO_COLOR", "1")
        .args(["extract", "backup.tar", "-C", "out"])
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave))
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    drop(command);

    let first = read_until(&mut master, "[q]uit: ");
    assert!(first.contains("a.txt exists (4 B"), "{first}");
    master.write_all(b"d\n").unwrap();
    let diff = read_until(&mut master, "[q]uit: ");
    assert!(
        diff.contains("--- existing/a.txt") && diff.contains("-old\r\n+new"),
        "{diff}"
    );
    master.write_all(b"a\n").unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("overwrite all left the job waiting for another prompt");
        }
        thread::sleep(Duration::from_millis(10));
    };
    let after = read_terminal(master, Vec::new());
    assert!(status.success() && !after.contains("[q]uit:"), "{after}");
    assert_eq!(fs::read(dir.path().join("out/a.txt")).unwrap(), b"new\n");
    assert_eq!(fs::read(dir.path().join("out/b.txt")).unwrap(), b"new\n");
}

#[test]
fn xc_requires_both_terminals_or_fails_without_prompting() {
    let dir = tempfile::tempdir().unwrap();
    extract_fixture(dir.path());
    for (input_tty, error_tty, no_input) in [
        (false, true, false),
        (true, false, false),
        (true, true, true),
    ] {
        let (master, slave) = pty(120);
        let mut command = Command::new(XC);
        command
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .args(["extract", "backup.tar", "-C", "out", "--progress=never"])
            .stdout(Stdio::null())
            .stdin(if input_tty {
                Stdio::from(slave.try_clone().unwrap())
            } else {
                Stdio::null()
            })
            .stderr(if error_tty {
                Stdio::from(slave)
            } else {
                Stdio::piped()
            });
        if no_input {
            command.arg("--no-input");
        }
        let mut child = command.spawn().unwrap();
        drop(command);
        let deadline = Instant::now() + Duration::from_secs(3);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!(
                    "extraction prompted with stdin/stderr/opt-out {input_tty}/{error_tty}/{no_input}"
                );
            }
            thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(6));
        let stderr = if error_tty {
            read_terminal(master, Vec::new())
        } else {
            String::from_utf8(output.stderr).unwrap()
        };
        assert!(
            stderr.contains("--overwrite") && !stderr.contains("[q]uit:"),
            "{stderr}"
        );
    }
}

#[test]
fn xc_terminal_errors_show_the_code_and_then_the_hint() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("loose.txt"), "just text\n").unwrap();
    let (mut master, slave) = pty(120);
    let mut child = Command::new(XC)
        .current_dir(dir.path())
        .env("LC_ALL", "C.UTF-8")
        .env("NO_COLOR", "1")
        .args(["info", "./loose.txt", "--progress=never"])
        .stderr(Stdio::from(slave))
        .spawn()
        .unwrap();
    read_prompt(&mut master, concat!(
        "error: not_an_archive\r\n\r\n",
        "× ./loose.txt is UTF-8 text, not an archive\r\n\r\n",
        "hint: Give xc a tar, ZIP, 7z, or RAR archive. For a raw compressed stream, use xc decompress INPUT.\r\n",
    ).as_bytes());
    assert_eq!(child.wait().unwrap().code(), Some(4));
}

#[test]
fn xct_interactive_reads_controlling_tty_for_archive_stdin() {
    use std::io::Write;
    use std::os::unix::process::CommandExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("first"), b"approved").unwrap();
    fs::write(root.join("second"), b"declined").unwrap();
    let archive = Command::new(XCT)
        .current_dir(root)
        .env_remove("TAR_OPTIONS")
        .args(["-cf", "archive", "first", "second"])
        .output()
        .unwrap();
    assert!(archive.status.success());
    let (mut master, slave) = pty(80);
    let mut child = Command::new(XCT);
    child
        .current_dir(root)
        .env("LC_ALL", "C")
        .env_remove("TAR_OPTIONS")
        .args(["-xwOf", "-"])
        .stdin(Stdio::from(File::open(root.join("archive")).unwrap()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    attach_terminal(&mut child, &master, &slave);
    let mut child = child.spawn().unwrap();
    drop(slave);
    let mut prompts = child.stderr.take().unwrap();
    for (expected, reply) in [
        (b"extract 'first'?".as_slice(), b"yes\n".as_slice()),
        (b"extract 'second'?".as_slice(), b"no\n".as_slice()),
    ] {
        read_prompt(&mut prompts, expected);
        master.write_all(reply).unwrap();
    }
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success());
    assert_eq!(done.stdout, b"approved");

    let mut detached = Command::new(XCT);
    detached
        .current_dir(root)
        .env("LC_ALL", "C")
        .env_remove("TAR_OPTIONS")
        .args(["-xwf", "-"])
        .stdin(Stdio::from(File::open(root.join("archive")).unwrap()));
    // SAFETY: setsid is the only operation before exec.
    unsafe {
        detached.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let rejected = detached.output().unwrap();
    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("/dev/tty: Cannot open"));
}

#[test]
fn xct_interactive_volume_script_keeps_file_list_stdin_separate_from_tty_replies() {
    use std::io::Write;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("large"), [72; 4600]).unwrap();
    fs::write(root.join("skip"), b"declined").unwrap();
    fs::write(root.join("files"), b"large\nskip\n").unwrap();
    // dash cannot redirect to a descriptor above 9 with >&, and parallel tests can use up the lower ones.
    let chooser = "printf 'part%s\n' \"$TAR_VOLUME\" >\"/dev/fd/$TAR_FD\"";
    let (mut master, slave) = pty(80);
    let mut command = Command::new(XCT);
    command
        .current_dir(root)
        .env("LC_ALL", "C")
        .env_remove("TAR_OPTIONS")
        .args([
            "-cwM", "-b2", "-L2", "-f", "part1", "-F", chooser, "-T", "-",
        ])
        .stdin(Stdio::from(File::open(root.join("files")).unwrap()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    attach_terminal(&mut command, &master, &slave);
    let mut child = command.spawn().unwrap();
    drop(slave);
    let mut prompts = child.stdout.take().unwrap();
    read_prompt(&mut prompts, b"add 'large'?");
    master.write_all(b"yes\n").unwrap();
    read_prompt(&mut prompts, b"add 'skip'?");
    assert_eq!(fs::metadata(root.join("part2")).unwrap().len(), 2048);
    master.write_all(b"no\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let restored = Command::new(XCT)
        .current_dir(root)
        .env_remove("TAR_OPTIONS")
        .args(["-xOM", "-b2", "-f", "part1", "-F", chooser])
        .output()
        .unwrap();
    assert!(restored.status.success(), "{restored:?}");
    assert_eq!(restored.stdout, [72; 4600]);
}

fn capture(root: &Path, columns: u16, mode: &str, throttle: bool) -> (Vec<u8>, String) {
    let (master, slave) = pty(columns);
    // SAFETY: F_SETFD only changes this test descriptor. The master must not be inherited by xc.
    assert_eq!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) },
        0
    );
    let mut child = Command::new(XC)
        .current_dir(root)
        .env("TERM", "xterm-256color")
        .env("NO_COLOR", "1")
        .env_remove("COLUMNS")
        .args([
            "create",
            "-",
            "--format=tar.gz",
            "--level=0",
            "--progress",
            mode,
            "one-漢字-and-a-long-filename",
            "two-another-long-filename",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(slave))
        .spawn()
        .unwrap();
    let terminal = thread::spawn(move || read_terminal(master, Vec::new()));
    let mut output = Vec::new();
    let mut stdout = child.stdout.take().unwrap();
    loop {
        if (&mut stdout)
            .take(64 * 1024)
            .read_to_end(&mut output)
            .unwrap()
            == 0
        {
            break;
        }
        if throttle {
            thread::sleep(Duration::from_millis(4));
        }
    }
    let status = child.wait().unwrap();
    let terminal = terminal.join().unwrap();
    assert!(status.success(), "{terminal}");
    (output, terminal)
}

fn read_terminal(mut master: File, mut bytes: Vec<u8>) -> String {
    let mut block = [0; 4096];
    loop {
        match master.read(&mut block) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&block[..n]),
            Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => panic!("reading progress PTY: {error}"),
        }
    }
    String::from_utf8(bytes).unwrap()
}

#[test]
fn listing_views_at_two_widths() {
    let mut output = String::new();
    let mut formats = vec!["listing.tar"];
    if cfg!(feature = "libarchive") {
        formats.extend(["listing.zip", "listing.7z", "rar5.rar"]);
    }
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for arc in &formats {
        for columns in [80, 120] {
            for (view, flags) in [
                ("long", &["-l"][..]),
                ("tree", &["--tree"][..]),
                ("long tree", &["-l", "--tree", "--sort=size", "-r"][..]),
            ] {
                let (master, slave) = pty(columns);
                let mut child = Command::new(XC)
                    .env("TZ", "UTC")
                    .env("LC_ALL", "C")
                    .env("NO_COLOR", "1")
                    .arg("list")
                    .args(flags)
                    .arg(fixtures.join(arc))
                    .stdout(Stdio::from(slave))
                    .spawn()
                    .unwrap();
                let terminal = read_terminal(master, Vec::new()).replace("\r\n", "\n");
                assert!(child.wait().unwrap().success());
                output.push_str(&format!("[{arc} {columns} {view}]\n{terminal}\n"));
            }
        }
    }
    let expected = include_str!("snapshots/listing.txt");
    if cfg!(feature = "libarchive") {
        assert_eq!(output, expected);
    } else {
        assert_eq!(output, expected.split_once("[listing.zip").unwrap().0);
    }
}

#[test]
fn listing_colours_are_terminal_only() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/listing.tar");
    let (master, slave) = pty(100);
    let mut cmd = Command::new(XC);
    cmd.env_remove("NO_COLOR")
        .env("TERM", "xterm")
        .env("LS_COLORS", "di=34:ex=32:ln=36")
        .arg("list")
        .arg("--tree")
        .arg(&fixture);
    let mut child = cmd.stdout(Stdio::from(slave)).spawn().unwrap();
    drop(cmd);
    let shown = read_terminal(master, Vec::new());
    assert!(child.wait().unwrap().success());
    for name in ["\x1b[34mdocuments/", "\x1b[32ma-very-long", "\x1b[36mlink"] {
        assert!(shown.contains(name), "{shown:?}");
    }
    let pipe = Command::new(XC)
        .env("LS_COLORS", "di=34:ex=32:ln=36")
        .arg("list")
        .arg(&fixture)
        .output()
        .unwrap();
    assert!(pipe.status.success());
    assert!(!pipe.stdout.contains(&27));
}

#[test]
fn view_pages_text_and_utf16_but_not_binary() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let pager = root.join("reader");
    fs::write(&pager, "#!/bin/sh\nprintf 'PAGER STARTED\\n'\nexec cat\n").unwrap();
    fs::set_permissions(&pager, fs::Permissions::from_mode(0o755)).unwrap();
    let words = "UTF-16 snowman ☃\n";
    let utf16: Vec<_> = [0xff, 0xfe]
        .into_iter()
        .chain(words.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let binary = b"\x00\x01bin";
    let mut archive = tar::Builder::new(File::create(root.join("a.tar")).unwrap());
    for (name, bytes) in [
        ("plain", &b"plain text\n"[..]),
        ("utf16", utf16.as_slice()),
        ("binary", binary.as_slice()),
    ] {
        let mut header = tar::Header::new_ustar();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        archive.append_data(&mut header, name, bytes).unwrap();
    }
    archive.finish().unwrap();
    let show = |args: &[&str]| {
        let (master, slave) = pty(80);
        let mut child = Command::new(XC)
            .current_dir(root)
            .env_remove("XC_PAGER")
            .env("PAGER", &pager)
            .args(args)
            .stdout(Stdio::from(slave))
            .spawn()
            .unwrap();
        let actual = read_terminal(master, Vec::new()).replace("\r\n", "\n");
        assert!(child.wait().unwrap().success());
        actual
    };
    assert_eq!(
        show(&["view", "a.tar", "plain"]),
        "PAGER STARTED\nplain text\n"
    );
    assert_eq!(
        show(&["cat", "--pager", "a.tar", "utf16"]),
        format!("PAGER STARTED\n{words}")
    );
    let refused = show(&["view", "a.tar", "binary"]);
    assert!(refused.contains("binary data, 5 B"));
    assert!(!refused.contains("PAGER STARTED"));
    assert_eq!(
        show(&["view", "--force", "a.tar", "binary"]).as_bytes(),
        binary
    );
    let piped = Command::new(XC)
        .current_dir(root)
        .env("PAGER", &pager)
        .args(["cat", "--pager", "a.tar", "utf16", "binary"])
        .output()
        .unwrap();
    assert!(piped.status.success());
    assert_eq!(piped.stdout, [&utf16[..], binary].concat());
}

#[test]
fn list_and_info_auto_page_only_if_taller_than_the_terminal() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let pager = root.join("pager");
    fs::write(&pager, "#!/bin/sh\nprintf 'PAGER STARTED\\n'\nexec cat\n").unwrap();
    fs::set_permissions(&pager, fs::Permissions::from_mode(0o755)).unwrap();
    let mut archive = tar::Builder::new(File::create(root.join("a.tar")).unwrap());
    for i in 0..12 {
        let mut header = tar::Header::new_ustar();
        header.set_size(1);
        header.set_mode(0o644);
        header.set_cksum();
        archive
            .append_data(&mut header, format!("member.{i:02}"), &b"x"[..])
            .unwrap();
    }
    archive.finish().unwrap();
    for verb in ["list", "info"] {
        let cmd = |no_pager| {
            let mut command = Command::new(XC);
            command
                .env("NO_COLOR", "1")
                .env("XC_PAGER", &pager)
                .env("PAGER", "must-not-run")
                .current_dir(root)
                .args([verb, "a.tar"]);
            if no_pager {
                command.arg("--no-pager");
            }
            command
        };
        let terminal = |rows, no_pager| {
            let (master, slave) = pty_size(120, rows);
            let mut child = cmd(no_pager).stdout(Stdio::from(slave)).spawn().unwrap();
            let output = read_terminal(master, Vec::new()).replace("\r\n", "\n");
            assert!(child.wait().unwrap().success());
            output
        };
        let raw = cmd(false).output().unwrap();
        let opted_out = cmd(true).output().unwrap();
        assert!(raw.status.success() && opted_out.status.success());
        assert_eq!(raw.stdout, opted_out.stdout);
        let raw = String::from_utf8(raw.stdout).unwrap();
        assert_eq!(terminal(60, false), raw);
        assert_eq!(terminal(5, true), raw);
        assert_eq!(terminal(5, false), format!("PAGER STARTED\n{raw}"));
    }
}

#[test]
fn browse_search_preview_and_extract_marks_at_80x24() {
    fn member(archive: &mut tar::Builder<Vec<u8>>, name: &str, data: &[u8]) {
        let mut header = tar::Header::new_ustar();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        archive.append_data(&mut header, name, data).unwrap();
    }
    fn see(tty: &mut File, needle: &str) {
        let mut bytes = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let mut fd = libc::pollfd {
                fd: tty.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            assert!(
                Instant::now() < deadline,
                "waiting for {needle:?}: {:?}",
                String::from_utf8_lossy(&bytes)
            );
            if unsafe { libc::poll(&mut fd, 1, 100) } == 0 {
                continue;
            }
            let mut chunk = [0; 8192];
            let n = tty.read(&mut chunk).unwrap_or_else(|e| {
                panic!(
                    "waiting for {needle:?}: {e}: {:?}",
                    String::from_utf8_lossy(&bytes)
                )
            });
            assert!(n > 0, "terminal closed while waiting for {needle:?}");
            bytes.extend_from_slice(&chunk[..n]);
            if bytes
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
            {
                return;
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut inner = tar::Builder::new(Vec::new());
    member(&mut inner, "inside.txt", b"NestedFilePreview");
    let mut outer = tar::Builder::new(Vec::new());
    member(&mut outer, "docs/a.txt", b"FirstFilePreview");
    member(&mut outer, "docs/ignored.txt", b"not marked");
    member(&mut outer, "nested.tar", &inner.into_inner().unwrap());
    fs::write(root.join("outer.tar"), outer.into_inner().unwrap()).unwrap();
    fs::create_dir_all(root.join("out/docs")).unwrap();
    fs::write(root.join("out/docs/a.txt"), b"old contents").unwrap();
    let (mut master, slave) = pty(80);
    let mut cmd = Command::new(XC);
    attach_terminal(&mut cmd, &master, &slave);
    cmd.current_dir(root)
        .env("NO_COLOR", "1")
        .env("TERM", "xterm")
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(["browse", "outer.tar", "-C", "out", "--progress=never"])
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave));
    let mut child = cmd.spawn().unwrap();
    drop(cmd);
    see(&mut master, "Folders");
    master.write_all(b"/a.txt\r").unwrap();
    see(&mut master, "FirstFilePreview");
    master.write_all(b" x").unwrap();
    see(&mut master, "[o]verwrite");
    master.write_all(b"o\n").unwrap();
    see(&mut master, "Processed");
    assert_eq!(
        fs::read(root.join("out/docs/a.txt")).unwrap(),
        b"FirstFilePreview"
    );
    assert!(!root.join("out/docs/ignored.txt").exists());
    master.write_all(b"\x7fj\r").unwrap();
    see(&mut master, "NestedFilePreview");
    master.write_all(b" x").unwrap();
    see(&mut master, "Processed");
    master.write_all(b"q").unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(
        fs::read(root.join("out/inside.txt")).unwrap(),
        b"NestedFilePreview"
    );
    assert!(read_terminal(master, Vec::new()).contains("\x1b[?1049l"));
}

#[cfg(feature = "libarchive")]
#[test]
fn encrypted_zip_prompt_does_not_echo_its_password() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let password = "pty-only-test-password";
    fs::write(root.join("pass"), password).unwrap();
    fs::write(root.join("file"), "inside").unwrap();
    let sealed = Command::new(XC)
        .current_dir(root)
        .args([
            "create",
            "sealed.zip",
            "file",
            "--encrypt",
            "aes",
            "--weak-ok",
            "--password-file",
            "pass",
        ])
        .output()
        .unwrap();
    assert!(sealed.status.success(), "{sealed:?}");
    let (mut master, slave) = pty(80);
    let mut cmd = Command::new(XC);
    attach_terminal(&mut cmd, &master, &slave);
    cmd.current_dir(root)
        .env("NO_COLOR", "1")
        .args(["extract", "sealed.zip", "-C", "out", "--progress=never"])
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave));
    let mut child = cmd.spawn().unwrap();
    drop(cmd);
    read_prompt(&mut master, b"Archive password: ");
    #[cfg(target_os = "linux")]
    {
        let argv = fs::read(format!("/proc/{}/cmdline", child.id())).unwrap();
        assert!(!String::from_utf8_lossy(&argv).contains(password));
    }
    writeln!(master, "{password}").unwrap();
    let output = read_terminal(master, Vec::new());
    assert!(child.wait().unwrap().success(), "{output:?}");
    assert!(!output.contains(password));
    assert_eq!(fs::read_to_string(root.join("out/file")).unwrap(), "inside");
}

#[test]
fn extract_and_decompress_show_live_progress_even_while_stdin_is_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let data = b"restored bytes\n".repeat(4096);
    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(data.len() as u64);
    tar.append_data(&mut header, "readme.txt", data.as_slice())
        .unwrap();
    let archive = tar.into_inner().unwrap();
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::none());
    gzip.write_all(&data).unwrap();
    let gzip = gzip.finish().unwrap();

    for (args, input, header, phase, summary, restored) in [
        (
            ["extract", "-", "-C", "restored"].as_slice(),
            &archive,
            "Extracting standard input into restored",
            "Extracting readme.txt",
            "Extracted 1 entry",
            "restored/readme.txt",
        ),
        (
            ["decompress", "-", "restored.log"].as_slice(),
            &gzip,
            "Decompressing standard input into restored.log",
            "stdin",
            "Decompressed standard input into restored.log",
            "restored.log",
        ),
    ] {
        let (mut master, slave) = pty(104);
        let mut command = Command::new(XC);
        attach_terminal(&mut command, &master, &slave);
        let mut child = command
            .current_dir(dir.path())
            .env("LC_ALL", "C.UTF-8")
            .env("TERM", "xterm-256color")
            .env("NO_COLOR", "1")
            .env_remove("COLUMNS")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::from(slave))
            .spawn()
            .unwrap();
        drop(command);
        let mut stdin = child.stdin.take().unwrap();

        // Wait for different spinner frames before providing any input. This
        // proves the display remains live during a read with no byte events.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut bytes = Vec::new();
        while {
            let text = String::from_utf8_lossy(&bytes);
            "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"
                .chars()
                .filter(|&frame| text.contains(frame))
                .count()
                < 2
        } {
            assert!(
                Instant::now() < deadline,
                "{args:?}: {}",
                String::from_utf8_lossy(&bytes)
            );
            let mut fd = libc::pollfd {
                fd: master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: poll points to one initialized descriptor record.
            if unsafe { libc::poll(&mut fd, 1, 100) } > 0 {
                let mut buffer = [0; 4096];
                let count = master.read(&mut buffer).unwrap();
                assert!(count > 0);
                bytes.extend_from_slice(&buffer[..count]);
            }
        }
        let terminal = thread::spawn(move || read_terminal(master, bytes));
        stdin.write_all(input).unwrap();
        drop(stdin);
        assert!(child.wait().unwrap().success());
        let terminal = terminal.join().unwrap();
        let text = console::strip_ansi_codes(&terminal);
        assert!(text.starts_with(header), "{text}");
        assert!(text.contains(phase), "{text}");
        let last = text
            .split(['\n', '\r'])
            .rfind(|row| !row.trim().is_empty())
            .unwrap();
        assert!(last.starts_with(summary), "{text}");
        assert!(
            !text.contains("100%"),
            "the size of stdin is unknown: {text}"
        );
        assert_eq!(fs::read(dir.path().join(restored)).unwrap(), data);
    }
}

#[test]
fn list_does_not_redraw_on_a_shared_terminal() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("member.txt"), "content").unwrap();
    let output = Command::new(XC)
        .current_dir(dir.path())
        .args(["create", "backup.tar", "member.txt"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    for mode in ["auto", "always"] {
        let (master, slave) = pty(104);
        let output = Command::new(XC)
            .current_dir(dir.path())
            .env("TERM", "xterm-256color")
            .args(["list", "backup.tar", "--progress", mode])
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        // The report follows the listing without live redraws. The theme colors the verb, so
        // compare the text without its color codes.
        let text = without_colors(&read_terminal(master, Vec::new()));
        assert!(text.starts_with("member.txt\r\n"), "{text}");
        assert!(text.contains("Listed backup.tar"), "{text}");
        assert!(!text.contains("Listing backup.tar"), "{text}");
    }
}

/// `text` without SGR color sequences (`ESC [ … m`).
fn without_colors(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `text` cut into rows of `width` columns, as a terminal wraps it.
fn rows_of(text: &str, width: usize) -> Vec<String> {
    let mut rows = vec![String::new()];
    let mut used = 0;
    for c in text.chars() {
        let w = console::measure_text_width(c.encode_utf8(&mut [0; 4]));
        if used + w > width {
            rows.push(String::new());
            used = 0;
        }
        rows.last_mut().unwrap().push(c);
        used += w;
    }
    rows
}

fn rows_width(row: &str) -> usize {
    console::measure_text_width(row)
}

fn positive_rate(frame: &str) -> bool {
    let mut previous = "";
    for field in frame.split_whitespace() {
        if let Some(prefix) = field.strip_suffix("MiB/s") {
            let number = if prefix.is_empty() { previous } else { prefix };
            if number.parse::<f64>().is_ok_and(|rate| rate > 0.0) {
                return true;
            }
        }
        previous = field;
    }
    false
}

#[test]
fn wide_and_narrow_terminals_show_two_live_rows_and_keep_stdout_valid() {
    let dir = tempfile::tempdir().unwrap();
    let inputs = ["one-漢字-and-a-long-filename", "two-another-long-filename"];
    const SIZE: u64 = 3 * 1024 * 1024;
    // Written out: a tar leaves out holes.
    for name in inputs {
        fs::write(dir.path().join(name), vec![0; SIZE as usize]).unwrap();
    }
    for width in [36, 104] {
        let (archive, rendered) = capture(dir.path(), width, "auto", true);
        let text = console::strip_ansi_codes(&rendered);
        assert!(
            text.starts_with(
                "Creating standard output from one-漢字-and-a-long-filename \
                 and two-another-long-filename"
            ),
            "{text}"
        );
        assert!(text.contains("one-") && text.contains("two-"), "{text}");
        assert!(
            text.contains("Finalizing archive") && text.contains("Finishing compression"),
            "{text}"
        );
        // Cut what the live region wrote into rows as the terminal wraps them.
        // No row reaches the last column, and an entry's row ends in its size.
        let rows: Vec<String> = text
            .split(['\n', '\r'])
            .flat_map(|segment| rows_of(segment, usize::from(width)))
            .collect();
        let entries = rows
            .iter()
            .filter(|row| row.starts_with("  ") && !row.starts_with("    "))
            .filter(|row| row.contains("-filename"))
            .inspect(|row| {
                assert!(rows_width(row) < usize::from(width), "{row:?}");
                assert!(row.ends_with("MiB") || row.ends_with(" B"), "{row:?}");
            })
            .count();
        let totals = rows
            .iter()
            .filter(|row| row.starts_with("    ") && row.contains("MiB/s"))
            .inspect(|row| {
                assert!(rows_width(row) < usize::from(width), "{row:?}");
                assert!(row.contains("ratio "), "{row}");
            })
            .count();
        assert!(entries > 2 && totals > 2, "{text}");
        if width >= 80 {
            assert!(text.contains('━') && text.contains('─'), "{text}");
        }
        // The final line contains an average. Require a real live sample in a frame too.
        assert!(
            rows.iter()
                .filter(|row| row.starts_with("    "))
                .any(|row| positive_rate(row)),
            "{text}"
        );
        let ratio = format!(
            "ratio {:.1}%",
            archive.len() as f64 * 100.0 / (SIZE * 2) as f64
        );
        assert!(text.lines().last().unwrap().ends_with(&ratio), "{text}");

        let mut tar = tar::Archive::new(flate2::read::MultiGzDecoder::new(archive.as_slice()));
        let mut unpacked = Vec::new();
        for entry in tar.entries().unwrap() {
            let mut entry = entry.unwrap();
            let name = entry.path().unwrap().into_owned();
            assert_eq!(io::copy(&mut entry, &mut io::sink()).unwrap(), SIZE);
            unpacked.push(name);
        }
        assert_eq!(unpacked, inputs.map(std::path::PathBuf::from));
    }

    let (_, hidden) = capture(dir.path(), 80, "never", false);
    assert!(hidden.is_empty(), "{hidden}");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn interrupted_create_preserves_its_archive_and_returns_130() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("first"), b"first entry").unwrap();
    fs::write(root.join("backup.tar"), b"committed archive").unwrap();
    fs::write(root.join("large"), vec![0; 512 << 20]).unwrap();
    let (mut master, slave) = pty(100);
    let mut process = Command::new(XC);
    let mut child = process
        .current_dir(root)
        .env("LC_ALL", "C.UTF-8")
        .args([
            "create",
            "backup.tar",
            "first",
            "large",
            "-v",
            "--overwrite",
            "--progress=plain",
        ])
        .stderr(slave)
        .spawn()
        .unwrap();
    drop(process);
    read_prompt(
        &mut master,
        b"Creating backup.tar: scanning.\r\nCreating first\r\n",
    );
    // SAFETY: this is the PID of the child this test owns.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    let text = read_terminal(master, Vec::new());
    assert_eq!(child.wait().unwrap().code(), Some(130), "{text}");
    assert!(
        text.contains("Interrupted. backup.tar is unchanged"),
        "{text}"
    );
    assert_eq!(
        fs::read(root.join("backup.tar")).unwrap(),
        b"committed archive"
    );
}

#[test]
fn interrupted_extract_says_what_it_leaves_even_on_stalled_input() {
    interrupt_extract(&[], "Interrupted. restored is as it was before.");
    interrupt_extract(
        &["--keep-partial"],
        "Interrupted after restoring 1 entry in restored.",
    );
}

fn interrupt_extract(options: &[&str], outcome: &str) {
    let root = tempfile::tempdir().unwrap();
    let mut archive = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(5);
    archive
        .append_data(&mut header, "first", &b"first"[..])
        .unwrap();
    let bytes = archive.into_inner().unwrap();
    let (mut master, slave) = pty(100);
    let mut process = Command::new(XC);
    let mut child = process
        .current_dir(root.path())
        .env("LC_ALL", "C.UTF-8")
        .args(["extract", "-", "-C", "restored", "-v", "--progress=plain"])
        .args(options)
        .stdin(Stdio::piped())
        .stderr(slave)
        .spawn()
        .unwrap();
    drop(process);
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&bytes[..1024]).unwrap();
    read_prompt(
        &mut master,
        b"Extracting standard input: scanning.\r\nExtracting first\r\n",
    );
    // SAFETY: this is the PID of the child this test owns.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    let until = Instant::now() + Duration::from_secs(3);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= until {
            child.kill().unwrap();
            let _ = child.wait();
            panic!("extract did not exit while stdin remained open");
        }
        thread::sleep(Duration::from_millis(10));
    };
    drop(stdin);
    let text = read_terminal(master, Vec::new());
    assert_eq!(status.code(), Some(130), "{text}");
    assert!(text.contains(outcome), "{text}");
    let restored = fs::read(root.path().join("restored/first")).ok();
    assert_eq!(
        restored.as_deref(),
        (!options.is_empty()).then_some(&b"first"[..])
    );
}

#[test]
fn light_terminal_uses_a_darker_accent_and_respects_no_color() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("sample"), b"some bytes for the light terminal").unwrap();
    for (index, disabled) in [false, true].into_iter().enumerate() {
        let (master, slave) = pty(104);
        let archive = format!("out{index}.tar");
        let out = Command::new(XC)
            .current_dir(root)
            .env("TERM", "xterm")
            .env("COLORTERM", "truecolor")
            .env("COLORFGBG", "0;15")
            .env("LC_ALL", "C.UTF-8")
            .env_remove("XC_COLORS")
            .env_remove("NO_COLOR")
            .env_remove("GITHUB_ACTIONS")
            .env_remove("CI")
            .env_remove("CLICOLOR_FORCE")
            .env("CLICOLOR", if disabled { "0" } else { "1" })
            .args(["create", &archive, "sample", "--progress=always"])
            .stderr(slave)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let text = read_terminal(master, Vec::new());
        // The suite's light accent (x-term), darker than the dark palette's.
        assert_eq!(text.contains("38;2;176;16;48m"), !disabled, "{text}");
        assert_eq!(text.contains("38;2;220;220;220m"), !disabled, "{text}");
        assert!(text.contains("Created"));
    }
}
