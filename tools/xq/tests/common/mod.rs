//! A queue of its own for each test: a folder, a ledger, and a daemon that the first client starts
//! (as in daily use) and that stops at the end.
#![allow(dead_code)] // Each test binary uses some of it.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde_json::Value;

pub struct Queue {
    pub dir: tempfile::TempDir,
    pub extra: Vec<(String, String)>,
}

impl Queue {
    pub fn new() -> Queue {
        Queue::with(&[])
    }

    pub fn with(extra: &[(&str, &str)]) -> Queue {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("work")).unwrap();
        Queue {
            dir,
            extra: extra
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_xq"));
        let root = self.dir.path();
        cmd.args(args)
            .current_dir(root.join("work"))
            .env("XCAL_XQ_DIR", root.join("state"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_STATE_HOME", root.join("xdg-state"))
            .env("XDG_RUNTIME_DIR", root.join("run"))
            .env("XCAL_HOSTS", root.join("hosts.toml"))
            .env_remove("XCAL_XQ_LOG_MAX")
            .env_remove("XCAL_LEASES")
            .env_remove("XCAL_LEASE")
            .env("NO_COLOR", "1");
        for (k, v) in &self.extra {
            cmd.env(k, v);
        }
        cmd
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Runs xq and expects success; its stdout.
    pub fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "xq {args:?}: {:?}\n{}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// `xq add ARGS`: the new job's id.
    pub fn add(&self, args: &[&str]) -> i64 {
        let mut all = vec!["add"];
        all.extend_from_slice(args);
        self.ok(&all).trim().parse().unwrap()
    }

    pub fn queue(&self) -> Value {
        serde_json::from_str(&self.ok(&["--json"])).unwrap()
    }

    pub fn job(&self, id: i64) -> Value {
        self.queue()["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == id)
            .cloned()
            .unwrap_or(Value::Null)
    }

    pub fn state(&self, id: i64) -> String {
        self.job(id)["state"].as_str().unwrap_or("gone").to_string()
    }

    pub fn until(&self, what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; queue: {}",
                self.queue()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn until_state(&self, id: i64, state: &str) {
        self.until(&format!("job {id} {state}"), || self.state(id) == state);
    }

    /// Writes `~/.config/xcalibur/xq.toml`.
    pub fn config(&self, text: &str) {
        let dir = self.path("config/xcalibur");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("xq.toml"), text).unwrap();
    }

    pub fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.path("state/xq.db")).unwrap()
    }

    /// Waits until the file `name` (in the test's folder) holds `text`; returns what it holds.
    pub fn until_file(&self, name: &str, text: &str) -> String {
        let path = self.path(name);
        self.until(&format!("{text:?} in {name}"), || {
            std::fs::read_to_string(&path).is_ok_and(|t| t.contains(text))
        });
        std::fs::read_to_string(&path).unwrap()
    }

    pub fn log(&self, id: i64) -> String {
        self.ok(&["log", &id.to_string()])
    }

    pub fn daemon_running(&self) -> bool {
        std::os::unix::net::UnixStream::connect(self.path("state/xq.sock")).is_ok()
    }

    /// Stops the daemon, and waits until it is gone.
    pub fn stop(&self) {
        let pid = self.daemon_pid();
        let _ = self.run(&["shutdown", "--force"]);
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Some(pid) = pid
            && !process_state(&pid.to_string()).is_empty()
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The pid the daemon itself gives.
    pub fn daemon_pid(&self) -> Option<u32> {
        use xq::proto::{Request, Response, receive, send};
        let mut stream =
            std::os::unix::net::UnixStream::connect(self.path("state/xq.sock")).ok()?;
        send(&mut stream, &Request::Ping).ok()?;
        match receive(&mut stream).ok()? {
            Response::Pong { pid, .. } => Some(pid),
            _ => None,
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        if self.daemon_running() {
            self.stop();
        }
    }
}

/// What `ps` says about `pid`'s state (`T`: stopped), or nothing when it has ended.
pub fn process_state(pid: &str) -> String {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .unwrap();
    let state = String::from_utf8(out.stdout).unwrap().trim().to_string();
    if state.starts_with('Z') {
        String::new()
    } else {
        state
    }
}
