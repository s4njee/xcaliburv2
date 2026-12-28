//! The suite's live region and event envelope for jobs that are not xs wire transfers.

use std::io::{self, IsTerminal};
use std::time::Instant;
use x_term::event::{Events, Value};
use x_term::{ColorChoice, Line, Live, Theme};

#[derive(Clone, Copy, Debug, Default)]
pub enum Mode {
    #[default]
    Auto,
    Always,
    Never,
    Json,
}

impl Mode {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "always" => Ok(Self::Always),
            "never" => Ok(Self::Never),
            "json" => Ok(Self::Json),
            _ => Err("--progress accepts auto, always, never or json".into()),
        }
    }
}

pub struct Display {
    events: Option<Events>,
    live: Option<Live>,
    plain: bool,
    last: Instant,
    started: Instant,
}

impl Display {
    pub fn new(mode: Mode, quiet: bool, operation: &str, items: usize) -> Self {
        let tty = io::stderr().is_terminal() && std::env::var("TERM").is_ok_and(|term| !term.is_empty() && term != "dumb");
        let enabled = !quiet
            && match mode {
                Mode::Auto => crate::progress::wanted(None),
                Mode::Always => true,
                Mode::Never | Mode::Json => false,
            };
        let mut events = (!quiet && matches!(mode, Mode::Json)).then(|| Events::stderr("xs", env!("CARGO_PKG_VERSION")));
        if let Some(events) = &mut events {
            let _ = events.start(&[("operation", operation.into()), ("items", (items as u64).into())]);
        }
        let now = Instant::now();
        Self {
            events,
            live: (enabled && tty).then(|| Live::stderr(Theme::detect(tty, ColorChoice::Auto, Some("XS_COLORS")))),
            plain: enabled && !tty,
            started: now,
            last: now,
        }
    }

    pub fn progress(&mut self, phase: &str, done: u64, total: Option<u64>) {
        if self.last.elapsed().as_millis() < 150 {
            return;
        }
        self.last = Instant::now();
        let size = x_term::fmt::size_of(done, total);
        if let Some(live) = &mut self.live {
            let mut row = Line::new();
            row.plain(format!("{phase:<12} "));
            if let Some(total) = total.filter(|&n| n > 0) {
                // Completion belongs to the publication/verification result, not the byte counter.
                row.bar(live.theme(), (done as f64 / total as f64).min(0.99), 20);
            } else {
                row.pulse(live.theme(), 20, self.started.elapsed());
            }
            row.plain(format!("  {size}"));
            let _ = live.draw(&[row]);
        } else if self.plain {
            eprintln!("{phase}: {size}");
        }
        if let Some(events) = &mut self.events {
            let _ = events.progress(&[
                ("phase", phase.into()),
                ("bytes", done.into()),
                ("total", total.map_or(Value::Null, Value::from)),
            ]);
        }
    }

    pub fn item(&mut self, path: &str, bytes: u64) {
        if let Some(events) = &mut self.events {
            let _ = events.item(&[("path", path.into()), ("bytes", bytes.into())]);
        }
        if let Some(live) = &mut self.live {
            let _ = live.print_above(&format!("{} ({})", printable(path), x_term::fmt::size(bytes)));
        } else if self.plain {
            eprintln!("{} ({})", printable(path), x_term::fmt::size(bytes));
        }
    }

    /// A line of the command's own output.
    pub fn say(&mut self, line: &str) {
        if let Some(live) = &mut self.live {
            let _ = live.print_above(line);
        } else {
            println!("{line}");
        }
    }

    pub fn error(&mut self, path: &str, error: &str) {
        if let Some(events) = &mut self.events {
            let _ = events.error("transfer", error, &[("path", path.into())]);
        } else {
            let line = format!("xs: {}: {}", printable(path), printable(error));
            if let Some(live) = &mut self.live {
                let _ = live.print_above(&line);
            } else {
                eprintln!("{line}");
            }
        }
    }

    pub fn notice(&mut self, field: &str, detail: &str) {
        if let Some(events) = &mut self.events {
            let _ = events.item(&[(field, detail.into())]);
        } else {
            for line in detail.lines() {
                eprintln!("{}", printable(line));
            }
        }
    }

    /// Take the live line away, for another program to write.
    pub fn clear(&mut self) {
        if let Some(live) = &mut self.live {
            let _ = live.clear();
        }
    }

    pub fn done(&mut self, code: i32, bytes: u64) {
        if let Some(live) = &mut self.live {
            let _ = live.clear();
        }
        if let Some(events) = &mut self.events {
            let _ = events.done(code, &[("bytes", bytes.into())]);
        }
    }
}

pub fn printable(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}
