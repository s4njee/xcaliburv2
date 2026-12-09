//! An xs-rs server refuses, with code 4 and before any write, the options a C++ client
//! may send that it does not implement, instead of ignoring them. Needs XS_BIN.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn xs_bin() -> Option<PathBuf> {
    std::env::var_os("XS_BIN").map(PathBuf::from)
}

fn xs_rs() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_xs-rs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn temp_root(tag: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    let unique =
        format!("xs-rs-srvopt-{tag}-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
    path.push(unique);
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn a_cpp_client_is_refused_options_the_rust_server_lacks() {
    let Some(cpp) = xs_bin() else { return };
    let root = temp_root("refused");
    let source = root.join("source");
    let dest = root.join("dest");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(&dest).unwrap();
    fs::write(source.join("f"), b"old").unwrap();
    // Newer at the destination, and an extra file: left alone by a refused transfer.
    fs::write(dest.join("f"), b"NEWER").unwrap();
    let newer = fs::File::options().write(true).open(dest.join("f")).unwrap();
    newer.set_modified(SystemTime::now() + Duration::from_secs(3600)).unwrap();
    fs::write(dest.join("extra"), b"stale").unwrap();
    // Each would change what is written: a server that ignored it would write the wrong thing.
    let cases: [(&[&str], &str); 5] = [
        (&["--inplace"], "--inplace"),
        (&["-O"], "--omit-dir-times"),
        (&["--safe-links"], "--safe-links"),
        (&["--max-size=1M"], "--max-size"),
        (&["--min-size=1"], "--min-size"),
    ];
    for (pull, (extra, name)) in [false, true].into_iter().flat_map(|pull| cases.iter().map(move |case| (pull, case))) {
        let mut command = Command::new(&cpp);
        command.arg("-a").args(*extra).arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", xs_rs().display()));
        command.env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0");
        if pull {
            command.arg(format!("fake:{}/", source.display())).arg(format!("{}/", dest.display()));
        } else {
            command.arg(format!("{}/", source.display())).arg(format!("fake:{}/", dest.display()));
        }
        let output = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(4), "{extra:?} pull={pull}: {stderr}");
        assert!(stderr.contains(&format!("does not support {name}")), "{extra:?}: {stderr}");
        assert_eq!(fs::read(dest.join("f")).unwrap(), b"NEWER", "{extra:?} pull={pull}");
        assert!(dest.join("extra").exists(), "{extra:?} pull={pull}");
    }
    let _ = fs::remove_dir_all(&root);
}
