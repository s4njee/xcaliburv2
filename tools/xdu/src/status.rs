//! What xdu says on stderr outside the browser: a live line, NDJSON events (docs/events.md), or
//! nothing.

use std::io::{self, IsTerminal};

use x_term::event::{Events, Value};
use x_term::{ColorChoice, Live, Role, Theme, exit, fmt, text};

use crate::view::printable;

#[derive(Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Progress {
    #[default]
    Auto,
    Always,
    Never,
    Json,
}

pub struct Status {
    events: Option<Events>,
    live: Option<Live>,
}

/// How a run ended: its exit code, and what the `done` event says.
#[derive(Default)]
pub struct Outcome {
    pub code: i32,
    pub fields: Vec<(&'static str, Value)>,
}

/// How far a scan is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scanned {
    pub items: u64,
    pub bytes: u64,
    /// The folder being read.
    pub current: String,
}

impl Status {
    pub fn new(mode: Progress, color: ColorChoice, version: &str) -> Status {
        let tty = io::stderr().is_terminal();
        let live = match mode {
            Progress::Auto => tty,
            Progress::Always => true,
            Progress::Never | Progress::Json => false,
        };
        Status {
            live: live.then(|| Live::stderr(Theme::detect(tty, color, Some("XDU_COLORS")))),
            events: (mode == Progress::Json).then(|| Events::stderr("xdu", version)),
        }
    }

    pub fn start(&mut self, path: &str) {
        if let Some(events) = &mut self.events {
            let _ = events.start(&[("path", path.into())]);
        }
    }

    /// Fails when nobody reads the events any more, which is how a scan for another machine
    /// learns that it went away.
    pub fn scanning(&mut self, at: &Scanned) -> io::Result<()> {
        if let Some(events) = &mut self.events {
            events.progress(&[
                ("phase", "scanning".into()),
                ("items", at.items.into()),
                ("bytes", at.bytes.into()),
                ("current", at.current.as_str().into()),
            ])?;
        }
        self.draw(
            "Scanning",
            &format!(
                "{}  {}",
                fmt::counted(at.items, "item", "items"),
                fmt::size(at.bytes)
            ),
            &at.current,
        );
        Ok(())
    }

    pub fn receiving(&mut self, bytes: u64) {
        self.draw("Receiving the list", &fmt::size(bytes), "");
    }

    fn draw(&mut self, verb: &str, figures: &str, path: &str) {
        let Some(live) = &mut self.live else { return };
        let theme = *live.theme();
        let used = text::width(verb) + text::width(figures) + 4;
        let path = theme.fit_left(
            &printable(path.as_bytes()),
            live.columns().saturating_sub(used),
        );
        let row = format!(
            "{}  {figures}  {}",
            theme.bold(Role::Accent, verb),
            theme.paint(Role::Muted, &path)
        );
        let _ = live.draw_text(&[text::truncate(&row, live.columns(), theme.ellipsis())]);
    }

    pub fn warning(&mut self, message: &str) {
        if let Some(events) = &mut self.events {
            let _ = events.warning(message, &[]);
        } else {
            self.say(message);
        }
    }

    fn say(&mut self, message: &str) {
        self.clear();
        eprintln!("xdu: {message}");
    }

    pub fn clear(&mut self) {
        if let Some(live) = &mut self.live {
            let _ = live.clear();
        }
    }

    /// Report how it ended, and return the exit code.
    pub fn finish(mut self, result: anyhow::Result<Outcome>) -> i32 {
        self.clear();
        let mut fields = Vec::new();
        let code = match result {
            Ok(outcome) => {
                fields = outcome.fields;
                outcome.code
            }
            Err(error) => {
                let message = format!("{error:#}");
                if let Some(events) = &mut self.events {
                    let _ = events.error("failed", &message, &[]);
                } else {
                    self.say(&message);
                }
                exit_code(&error)
            }
        };
        if let Some(events) = &mut self.events {
            let _ = events.done(code, &fields);
        }
        code
    }
}

fn exit_code(error: &anyhow::Error) -> i32 {
    match error.downcast_ref::<io::Error>() {
        Some(error) => exit::for_io(error.kind()),
        None => error
            .downcast_ref::<crate::cli::Failure>()
            .map_or(exit::SOFTWARE, |failure| failure.code),
    }
}
