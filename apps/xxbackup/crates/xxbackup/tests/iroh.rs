//! XS-3: a server that is reached by its ID. Everything here stays on this computer.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};

fn cli(root: &Path, computer: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xxbackup"));
    command
        .env("XXB_COMPUTER_KEY", root.join(computer))
        .env("XXB_CACHE_DIR", root.join("cache"))
        .env("XXB_PASSWORD_FILE", root.join("password"))
        .env_remove("XXB_REPO");
    command
}

fn id(root: &Path, computer: &str) -> String {
    let out = cli(root, computer)
        .args(["serve", "--id"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

struct Server {
    child: Child,
    lines: std::io::Lines<BufReader<std::process::ChildStderr>>,
    port: u16,
}

impl Server {
    fn start(root: &Path, port: u16, more: &[&str]) -> Self {
        let mut child = cli(root, "server.key")
            .args(["serve", "--listen", "--direct", "--port"])
            .arg(port.to_string())
            .arg("--restrict-to-path")
            .arg(root.join("mine"))
            .args(["--allow", &id(root, "client.key")])
            .args(more)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let port = loop {
            let line = lines.next().expect("the server listens").unwrap();
            if let Some(socket) = line.strip_prefix("Listening on UDP 0.0.0.0:") {
                break socket.parse().unwrap();
            }
        };
        Self { child, lines, port }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn good(out: &Output) {
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn a_known_computer_backs_up_and_restores_without_ssh() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("password"), "bench\n").unwrap();
    fs::create_dir_all(root.join("src/deep")).unwrap();
    fs::create_dir(root.join("mine")).unwrap();
    let mut large = vec![0; 20 << 20];
    blake3::Hasher::new().finalize_xof().fill(&mut large);
    fs::write(root.join("src/deep/large"), &large).unwrap();
    fs::write(root.join("src/small"), b"small").unwrap();

    let server = id(&root, "server.key");
    assert_eq!(server, id(&root, "server.key"));
    let running = Server::start(&root, 0, &[]);
    let port = running.port;
    let address = |folder: &str| {
        let folder = root.join(folder);
        format!("iroh://{server}@127.0.0.1:{port}{}", folder.display())
    };
    let run = |computer: &str, repository: &str, args: &[&str]| {
        cli(&root, computer)
            .args(["--repo", repository])
            .args(args)
            .output()
            .unwrap()
    };
    let repository = address("mine/repo");
    let source = root.join("src");
    let source = source.to_str().unwrap();
    good(&run("client.key", &repository, &["init", "-q"]));
    good(&run("client.key", &repository, &["backup", "-q", source]));

    // The server goes and comes back at the same port.
    drop(running);
    let mut running = Server::start(&root, port, &["--append-only"]);
    let target = root.join("back");
    let from = format!("latest:{source}");
    let to = target.to_str().unwrap();
    good(&run(
        "client.key",
        &repository,
        &["restore", "-q", &from, "--target", to],
    ));
    assert!(fs::read(target.join("deep/large")).unwrap() == large);
    assert_eq!(fs::read(target.join("small")).unwrap(), b"small");

    // The rules of the server hold.
    let forget = ["forget", "--keep-last", "1", "--prune", "--grace", "0s"];
    let refused = run("client.key", &repository, &forget);
    assert!(!refused.status.success(), "{refused:?}");
    let outside = run("client.key", &address("other"), &["init", "-q"]);
    assert!(!outside.status.success() && !root.join("other").exists());

    // A stranger learns what to do, and nothing else.
    let stranger = run("stranger.key", &repository, &["snapshots"]);
    assert_eq!(stranger.status.code(), Some(1));
    let text = String::from_utf8_lossy(&stranger.stderr);
    let me = id(&root, "stranger.key");
    assert!(text.contains(&format!("--allow {me}")), "{text}");
    let seen = running.lines.find(|line| {
        line.as_ref()
            .is_ok_and(|line| line.contains(&me) && line.contains("not allowed"))
    });
    assert!(seen.is_some());

    // Another computer at this address is not taken for the server.
    let wrong = repository.replace(&server, &me);
    assert!(!run("client.key", &wrong, &["snapshots"]).status.success());
}

#[test]
fn addresses_and_options_that_make_no_sense() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let me = id(root, "client.key");
    for address in [
        "iroh://nas/repo".to_owned(),
        format!("iroh://{me}"),
        format!("iroh://{me}@nas/repo"),
        format!("iroh://{me}:22/repo"),
    ] {
        let out = cli(root, "client.key")
            .args(["--repo", &address, "snapshots"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{address}: {out:?}");
    }
    // Nobody is let in by accident, and not to the whole disk.
    for args in [
        &["--listen"][..],
        &["--listen", "--allow", &me],
        &["--listen", "--restrict-to-path", "/tmp"],
        &["--listen", "--restrict-to-path", "/tmp", "--allow", "nas"],
        &["--allow", &me],
    ] {
        let out = cli(root, "client.key")
            .arg("serve")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
    }
}
