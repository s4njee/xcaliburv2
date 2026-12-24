//! The browser in a terminal of its own, with a Trash of its own.

#![cfg(unix)]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Terminal {
    master: File,
    slave: File,
    child: Child,
    flags: libc::tcflag_t,
    output: Vec<u8>,
    screen: vt100::Parser,
}

fn local_flags(tty: &File) -> libc::tcflag_t {
    let mut state = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: tcgetattr fills the termios on success.
    unsafe {
        assert_eq!(libc::tcgetattr(tty.as_raw_fd(), state.as_mut_ptr()), 0);
        state.assume_init().c_lflag & (libc::ECHO | libc::ICANON | libc::ISIG)
    }
}

impl Terminal {
    // macOS declares openpty's window size mutable; Linux declares it const.
    #[allow(clippy::unnecessary_mut_passed)]
    fn run(command: &mut Command, width: u16, height: u16) -> Terminal {
        let (mut master, mut slave) = (-1, -1);
        let mut size = libc::winsize {
            ws_col: width,
            ws_row: height,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty fills both descriptors, which nothing else owns, and reads the size.
        let (master, slave) = unsafe {
            let made = libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            );
            assert_eq!(made, 0);
            let flags = libc::fcntl(master, libc::F_GETFL);
            assert_eq!(
                libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK),
                0
            );
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        };
        command
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave.try_clone().unwrap()))
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("LC_ALL", "C.UTF-8")
            .env_remove("NO_COLOR");
        // SAFETY: setsid is async-signal-safe.
        unsafe {
            command.pre_exec(|| match libc::setsid() {
                -1 => Err(std::io::Error::last_os_error()),
                _ => Ok(()),
            });
        }
        Terminal {
            flags: local_flags(&slave),
            child: command.spawn().unwrap(),
            master,
            slave,
            output: Vec::new(),
            screen: vt100::Parser::new(height, width, 0),
        }
    }

    fn read(&mut self) {
        let mut bytes = [0; 8192];
        while let Ok(n @ 1..) = self.master.read(&mut bytes) {
            self.output.extend_from_slice(&bytes[..n]);
            self.screen.process(&bytes[..n]);
        }
    }

    fn text(&self) -> String {
        self.screen.screen().contents()
    }

    #[track_caller]
    fn until(&mut self, what: &str, test: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.read();
            let text = self.text();
            if test(&text) {
                return text;
            }
            assert!(Instant::now() < deadline, "no {what:?} in:\n{text}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[track_caller]
    fn shows(&mut self, needle: &str) -> String {
        self.until(needle, |text| text.contains(needle))
    }

    #[track_caller]
    fn press(&mut self, keys: &str, then: &str) -> String {
        self.master.write_all(keys.as_bytes()).unwrap();
        self.shows(then)
    }

    #[track_caller]
    fn quit(mut self) {
        self.master.write_all(b"q").unwrap();
        self.ends(0);
    }

    /// It leaves with `code`, and the terminal is as it was.
    #[track_caller]
    fn ends(&mut self, code: i32) {
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            self.read();
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "still running:\n{}", self.text());
            std::thread::sleep(Duration::from_millis(10));
        };
        self.read();
        assert_eq!(status.code(), Some(code), "{}", self.text());
        assert_eq!(local_flags(&self.slave), self.flags, "raw mode was left on");
        for left in [&b"\x1b[?1049l"[..], b"\x1b[?25h"] {
            assert!(self.output.windows(left.len()).any(|w| w == left));
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `data/` with `big/` (a 300 kB file and an empty folder), `mid.bin` (100 kB) and `.small`.
struct Lab {
    root: tempfile::TempDir,
}

impl Lab {
    fn new() -> Lab {
        let lab = Lab {
            root: tempfile::tempdir().unwrap(),
        };
        let data = lab.data();
        fs::create_dir_all(data.join("big/empty")).unwrap();
        fs::write(data.join("big/film.mkv"), vec![1; 300_000]).unwrap();
        fs::write(data.join("mid.bin"), vec![2; 100_000]).unwrap();
        fs::write(data.join(".small"), b"x").unwrap();
        lab
    }

    fn data(&self) -> PathBuf {
        self.root.path().canonicalize().unwrap().join("data")
    }

    fn share(&self) -> PathBuf {
        self.root.path().canonicalize().unwrap().join("share")
    }

    fn trash(&self) -> PathBuf {
        self.share().join("Trash/files")
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xdu"));
        command
            .env("HOME", self.root.path())
            .env("XDG_DATA_HOME", self.root.path().join("share"))
            // Never the real Trash, which on the Mac is not under $HOME.
            .env("XCAL_XDU_TRASH", self.share())
            .env("XCAL_HOSTS", self.root.path().join("hosts.toml"))
            .env_remove("XCAL_XDU_REMOTE_BIN");
        command
    }

    fn browse(&self, args: &[&str]) -> Terminal {
        let mut command = self.command();
        command.args(args).arg(self.data());
        Terminal::run(&mut command, 100, 24)
    }
}

/// The rows' names, in order.
fn names(text: &str) -> Vec<String> {
    let rows = text.lines().skip(1).take_while(|l| !l.contains(" by "));
    rows.filter(|line| line.contains('%'))
        .map(|line| line.split_whitespace().last().unwrap().to_owned())
        .collect()
}

#[test]
fn a_folder_is_browsed_by_size() {
    let lab = Lab::new();
    let mut tty = lab.browse(&[]);
    let text = tty.shows("1 of 3 by size");
    assert_eq!(names(&text), ["big/", "mid.bin", ".small"]);
    assert!(text.contains("5 items"), "{text}");
    let text = tty.press("\r", "1 of 2 by size");
    assert_eq!(names(&text), ["film.mkv", "empty/"]);
    // Back out, with the folder still selected, and down to the last row.
    tty.press("h", "1 of 3 by size");
    tty.press("G", "3 of 3 by size");
    tty.press("k", "2 of 3 by size");
    // The selection stays on mid.bin through another order.
    let text = tty.press("n", "3 of 3 by name");
    assert_eq!(names(&text), [".small", "big/", "mid.bin"]);
    let text = tty.press("e", "1 hidden");
    assert_eq!(names(&text), ["big/", "mid.bin"]);
    let text = tty.press("i", "About this item");
    assert!(text.contains("97.7 KiB (100,000 bytes)"), "{text}");
    tty.press("x", "1 hidden");
    tty.press("?", "put back what d moved");
    tty.press("x", "1 hidden");
    tty.quit();
}

#[test]
fn the_treemap_shows_names_and_the_selection() {
    let lab = Lab::new();
    let mut tty = lab.browse(&[]);
    tty.shows("1 of 3 by size");
    let text = tty.press("t", "t list");
    assert!(
        text.contains("mid.bin") && text.contains("big/  "),
        "{text}"
    );
    tty.press("j", "mid.bin  ");
    tty.press("t", "t map");
    tty.quit();
}

#[test]
fn d_trashes_and_u_puts_back() {
    let lab = Lab::new();
    let mut tty = lab.browse(&[]);
    tty.shows("1 of 3 by size");
    let text = tty.press("d", "is in the Trash");
    assert_eq!(names(&text), ["mid.bin", ".small"]);
    assert!(!lab.data().join("big").exists());
    assert!(lab.trash().join("big/film.mkv").exists());
    let text = tty.press("u", "It is back where it was");
    assert!(lab.data().join("big/film.mkv").exists(), "{text}");
    tty.until("big/ listed again", |text| {
        names(text) == ["big/", "mid.bin", ".small"]
    });
    // What is gone from a folder through us does not make the folder look changed.
    tty.press("g\r", "film.mkv");
    tty.press("d", "film.mkv (296.0 KiB) is in the Trash");
    tty.press("h", "3 by size");
    tty.until("big selected", |text| text.contains("of 3"));
    tty.press("d", "big (");
    assert!(!lab.data().join("big").exists());
    tty.quit();
}

#[test]
fn deleting_asks_first() {
    let lab = Lab::new();
    let mut tty = lab.browse(&[]);
    tty.shows("1 of 3 by size");
    let text = tty.press("D", "This cannot be undone");
    assert!(
        text.contains("data/big") && text.contains("2 items"),
        "{text}"
    );
    tty.press("\r", "Nothing was deleted");
    assert!(lab.data().join("big/film.mkv").exists());
    tty.press("D", "This cannot be undone");
    let text = tty.press("y", "Deleted big");
    assert_eq!(names(&text), ["mid.bin", ".small"]);
    assert!(!lab.data().join("big").exists());
    assert!(!lab.trash().exists());
    assert!(lab.data().join("mid.bin").exists());
    tty.quit();
}

#[test]
fn what_changed_since_the_scan_is_left_alone() {
    let lab = Lab::new();
    let mut tty = lab.browse(&[]);
    tty.shows("1 of 3 by size");
    let mid = lab.data().join("mid.bin");
    fs::write(&mid, b"new and important").unwrap();
    tty.press("j", "2 of 3 by size");
    for key in ["d", "D"] {
        tty.press(key, "mid.bin was left alone");
        tty.press("g", "1 of 3 by size");
        tty.press("j", "2 of 3 by size");
    }
    assert_eq!(fs::read(&mid).unwrap(), b"new and important");
    // Scanned again it is the smallest, still selected, and can go.
    tty.press("r", "3 of 3 by size");
    tty.press("d", "mid.bin (4.0 KiB) is in the Trash");
    assert!(!mid.exists());
    tty.quit();
}

#[test]
fn read_only_changes_nothing() {
    let lab = Lab::new();
    let mut tty = lab.browse(&["--read-only"]);
    let text = tty.shows("1 of 3 by size");
    assert!(!text.contains("trash"), "{text}");
    for key in ["d", "D"] {
        tty.press(key, "--read-only: nothing can be changed");
        tty.press("g", "1 of 3 by size");
    }
    assert!(lab.data().join("big/film.mkv").exists());
    tty.quit();
}

#[test]
fn a_saved_list_can_be_browsed_but_not_changed() {
    let lab = Lab::new();
    let file = lab.root.path().join("scan.json");
    let made = lab.command().arg("-o").arg(&file).arg(lab.data()).status();
    assert!(made.unwrap().success());
    let mut tty = Terminal::run(lab.command().arg("-f").arg(&file), 100, 24);
    let text = tty.shows("1 of 3 by size");
    assert_eq!(names(&text), ["big/", "mid.bin", ".small"]);
    tty.press("d", "nothing in it can be changed");
    tty.press("D", "nothing in it can be changed");
    assert!(lab.data().join("big/film.mkv").exists());
    tty.press("r", "there is nothing to scan");
    tty.quit();
}

#[test]
fn another_machine_is_browsed_over_ssh() {
    let lab = Lab::new();
    let ssh = stand_in_for_ssh(lab.root.path());
    let mut command = lab.command();
    command
        .env("XCAL_SSH", ssh)
        .env("XCAL_XDU_REMOTE_BIN", env!("CARGO_BIN_EXE_xdu"))
        .env("XDG_RUNTIME_DIR", lab.root.path())
        // Relative: from the home folder there.
        .arg("nas:data");
    // Wide enough for the Mac's long temporary folder names.
    let mut tty = Terminal::run(&mut command, 200, 24);
    let text = tty.shows("1 of 3 by size");
    assert!(text.contains("nas:/"), "{text}");
    assert_eq!(names(&text), ["big/", "mid.bin", ".small"]);
    tty.press("d", "another machine's list");
    assert!(lab.data().join("big").exists());
    tty.quit();
}

/// Runs the command here, in `$HOME`, as a session on the host `nas` would.
fn stand_in_for_ssh(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let ssh = dir.join("ssh");
    let script = "#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done\nshift\n\
                  [ \"$1\" = nas ] || { echo 'no such host' >&2; exit 255; }\n\
                  shift\ncd; exec /bin/sh -c \"$*\"\n";
    fs::write(&ssh, script).unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        dir.join("hosts.toml"),
        "[[host]]\nname = \"nas\"\nssh = \"nas\"\n",
    )
    .unwrap();
    ssh
}

#[test]
fn a_signal_restores_the_terminal() {
    let lab = Lab::new();
    let mut tty = lab.browse(&[]);
    tty.shows("1 of 3 by size");
    // SAFETY: the child is ours and has not been waited for.
    unsafe { libc::kill(tty.child.id() as libc::pid_t, libc::SIGTERM) };
    tty.ends(20);
}

#[test]
fn narrow_and_tiny_terminals_work() {
    let lab = Lab::new();
    for (width, height) in [(30, 10), (12, 4), (3, 1)] {
        let mut command = lab.command();
        command.arg(lab.data());
        let mut tty = Terminal::run(&mut command, width, height);
        tty.until("anything", |text| !text.trim().is_empty());
        tty.master.write_all(b"t?xiDxt").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        tty.quit();
    }
    assert!(lab.data().join("big/film.mkv").exists());
}
