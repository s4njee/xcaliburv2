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

fn assert_peer_key(json: &str, certificate: &Path) {
    let der = std::fs::read(certificate).unwrap();
    let digest = streetlight_proto::pair::fingerprint(&der);
    assert_eq!(
        json_field(json, "fingerprint"),
        streetlight_proto::pair::fingerprint_hex(&digest)
    );
    let (_, parsed) = x509_parser::parse_x509_certificate(&der).unwrap();
    assert_eq!(
        json_field(json, "key"),
        hex::encode(parsed.public_key().raw)
    );
    assert_eq!(json_field(json, "key_format"), "spki-der-hex");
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

#[test]
fn iroh_direct_keeps_the_streetlight_pin_and_saved_address() {
    let root = tempfile::tempdir().unwrap();
    let host = root.path().join("host");
    let client = root.path().join("client");
    let replacement = root.path().join("replacement");
    for dir in [&host, &client, &replacement] {
        std::fs::create_dir(dir).unwrap();
    }
    let reserved = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let remote_port = reserved.local_addr().unwrap().port();
    let native_port = free_port_pair();
    drop(reserved);
    let settings = format!("[server.remote]\nport = {remote_port}\n");
    std::fs::write(host.join("config.toml"), &settings).unwrap();
    let mut server = Server::start(&host, native_port);

    let key: [u8; 32] = std::fs::read(host.join("server/remote.key"))
        .unwrap()
        .try_into()
        .unwrap();
    let endpoint = iroh::SecretKey::from_bytes(&key).public();
    std::fs::write(client.join("config.toml"), format!(
        "[hosts.iroh-desk.remote]\nendpoint = \"{endpoint}\"\naddresses = [\"127.0.0.1:{remote_port}\"]\n"
    )).unwrap();
    let pairing = viewer(&client, "iroh-desk");
    let pin = pairing.pin();
    server.answer(&pin);
    let (code, log) = pairing.finish();
    assert_eq!(code, 0, "{log}");
    assert!(
        log.contains("connected to \"e2e server\"") && log.contains("iroh direct"),
        "{log}"
    );
    let saved = std::fs::read_to_string(client.join("viewer/hosts.json")).unwrap();
    assert!(saved.contains("iroh-desk:47810"), "{saved}");
    assert!(!saved.contains("127.0.0.1:"), "{saved}");

    assert_eq!(xv(&host, &["server", "stop"]).0, 0);
    assert!(server.wait_exit(Duration::from_secs(3)).success());
    std::fs::create_dir(replacement.join("server")).unwrap();
    std::fs::write(replacement.join("server/remote.key"), key).unwrap();
    std::fs::write(replacement.join("config.toml"), settings).unwrap();
    let _replacement = Server::start(&replacement, native_port);
    let (code, log) = viewer(&client, "iroh-desk").finish();
    assert_eq!(code, 4, "{log}");
    assert!(log.contains("presented:"), "{log}");
}

fn viewer_with(dir: &Path, args: &[&str]) -> Viewer {
    let mut args = args.to_vec();
    args.extend(["--frames", "10", "--headless", "--codec", "h264"]);
    spawn_viewer(dir, &args)
}

fn spawn_viewer(dir: &Path, args: &[&str]) -> Viewer {
    let mut child = Command::new(XV)
        .arg("--config-dir")
        .arg(dir)
        .args(args)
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
    assert!(xv(viewer_dir.path(), &["hosts", "--json"]).1.is_empty());
    assert!(
        xv(server_dir.path(), &["server", "devices", "--json"])
            .1
            .is_empty()
    );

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

    // A picture and a recording, which are not sessions to report on and replace no file.
    let files = tempfile::tempdir().unwrap();
    let file = |name: &str| files.path().join(name).to_str().unwrap().to_string();
    let (png, mp4) = (file("screen.png"), file("clip.mp4"));
    let (code, _, text) = xv(viewer_dir.path(), &["shot", &addr, &png]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("saved") && text.contains("128×72"), "{text}");
    assert!(std::fs::read(&png).unwrap().starts_with(b"\x89PNG"));
    let (code, _, text) = xv(viewer_dir.path(), &["shot", &addr, &png]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("is there already"), "{text}");
    let (code, _, text) = xv(viewer_dir.path(), &["record", &addr, &mp4, "--for", "1s"]);
    assert_eq!(code, 0, "{text}");
    // A slow machine may send its last frame a little early or late.
    assert!(
        text.contains("recorded 1 s") || text.contains("recorded 2 s"),
        "{text}"
    );
    assert_eq!(&std::fs::read(&mp4).unwrap()[4..8], b"ftyp");
    assert_eq!(std::fs::read_dir(files.path()).unwrap().count(), 2);
    let (_, sessions, _) = xv(viewer_dir.path(), &["last", "--list", "--json"]);
    assert_eq!(sessions.lines().count(), 1, "{sessions}");

    // The session left a report, and a note takes it along.
    let (code, last, _) = xv(viewer_dir.path(), &["last"]);
    assert_eq!(code, 0);
    assert!(
        last.contains("ended            closed by the viewer") && last.contains("H.264 1920×1080"),
        "{last}"
    );
    assert_eq!(
        xv(viewer_dir.path(), &["note", "the picture", "froze"]).0,
        0
    );
    let (_, notes, _) = xv(viewer_dir.path(), &["note"]);
    assert!(
        notes.contains("the picture froze") && notes.contains("closed by the viewer"),
        "{notes}"
    );

    // Saved: `xv hosts` lists it, and a rename lets the name stand for the address.
    let (_, listed, _) = xv(viewer_dir.path(), &["hosts", "--json"]);
    assert!(
        listed.contains("\"e2e server\"") && listed.contains(&addr),
        "{listed}"
    );
    let server_cert = server_dir.path().join("server/host.crt.der");
    let viewer_cert = viewer_dir.path().join("viewer/client.crt.der");
    assert_peer_key(&listed, &server_cert);
    let (_, devices, _) = xv(server_dir.path(), &["server", "devices", "--json"]);
    assert_peer_key(&devices, &viewer_cert);
    assert_eq!(
        xv(viewer_dir.path(), &["hosts", "rename", "e2e server", "e2e"]).0,
        0
    );

    // Old records still authorize the same peer and recover its certificate on reconnect.
    server.interrupt();
    let hosts = viewer_dir.path().join("viewer/hosts.json");
    let clients = server_dir.path().join("server/clients.json");
    let read = |path: &Path| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    };
    let mut hosts_data = read(&hosts);
    let mut clients_data = read(&clients);
    for entry in [&mut hosts_data["hosts"][0], &mut clients_data[0]] {
        entry
            .as_object_mut()
            .unwrap()
            .remove("certificate_der")
            .unwrap();
    }
    std::fs::write(&hosts, serde_json::to_vec(&hosts_data).unwrap()).unwrap();
    std::fs::write(&clients, serde_json::to_vec(&clients_data).unwrap()).unwrap();
    let server = Server::start(server_dir.path(), port);
    assert!(
        !xv(viewer_dir.path(), &["hosts", "--json"])
            .1
            .contains("\"key\":")
    );
    assert!(
        !xv(server_dir.path(), &["server", "devices", "--json"])
            .1
            .contains("\"key\":")
    );

    let (code, text) = viewer(viewer_dir.path(), "e2e").finish();
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("PIN"), "{text}");
    assert_peer_key(&xv(viewer_dir.path(), &["hosts", "--json"]).1, &server_cert);
    assert_peer_key(
        &xv(server_dir.path(), &["server", "devices", "--json"]).1,
        &viewer_cert,
    );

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
    assert_peer_key(&xv(viewer_dir.path(), &["hosts", "--json"]).1, &server_cert);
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
    #[cfg(unix)]
    std::fs::write(
        server_dir.path().join("config.toml"),
        format!(
            "[server.hooks]\non_connect = \"echo $XV_HOOK $XV_DEVICE >> {0}\"\n\
             on_disconnect = \"echo $XV_HOOK $XV_REASON >> {0}\"\n",
            server_dir.path().join("hooks.txt").display()
        ),
    )
    .unwrap();
    let mut server = Server::start(server_dir.path(), port);
    let dir = server_dir.path();

    let (code, status, err) = xv(dir, &["server", "status", "--json"]);
    assert_eq!(code, 0, "{err}");
    let pin = json_field(&status, "fingerprint");
    let short = json_field(&status, "fingerprint_short");
    assert_eq!(short, format!("xsh:{}-{}", &pin[..4], &pin[4..8]));
    assert!(xv(dir, &["server", "status"]).1.contains(short));
    let cert = std::fs::read(dir.join("server/host.crt.der")).unwrap();
    let (_, cert) = x509_parser::parse_x509_certificate(&cert).unwrap();
    assert_eq!(
        json_field(&status, "key"),
        hex::encode(cert.public_key().raw)
    );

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
    let fingerprint = json_field(&devices, "fingerprint_short");
    assert!(xv(dir, &["server", "devices"]).1.contains(fingerprint));
    let (code, out, err) = xv(dir, &["server", "deny", fingerprint, "control"]);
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

    #[cfg(unix)]
    {
        let ran = std::fs::read_to_string(dir.join("hooks.txt")).unwrap();
        assert!(
            ran.contains("on_connect ") && ran.contains("on_disconnect the viewer left"),
            "{ran}"
        );
        let (_, log, _) = xv(dir, &["server", "log", "--json"]);
        assert!(log.contains("\"guest\":true"), "{log}");
    }

    // Stop through the control channel.
    assert_eq!(xv(dir, &["server", "stop"]).0, 0);
    assert!(server.wait_exit(Duration::from_secs(2)).success());
    let (code, _, err) = xv(dir, &["server", "status"]);
    assert_eq!(code, 1);
    assert!(err.contains("no xv server is running"), "{err}");
}

#[test]
fn exchanges_selected_files_and_folders_with_host_approval() {
    use std::fs;
    let server_dir = tempfile::tempdir().unwrap();
    let viewer_dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let port = free_port_pair();
    let address = format!("127.0.0.1:{port}");
    let mut server = Server::start(server_dir.path(), port);
    let host = |args: &[&str]| xv(server_dir.path(), args);
    let view = viewer(viewer_dir.path(), &address);
    server.answer(&view.pin());
    assert_eq!(view.finish().0, 0);
    let (code, devices, err) = host(&["server", "devices", "--json"]);
    assert_eq!(code, 0, "{err}");
    let device = json_field(&devices, "id");

    let source = data.path().join("source");
    let upload = data.path().join("upload");
    let download = data.path().join("download");
    let payload = vec![0x85; streetlight_proto::transfer::CHUNK_BYTES * 2 + 11];
    fs::create_dir_all(source.join("資料/empty")).unwrap();
    fs::write(source.join("資料/content"), &payload).unwrap();
    fs::create_dir(&upload).unwrap();
    fs::create_dir(&download).unwrap();
    fs::write(upload.join("source"), b"keep").unwrap();
    let dir = upload.to_str().unwrap();
    let args = ["send", &address, source.to_str().unwrap()];
    let (code, _, err) = xv(viewer_dir.path(), &args);
    assert_ne!(code, 0, "{err}");
    assert!(
        err.contains("file transfer permission not granted"),
        "{err}"
    );

    let (code, _, err) = host(&["server", "allow", device, "files"]);
    assert_eq!(code, 0, "{err}");
    let sender = spawn_viewer(viewer_dir.path(), &args);
    let deadline = Instant::now() + Duration::from_secs(12);
    let id = loop {
        let (_, status, _) = host(&["server", "files", "status"]);
        if let Some(record) = status.lines().find(|line| line.starts_with("incoming ")) {
            break record.split_whitespace().nth(1).unwrap().to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "the host did not get a file offer"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let (code, _, err) = host(&["server", "files", "approve", &id, dir]);
    assert_ne!(code, 0, "{err}");
    assert!(err.contains("DestinationExists"), "{err}");
    let (code, _, err) = host(&["server", "files", "approve", &id, dir, "--rename", "saved"]);
    assert_eq!(code, 0, "{err}");
    let (code, err) = sender.finish();
    assert_eq!(code, 0, "{err}");
    assert_eq!(fs::read(upload.join("source")).unwrap(), b"keep");
    let (_, log, _) = host(&["server", "log"]);
    assert!(
        log.contains("from 127.0.0.1")
            && log.contains("the viewer left")
            && log.contains("received \"source\"")
            && log.contains("bytes: complete"),
        "{log}"
    );
    let received = upload.join("saved/資料/content");
    assert_eq!(fs::read(&received).unwrap(), payload);
    assert!(upload.join("saved/資料/empty").is_dir());

    let receiver = spawn_viewer(
        viewer_dir.path(),
        &["recv", &address, download.to_str().unwrap()],
    );
    wait_for(&receiver.err, "receiver session", |line| {
        line.contains("Waiting for a file offer")
    });
    let (code, _, err) = host(&["server", "files", "offer", received.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    let (code, err) = receiver.finish();
    assert_eq!(code, 0, "{err}");
    assert_eq!(fs::read(download.join("content")).unwrap(), payload);

    assert_eq!(host(&["server", "stop"]).0, 0);
    assert!(server.wait_exit(Duration::from_secs(5)).success());
}

#[test]
fn an_invited_guest_watches_until_time_runs_out() {
    let server_dir = tempfile::tempdir().unwrap();
    let viewer_dir = tempfile::tempdir().unwrap();
    let port = free_port_pair();
    let address = format!("127.0.0.1:{port}");
    let server = Server::start(server_dir.path(), port);
    let host = |args: &[&str]| xv(server_dir.path(), args);
    let guest = |pin: &str| {
        let mut child = Command::new(XV)
            .arg("--config-dir")
            .arg(viewer_dir.path())
            .args([&address, "--invited", "--headless", "--codec", "h264"])
            .env("XV_LOG", "warn")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{pin}").unwrap();
        let err = lines(child.stderr.take().unwrap());
        Viewer { child, err }
    };

    // Nobody was invited yet.
    let (code, text) = guest("1234").finish();
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("the invitation is not open"), "{text}");
    pairing_gap();

    let (code, said, err) = host(&["server", "invite", "--for", "8s", "--view-only"]);
    assert_eq!(code, 0, "{err}");
    let start = Instant::now();
    let pin = said.strip_prefix("PIN ").unwrap()[..4].to_string();
    let watching = guest(&pin);
    let line = wait_for(&watching.err, "a stream", |l| l.contains("streaming 1920"));
    assert!(line.contains("view only"), "{line}");
    wait_for(&server.out, "the invitation's use", |l| {
        l.contains("(invited)\" used the invitation")
    });
    let (_, devices, _) = host(&["server", "devices", "--json"]);
    assert!(devices.is_empty(), "{devices}");
    let (code, text) = watching.finish();
    assert_ne!(code, 0, "{text}");
    let took = start.elapsed().as_secs();
    assert!((7..14).contains(&took), "left after {took} s: {text}");
    let (_, log, _) = host(&["server", "log"]);
    assert!(log.contains("a guest"), "{log}");
    pairing_gap();
    let (code, text) = guest(&pin).finish();
    assert_eq!(code, 3, "the PIN still works: {text}");
}

#[test]
fn the_shared_folder_and_links_need_their_grants() {
    use std::fs;
    let server_dir = tempfile::tempdir().unwrap();
    let viewer_dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let (shared, here) = (data.path().join("shared"), data.path().join("here"));
    fs::create_dir_all(shared.join("work")).unwrap();
    fs::create_dir(&here).unwrap();
    fs::write(data.path().join("secret"), "s").unwrap();
    fs::write(here.join("notes.txt"), vec![7; 200_000]).unwrap();
    fs::write(
        server_dir.path().join("config.toml"),
        format!("[server]\nfiles_folder = {:?}\n", shared.to_str().unwrap()),
    )
    .unwrap();
    let port = free_port_pair();
    let address = format!("127.0.0.1:{port}");
    let mut server = Server::start(server_dir.path(), port);
    let host = |args: &[&str]| xv(server_dir.path(), args);
    let run = |args: &[&str]| xv(viewer_dir.path(), args);
    let view = viewer(viewer_dir.path(), &address);
    server.answer(&view.pin());
    assert_eq!(view.finish().0, 0);
    let (_, devices, _) = host(&["server", "devices", "--json"]);
    let device = json_field(&devices, "id").to_string();
    let at = |path: &str| format!("{address}:{path}");
    let notes = here.join("notes.txt");
    let notes = notes.to_str().unwrap();

    let (code, _, err) = run(&["cp", notes, &at("")]);
    assert_ne!(code, 0);
    assert!(err.contains("xv server allow DEVICE files"), "{err}");
    let (code, said, err) = host(&["server", "allow", &device, "files"]);
    assert_eq!(code, 0, "{err}");
    assert!(!said.contains("open"), "{said}");

    let (code, _, err) = run(&["cp", notes, &at("")]);
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = run(&["cp", notes, &at("work/copy.txt")]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        fs::read(shared.join("work/copy.txt")).unwrap().len(),
        200_000
    );
    let (code, _, err) = run(&["cp", notes, &at("")]);
    assert_ne!(code, 0);
    assert!(err.contains("is there already"), "{err}");

    let (code, listed, err) = run(&["ls", &at("")]);
    assert_eq!(code, 0, "{err}");
    assert!(
        listed.contains("200.0 KB") && listed.contains("work/"),
        "{listed}"
    );
    let into = here.join("into");
    fs::create_dir(&into).unwrap();
    let (code, _, err) = run(&["get", &at("work"), into.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        fs::read(into.join("work/copy.txt")).unwrap(),
        fs::read(notes).unwrap()
    );
    let (code, _, err) = run(&["get", &at("../secret"), into.to_str().unwrap()]);
    assert_ne!(code, 0);
    assert!(err.contains("nothing by that name"), "{err}");
    assert_eq!(fs::read_dir(&into).unwrap().count(), 1);

    // Links have a grant of their own. This server only says what it would open.
    let link = "https://example.com/a?b=c";
    let (code, _, err) = run(&["open", &address, link]);
    assert_ne!(code, 0);
    assert!(err.contains("may not open links"), "{err}");
    let (_, said, _) = host(&["server", "allow", &device, "open"]);
    assert!(said.contains("open"), "{said}");
    let (code, _, err) = run(&["open", &address, link]);
    assert_eq!(code, 0, "{err}");
    wait_for(&server.out, "the link", |l| {
        l.ends_with(&format!("opened {link}"))
    });
    let (_, log, _) = host(&["server", "log"]);
    assert!(log.contains(&format!("opened {link}")), "{log}");
    assert_eq!(run(&["open", &address, "file:///etc/passwd"]).0, 1);
    host(&["server", "deny", &device, "open"]);
    assert_ne!(run(&["open", &address, link]).0, 0);
}

/// `--mic` waits for its grant, reaches the server, and goes off with the grant (BL-215).
#[test]
fn the_microphone_needs_its_own_grant() {
    let server_dir = tempfile::tempdir().unwrap();
    let viewer_dir = tempfile::tempdir().unwrap();
    let port = free_port_pair();
    let address = format!("127.0.0.1:{port}");
    let mut server = Server::start(server_dir.path(), port);
    let host = |args: &[&str]| xv(server_dir.path(), args);
    let view = viewer(viewer_dir.path(), &address);
    server.answer(&view.pin());
    assert_eq!(view.finish().0, 0);
    let (_, devices, _) = host(&["server", "devices", "--json"]);
    let device = json_field(&devices, "id").to_string();
    let (_, said, _) = host(&["server", "allow", &device, "all"]);
    assert!(!said.contains("microphone"), "only by name: {said}");

    let mut args = vec![address.as_str(), "--headless", "--codec", "h264"];
    args.extend(["--duration", "10", "--mic", "--mic-tone"]);
    let talking = spawn_viewer(viewer_dir.path(), &args);
    wait_for(&talking.err, "the refusal", |l| {
        l.contains("xv server allow DEVICE microphone")
    });
    let (code, said, err) = host(&["server", "allow", &device, "microphone"]);
    assert_eq!(code, 0, "{err}");
    assert!(said.contains("microphone"), "{said}");
    wait_for(&talking.err, "the microphone", |l| {
        l.starts_with("microphone on")
    });
    wait_for(&server.out, "the server's notice", |l| {
        l.ends_with("turned its microphone on here")
    });
    std::thread::sleep(Duration::from_millis(500));
    host(&["server", "deny", &device, "microphone"]);
    wait_for(&talking.err, "the end of it", |l| {
        l.contains("the server turned the microphone off")
    });
    wait_for(&server.out, "the server's second notice", |l| {
        l.ends_with("microphone is off")
    });
    let (code, text) = talking.finish();
    assert_eq!(code, 0, "{text}");
    let (_, log, _) = host(&["server", "log"]);
    assert!(log.contains("microphone"), "sound arrived: {log}");
    server.interrupt();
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
                "--codec",
                "h264",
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
#[cfg(target_os = "linux")]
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
        .args([
            "e2e server",
            "--headless",
            "--duration",
            "8",
            "--codec",
            "h264",
        ])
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
