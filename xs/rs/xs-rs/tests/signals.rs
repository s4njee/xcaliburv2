//! A transfer stopped by SIGINT or SIGTERM exits 20 and leaves no temporary file; with
//! --partial it keeps the verified prefix, and the next run resumes from it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn xs_rs() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_xs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn temp_root(tag: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    let unique =
        format!("xs-signal-{tag}-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
    path.push(unique);
    fs::create_dir_all(&path).unwrap();
    path
}

/// 16 MiB that does not compress, sent at 2 MB/s: several seconds to interrupt.
fn make_source(source: &Path) -> Vec<u8> {
    fs::create_dir_all(source).unwrap();
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let bytes: Vec<u8> = (0..16 << 20)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect();
    fs::write(source.join("big"), &bytes).unwrap();
    bytes
}

fn start(source: &Path, dest: &Path, pull: bool, extra: &[&str]) -> Child {
    let mut command = Command::new(xs_rs());
    command.args(["-a", "--bwlimit=2M"]).args(extra).env("XSYNC_CONFIG", "").stdout(Stdio::null()).stderr(Stdio::piped());
    if pull {
        command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", xs_rs().display()));
        command.arg(format!("fake:{}/", source.display())).arg(format!("{}/", dest.display()));
    } else {
        command.arg(format!("{}/", source.display())).arg(format!("{}/", dest.display()));
    }
    command.spawn().unwrap()
}

/// Wait until a temporary file for `big` has data in it, then send `signal`.
fn interrupt(child: Child, dest: &Path, signal: &str) -> std::process::Output {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let started = fs::read_dir(dest).into_iter().flatten().flatten().any(|entry| {
            entry.file_name().to_string_lossy().starts_with(".big.") && entry.metadata().map(|m| m.len() > 0).unwrap_or(false)
        });
        if started || Instant::now() > deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(Command::new("kill").arg(format!("-{signal}")).arg(child.id().to_string()).status().unwrap().success());
    child.wait_with_output().unwrap()
}

fn leftovers(dest: &Path) -> Vec<String> {
    fs::read_dir(dest)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with('.'))
        .collect()
}

#[test]
fn an_interrupted_transfer_exits_20_and_leaves_no_temporary_file() {
    let root = temp_root("clean");
    let source = root.join("source");
    make_source(&source);
    for (label, pull, signal) in [("local", false, "INT"), ("local-term", false, "TERM"), ("pull", true, "TERM")] {
        let dest = root.join(label);
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("big"), b"previous").unwrap();
        let output = interrupt(start(&source, &dest, pull, &[]), &dest, signal);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(20), "{label}: {stderr}");
        assert!(stderr.contains("received SIGINT, SIGTERM, or SIGHUP (code 20)"), "{label}: {stderr}");
        // The local peer cleans up as its connection closes: give it a moment.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(leftovers(&dest), Vec::<String>::new(), "{label}");
        assert_eq!(fs::read(dest.join("big")).unwrap(), b"previous", "{label}: the old file stays");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn an_interrupted_partial_transfer_keeps_its_prefix_and_resumes() {
    let root = temp_root("partial");
    let source = root.join("source");
    let bytes = make_source(&source);
    let dest = root.join("dest");
    fs::create_dir_all(&dest).unwrap();
    let output = interrupt(start(&source, &dest, false, &["--partial"]), &dest, "INT");
    assert_eq!(output.status.code(), Some(20), "{}", String::from_utf8_lossy(&output.stderr));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(leftovers(&dest), Vec::<String>::new());
    let kept = fs::read(dest.join("big")).unwrap();
    assert!(!kept.is_empty() && kept.len() < bytes.len(), "kept {} bytes", kept.len());
    assert_eq!(kept[..], bytes[..kept.len()], "the kept prefix is the source's");
    let finish = Command::new(xs_rs())
        .args(["-a", "--partial"])
        .arg(format!("{}/", source.display()))
        .arg(format!("{}/", dest.display()))
        .env("XSYNC_CONFIG", "")
        .output()
        .unwrap();
    assert!(finish.status.success(), "{}", String::from_utf8_lossy(&finish.stderr));
    assert_eq!(fs::read(dest.join("big")).unwrap(), bytes);
    let _ = fs::remove_dir_all(&root);
}
