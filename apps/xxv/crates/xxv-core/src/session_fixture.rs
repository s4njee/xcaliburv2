//! The real protocol against an isolated fake desktop. Run with a graphical session.

use std::{
    io::Write,
    net::UdpSocket,
    path::PathBuf,
    process::{Child, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use serde_json::Value;

use super::*;

struct FakeServer(Child);

impl Drop for FakeServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Viewer(Session);

impl Drop for Viewer {
    fn drop(&mut self) {
        let _ = self.0.commands.try_send(Command::Disconnect);
    }
}

impl Viewer {
    fn event(&self, expected: &str, matches: impl Fn(&Event) -> bool) -> Event {
        eventually(expected, || match self.0.updates.try_recv() {
            Ok(Update::Event(event)) if matches(&event) => Some(event),
            Ok(Update::Event(_)) | Err(async_channel::TryRecvError::Empty) => None,
            Ok(Update::ProtocolLost | Update::Exited(_))
            | Err(async_channel::TryRecvError::Closed) => {
                panic!("viewer closed before {expected}")
            }
        })
    }
}

struct Fixture {
    xv: PathBuf,
    dir: tempfile::TempDir,
    port: u16,
}

impl Fixture {
    fn new() -> Self {
        let path =
            std::env::var_os("XXV_TEST_XV").expect("set XXV_TEST_XV to a built xv executable");
        let xv = std::fs::canonicalize(path).unwrap();
        let port = (0..100)
            .find_map(|_| {
                let first = UdpSocket::bind(("127.0.0.1", 0)).ok()?;
                let port = first.local_addr().ok()?.port();
                let second = port.checked_add(1)?;
                UdpSocket::bind(("127.0.0.1", second)).ok().map(|_| port)
            })
            .expect("two consecutive loopback ports");
        Self {
            xv,
            dir: tempfile::tempdir().unwrap(),
            port,
        }
    }

    fn command(&self, directory: &str) -> Process {
        let mut cmd = Process::new(&self.xv);
        cmd.arg("--config-dir").arg(self.dir.path().join(directory));
        cmd
    }

    fn server(&self) -> FakeServer {
        let process = self
            .command("server")
            .args([
                "server",
                "--fake-capture",
                "--no-advertise",
                "--no-audio",
                "--no-clipboard",
                "--name",
                "xxv-core fixture",
                "--port",
                &self.port.to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let server = FakeServer(process);
        eventually("the fake server to start", || self.status());
        server
    }

    fn status(&self) -> Option<Value> {
        let output = self
            .command("server")
            .args(["server", "status", "--json"])
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| serde_json::from_slice(&output.stdout).unwrap())
    }

    fn pending(&self) -> String {
        eventually("a pending pairing request", || {
            self.status()?["pending"]["fingerprint"]
                .as_str()
                .map(str::to_owned)
        })
    }

    fn viewer(&self, config: &str) -> Viewer {
        let host = format!("127.0.0.1:{}", self.port);
        let directory = self.dir.path().join(config);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("config.toml"),
            "[viewer]\naudio = false\nclipboard = false\n",
        )
        .unwrap();
        // Match the other fake-capture fixtures so the pipe test has no hardware decoder dependency.
        let mut command = self.command(config);
        command
            .args([
                "connect",
                "--session-pipe",
                "--software-decode",
                "--codec",
                "h264",
                "--",
                &host,
            ])
            .env("XCAL_XV_VIEWER_THEME", "dark");
        Viewer(Session::spawn(command).unwrap())
    }
}

fn eventually<T>(expected: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(25);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < until, "timed out waiting for {expected}");
        sleep(Duration::from_millis(30));
    }
}

#[test]
#[ignore = "needs a graphical desktop and XXV_TEST_XV"]
fn fake_server_refusal_pairing_and_reconnection() {
    let fixture = Fixture::new();
    let server = fixture.server();
    let refused = fixture.viewer("refused");
    refused.event("the first pairing prompt", |event| {
        matches!(event, Event::ShowPin { .. })
    });
    let fingerprint = fixture.pending();
    let refused_status = fixture
        .command("server")
        .args(["server", "refuse", "--fingerprint", &fingerprint])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(refused_status.success());
    refused.event("pairing refusal", |event| {
        matches!(event, Event::Ended { code: 3, .. })
    });
    drop(refused);
    drop(server); // Reset same-address pairing limits before opening the successful session.

    let server = fixture.server();
    let viewer = fixture.viewer("paired");
    let Event::ShowPin { pin, .. } = viewer.event("the second pairing prompt", |event| {
        matches!(event, Event::ShowPin { .. })
    }) else {
        unreachable!()
    };
    let fingerprint = fixture.pending();
    let mut approval = fixture
        .command("server")
        .args(["server", "pair", "--stdin", "--fingerprint", &fingerprint])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    writeln!(approval.stdin.take().unwrap(), "{}", pin.as_str()).unwrap();
    assert!(approval.wait().unwrap().success());
    let first_frame = viewer.event("the first frame after pairing", |event| {
        matches!(event, Event::FirstFrame { .. })
    });
    assert!(matches!(
        first_frame,
        Event::FirstFrame {
            adapter: Some(_),
            route: viewer::RouteKind::Loopback,
            ..
        }
    ));

    drop(server);
    viewer.event("reconnecting after stopping the server", |event| {
        matches!(event, Event::Reconnecting { .. })
    });
    let _restarted = fixture.server();
    viewer
        .0
        .commands
        .send_blocking(Command::Raise {
            activation_token: None,
        })
        .unwrap();
    viewer.event("a frame after restarting the server", |event| {
        matches!(event, Event::Reconnected)
    });
    viewer
        .0
        .commands
        .send_blocking(Command::Disconnect)
        .unwrap();
    viewer.event("an orderly disconnect", |event| {
        matches!(
            event,
            Event::Ended {
                reason: EndReason::Disconnected,
                code: 0,
                ..
            }
        )
    });
}
