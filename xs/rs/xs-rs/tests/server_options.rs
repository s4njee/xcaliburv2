//! Receiver options sent by a C++ client and honored by the Rust peer. Needs XS_BIN.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn xs_bin() -> Option<PathBuf> {
    std::env::var_os("XS_BIN").map(PathBuf::from)
}

fn xs_rs() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_xs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn temp_root(tag: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    let unique =
        format!("xs-srvopt-{tag}-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
    path.push(unique);
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn a_cpp_client_can_set_file_size_limits_and_omit_directory_times() {
    let Some(cpp) = xs_bin() else { return };
    let root = temp_root("size-and-times");
    let source = root.join("source");
    let dest = root.join("dest");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(&dest).unwrap();
    fs::write(source.join("kept"), b"abcd").unwrap();
    fs::write(source.join("tiny"), b"1").unwrap();
    fs::write(source.join("big"), b"123456").unwrap();
    fs::write(dest.join("big"), b"old").unwrap();
    fs::write(dest.join("extra"), b"stale").unwrap();
    let mtime = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::open(&source).unwrap().set_modified(mtime).unwrap();
    fs::File::open(source.join("kept")).unwrap().set_modified(mtime).unwrap();
    let output = Command::new(cpp)
        .args(["-aO", "--delete", "--min-size=2", "--max-size=5"])
        .arg("-e")
        .arg(fakessh())
        .arg(format!("--rsync-path={}", xs_rs().display()))
        .env("XSYNC_CONFIG", "")
        .env("XSYNC_FALLBACK", "0")
        .arg(format!("{}/", source.display()))
        .arg(format!("fake:{}/", dest.display()))
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(fs::read(dest.join("kept")).unwrap(), b"abcd");
    assert_eq!(fs::read(dest.join("big")).unwrap(), b"old");
    assert!(!dest.join("tiny").exists() && !dest.join("extra").exists());
    assert_eq!(fs::metadata(dest.join("kept")).unwrap().modified().unwrap(), mtime);
    assert_ne!(fs::metadata(&dest).unwrap().modified().unwrap(), mtime);
    let _ = fs::remove_dir_all(&root);
}
