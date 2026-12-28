//! `iroh:ID/PATH` addresses (F8): xs runs `xs-helper connect ID` as its remote shell.
//!
//! The checks that need no network run always. The real transfer over iroh needs xs-helper
//! built (`cargo build --release -p xs-helper`) and reaches n0's relay and discovery servers,
//! so it runs only when asked: `cargo test -p xs --test iroh -- --ignored`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs"))
}

fn scratch(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("xs-iroh-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(root.join("src/a")).unwrap();
    fs::write(root.join("src/a/one"), "one").unwrap();
    fs::write(root.join("src/top"), vec![7u8; 3 << 20]).unwrap();
    root
}

fn xs(args: &[&str], env: &[(&str, &Path)]) -> Output {
    let mut command = Command::new(xs_rs());
    command.args(args).env("XSYNC_CONFIG", "").env_remove("XSYNC_FALLBACK").stdin(Stdio::null());
    for (name, value) in env {
        command.env(name, value);
    }
    command.output().unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn iroh_addresses_refuse_a_remote_shell_and_an_empty_id() {
    let root = scratch("usage");
    let src = format!("{}/", root.join("src").display());
    let output = xs(&["-a", "-e", "ssh", &src, "iroh:abc/dst/"], &[]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("leave out -e"), "{}", stderr(&output));
    let output = xs(&["-a", &src, "iroh:/dst/"], &[]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("needs the peer's ID"), "{}", stderr(&output));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn without_xs_helper_it_says_how_to_get_it_and_never_runs_rsync() {
    let root = scratch("missing");
    let src = format!("{}/", root.join("src").display());
    let output = xs(&["-a", &src, "iroh:abc/dst/"], &[("XS_HELPER", &root.join("no-such-helper"))]);
    assert_eq!(output.status.code(), Some(12));
    let text = stderr(&output);
    assert!(text.contains("need xs-helper"), "{text}");
    assert!(!text.contains("rsync"), "{text}");
    fs::remove_dir_all(root).unwrap();
}

/// The helper says when a copy goes through a relay, unless xs was told to be quiet.
#[test]
fn quiet_reaches_the_helper() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("quiet");
    let (helper, seen) = (root.join("xs-helper"), root.join("seen"));
    fs::write(&helper, format!("#!/bin/sh\necho \"quiet=$XS_HELPER_QUIET\" > '{}'\nexit 1\n", seen.display())).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    let src = format!("{}/", root.join("src").display());
    for (options, expected) in [("-a", "quiet="), ("-aq", "quiet=1")] {
        xs(&[options, &src, "iroh:abc/dst/"], &[("XS_HELPER", &helper)]);
        assert_eq!(fs::read_to_string(&seen).unwrap().trim(), expected, "{options}");
    }
    fs::remove_dir_all(root).unwrap();
}

/// A push, a pull and a push on four data streams through a real listener on this machine.
#[test]
#[ignore = "needs xs-helper built in release, and reaches n0's relay and discovery servers"]
fn a_transfer_over_iroh() {
    let helper = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/release/xs-helper");
    assert!(helper.is_file(), "build it first: cargo build --release -p xs-helper");
    let root = scratch("e2e");
    let id = |key: &str| {
        let output = Command::new(&helper).arg("id").env("XS_HELPER_KEY", root.join(key)).output().unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    let (server, client) = (id("server.key"), id("client.key"));
    let port = 47000 + (std::process::id() % 1000) as u16;
    let mut listener = Command::new(&helper)
        .args(["listen", "--allow", &client, "--port", &port.to_string(), "--program"])
        .arg(xs_rs())
        .env("XS_HELPER_KEY", root.join("server.key"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let peer = root.join("peer");
    let run = |args: &[&str], streams: Option<&str>| {
        let mut command = Command::new(xs_rs());
        command
            .args(args)
            .env("XSYNC_CONFIG", "")
            .env("XS_HELPER", &helper)
            .env("XS_HELPER_KEY", root.join("client.key"))
            .env("XS_HELPER_PEER_ADDR", format!("127.0.0.1:{port}"));
        if let Some(streams) = streams {
            command.env("XS_DATA_STREAMS", streams);
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}: {}", stderr(&output));
    };
    let same = |a: &Path, b: &Path| Command::new("diff").arg("-r").arg(a).arg(b).status().unwrap().success();
    let src = format!("{}/", root.join("src").display());
    run(&["-a", &src, &format!("iroh:{server}:{}/push/", peer.display())], None);
    assert!(same(&root.join("src"), &peer.join("push")));
    run(&["-a", &format!("iroh:{server}:{}/push/", peer.display()), &format!("{}/pull/", root.display())], None);
    assert!(same(&root.join("src"), &root.join("pull")));
    run(&["-a", &src, &format!("iroh:{server}:{}/streams/", peer.display())], Some("4"));
    assert!(same(&root.join("src"), &peer.join("streams")));
    let _ = listener.kill();
    let _ = listener.wait();
    fs::remove_dir_all(root).unwrap();
}
