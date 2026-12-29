//! A server that refuses a copy says why and closes. This side may still be writing then: it has
//! to say that reason, not that its own write failed.

use std::fs;
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use xs_wire::{frame_type, msg_kind, read_frame, write_frame, Message};

const REASON: &str = "this server has had enough";

struct Lab(tempfile::TempDir);

impl Lab {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        for dir in ["src/a", "src/b"] {
            fs::create_dir_all(root.path().join(dir)).unwrap();
            fs::write(root.path().join(dir).join("file"), dir).unwrap();
        }
        Self(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// Copies with `script` as the remote shell: the exit code and what was said.
    fn copy(&self, script: &str, pull: bool, dest: &str) -> (i32, String) {
        let shell = self.path("shell");
        fs::write(&shell, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
        let (far, near) = if pull { ("src/", dest) } else { (dest, "src/") };
        let far = format!("host:{}", self.path(far).display());
        let near = self.path(near).display().to_string();
        let (from, to) = if pull { (far, near) } else { (near, far) };
        let output = Command::new(env!("CARGO_BIN_EXE_xs"))
            .args(["-a", "-e", shell.to_str().unwrap(), &from, &to])
            .env("XSYNC_CONFIG", "")
            .env("XSYNC_FALLBACK", "0")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (output.status.code().unwrap(), String::from_utf8_lossy(&output.stderr).into_owned())
    }

    /// What a real server says in a copy that works, up to its frame of kind `last` and without file
    /// data: its HELLO in the file `hello`, the rest in `rest`.
    fn record(&self, pull: bool, last: u8) {
        let all = self.path("all");
        let script = format!("'{}' --server | tee '{}'", env!("CARGO_BIN_EXE_xs"), all.display());
        let (code, text) = self.copy(&script, pull, "copy/");
        assert_eq!(code, 0, "{text}");
        let mut input = Cursor::new(fs::read(&all).unwrap());
        let mut kept = [Vec::new(), Vec::new()];
        loop {
            let frame = read_frame(&mut input).unwrap().expect("the frame that was asked for");
            // A quick start can bring file data before the listing's end. It answers this copy's
            // request, and the next copy, which has asked for nothing yet, would rightly refuse it.
            if frame.kind == frame_type::DATA {
                continue;
            }
            write_frame(&mut kept[usize::from(frame.kind != frame_type::HELLO)], frame.kind, &frame.payload).unwrap();
            if frame.kind == last {
                break;
            }
        }
        fs::write(self.path("hello"), &kept[0]).unwrap();
        fs::write(self.path("rest"), &kept[1]).unwrap();
        let mut refusal = Vec::new();
        let message = Message { kind: msg_kind::FATAL, code: 4, text: REASON.into() };
        write_frame(&mut refusal, frame_type::MSG, &message.encode()).unwrap();
        fs::write(self.path("refusal"), refusal).unwrap();
    }

    fn cat(&self, name: &str) -> String {
        format!("cat '{}'", Path::new(&self.path(name)).display())
    }
}

/// Stops listening at once, or once it has had the configuration, and gives its reason later.
fn refuses(pull: bool, last: u8) {
    let lab = Lab::new();
    lab.record(pull, last);
    let (hello, rest, refusal) = (lab.cat("hello"), lab.cat("rest"), lab.cat("refusal"));
    for start in [format!("exec <&-; {hello}"), format!("{hello}; sleep 0.5; exec <&-; {rest}")] {
        let (code, text) = lab.copy(&format!("{start}; sleep 0.5; {refusal}"), pull, "new/");
        assert_eq!((code, text.trim_end()), (4, format!("xs: {REASON}").as_str()), "{start}");
        // Without a reason, it is a connection that ended.
        let (code, text) = lab.copy(&start, pull, "new/");
        assert!(code == 12 && text.starts_with("xs: connection unexpectedly closed"), "{start}: {code} {text}");
    }
}

#[test]
fn a_push_says_why_the_receiver_refused() {
    refuses(false, frame_type::DEST);
}

#[test]
fn a_pull_says_why_the_sender_refused() {
    refuses(true, frame_type::LIST_END);
}

/// A server that closes only its input and then hangs does not hang this side, whether its listing
/// failed to go out while more was to be sent or as the last thing: which one is chance, so this
/// tries a few times.
#[test]
fn a_server_that_neither_listens_nor_speaks_is_left() {
    std::thread::scope(|scope| {
        for wait in ["0", "0.02", "0.1", "0.5", "0.5", "1", "1", "1.5"] {
            scope.spawn(move || {
                let lab = Lab::new();
                lab.record(false, frame_type::DEST);
                let script = format!("{}; sleep {wait}; exec <&-; {}; exec sleep 120", lab.cat("hello"), lab.cat("rest"));
                let start = std::time::Instant::now();
                let (code, text) = lab.copy(&script, false, "new/");
                assert_eq!(code, 12, "{text}");
                assert!(start.elapsed().as_secs() < 100, "{wait}: {text}");
            });
        }
    });
}
