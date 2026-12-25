//! The viewer CLI's private pipe. EOF detaches the controller and leaves the viewer running.

use std::io::{self, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use xv_ctl::viewer::{self, Command, EndReason, Event, Pin, Stage, VERSION};

use crate::{exit, signal};

struct Output {
    event: Event,
    flushed: Option<mpsc::SyncSender<()>>,
}

#[derive(Clone)]
pub struct Pipe(Arc<Inner>);

impl std::fmt::Debug for Pipe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionPipe")
    }
}

struct Inner {
    outgoing: mpsc::SyncSender<Output>,
    commands: Mutex<Option<mpsc::Receiver<Command>>>,
    pins: Mutex<mpsc::Receiver<Pin>>,
    disconnected: AtomicBool,
    ended: Mutex<Option<EndReason>>,
}

impl Pipe {
    pub fn start() -> Self {
        signal::install();
        let (outgoing, output) = mpsc::sync_channel::<Output>(64);
        let (send_command, commands) = mpsc::sync_channel(32);
        let (send_pin, pins) = mpsc::sync_channel(1);
        let pipe = Self(Arc::new(Inner {
            outgoing,
            commands: Mutex::new(Some(commands)),
            pins: Mutex::new(pins),
            disconnected: AtomicBool::new(false),
            ended: Mutex::new(None),
        }));
        std::thread::spawn(move || {
            let mut stdout = io::stdout().lock();
            while let Ok(record) = output.recv() {
                if viewer::write(&mut stdout, &record.event).is_err() {
                    break;
                }
                if let Some(flushed) = record.flushed {
                    let _ = flushed.send(());
                }
            }
        });
        pipe.emit(Event::Hello);
        let reader = pipe.clone();
        std::thread::spawn(move || {
            let mut input = BufReader::new(io::stdin().lock());
            loop {
                match viewer::read::<Command>(&mut input) {
                    Ok(Some(record)) if record.version != VERSION => {
                        reader.reject("unsupported session version")
                    }
                    Ok(Some(record)) => match record.payload {
                        Command::Disconnect => {
                            reader.0.disconnected.store(true, Ordering::Release);
                            signal::request_stop();
                            break;
                        }
                        Command::Pin { pin } => {
                            if send_pin.try_send(pin).is_err() {
                                reader.reject("an invitation PIN is already waiting");
                            }
                        }
                        command => {
                            if send_command.try_send(command).is_err() {
                                reader.reject("the viewer cannot accept another command yet");
                            }
                        }
                    },
                    Ok(None) => break,
                    Err(_) => {
                        reader.reject("invalid session command; the input pipe was closed");
                        break;
                    }
                }
            }
        });
        pipe
    }

    pub fn emit(&self, event: Event) {
        // A slow or closed controller must never block the render thread.
        let _ = self.0.outgoing.try_send(Output {
            event,
            flushed: None,
        });
    }

    fn reject(&self, reason: &str) {
        self.emit(Event::Rejected {
            reason: reason.into(),
        });
    }

    pub fn stage(&self, stage: Stage) -> Result<()> {
        if signal::stopping() {
            bail!("session stopped");
        }
        self.emit(Event::Connecting { stage });
        Ok(())
    }

    pub fn control(&self) -> xv_viewer::SessionControl {
        let commands = self
            .0
            .commands
            .lock()
            .unwrap()
            .take()
            .expect("one viewer per session pipe");
        let pipe = self.clone();
        xv_viewer::SessionControl::new(commands, move |event| pipe.emit(event))
    }

    pub fn invitation_pin(&self, timeout: Duration) -> Result<String> {
        self.emit(Event::NeedPin);
        let deadline = Instant::now() + timeout;
        let pins = self.0.pins.lock().unwrap();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if signal::stopping() {
                bail!("session stopped");
            }
            match pins.recv_timeout(remaining.min(Duration::from_millis(50))) {
                Ok(pin) => return Ok(pin.as_str().into()),
                Err(mpsc::RecvTimeoutError::Timeout) if !remaining.is_zero() => {}
                Err(_) => bail!("no invitation PIN was provided"),
            }
        }
    }

    pub fn ended(&self, reason: EndReason) {
        *self.0.ended.lock().unwrap() = Some(reason);
    }

    pub fn finish(&self, result: &Result<()>) -> u8 {
        let disconnected = self.0.disconnected.load(Ordering::Acquire);
        let reason = if disconnected {
            EndReason::Disconnected
        } else if let Some(reason) = *self.0.ended.lock().unwrap() {
            reason
        } else if signal::stopping() {
            EndReason::Stopped
        } else if result.is_err() {
            EndReason::Error
        } else {
            EndReason::Done
        };
        let error = result.as_ref().err().filter(|_| !disconnected);
        if let Some(identity) = error.and_then(|error| {
            error
                .chain()
                .find_map(|cause| cause.downcast_ref::<exit::Failure>())
                .and_then(|failure| failure.identity.as_ref())
        }) {
            self.emit(Event::IdentityChanged {
                expected: identity.expected.clone(),
                presented: identity.presented.clone(),
            });
        }
        let code = error.map_or(0, exit::code_of);
        let (flushed, ready) = mpsc::sync_channel(1);
        let event = Event::Ended {
            reason,
            code,
            message: error.map(|err| format!("{err:#}")),
        };
        if self
            .0
            .outgoing
            .try_send(Output {
                event,
                flushed: Some(flushed),
            })
            .is_ok()
        {
            // Give a draining controller the terminal event without holding up process exit.
            let _ = ready.recv_timeout(Duration::from_millis(250));
        }
        code
    }
}
