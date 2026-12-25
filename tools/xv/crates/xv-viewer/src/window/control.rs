//! Apply session-pipe commands on the window thread, the same place shortcuts run.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use xv_ctl::viewer::{Command, Display, Event, Mode, Scaling, Settings, Stats};

use super::{ActiveEventLoop, App, DisplayChoice, Ended, Ordering, render};

pub struct SessionControl {
    commands: mpsc::Receiver<Command>,
    emit: Box<dyn Fn(Event) + Send>,
    settings: Option<Settings>,
    next_stats: Instant,
    pub(super) attached: bool,
}

impl SessionControl {
    pub fn new(commands: mpsc::Receiver<Command>, emit: impl Fn(Event) + Send + 'static) -> Self {
        Self {
            commands,
            emit: Box::new(emit),
            settings: None,
            next_stats: Instant::now() + Duration::from_secs(1),
            attached: true,
        }
    }

    pub(super) fn send(&self, event: Event) {
        (self.emit)(event);
    }
}

impl App<'_> {
    pub(super) fn publish_settings(&mut self) {
        if self.control.is_none() {
            return;
        }
        let fullscreen = self
            .session_window()
            .is_some_and(|w| w.fullscreen().is_some());
        let settings = Settings {
            display: self.link.display(),
            scaling: match self.scaling {
                render::Scaling::Fit => Scaling::Fit,
                render::Scaling::Fill => Scaling::Fill,
                render::Scaling::Actual => Scaling::Actual,
            },
            mode: if self.opts.presentation.name == "play" {
                Mode::Play
            } else {
                Mode::Work
            },
            view_only: self.view_only || self.client.permissions().is_some_and(|p| !p.control),
            muted: self.muted.load(Ordering::Relaxed),
            microphone: self.client.microphone(),
            clipboard: self.clipboard.is_some(),
            clipboard_kind: self.clipboard_kind(),
            fullscreen,
            connection_panel: self.overlay.panel,
        };
        if let Some(control) = &mut self.control
            && control.settings.as_ref() != Some(&settings)
        {
            control.settings = Some(settings.clone());
            control.send(Event::Settings { settings });
        }
    }

    pub(super) fn poll_control(&mut self, event_loop: &ActiveEventLoop, now: Instant) {
        for _ in 0..32 {
            let Some(control) = &mut self.control else {
                break;
            };
            let command = match control.commands.try_recv() {
                Ok(command) => command,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    control.attached = false;
                    break;
                }
            };
            if let Err(reason) = self.control_command(event_loop, command)
                && let Some(control) = &self.control
            {
                control.send(Event::Rejected {
                    reason: reason.into(),
                });
            }
            self.publish_settings();
        }

        if let Some(control) = &mut self.control
            && now >= control.next_stats
        {
            control.next_stats = now + Duration::from_secs(1);
            let stats = self.client.stats();
            control.send(Event::Stats {
                route: xv_ctl::viewer::RouteKind::from_path(&self.link.path()),
                stats: Stats {
                    presented: self.presented,
                    mailbox_overwrites: self.mailbox.overwritten.load(Ordering::Relaxed),
                    received: stats.frames,
                    lost: stats.frames_lost,
                    recovered: stats.frames_recovered,
                    fps: stats.fps,
                    mbps: stats.mbps,
                    rtt_ms: stats.rtt_ms,
                    decode_ms: stats.decode_ms,
                    queue_to_present_ms: stats.queue_to_present_ms,
                },
            });
            self.publish_settings();
        }
    }

    fn control_command(
        &mut self,
        event_loop: &ActiveEventLoop,
        command: Command,
    ) -> Result<(), &'static str> {
        match command {
            Command::Disconnect => self.end(event_loop, Ended::Stopped),
            Command::Display { display } if self.can_switch_display() => {
                let choice = match display {
                    Display::Next => DisplayChoice::Next,
                    Display::Number(n) if n > 0 => DisplayChoice::Number(n),
                    Display::Number(_) => return Err("displays are numbered from 1"),
                    Display::All => DisplayChoice::All,
                };
                self.choose_display(choice);
            }
            Command::Display { .. } => return Err("this session cannot switch displays"),
            Command::Scaling { scaling } if self.monitors.is_empty() => {
                self.set_scaling(match scaling {
                    Scaling::Fit => render::Scaling::Fit,
                    Scaling::Fill => render::Scaling::Fill,
                    Scaling::Actual => render::Scaling::Actual,
                });
            }
            Command::Scaling { .. } => return Err("scaling is fixed when matching monitors"),
            Command::Mode { mode } => {
                let play = self.opts.presentation.name == "play";
                if play != (mode == Mode::Play) {
                    if self.opts.other_presentation.is_none() {
                        return Err("this session cannot switch modes");
                    }
                    self.switch_mode();
                }
            }
            Command::ViewOnly { enabled } => self.set_view_only(enabled)?,
            Command::Mute { enabled } if self.opts.audio => self.set_muted(enabled),
            Command::Mute { .. } => return Err("sound is disabled for this session"),
            Command::Microphone { enabled } => self.set_microphone(enabled)?,
            Command::Clipboard { enabled } => self.set_clipboard(enabled)?,
            Command::Fullscreen { enabled } => self.set_fullscreen(enabled)?,
            Command::ConnectionPanel { enabled } => {
                if self.overlay.panel != enabled {
                    self.overlay.toggle();
                }
            }
            Command::Raise { activation_token } => self.raise(activation_token)?,
            Command::SendFiles { paths } => self.transfers.send(paths, &self.link)?,
            Command::ReceiveFile {
                offer,
                directory,
                rename,
            } => {
                self.transfers
                    .receive(offer, directory, rename, &self.link)?;
            }
            Command::RefuseFile { offer } => self.transfers.refuse(offer, &self.link)?,
            Command::CancelTransfer { id } => {
                if !self.transfers.cancel(id) {
                    return Err("this transfer has already ended");
                }
            }
            Command::Pin { .. } => return Err("this session is not asking for a PIN"),
        }
        if self.menu.open {
            self.show_menu();
        }
        Ok(())
    }

    fn raise(&self, activation_token: Option<String>) -> Result<(), &'static str> {
        let window = self
            .session_window()
            .ok_or("the session window has not opened")?;
        window.set_minimized(false);
        #[cfg(target_os = "linux")]
        if let Some(token) = activation_token
            && crate::wayland_color::activate(&window, token).unwrap_or(false)
        {
            return Ok(());
        }
        #[cfg(not(target_os = "linux"))]
        let _ = activation_token;
        window.focus_window();
        Ok(())
    }
}
