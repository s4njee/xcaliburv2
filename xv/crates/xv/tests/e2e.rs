//! The `xv` binary end to end on loopback: `xv server --fake-capture` and viewers, each with its own
//! config directory. Covers pairing by PIN (typed, or through `xv server pair`), guests, refusals,
//! timeouts, devices and grants, stopping, saved hosts, `xv ssh`, and exit codes 0, 1, 2, 3, 4, 10.
//!
//! Streetlight allows one pairing attempt per address every 5 s, so pairings here are spaced out.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const XV: &str = env!("CARGO_BIN_EXE_xv");

fn free_port_pair() -> u16 {
    loop {
        let a = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = a.local_addr().unwrap().port();
        if port < 65_000 && std::net::UdpSocket::bind(("0.0.0.0", port + 1)).is_ok() {
            return port;
        }
    }
}

/// Lines from a child's pipe, on a thread.
fn lines(pipe: impl std::io::Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

fn wait_for(rx: &Receiver<String>, what: &str, matches: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut seen = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(line) if matches(&line) => return line,
            Ok(line) => seen.push(line),
            Err(_) => break,
        }
    }
    panic!("no {what}; saw:\n{}", seen.join("\n"));
}

/// `xv --config-dir DIR ARGS…`: exit code, stdout, stderr.
fn xv(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(XV)
        .arg("--config-dir")
        .arg(dir)
        .args(args)
        .env("XV_LOG", "warn")
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into(),
        String::from_utf8_lossy(&out.stderr).into(),
    )
}

fn json_field<'a>(json: &'a str, key: &str) -> &'a str {
    json.split(&format!("\"{key}\":\""))
        .nth(1)
        .and_then(|r| r.split('"').next())
        .unwrap_or_else(|| panic!("no {key} in {json}"))
}

fn pairing_gap() {
    std::thread::sleep(Duration::from_millis(5200));
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    out: Receiver<String>,
}

impl Server {
    fn start(dir: &Path, port: u16) -> Self {
        let mut child = Command::new(XV)
            .arg("--config-dir")
            .arg(dir)
            .args([
                "server",
                "--fake-capture",
                "--no-advertise",
                "--name",
                "e2e server",
                "--port",
                &port.to_string(),
            ])
            .env("XV_LOG", "warn")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = lines(child.stdout.take().unwrap());
        wait_for(&out, "server ready", |l| {
            l.starts_with("Waiting for viewers")
        });
        Self { child, stdin, out }
    }

    fn answer(&mut self, pin: &str) {
        wait_for(&self.out, "pairing prompt", |l| l.contains("wants to pair"));
        writeln!(self.stdin, "{pin}").unwrap();
    }

    fn wait_exit(&mut self, within: Duration) -> std::process::ExitStatus {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "server did not stop within {within:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ctrl+C, and the server must be gone within 2 s.
    #[cfg_attr(not(unix), allow(unused_mut))]
    fn interrupt(mut self) {
        #[cfg(unix)]
        {
            Command::new("kill")
                .args(["-INT", &self.child.id().to_string()])
                .status()
                .unwrap();
            assert!(self.wait_exit(Duration::from_secs(2)).success());
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Viewer {
    child: Child,
    err: Receiver<String>,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn viewer(dir: &Path, host: &str) -> Viewer {
    viewer_with(dir, &[host])
}

fn viewer_with(dir: &Path, args: &[&str]) -> Viewer {
    let mut child = Command::new(XV)
        .arg("--config-dir")
        .arg(dir)
        .args(args)
        .args(["--frames", "10", "--headless"])
        .env("XV_LOG", "warn")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let err = lines(child.stderr.take().unwrap());
    Viewer { child, err }
}

impl Viewer {
    fn pin(&self) -> String {
        let line = wait_for(&self.err, "PIN", |l| {
            let t = l.trim();
            t.len() == 4 && t.chars().all(|c| c.is_ascii_digit())
        });
        line.trim().to_string()
    }

    /// Exit code and everything printed after this point.
    fn finish(mut self) -> (i32, String) {
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "viewer did not exit");
            std::thread::sleep(Duration::from_millis(20));
        };
        std::thread::sleep(Duration::from_millis(50));
        (
            status.code().unwrap_or(-1),
            self.err.try_iter().collect::<Vec<_>>().join("\n"),
        )
    }
}

#[test]
fn pair_view_reconnect_and_exit_codes() {
    let server_dir = tempfile::tempdir().unwrap();
    let viewer_dir = tempfile::tempdir().unwrap();
    let port = free_port_pair();
    let addr = format!("127.0.0.1:{port}");
    let mut server = Server::start(server_dir.path(), port);

    // A wrong PIN: exit 3 with a message saying so on both sides, and nothing is saved.
    let v = viewer(viewer_dir.path(), &addr);
    let pin = v.pin();
    server.answer(if pin == "0000" { "1111" } else { "0000" });
    let (code, text) = v.finish();
    assert_eq!(code, 3, "{text}");
    assert!(
        text.contains("the PIN typed on the server was not"),
        "{text}"
    );
    wait_for(&server.out, "wrong PIN notice", |l| {
        l.contains("PIN did not match")
    });

    // Streetlight allows one pairing attempt per address every 5 s; the viewer says so.
    let (code, text) = viewer(viewer_dir.path(), &addr).finish();
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("retry in 5 seconds"), "{text}");
    pairing_gap();

    // The right PIN: paired, streams 10 frames, exit 0.
    let v = viewer(viewer_dir.path(), &addr);
    let pin = v.pin();
    server.answer(&pin);
    let (code, text) = v.finish();
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("streaming 1920×1080@60 H.264 with control"),
        "{text}"
    );
    wait_for(&server.out, "pairing notice", |l| {
        l.starts_with("paired with")
    });

    // Saved: `xv hosts` lists it, and a rename lets the name stand for the address.
    let (_, listed, _) = xv(viewer_dir.path(), &["hosts", "--json"]);
    assert!(
        listed.contains("\"e2e server\"") && listed.contains(&addr),
        "{listed}"
    );
    assert_eq!(
        xv(viewer_dir.path(), &["hosts", "rename", "e2e server", "e2e"]).0,
        0
    );

    // Again, by its saved name: no PIN this time.
    let (code, text) = viewer(viewer_dir.path(), "e2e").finish();
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("PIN"), "{text}");

    // Its saved address goes dead: the route it last answered on still reaches it (BL-102),
    // and `xv hosts` says where it was seen.
    assert_eq!(
        xv(
            viewer_dir.path(),
            &["hosts", "set-address", "e2e", "192.0.2.1"]
        )
        .0,
        0
    );
    let (code, text) = viewer(viewer_dir.path(), "e2e").finish();
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains(&addr) && text.contains("on this machine"),
        "{text}"
    );
    let (_, listed, _) = xv(viewer_dir.path(), &["hosts"]);
    assert!(listed.contains("127.0.0.1 via lo"), "{listed}");
    // --via a dead address tries only that address: exit 2.
    let (code, text) = viewer_with(viewer_dir.path(), &["e2e", "--via", "192.0.2.1"]).finish();
    assert_eq!(code, 2, "{text}");
    assert!(text.contains("no answer at 192.0.2.1:47810"), "{text}");
    server.interrupt();

    // Another server on the same address: a different identity, exit 4, both fingerprints shown.
    let other_dir = tempfile::tempdir().unwrap();
    let other = Server::start(other_dir.path(), port);
    let (code, text) = viewer(viewer_dir.path(), "e2e").finish();
    assert_eq!(code, 4, "{text}");
    assert!(
        text.contains("xv hosts forget e2e") && text.contains("saved:"),
        "{text}"
    );
    let (_, status, _) = xv(other_dir.path(), &["server", "status", "--json"]);
    let fingerprint = json_field(&status, "fingerprint");
    let grouped: Vec<String> = fingerprint
        .as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into())
        .collect();
    assert!(
        text.contains(&grouped.join(" ")),
        "the new fingerprint in full: {text}"
    );
    other.interrupt();

    // Nothing listening: exit 2.
    let (code, text) = viewer(viewer_dir.path(), &addr).finish();
    assert_eq!(code, 2, "{text}");
}

#[test]
fn control_channel_devices_guests_and_stop() {
    let server_dir = tempfile::tempdir().unwrap();
    let viewer_dir = tempfile::tempdir().unwrap();
    let port = free_port_pair();
    let addr = format!("127.0.0.1:{port}");
    let mut server = Server::start(server_dir.path(), port);
    let dir = server_dir.path();

    // One server per user: a second one names the first and exits 1.
    let (code, _, err) = xv(
        dir,
        &[
            "server",
            "--fake-capture",
            "--no-advertise",
            "--port",
            &(port + 2).to_string(),
        ],
    );
    assert_eq!(code, 1, "{err}");
    assert!(
        err.contains("already running") && err.contains(&format!("UDP {port}")),
        "{err}"
    );

    // Approve from another terminal.
    let (code, _, err) = xv(dir, &["server", "pair", "1234"]);
    assert_eq!(code, 1);
    assert!(err.contains("no pairing request is waiting"), "{err}");
    let v = viewer(viewer_dir.path(), &addr);
    let pin = v.pin();
    // The viewer shows its PIN just before it asks; wait for the request to arrive.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !xv(dir, &["server", "status"]).1.contains("wants to pair") {
        assert!(Instant::now() < deadline, "status never showed the request");
        std::thread::sleep(Duration::from_millis(50));
    }
    let (code, out, err) = xv(dir, &["server", "pair", &pin]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("answered"), "{out}");
    let (code, text) = v.finish();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("with control"), "{text}");

    // Devices and grants.
    let (code, devices, _) = xv(dir, &["server", "devices", "--json"]);
    assert_eq!(code, 0);
    assert!(devices.contains("\"control\""), "{devices}");
    let id = json_field(&devices, "id").to_string();
    let (code, out, err) = xv(dir, &["server", "deny", &id, "control"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("may now: view"), "{out}");
    let (code, _, err) = xv(dir, &["server", "allow", &id, "telepathy"]);
    assert_eq!(code, 1);
    assert!(err.contains("unknown permission"), "{err}");
    let (code, text) = viewer(viewer_dir.path(), &addr).finish();
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("the server has not allowed control"),
        "{text}"
    );

    // Revoke: the next connection must pair again. Refuse it.
    let (code, out, _) = xv(dir, &["server", "revoke", &id]);
    assert_eq!(code, 0, "{out}");
    pairing_gap();
    let v = viewer(viewer_dir.path(), &addr);
    v.pin();
    let deadline = Instant::now() + Duration::from_secs(5);
    while xv(dir, &["server", "refuse"]).0 != 0 {
        assert!(Instant::now() < deadline, "nothing to refuse");
        std::thread::sleep(Duration::from_millis(50));
    }
    let (code, text) = v.finish();
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("refused"), "{text}");

    // A guest views this time only, without control, and is not remembered.
    pairing_gap();
    let v = viewer(viewer_dir.path(), &addr);
    let pin = v.pin();
    let deadline = Instant::now() + Duration::from_secs(5);
    while xv(dir, &["server", "pair", &pin, "--guest"]).0 != 0 {
        assert!(Instant::now() < deadline, "no request to answer");
        std::thread::sleep(Duration::from_millis(50));
    }
    let (code, text) = v.finish();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("view only"), "{text}");
    let (_, devices, _) = xv(dir, &["server", "devices", "--json"]);
    assert!(
        devices.trim().is_empty(),
        "guests are not devices: {devices}"
    );

    // Nobody answers: the viewer gives up and says so; the server notices.
    pairing_gap();
    let (code, text) = viewer_with(viewer_dir.path(), &[&addr, "--pair-timeout", "1"]).finish();
    assert_eq!(code, 3, "{text}");
    assert!(
        text.contains("no answer from the server within 1 s"),
        "{text}"
    );
    wait_for(&server.out, "gave-up notice", |l| {
        l.contains("gave up or disconnected")
    });

    // Stop through the control channel.
    assert_eq!(xv(dir, &["server", "stop"]).0, 0);
    assert!(server.wait_exit(Duration::from_secs(2)).success());
    let (code, _, err) = xv(dir, &["server", "status"]);
    assert_eq!(code, 1);
    assert!(err.contains("no xv server is running"), "{err}");
}

#[cfg(unix)]
#[test]
fn ssh_pairs_without_a_pin_and_stops_the_remote() {
    use std::os::unix::fs::PermissionsExt;
    let remote_dir = tempfile::tempdir().unwrap();
    let viewer_dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    // A stand-in for ssh: `-G` reports the host; otherwise it runs the remote command here, with
    // the remote's own config directory.
    let fake_ssh = bin.path().join("fake-ssh");
    std::fs::write(
        &fake_ssh,
        "#!/bin/sh\nif [ \"$1\" = -G ]; then echo 'hostname 127.0.0.1'; exit 0; fi\nshift\nXV_CONFIG_DIR=\"$XV_TEST_REMOTE_DIR\" exec sh -c \"$1\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake_ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let port = free_port_pair().to_string();

    let run = || {
        Command::new(XV)
            .arg("--config-dir")
            .arg(viewer_dir.path())
            .args([
                "ssh",
                "-e",
                fake_ssh.to_str().unwrap(),
                "--xv",
                XV,
                "lab",
                "--frames",
                "5",
                "--headless",
                "--",
            ])
            .args(["--fake-capture", "--name", "lab", "--port", &port])
            .env("XV_TEST_REMOTE_DIR", remote_dir.path())
            .env("XV_LOG", "warn")
            .output()
            .unwrap()
    };
    for attempt in 0..2 {
        let out = run();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "attempt {attempt}: {err}");
        assert!(!err.contains("type this PIN"), "no PIN over ssh: {err}");
        assert!(err.contains("streaming"), "{err}");
        // The remote server stopped with the viewer.
        let deadline = Instant::now() + Duration::from_secs(3);
        while xv(remote_dir.path(), &["server", "status"]).0 != 1 {
            assert!(
                Instant::now() < deadline,
                "remote still running after attempt {attempt}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let (_, hosts, _) = xv(viewer_dir.path(), &["hosts", "--json"]);
    assert!(hosts.contains("\"lab\""), "saved after ssh: {hosts}");
}

#[test]
fn server_without_capture_exits_10() {
    // No graphical session to capture: the KDE backend needs WAYLAND_DISPLAY.
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(XV)
        .arg("--config-dir")
        .arg(dir.path())
        .args(["server", "--no-advertise"])
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env("XV_LOG", "warn")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(10),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The server goes away and comes back on the same port: the viewer reconnects by itself and
/// carries on (BL-101).
#[test]
fn a_viewer_rides_out_a_server_restart() {
    let server_dir = tempfile::tempdir().unwrap();
    let viewer_dir = tempfile::tempdir().unwrap();
    let port = free_port_pair();
    let addr = format!("127.0.0.1:{port}");
    let mut server = Server::start(server_dir.path(), port);
    let v = viewer(viewer_dir.path(), &addr);
    let pin = v.pin();
    server.answer(&pin);
    assert_eq!(v.finish().0, 0);

    let mut child = Command::new(XV)
        .arg("--config-dir")
        .arg(viewer_dir.path())
        .args(["e2e server", "--headless", "--duration", "8"])
        .env("XV_LOG", "warn")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let err = lines(child.stderr.take().unwrap());
    wait_for(&err, "streaming", |l| l.starts_with("streaming"));
    std::thread::sleep(Duration::from_secs(1));
    drop(server); // killed, as if its machine dropped off the network
    std::thread::sleep(Duration::from_millis(500));
    let server = Server::start(server_dir.path(), port);
    let line = wait_for(&err, "reconnection", |l| l.starts_with("reconnected"));
    let status = child.wait().unwrap();
    let rest: Vec<String> = err.try_iter().collect();
    assert!(status.success(), "{line}\n{}", rest.join("\n"));
    assert!(
        rest.iter()
            .any(|l| l.starts_with("received") && !l.starts_with("received 0 ")),
        "{}",
        rest.join("\n")
    );
    server.interrupt();
}

/// A viewer pointed at its own computer's server views only, and the server ignores its input
/// (BL-108).
#[test]
fn a_computer_viewing_itself_cannot_loop_its_pointer() {
    let dir = tempfile::tempdir().unwrap();
    let port = free_port_pair();
    let mut server = Server::start(dir.path(), port);
    let v = viewer(dir.path(), &format!("127.0.0.1:{port}"));
    let pin = v.pin();
    server.answer(&pin);
    let (code, text) = v.finish();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("own xv server: view only"), "{text}");
    assert!(text.contains("view only"), "{text}");
    wait_for(&server.out, "the server noticing its own viewer", |l| {
        l.contains("own xv viewer")
    });
    server.interrupt();
}

#[test]
fn man_page_and_usage_errors() {
    let man = Command::new(XV).arg("man").output().unwrap();
    assert!(man.status.success() && String::from_utf8_lossy(&man.stdout).contains(".TH xv"));
    let bad = Command::new(XV)
        .args(["hosts", "rename", "only-one"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(1));
}
