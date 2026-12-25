//! Launch and observe an xv session without taking ownership of its lifetime.

use std::io::{self, BufReader};
use std::process::{Command as Process, ExitStatus, Stdio};

use async_channel::{Receiver, Sender};
use xv_ctl::viewer::{self, VERSION};

pub use viewer::{
    Command, EndReason, Event, FileDirection, FileOffer, FilePhase, FileTransfer, Pin, Settings,
    Stage, Stats,
};

/// Check a file selection against the pipe record limit before queueing it.
pub fn command_fits(command: &Command) -> bool {
    viewer::write(&mut io::sink(), command).is_ok()
}

pub struct Measurement<'a> {
    pub frames: u64,
    pub report: &'a std::path::Path,
}

pub struct Launch<'a> {
    pub host: &'a str,
    pub invited: bool,
    pub view_only: bool,
    pub ssh: bool,
    pub save_picture: bool,
    pub capture_indicator: bool,
    pub codec: Option<&'a str>,
    pub app: Option<&'a str>,
    pub theme: &'a str,
    pub background: &'a str,
    pub activation_token: Option<&'a str>,
    pub measurement: Option<Measurement<'a>>,
}

#[derive(Debug)]
pub enum Update {
    Event(Event),
    ProtocolLost,
    Exited(io::Result<ExitStatus>),
}

pub struct Session {
    pub commands: Sender<Command>,
    pub updates: Receiver<Update>,
}

impl Session {
    pub fn launch(options: Launch<'_>) -> io::Result<Self> {
        Self::spawn(Self::command(options, crate::xv_command())?)
    }

    fn command(options: Launch<'_>, mut process: Process) -> io::Result<Process> {
        if options.ssh {
            if options.invited || !is_ssh_destination(options.host) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Enter user@host to connect over SSH.",
                ));
            }
            process.args(["ssh", "--session-pipe", "--rsh", "ssh -o BatchMode=yes"]);
        } else {
            process.args([
                if options.app.is_some() {
                    "play"
                } else {
                    "connect"
                },
                "--session-pipe",
            ]);
        }
        if options.invited {
            process.arg("--invited");
        }
        if options.view_only {
            process.arg("--view-only");
        }
        if options.save_picture && !options.invited {
            process.arg("--save-last-frame");
        }
        if let Some(codec) = options.codec {
            process.args(["--codec", codec]);
        }
        if let Some(measurement) = &options.measurement {
            process.args(["--frames", &measurement.frames.to_string(), "--stats-json"]);
            process.arg(measurement.report);
        }
        if !options.ssh {
            process.arg("--");
        }
        process.arg(options.host);
        if let Some(app) = options.app {
            process.arg(app);
        }
        process.env("XCAL_XV_VIEWER_THEME", options.theme);
        process.env("XCAL_XV_VIEWER_BACKGROUND", options.background);
        process.env(
            "XCAL_XV_VIEWER_CAPTURE_INDICATOR",
            if options.capture_indicator { "1" } else { "0" },
        );
        process.env_remove("XDG_ACTIVATION_TOKEN");
        if let Some(token) = options.activation_token {
            process.env("XDG_ACTIVATION_TOKEN", token);
        }
        Ok(process)
    }

    fn spawn(mut process: Process) -> io::Result<Self> {
        // The terminal's interrupt signals belong to xxv, not to an independent session.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        let mut child = process
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut input = child.stdin.take().expect("piped viewer input");
        let output = child.stdout.take().expect("piped viewer output");
        let (commands, pending) = async_channel::bounded::<Command>(32);
        let writer = commands.clone();
        std::thread::spawn(move || {
            while let Ok(command) = pending.recv_blocking() {
                if viewer::write(&mut input, &command).is_err() {
                    break;
                }
            }
        });
        let (events, updates) = async_channel::bounded(64);
        std::thread::spawn(move || {
            let mut input = BufReader::new(output);
            let mut greeting = false;
            loop {
                match viewer::read::<Event>(&mut input) {
                    Ok(Some(packet)) if packet.version == VERSION => {
                        let hello = matches!(packet.payload, Event::Hello);
                        if hello == greeting {
                            let _ = events.send_blocking(Update::ProtocolLost);
                            break;
                        }
                        greeting = true;
                        if events.send_blocking(Update::Event(packet.payload)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    _ => {
                        let _ = events.send_blocking(Update::ProtocolLost);
                        break;
                    }
                }
            }
            // Closing the pipes is a detach. Reap the child whenever it actually exits.
            drop(input);
            writer.close();
            let _ = events.send_blocking(Update::Exited(child.wait()));
        });
        Ok(Self { commands, updates })
    }
}

fn is_ssh_destination(value: &str) -> bool {
    let Some((user, host)) = value.split_once('@') else {
        return false;
    };
    !user.is_empty()
        && !host.is_empty()
        && !user.starts_with('-')
        && !host.starts_with('-')
        && user
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
        && host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-:[]%".contains(&c))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn reaps_a_child_that_crashes_after_greeting() {
        let mut process = Process::new("sh");
        process.args([
            "-c",
            "printf '%s\\n' '{\"version\":1,\"event\":\"hello\"}'; exit 9",
        ]);
        let session = Session::spawn(process).unwrap();
        assert!(matches!(
            session.updates.recv_blocking().unwrap(),
            Update::Event(Event::Hello)
        ));
        assert!(
            matches!(session.updates.recv_blocking().unwrap(), Update::Exited(Ok(status)) if status.code() == Some(9))
        );
        assert!(session.commands.is_closed());
    }
}

#[cfg(all(test, unix))]
#[path = "session_fixture.rs"]
mod fixture;
