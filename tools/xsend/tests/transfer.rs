use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use streetlight_client_core::store::KnownHosts;
use streetlight_proto::{net::Identity, pair::fingerprint_hex};

struct Machine(PathBuf);

impl Machine {
    fn command(&self, binary: &str) -> Command {
        let mut cmd = Command::new(match binary {
            "xsend" => env!("CARGO_BIN_EXE_xsend"),
            "xrecv" => env!("CARGO_BIN_EXE_xrecv"),
            _ => unreachable!(),
        });
        cmd.env("HOME", &self.0)
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("XV_CONFIG_DIR", self.0.join("xv"))
            .env("XCAL_HOSTS", self.0.join("hosts.toml"))
            .env_remove("XCAL_XRECV_OUTPUT")
            .arg("--lan-only");
        cmd
    }

    fn receive(&self, args: &[&str]) -> Receiver {
        Receiver::start(
            self.command("xrecv")
                .args(["--no-mdns", "--bind", "127.0.0.1:0", "--name", "studio"])
                .args(args),
        )
    }

    fn route(&self, recv: &mut Receiver) {
        let ready: serde_json::Value = serde_json::from_str(&recv.line()).unwrap();
        assert_eq!(ready["type"], "listening");
        assert_eq!(ready["name"], "studio");
        let id = ready["key"].as_str().unwrap();
        let key: iroh::EndpointId = id.parse().unwrap();
        let digest = blake3::hash(key.as_bytes()).to_hex();
        assert_eq!(
            ready["fingerprint"],
            format!("xsh:{}-{}", &digest[..4], &digest[4..8])
        );
        let addr = ready["address"].as_str().unwrap();
        fs::write(
            self.0.join("hosts.toml"),
            format!(
                "[[host]]\nname = \"studio\"\n[host.xsend]\nid = \"{id}\"\naddress = \"{addr}\"\n"
            ),
        )
        .unwrap();
    }

    fn output(&self, name: impl AsRef<Path>) -> PathBuf {
        self.0.join("Downloads/xsend").join(name)
    }
}

struct Receiver {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Receiver {
    fn start(command: &mut Command) -> Self {
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn line(&self) -> String {
        self.lines
            .recv_timeout(Duration::from_secs(12))
            .expect("receiver output")
    }

    fn finish(mut self) {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "receiver exited with {status}");
                return;
            }
            assert!(Instant::now() < deadline, "receiver did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn machines(root: &Path) -> (Machine, Machine) {
    let sender = root.join("sender");
    let receiver = root.join("receiver");
    fs::create_dir(&sender).unwrap();
    fs::create_dir(&receiver).unwrap();
    (Machine(sender), Machine(receiver))
}

fn success(output: Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn pin_pairing_then_named_tree_preserves_bytes_and_existing_files() {
    let root = tempfile::tempdir().unwrap();
    let (send, recv) = machines(root.path());
    let mut pair = recv.receive(&["--pair", "--json"]);
    send.route(&mut pair);
    let message: serde_json::Value = serde_json::from_str(&pair.line()).unwrap();
    assert_eq!(message["type"], "pin");
    let pin = message["pin"].as_str().unwrap();
    assert_eq!(pin.len(), 4);
    let mut sender = send
        .command("xsend")
        .args(["--pair", "studio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(sender.stdin.take().unwrap(), "{pin}").unwrap();
    success(sender.wait_with_output().unwrap());
    pair.finish();

    let mut receiver = recv.receive(&["--listen", "--json"]);
    send.route(&mut receiver);
    let dir = root.path().join("folder");
    fs::create_dir_all(dir.join("empty")).unwrap();
    let name = OsString::from_vec(b"test \xff.bin".to_vec());
    let data = b"some compressible content".repeat(300_000);
    fs::write(dir.join(&name), &data).unwrap();
    let with_slash = format!("{}/", dir.display());
    let run = || {
        send.command("xsend")
            .args(["-r", &with_slash, "studio"])
            .output()
            .unwrap()
    };
    success(run());
    assert_eq!(fs::read(recv.output("folder").join(&name)).unwrap(), data);
    assert!(recv.output("folder/empty").is_dir());
    let conflict = run();
    assert_eq!(
        conflict.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&conflict.stderr)
    );
    assert_eq!(fs::read(recv.output("folder").join(name)).unwrap(), data);
}

#[test]
fn a_one_time_code_rejects_wrong_secrets_and_exits_after_receiving() {
    let root = tempfile::tempdir().unwrap();
    let (send, recv) = machines(root.path());
    let receiver = recv.receive(&[]);
    assert!(receiver.line().starts_with("Listening as studio (xsh:"));
    let line = receiver.line();
    let code = line.strip_prefix("Code: ").unwrap();
    let bytes = URL_SAFE_NO_PAD
        .decode(code.strip_prefix("xsend1-").unwrap())
        .unwrap();
    let mut wrong: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    wrong["secret"][0] = ((wrong["secret"][0].as_u64().unwrap() + 1) % 256).into();
    let wrong = format!(
        "xsend1-{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&wrong).unwrap())
    );
    let file = root.path().join("note.txt");
    fs::write(&file, b"one-time file\n").unwrap();
    let run = |code: &str| {
        send.command("xsend")
            .args(["--code", code])
            .arg(&file)
            .output()
            .unwrap()
    };
    let refused = run(&wrong);
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("incorrect receive code"));
    assert!(!recv.output("note.txt").exists());
    success(run(code));
    receiver.finish();
    assert_eq!(
        fs::read(recv.output("note.txt")).unwrap(),
        b"one-time file\n"
    );
}

#[test]
fn existing_xv_pins_authorize_a_send_and_revocation_is_enforced() {
    let root = tempfile::tempdir().unwrap();
    let (send, recv) = machines(root.path());
    let viewer = send.0.join("xv/viewer");
    let server = recv.0.join("xv/server");
    let client = Identity::load_or_create(&viewer, "client").unwrap();
    let host = Identity::load_or_create(&server, "host").unwrap();
    let mut pins = KnownHosts::default();
    pins.insert(
        fingerprint_hex(&host.fingerprint()),
        "studio".into(),
        "127.0.0.1:47810".into(),
    );
    pins.save(&viewer).unwrap();
    fs::write(
        server.join("clients.json"),
        serde_json::to_vec(&serde_json::json!([{
            "name": "laptop", "paired_at": 1, "fingerprint": fingerprint_hex(&client.fingerprint()),
        }]))
        .unwrap(),
    )
    .unwrap();

    let mut receiver = recv.receive(&["--listen", "--json"]);
    send.route(&mut receiver);
    let file = root.path().join("known-file");
    fs::write(&file, b"sent using xv's saved keys").unwrap();
    success(
        send.command("xsend")
            .arg(&file)
            .arg("studio")
            .output()
            .unwrap(),
    );
    assert!(recv.output("known-file").is_file());

    fs::remove_file(server.join("clients.json")).unwrap();
    let file = root.path().join("revoked-file");
    fs::write(&file, b"must stay here").unwrap();
    let refused = send
        .command("xsend")
        .arg(&file)
        .arg("studio")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("sender is unpaired"));
    assert!(!recv.output("revoked-file").exists());
}
