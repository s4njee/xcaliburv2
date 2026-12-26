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
        format!("iroh+udp://{me}/repo"),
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
        &["--udp-ports", "47109-47100"],
        &["--udp-ports", "0"],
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

/// XS-5: `iroh+udp://` sends large objects over UDP, and without that way over the connection.
#[test]
fn a_backup_goes_over_udp_if_the_server_allows_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("password"), "bench\n").unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir(root.join("mine")).unwrap();
    let mut large = vec![0; 20 << 20];
    blake3::Hasher::new().finalize_xof().fill(&mut large);
    fs::write(root.join("src/large"), &large).unwrap();
    let free = std::net::UdpSocket::bind("[::]:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let ports = format!("{port}-{}", port.saturating_add(9));
    for (folder, more, warned) in [
        ("fast", &["--udp-ports", &ports][..], false),
        ("slow", &[][..], true),
    ] {
        let server = Server::start(&root, 0, more);
        let repository = format!(
            "iroh+udp://{}@127.0.0.1:{}{}",
            id(&root, "server.key"),
            server.port,
            root.join("mine").join(folder).display()
        );
        let run = |args: &[&str]| {
            let out = cli(&root, "client.key")
                .current_dir(&root)
                .args(["--repo", &repository])
                .args(args)
                .output()
                .unwrap();
            good(&out);
            String::from_utf8(out.stderr).unwrap()
        };
        run(&["init", "-q"]);
        let said = run(&["backup", "-q", "src"]);
        assert_eq!(said.contains("without UDP"), warned, "{said}");
        run(&["check", "--read-data", "-q"]);
    }
}

fn objects(folder: &Path) -> usize {
    let Ok(entries) = fs::read_dir(folder) else {
        return 0;
    };
    let count = |entry: fs::DirEntry| match entry.file_type().unwrap().is_dir() {
        true => objects(&entry.path()),
        // Not one that is still being written.
        false => usize::from(!entry.file_name().to_string_lossy().starts_with('.')),
    };
    entries.map(|entry| count(entry.unwrap())).sum()
}

/// XS-4: what a killed replication has brought over does not go again.
#[test]
fn a_killed_replication_goes_on_where_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("password"), "bench\n").unwrap();
    for folder in ["src", "mine"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    let run = |args: &[&str]| {
        let out = cli(&root, "client.key")
            .current_dir(&root)
            .args(["--repo", "repo"])
            .args(args)
            .output()
            .unwrap();
        good(&out);
        String::from_utf8(out.stdout).unwrap()
    };
    run(&["init", "-q", "--encryption", "off"]);
    // Each backup makes a part of its own.
    for number in 0..12u8 {
        let mut data = vec![0; 1 << 20];
        blake3::Hasher::new()
            .update(&[number])
            .finalize_xof()
            .fill(&mut data);
        fs::write(root.join(format!("src/{number}")), data).unwrap();
        run(&["backup", "-q", "src"]);
    }
    let copied = |shown: &str| -> usize {
        let count = shown.trim_end().strip_suffix(" objects").expect(shown);
        count.rsplit(' ').next().unwrap().parse().unwrap()
    };
    let all = copied(&run(&["replicate", "whole"]));

    let server = Server::start(&root, 0, &["--append-only"]);
    let there = root.join("mine/copy");
    let address = format!(
        "iroh://{}@127.0.0.1:{}{}",
        id(&root, "server.key"),
        server.port,
        there.display()
    );
    let mut killed = cli(&root, "client.key")
        .current_dir(&root)
        .args(["--repo", "repo", "--limit-upload", "2M"])
        .args(["replicate", &address, "-q"])
        .spawn()
        .unwrap();
    let begun = std::time::Instant::now();
    while objects(&there.join("parts")) < 6 {
        assert!(begun.elapsed().as_secs() < 120, "nothing came");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    killed.kill().unwrap();
    killed.wait().unwrap();
    // The server still finishes what it has got.
    std::thread::sleep(std::time::Duration::from_secs(1));
    let before = objects(&there.join("parts")) + objects(&there.join("snapshots"));
    let shown = run(&["replicate", &address]);
    assert!(before < all, "it was not interrupted");
    assert_eq!(copied(&shown), all - before, "{shown}");
    run(&["check", "--read-data", "-q", "--repo", "mine/copy"]);
}
