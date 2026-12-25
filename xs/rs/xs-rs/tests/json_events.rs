//! XDO-02: `--progress=json` names each file that failed in an `error` event (its path, which
//! side, the errno), from either end of the transfer, and always ends with a `done` event
//! whose `exit_code` is the code the process exits with: after per-file errors, a failed
//! write, a signal, a lost connection and a connection that never opened. Each "remote" is
//! this machine through fakessh.
//!
//! XDO-05.1: an `item` event's `xxh3_128` is the digest of the file as written, on a push
//! (computed by the remote receiver) and on a pull.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use support::{fakessh, xs_rs};

/// `len` bytes that do not compress, so `--bwlimit` paces them on the wire.
fn noise(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 8);
    let mut x: u64 = 0x2545_f491_4f6c_dd1d;
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

fn is_root() -> bool {
    Command::new("id").arg("-u").output().is_ok_and(|output| output.stdout.starts_with(b"0\n"))
}

struct Lab {
    root: PathBuf,
}

impl Lab {
    fn new(tag: &str) -> Lab {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("xs-json-events-{tag}-{}-{nanos}", std::process::id()));
        for dir in ["src", "dst"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        Lab { root }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn err_file(&self, push: bool) -> PathBuf {
        self.path(if push { "push.err" } else { "pull.err" })
    }

    /// `xs -ai --progress=json ARGS SRC DST` through fakessh (or `rsh`), pushing or pulling,
    /// with stderr in a file; not yet waited for. `wrap` runs it under `/bin/sh -c WRAP`.
    fn start(&self, push: bool, args: &[&str], rsh: Option<&Path>, remote: Option<&Path>, wrap: Option<&str>) -> Child {
        let (src, dst) = if push {
            (format!("{}/", self.path("src").display()), format!("fake:{}/", self.path("dst").display()))
        } else {
            (format!("fake:{}/", self.path("src").display()), format!("{}/", self.path("dst").display()))
        };
        let mut command = match wrap {
            Some(script) => {
                let mut command = Command::new("/bin/sh");
                command.arg("-c").arg(script).arg("sh").arg(xs_rs());
                command
            }
            None => Command::new(xs_rs()),
        };
        command
            .args(["-ai", "--progress=json", "--no-fallback"])
            .args(args)
            .arg("-e")
            .arg(rsh.unwrap_or(fakessh()))
            .arg(format!("--rsync-path={}", remote.unwrap_or(xs_rs()).display()))
            .arg(src)
            .arg(dst)
            .env("XSYNC_CONFIG", "")
            .env("XSYNC_FALLBACK", "0")
            .env_remove("XSYNC_PROGRESS")
            .env("XDG_CACHE_HOME", self.path("cache"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(self.err_file(push)).unwrap())
            .spawn()
            .unwrap()
    }

    /// Waits until the transfer has started and said so.
    fn wait_for_progress(&self, push: bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !fs::read_to_string(self.err_file(push)).unwrap_or_default().contains("\"bytes_total\":16777216") {
            assert!(Instant::now() < deadline, "the transfer did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait for `child` (at most 60 s): its exit code and the JSON lines of its stderr.
    fn finish(&self, mut child: Child, push: bool) -> (i32, Vec<String>) {
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("the transfer did not end");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let text = fs::read_to_string(self.err_file(push)).unwrap();
        let lines = text.lines().filter(|line| line.starts_with('{')).map(str::to_string).collect();
        (status.code().unwrap_or(-1), lines)
    }

    fn run(&self, push: bool, args: &[&str]) -> (i32, Vec<String>) {
        let child = self.start(push, args, None, None, None);
        self.finish(child, push)
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = Command::new("chmod").arg("-R").arg("u+rwX").arg(&self.root).status();
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The raw JSON value of `key` in one event: a string without its quotes, `null`, a number.
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = &line[line.find(&format!("\"{key}\":"))? + key.len() + 3..];
    if let Some(text) = rest.strip_prefix('"') {
        let bytes = text.as_bytes();
        let mut i = 0;
        while bytes[i] != b'"' {
            i += if bytes[i] == b'\\' { 2 } else { 1 };
        }
        return Some(&text[..i]);
    }
    rest.find([',', '}']).map(|end| &rest[..end])
}

/// The stream starts with `start` and its last event is `done`, with `code` and `success`.
fn starts_and_ends(lines: &[String], code: i32) {
    let first = lines.first().expect("no JSON lines");
    assert_eq!(field(first, "type"), Some("start"), "first line: {first}");
    let last = lines.last().unwrap();
    assert_eq!(field(last, "type"), Some("done"), "last line: {last}\nall: {lines:#?}");
    assert_eq!(field(last, "exit_code"), Some(code.to_string().as_str()), "{last}");
    assert_eq!(field(last, "success"), Some(if code == 0 { "true" } else { "false" }), "{last}");
    assert_eq!(lines.iter().filter(|line| field(line, "type") == Some("done")).count(), 1, "{lines:#?}");
}

/// The event of `kind` for `path`.
fn event_for<'a>(lines: &'a [String], kind: &str, path: &str) -> &'a str {
    lines
        .iter()
        .find(|line| field(line, "type") == Some(kind) && field(line, "path") == Some(path))
        .unwrap_or_else(|| panic!("no {kind} event for {path}: {lines:#?}"))
}

/// An `error` event's side, exit code and errno.
fn error_detail(event: &str) -> (&str, &str, &str) {
    (field(event, "side").unwrap(), field(event, "exit_code").unwrap(), field(event, "errno").unwrap())
}

#[test]
fn unreadable_and_missing_sources_are_named_both_ways() {
    if is_root() {
        return;
    }
    for push in [true, false] {
        let lab = Lab::new(if push { "unreadable-push" } else { "unreadable-pull" });
        fs::write(lab.path("src/a"), b"a").unwrap();
        fs::write(lab.path("src/secret"), b"s").unwrap();
        fs::set_permissions(lab.path("src/secret"), fs::Permissions::from_mode(0o000)).unwrap();
        fs::write(lab.path("list"), b"a\0secret\0gone\0").unwrap();
        let list = format!("--files-from={}", lab.path("list").display());
        let (code, lines) = lab.run(push, &["-0", &list]);
        assert_eq!(code, 23, "{lines:#?}");
        let secret = event_for(&lines, "error", "secret");
        assert_eq!(field(secret, "path_bytes_hex"), Some("736563726574"), "{secret}");
        assert_eq!(error_detail(secret), ("sender", "23", "13"), "{secret}");
        assert_eq!(error_detail(event_for(&lines, "error", "gone")), ("sender", "23", "2"));
        event_for(&lines, "item", "a");
        starts_and_ends(&lines, 23);
    }
}

#[test]
fn a_file_that_vanishes_before_it_is_read_is_code_24() {
    for push in [true, false] {
        let lab = Lab::new(if push { "vanish-push" } else { "vanish-pull" });
        // More than the sender's queue ahead of it, sent at about 32 MB/s: the reader opens b
        // about half a second after the listing, and b goes as soon as the events show it listed.
        let big = noise(64 << 20);
        fs::write(lab.path("src/a"), &big).unwrap();
        fs::write(lab.path("src/b"), &big[..1 << 20]).unwrap();
        drop(big);
        let child = lab.start(push, &["-j1", "--bwlimit=32000", "--whole-file"], None, None, None);
        let deadline = Instant::now() + Duration::from_secs(20);
        while !fs::read_to_string(lab.err_file(push)).unwrap_or_default().contains("\"files_total\":2,") {
            assert!(Instant::now() < deadline, "the listing never showed both files");
            std::thread::sleep(Duration::from_millis(5));
        }
        fs::remove_file(lab.path("src/b")).unwrap();
        let (code, lines) = lab.finish(child, push);
        assert_eq!(code, 24, "{lines:#?}");
        assert_eq!(error_detail(event_for(&lines, "error", "b")), ("sender", "24", "2"));
        starts_and_ends(&lines, 24);
    }
}

#[test]
fn a_write_failure_is_named_by_the_receiving_side() {
    // Writes past 4 MiB fail with EFBIG on the receiving end: the server through its
    // --rsync-path on a push, this client on a pull.
    const LIMIT: &str = "ulimit -f 4096; trap '' XFSZ; exec \"$@\"";
    // The second size fails in its last write, mostly after the sender has sent everything.
    let sizes = [8 << 20, (4 << 20) + 50_000, (4 << 20) + 50_000, (4 << 20) + 50_000];
    for (push, size) in [true, false].into_iter().flat_map(|push| sizes.map(|size| (push, size))) {
        let lab = Lab::new(&format!("write-{}", if push { "push" } else { "pull" }));
        fs::write(lab.path("src/big"), noise(size)).unwrap();
        let child = if push {
            let limited = lab.path("limited");
            fs::write(&limited, format!("#!/bin/sh\n{}\n", LIMIT.replace("\"$@\"", &format!("'{}' \"$@\"", xs_rs().display()))))
                .unwrap();
            fs::set_permissions(&limited, fs::Permissions::from_mode(0o755)).unwrap();
            lab.start(push, &[], None, Some(&limited), None)
        } else {
            lab.start(push, &[], None, None, Some(LIMIT))
        };
        let (code, lines) = lab.finish(child, push);
        assert_eq!(code, 11, "{lines:#?}");
        let big = event_for(&lines, "error", "big");
        assert_eq!(error_detail(big), ("receiver", "11", "27"), "{big}");
        assert_eq!(field(big, "code"), Some("io"), "{big}");
        starts_and_ends(&lines, 11);
    }
}

#[test]
fn a_failed_deletion_is_named_by_the_receiving_side() {
    if is_root() {
        return;
    }
    for push in [true, false] {
        let lab = Lab::new(if push { "delete-push" } else { "delete-pull" });
        fs::write(lab.path("src/a"), b"a").unwrap();
        fs::create_dir(lab.path("dst/gone")).unwrap();
        fs::write(lab.path("dst/gone/f"), b"f").unwrap();
        // It may be listed and not entered; one that is only read-only would be opened up.
        fs::set_permissions(lab.path("dst/gone"), fs::Permissions::from_mode(0o600)).unwrap();
        let (code, lines) = lab.run(push, &["--delete"]);
        assert_eq!(code, 23, "{lines:#?}");
        let gone = event_for(&lines, "error", "gone/f");
        assert_eq!(error_detail(gone), ("receiver", "23", "13"), "{gone}");
        starts_and_ends(&lines, 23);
    }
}

#[test]
fn a_signal_still_ends_with_done() {
    for push in [true, false] {
        let lab = Lab::new(if push { "signal-push" } else { "signal-pull" });
        fs::write(lab.path("src/a"), noise(16 << 20)).unwrap();
        let child = lab.start(push, &["--bwlimit=2000"], None, None, None);
        lab.wait_for_progress(push);
        Command::new("kill").arg("-TERM").arg(child.id().to_string()).status().unwrap();
        let (code, lines) = lab.finish(child, push);
        assert_eq!(code, 20, "{lines:#?}");
        starts_and_ends(&lines, 20);
    }
}

#[test]
fn a_lost_connection_still_ends_with_done() {
    for push in [true, false] {
        let lab = Lab::new(if push { "lost-push" } else { "lost-pull" });
        fs::write(lab.path("src/a"), noise(16 << 20)).unwrap();
        // The "ssh" records its pid; fakessh and its shell exec the remote xs in it, so
        // killing that pid cuts the connection as a killed ssh does.
        let rsh = lab.path("rsh");
        let pid_file = lab.path("rsh.pid");
        fs::write(&rsh, format!("#!/bin/sh\necho $$ > '{}'\nexec '{}' \"$@\"\n", pid_file.display(), fakessh().display()))
            .unwrap();
        fs::set_permissions(&rsh, fs::Permissions::from_mode(0o755)).unwrap();
        let child = lab.start(push, &["--bwlimit=2000"], Some(&rsh), None, None);
        lab.wait_for_progress(push);
        let pid = fs::read_to_string(&pid_file).unwrap();
        Command::new("kill").arg("-KILL").arg(pid.trim()).status().unwrap();
        let (code, lines) = lab.finish(child, push);
        // As rsync: a stream error (12), said by this end, whichever way the data went.
        assert_eq!(code, 12, "{lines:#?}");
        let side = if push { "[sender]" } else { "[receiver]" };
        let said = lines.iter().find(|line| field(line, "type") == Some("error")).unwrap_or_else(|| panic!("{lines:#?}"));
        let message = field(said, "message").unwrap();
        assert!(message.starts_with("connection unexpectedly closed (") && message.ends_with(side), "{said}");
        starts_and_ends(&lines, 12);
    }
}

#[test]
fn a_connection_that_never_opens_still_ends_with_done() {
    let lab = Lab::new("never");
    fs::write(lab.path("src/a"), b"a").unwrap();
    for rsh in ["/bin/false", "/nonexistent/ssh"] {
        let child = lab.start(true, &[], Some(Path::new(rsh)), None, None);
        let (code, lines) = lab.finish(child, true);
        assert_ne!(code, 0, "{rsh}: {lines:#?}");
        assert_eq!(lines.len(), 2, "{rsh}: start and done only: {lines:#?}");
        assert_eq!(field(&lines[0], "direction"), Some("null"), "{}", lines[0]);
        starts_and_ends(&lines, code);
    }
}

/// An event's `xxh3_128`: the hex digits, or `None` for null.
fn digest_of(event: &str) -> Option<String> {
    field(event, "xxh3_128").filter(|value| *value != "null").map(str::to_string)
}

/// `xxh128sum`'s digest of `path`, computed apart from xs.
fn xxh128sum(path: &Path) -> String {
    let output = Command::new("xxh128sum").arg(path).output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().split_whitespace().next().unwrap().to_string()
}

#[test]
fn item_events_carry_the_written_files_digest_both_ways() {
    if Command::new("xxh128sum").arg("--version").output().is_err() {
        return;
    }
    let shifted = |len: usize, by: usize| noise(len + by)[by..].to_vec();
    for push in [true, false] {
        let lab = Lab::new(if push { "digest-push" } else { "digest-pull" });
        fs::create_dir_all(lab.path("src/sub")).unwrap();
        fs::write(lab.path("src/empty"), b"").unwrap();
        fs::write(lab.path("src/small"), shifted(1000, 1)).unwrap();
        fs::write(lab.path("src/mid"), shifted(300 << 10, 2)).unwrap();
        // Large enough with -j4 to be read and sent in ranges by several workers.
        fs::write(lab.path("src/sub/big"), shifted(40 << 20, 3)).unwrap();
        let (code, lines) = lab.run(push, &["-j4"]);
        assert_eq!(code, 0, "{lines:#?}");
        for name in ["empty", "small", "mid", "sub/big"] {
            let event = event_for(&lines, "item", name);
            let want = xxh128sum(&lab.path(&format!("src/{name}")));
            assert_eq!(digest_of(event).as_deref(), Some(want.as_str()), "push {push}: {event}");
            assert_eq!(xxh128sum(&lab.path(&format!("dst/{name}"))), want);
        }
        assert_eq!(digest_of(event_for(&lines, "item", "empty")).unwrap(), "99aa06d3014798d86001c324468d497f");

        // A changed file goes as a delta: its digest is still the whole file's.
        let mut big = fs::read(lab.path("src/sub/big")).unwrap();
        big[20 << 20..(20 << 20) + 4096].fill(7);
        fs::write(lab.path("src/sub/big"), &big).unwrap();
        drop(big);
        let later = SystemTime::now() + Duration::from_secs(60);
        fs::File::options().write(true).open(lab.path("src/sub/big")).unwrap().set_modified(later).unwrap();
        let (code, lines) = lab.run(push, &[]);
        assert_eq!(code, 0, "{lines:#?}");
        let event = event_for(&lines, "item", "sub/big");
        let done = lines.last().unwrap();
        let wire: u64 = field(done, "wire_bytes").unwrap().parse().unwrap();
        assert!(wire < 4 << 20, "not sent as a delta: {done}");
        assert_eq!(digest_of(event), Some(xxh128sum(&lab.path("src/sub/big"))), "{event}");
        assert_eq!(xxh128sum(&lab.path("dst/sub/big")), xxh128sum(&lab.path("src/sub/big")));

        // A dry run writes nothing, so it has no digest.
        fs::write(lab.path("src/small"), b"changed").unwrap();
        let (code, lines) = lab.run(push, &["-n"]);
        assert_eq!(code, 0, "{lines:#?}");
        assert_eq!(digest_of(event_for(&lines, "item", "small")), None);
    }
}

#[test]
fn without_json_a_remote_still_prints_its_own_errors() {
    if is_root() {
        return;
    }
    // The records are asked for only by a --progress=json client: a plain run's messages
    // are the remote's own, as before.
    for push in [true, false] {
        let lab = Lab::new(if push { "plain-push" } else { "plain-pull" });
        fs::write(lab.path("src/secret"), b"s").unwrap();
        fs::set_permissions(lab.path("src/secret"), fs::Permissions::from_mode(0o000)).unwrap();
        let (src, dst) = if push {
            (format!("{}/", lab.path("src").display()), format!("fake:{}/", lab.path("dst").display()))
        } else {
            (format!("fake:{}/", lab.path("src").display()), format!("{}/", lab.path("dst").display()))
        };
        let output = Command::new(xs_rs())
            .args(["-a", "--no-fallback", "-e"])
            .arg(fakessh())
            .arg(format!("--rsync-path={}", xs_rs().display()))
            .arg(src)
            .arg(dst)
            .env("XSYNC_CONFIG", "")
            .env_remove("XSYNC_PROGRESS")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(23), "{stderr}");
        assert_eq!(stderr.matches("send_files failed to open").count(), 1, "{stderr}");
        assert!(!stderr.contains('{'), "{stderr}");
    }
}
