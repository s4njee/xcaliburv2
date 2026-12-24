//! EXT-4: limits against archive bombs on `xc extract`.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(XC)
        .current_dir(root)
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn ok(root: &Path, args: &[&str]) -> Output {
    let output = xc(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

/// A refusal: it fails, names the limit, and says which flag raises it.
fn refused(root: &Path, args: &[&str], words: &str, flag: &str) -> String {
    let output = xc(root, args);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success(), "{args:?} should fail: {output:?}");
    assert!(stderr.contains(words), "{args:?}: {stderr}");
    assert!(stderr.contains(flag), "{args:?}: {stderr}");
    assert!(stderr.contains("archive bombs"), "{args:?}: {stderr}");
    stderr
}

/// The bytes the files under `dir` take on disk, holes left out.
fn disk_bytes(dir: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let mut total = 0;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let meta = entry.metadata().unwrap();
            total += if meta.is_dir() {
                disk_bytes(&entry.path())
            } else {
                meta.blocks() * 512
            };
        }
    }
    total
}

#[test]
fn a_member_that_would_pass_the_ratio_is_refused_before_it_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // 2 GiB of nothing: a few kilobytes of archive that declare more than the 1 GiB floor.
    fs::create_dir(root.join("p")).unwrap();
    fs::File::create(root.join("p/huge"))
        .unwrap()
        .set_len(2 << 30)
        .unwrap();
    fs::write(root.join("p/small"), b"fine").unwrap();
    ok(root, &["create", "bomb.tar.zst", "p"]);
    assert!(fs::metadata(root.join("bomb.tar.zst")).unwrap().len() < 1 << 20);
    refused(
        root,
        &["extract", "bomb.tar.zst", "-C", "out"],
        "more than 1000 times the archive's",
        "--max-ratio N",
    );
    assert!(
        disk_bytes(&root.join("out")) < 1 << 20,
        "nothing big was written"
    );
}

#[test]
fn member_count_and_depth_stop_with_their_flags_and_the_flags_let_them_through() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("p/a/b/c")).unwrap();
    for name in ["one", "two", "three"] {
        fs::write(root.join("p").join(name), name).unwrap();
    }
    fs::write(root.join("p/a/b/c/deep"), b"deep").unwrap();
    ok(root, &["create", "many.tar", "p"]);
    refused(
        root,
        &["extract", "many.tar", "-C", "e1", "--max-entries", "3"],
        "more than 3 members",
        "--max-entries N",
    );
    refused(
        root,
        &["extract", "many.tar", "-C", "e2", "--max-depth", "4"],
        "levels deep, more than 4",
        "--max-depth N",
    );
    refused(
        root,
        &["extract", "many.tar", "-C", "e3", "--max-size", "10"],
        "more than 10 B",
        "--max-size SIZE",
    );
    ok(
        root,
        &["extract", "many.tar", "-C", "e4", "--max-entries", "20"],
    );
    ok(
        root,
        &["extract", "many.tar", "-C", "e5", "--max-depth", "0"],
    );
    ok(root, &["extract", "many.tar", "-C", "e6", "--no-limits"]);
    assert_eq!(fs::read(root.join("e6/p/a/b/c/deep")).unwrap(), b"deep");
}

#[test]
fn a_zip_whose_header_understates_a_member_writes_no_more_than_it_says() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("liar"), vec![b'a'; 200_000]).unwrap();
    ok(root, &["create", "liar.zip", "liar"]);
    let mut zip = fs::read(root.join("liar.zip")).unwrap();
    // Uncompressed sizes: 22 bytes into each local header, 24 into each central entry.
    let mut patched = 0;
    for (signature, offset) in [(b"PK\x03\x04", 22), (b"PK\x01\x02", 24)] {
        let mut at = 0;
        while let Some(found) = zip[at..].windows(4).position(|w| w == signature) {
            let field = at + found + offset;
            zip[field..field + 4].copy_from_slice(&100u32.to_le_bytes());
            patched += 1;
            at += found + 4;
        }
    }
    assert!(patched >= 2, "found the size fields");
    fs::write(root.join("liar.zip"), &zip).unwrap();
    let output = xc(root, &["extract", "liar.zip", "-C", "out"]);
    assert!(!output.status.success(), "{output:?}");
    let written = fs::metadata(root.join("out/liar")).map_or(0, |m| m.len());
    assert!(
        written <= 100,
        "{written} bytes written for a member that says 100"
    );
}

#[test]
fn a_raw_compressed_file_stops_at_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // Not zeros: those decode to what reads as an empty tar.
    fs::write(root.join("letters"), vec![b'z'; 8 << 20]).unwrap();
    ok(root, &["compress", "letters", "-o", "letters.zst"]);
    fs::remove_file(root.join("letters")).unwrap();
    refused(
        root,
        &["extract", "letters.zst", "--max-size", "1M"],
        "decodes to more than 1 MiB",
        "--max-size SIZE",
    );
    let left = fs::metadata(root.join("letters")).map_or(0, |m| m.len());
    assert!(left <= 1 << 20, "{left} bytes left behind");
    ok(root, &["extract", "letters.zst"]);
    assert_eq!(fs::metadata(root.join("letters")).unwrap().len(), 8 << 20);
}

/// Three small files under `p/`.
fn three_files(root: &Path) {
    fs::create_dir(root.join("p")).unwrap();
    for name in ["one", "two", "three"] {
        fs::write(root.join("p").join(name), name).unwrap();
    }
}

#[test]
fn the_config_file_and_variables_set_the_limits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    three_files(root);
    ok(root, &["create", "many.tar", "p"]);
    let output = Command::new(XC)
        .current_dir(root)
        .env("XC_EXTRACT_MAX_ENTRIES", "2")
        .args(["--no-config", "extract", "many.tar", "-C", "e1"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{output:?}");
    assert!(stderr.contains("more than 2 members"), "{stderr}");
    fs::write(root.join("xc.toml"), "[extract]\nmax-depth = 1\n").unwrap();
    let with_file = |args: &[&str]| {
        Command::new(XC)
            .current_dir(root)
            .env("XC_CONFIG", root.join("xc.toml"))
            .args(args)
            .output()
            .unwrap()
    };
    let output = with_file(&["extract", "many.tar", "-C", "e2"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{output:?}");
    assert!(stderr.contains("levels deep, more than 1"), "{stderr}");
    // A flag wins over the file.
    let output = with_file(&["extract", "many.tar", "-C", "e3", "--max-depth", "0"]);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn info_shows_the_limits_and_the_one_this_archive_would_pass() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("p")).unwrap();
    fs::File::create(root.join("p/huge"))
        .unwrap()
        .set_len(2 << 30)
        .unwrap();
    ok(root, &["create", "bomb.tar.zst", "p"]);
    let text = String::from_utf8(ok(root, &["info", "bomb.tar.zst"]).stdout).unwrap();
    assert!(
        text.contains("Limits:       1000× the archive's size past 1 GiB, 1000000 members"),
        "{text}"
    );
    assert!(
        text.contains(
            "xc extract would stop at the expansion ratio limit; --max-ratio N or --no-limits"
        ),
        "{text}"
    );
    let json = ok(root, &["info", "--json", "bomb.tar.zst"]).stdout;
    let json: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(json["limits"]["stops_at"], "expansion ratio");
    assert_eq!(json["limits"]["members"], 1_000_000);
}

#[test]
fn an_xz_stream_that_asks_for_too_much_memory_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("small"), b"small").unwrap();
    ok(root, &["compress", "small", "-o", "small.xz"]);
    fs::remove_file(root.join("small")).unwrap();
    // Raise the block's LZMA2 dictionary to 4 GiB: its filter properties are the byte after
    // the filter ID 0x21 and the properties size 1. The header's CRC32 is recomputed.
    let mut xz = fs::read(root.join("small.xz")).unwrap();
    let start = 12;
    let size = (usize::from(xz[start]) + 1) * 4;
    let header = &mut xz[start..start + size];
    let at = header.windows(2).position(|w| w == [0x21, 0x01]).unwrap() + 2;
    header[at] = 40;
    let crc = crc32(&header[..size - 4]);
    header[size - 4..].copy_from_slice(&crc.to_le_bytes());
    fs::write(root.join("small.xz"), &xz).unwrap();
    let output = xc(root, &["extract", "small.xz"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{output:?}");
    assert!(stderr.contains("at most 256 MiB of memory"), "{stderr}");
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

mod terminal {
    //! On a terminal, `xc extract` asks before going past a limit (TRUST-2).

    use super::{XC, ok, three_files};
    use std::fs::{self, File};
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::path::Path;
    use std::process::{Command, ExitStatus, Stdio};
    use std::time::{Duration, Instant};

    fn pty() -> (File, File) {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty initializes the two descriptors; no name, mode or size is asked for.
        let result = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(result, 0, "openpty: {}", io::Error::last_os_error());
        // SAFETY: openpty succeeded, and each descriptor is owned by one File.
        unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) }
    }

    /// Run xc in `root` with a terminal for stdin and stderr, answer each `[y/N]` question
    /// with `answer`, and return how it ended and what it wrote to the terminal.
    fn run(root: &Path, args: &[&str], answer: &[u8]) -> (ExitStatus, String) {
        use std::os::unix::process::CommandExt;
        let (mut master, slave) = pty();
        let fd = slave.as_raw_fd();
        let mut command = Command::new(XC);
        // SAFETY: only system calls run before exec, and the slave stays open meanwhile.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() == -1 || libc::ioctl(fd, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command
            .current_dir(root)
            .env("LC_ALL", "C.UTF-8")
            .env("NO_COLOR", "1")
            .arg("--no-config")
            .args(args)
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave))
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        drop(command);
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut text = Vec::new();
        let mut answered = 0;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return (status, String::from_utf8_lossy(&text).into_owned());
            }
            assert!(
                Instant::now() < deadline,
                "{}",
                String::from_utf8_lossy(&text)
            );
            let mut poll = libc::pollfd {
                fd: master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: poll points to one initialized descriptor record.
            if unsafe { libc::poll(&mut poll, 1, 50) } > 0 {
                let mut data = [0; 4096];
                match master.read(&mut data) {
                    Ok(count) => text.extend_from_slice(&data[..count]),
                    Err(_) => continue,
                }
                let asked = String::from_utf8_lossy(&text).matches("[y/N] ").count();
                if asked > answered {
                    answered = asked;
                    master.write_all(answer).unwrap();
                }
            }
        }
    }

    #[test]
    fn yes_lifts_the_limit_and_no_stops_with_the_hint() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        three_files(root);
        ok(root, &["create", "many.tar", "p"]);
        let args = ["extract", "many.tar", "-C", "yes", "--max-entries", "2"];
        let (status, text) = run(root, &args, b"y\n");
        assert!(status.success(), "{text}");
        assert!(text.contains("more than 2 members"), "{text}");
        assert_eq!(text.matches("[y/N] ").count(), 1, "asked once: {text}");
        assert_eq!(fs::read_dir(root.join("yes/p")).unwrap().count(), 3);
        let args = ["extract", "many.tar", "-C", "no", "--max-entries", "2"];
        let (status, text) = run(root, &args, b"\n");
        assert!(!status.success(), "{text}");
        assert!(text.contains("--max-entries N"), "{text}");
    }

    #[test]
    fn a_raw_stream_asks_before_it_decodes_past_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("letters"), vec![b'z'; 4 << 20]).unwrap();
        ok(root, &["compress", "letters", "-o", "letters.zst"]);
        fs::remove_file(root.join("letters")).unwrap();
        let args = ["extract", "letters.zst", "--max-size", "1M"];
        let (status, text) = run(root, &args, b"y\n");
        assert!(status.success(), "{text}");
        assert!(text.contains("decodes to more than 1 MiB"), "{text}");
        assert_eq!(fs::metadata(root.join("letters")).unwrap().len(), 4 << 20);
    }
}

/// An overlapping ZIP: one deflated run of `size` zeros, which `count` central-directory entries
/// all point at under their own names. Small archive, huge declared total.
fn overlapping_zip(size: usize, count: usize) -> Vec<u8> {
    use flate2::write::DeflateEncoder;
    use std::io::Write;
    let mut deflate = DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    let zeros = vec![0u8; 1 << 20];
    for _ in 0..size >> 20 {
        deflate.write_all(&zeros).unwrap();
    }
    let data = deflate.finish().unwrap();
    let mut crc = flate2::Crc::new();
    for _ in 0..size >> 20 {
        crc.update(&zeros);
    }
    let fixed = |out: &mut Vec<u8>, name: &[u8]| {
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&8u16.to_le_bytes()); // deflate
        out.extend_from_slice(&[0, 0, 0x21, 0]); // time, date
        out.extend_from_slice(&crc.sum().to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
    };
    let mut zip = b"PK\x03\x04".to_vec();
    fixed(&mut zip, b"0");
    zip.extend_from_slice(b"0");
    zip.extend_from_slice(&data);
    let directory = zip.len();
    for index in 0..count {
        let name = index.to_string();
        zip.extend_from_slice(b"PK\x01\x02");
        zip.extend_from_slice(&20u16.to_le_bytes()); // version made by
        fixed(&mut zip, name.as_bytes());
        zip.extend_from_slice(&[0; 6]); // comment length, disk, internal attributes
        zip.extend_from_slice(&0u32.to_le_bytes()); // external attributes
        zip.extend_from_slice(&0u32.to_le_bytes()); // local header offset: all the same
        zip.extend_from_slice(name.as_bytes());
    }
    let end = zip.len();
    zip.extend_from_slice(b"PK\x05\x06");
    zip.extend_from_slice(&[0; 4]);
    zip.extend_from_slice(&(count as u16).to_le_bytes());
    zip.extend_from_slice(&(count as u16).to_le_bytes());
    zip.extend_from_slice(&((end - directory) as u32).to_le_bytes());
    zip.extend_from_slice(&(directory as u32).to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip
}

#[test]
fn an_overlapping_zip_writes_its_shared_data_no_more_than_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // 64 entries of 32 MiB declare 2 GiB, past the 1 GiB floor, from about 33 KiB.
    let zip = overlapping_zip(32 << 20, 64);
    assert!(zip.len() < 100 << 10, "{} bytes", zip.len());
    fs::write(root.join("overlap.zip"), &zip).unwrap();
    // The reader keeps one member per local header, so the entries that share it never
    // multiply it; were they read, the declared sizes would pass the ratio first.
    let output = xc(root, &["extract", "overlap.zip", "-C", "out"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    // Sizes, not blocks: APFS sometimes gives a file a few more blocks than it fills.
    let written: Vec<_> = fs::read_dir(root.join("out"))
        .into_iter()
        .flatten()
        .map(|entry| entry.unwrap().metadata().unwrap().len())
        .collect();
    assert!(
        written.is_empty() || written == [32 << 20],
        "{written:?} bytes written: {stderr}"
    );
    let listed = ok(root, &["list", "overlap.zip"]).stdout;
    assert_eq!(String::from_utf8_lossy(&listed).lines().count(), 1);
}
