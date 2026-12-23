//! XXPLORER-N4 end to end: a mount whose xxplorer was killed is unmounted at the next launch;
//! a mount a running xxplorer serves is left alone. Real FUSE, in a private folder.
#![cfg(target_os = "linux")]

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, thread};

use xx_sys::network::leftovers;

/// Where the child mounts, and where it writes the mount's path.
const CHILD: &str = "XX_LEFTOVER_CHILD_ROOT";

fn fuse_available() -> bool {
    Path::new("/dev/fuse").exists()
        && std::env::var_os("XDG_RUNTIME_DIR").is_some()
        && std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path).any(|d| d.join("fusermount3").is_file())
        })
}

fn mount(remote: &Path, root: &Path) -> xx_sys::network::sftp::Mount {
    let (near, far) = UnixStream::pair().unwrap();
    let far_out = far.try_clone().unwrap();
    thread::spawn(move || {
        let _ = xs_browse::server::serve(far, far_out);
    });
    let near_out = near.try_clone().unwrap();
    let client = xs_browse::Client::over(near, near_out, "loopback").unwrap();
    xx_sys::network::xs::mount(
        client,
        Some(remote.as_os_str().as_encoded_bytes().to_vec()),
        "loopback/share",
        root,
        xx_sys::network::xs::Transfers {
            rsh: "false".into(),
            host: "nowhere".into(),
        },
    )
    .unwrap()
}

/// Run only as the child of the test below: hold a mount until killed.
#[test]
fn child_holds_a_mount() {
    let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) else {
        return;
    };
    // The folder to serve: the caller's, or a new one with a file in it.
    let given = std::env::var_os("XX_LEFTOVER_CHILD_REMOTE").map(PathBuf::from);
    let remote = tempfile::tempdir().unwrap();
    fs::write(remote.path().join("file"), b"x").unwrap();
    let held = mount(given.as_deref().unwrap_or(remote.path()), &root);
    fs::write(
        root.join("child-path"),
        held.path().as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    loop {
        thread::sleep(Duration::from_secs(60));
    }
}

#[test]
fn a_killed_xxplorers_mount_goes_and_a_live_one_stays() {
    if !fuse_available() {
        eprintln!("skipped: no FUSE here");
        return;
    }
    let runtime = tempfile::tempdir_in(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).unwrap();
    let [sftp, xs] = leftovers::roots(runtime.path());
    fs::create_dir_all(&sftp).unwrap();
    fs::create_dir_all(&xs).unwrap();

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "child_holds_a_mount",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, &xs)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let dead = loop {
        if let Ok(path) = fs::read(xs.join("child-path")) {
            break PathBuf::from(String::from_utf8(path).unwrap());
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the child mounts"
        );
        thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(fs::read(dead.join("file")).unwrap(), b"x");
    child.kill().unwrap();
    child.wait().unwrap();
    let gone = fs::metadata(&dead).unwrap_err();
    assert_eq!(
        gone.raw_os_error(),
        Some(107),
        "ENOTCONN once killed: {gone}"
    );

    let remote = tempfile::tempdir().unwrap();
    fs::write(remote.path().join("file"), b"live").unwrap();
    let live = mount(remote.path(), &xs);
    let live_path = fs::canonicalize(live.path()).unwrap();

    let swept = leftovers::sweep(&[sftp.clone(), xs.clone()]);
    let dead = fs::canonicalize(xs.join(dead.file_name().unwrap()))
        .unwrap_or_else(|_| xs.join(dead.file_name().unwrap()));
    assert_eq!(swept.unmounted, std::slice::from_ref(&dead));
    assert_eq!(swept.kept, std::slice::from_ref(&live_path));
    assert!(!dead.exists(), "the dead mount's folder is removed");
    let table = fs::read_to_string("/proc/self/mountinfo").unwrap();
    assert!(!table.contains(dead.to_str().unwrap()), "no longer mounted");
    assert_eq!(fs::read(live_path.join("file")).unwrap(), b"live");
    assert!(xs.join("child-path").exists(), "other files stay");

    // A second launch finds nothing more to do.
    let again = leftovers::sweep(&[sftp, xs]);
    assert!(again.unmounted.is_empty() && again.removed.is_empty());
    assert_eq!(again.kept, [live_path]);
    live.disconnect().unwrap();
}
