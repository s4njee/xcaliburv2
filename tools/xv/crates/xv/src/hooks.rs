//! Commands of the user's own that run when a session starts, takes control and ends (BL-305).
//!
//! They run one after another on their own thread, so a slow one never holds up the session. One
//! that fails or takes too long is logged and nothing more. Names from the other computer reach a
//! command only through its environment, never as part of its text.

use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

const TIMEOUT: Duration = Duration::from_secs(10);

/// `[server.hooks]`, and `[viewer.hooks]` or a host's own. Each is a line for `sh` (`cmd` on
/// Windows).
#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Hooks {
    pub on_connect: Option<String>,
    /// On a server, when the viewer first uses the keyboard or mouse. In a viewer, at the start of
    /// a session that may.
    pub on_control: Option<String>,
    pub on_disconnect: Option<String>,
    /// How long each may take, in seconds: 10 unless set.
    pub timeout: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Event {
    Connect,
    Control,
    Disconnect,
}

/// What a hook is told, in its environment.
#[derive(Debug, Clone)]
pub(crate) struct About {
    pub host: String,
    pub device: String,
    /// The other computer's identity.
    pub fingerprint: String,
    pub address: String,
    /// Why it ended, for a disconnect.
    pub reason: String,
}

pub(crate) struct Runner {
    hooks: Hooks,
    queue: Option<Sender<(Event, String, About)>>,
    worker: Option<JoinHandle<()>>,
}

impl Runner {
    pub fn new(hooks: Option<&Hooks>) -> Self {
        let hooks = hooks.cloned().unwrap_or_default();
        if hooks.on_connect.is_none() && hooks.on_control.is_none() && hooks.on_disconnect.is_none()
        {
            return Self {
                hooks,
                queue: None,
                worker: None,
            };
        }
        let timeout = hooks.timeout.map_or(TIMEOUT, Duration::from_secs);
        let (queue, jobs) = channel();
        let worker = std::thread::Builder::new()
            .name("hooks".into())
            .spawn(move || work(&jobs, timeout));
        if let Err(error) = &worker {
            tracing::warn!(%error, "hooks cannot run");
        }
        Self {
            hooks,
            queue: Some(queue),
            worker: worker.ok(),
        }
    }

    pub fn run(&self, event: Event, about: About) {
        let line = match event {
            Event::Connect => &self.hooks.on_connect,
            Event::Control => &self.hooks.on_control,
            Event::Disconnect => &self.hooks.on_disconnect,
        };
        if let (Some(line), Some(queue)) = (line, &self.queue) {
            let _ = queue.send((event, line.clone(), about));
        }
    }
}

/// Waits for the hooks still to run, each for no longer than its time.
impl Drop for Runner {
    fn drop(&mut self) {
        drop(self.queue.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn work(jobs: &Receiver<(Event, String, About)>, timeout: Duration) {
    for (event, line, about) in jobs {
        let name = match event {
            Event::Connect => "on_connect",
            Event::Control => "on_control",
            Event::Disconnect => "on_disconnect",
        };
        match execute(&line, name, &about, timeout) {
            Ok(()) => tracing::debug!(hook = name, "hook finished"),
            Err(error) => tracing::warn!(hook = name, "hook failed: {error}"),
        }
    }
}

fn execute(line: &str, name: &str, about: &About, timeout: Duration) -> Result<(), String> {
    #[cfg(unix)]
    let mut command = {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("sh");
        // A group of its own, so what it started can be ended with it.
        command.arg("-c").arg(line).process_group(0);
        command
    };
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new("cmd");
        command
            .args(["/D", "/S", "/C"])
            .raw_arg(format!("\"{line}\""));
        command
    };
    let mut child = command
        .env("XV_HOOK", name)
        .env("XV_HOST", &about.host)
        .env("XV_DEVICE", &about.device)
        .env("XV_FINGERPRINT", &about.fingerprint)
        .env("XV_ADDRESS", &about.address)
        .env("XV_REASON", &about.reason)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(status.to_string()),
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                end(&mut child);
                return Err(format!("stopped after {} s", timeout.as_secs()));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

fn end(child: &mut Child) {
    #[cfg(unix)]
    // SAFETY: the group is the child's own, and the child has not been waited for, so its id is
    // still its.
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn hooks_run_in_order_and_a_stuck_one_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let write = |what: &str| format!("echo \"{what}\" >> '{}'", out.display());
        let hooks = Hooks {
            on_connect: Some(write("$XV_HOOK $XV_DEVICE")),
            on_control: Some("sleep 60 & sleep 60".into()),
            on_disconnect: Some(write("$XV_HOOK $XV_REASON")),
            timeout: Some(1),
        };
        let about = About {
            host: "desk".into(),
            device: "$(touch bad); \"x\"".into(),
            fingerprint: String::new(),
            address: String::new(),
            reason: "the viewer left".into(),
        };
        let started = Instant::now();
        let runner = Runner::new(Some(&hooks));
        for event in [Event::Connect, Event::Control, Event::Disconnect] {
            runner.run(event, about.clone());
        }
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "never waits"
        );
        drop(runner);
        assert!(started.elapsed() < Duration::from_secs(20));
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "on_connect $(touch bad); \"x\"\non_disconnect the viewer left\n"
        );
    }
}
