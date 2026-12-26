use std::io::{self, IsTerminal};

use x_term::event::Events;
use x_term::{ColorChoice, Live, Role, Theme, exit};

/// The code for an error. 1 is the answer "no", as for a difference; what kept xsum from finding
/// out has one of its own (LLM-G2).
pub fn exit_code(error: &anyhow::Error) -> u8 {
    if error.is::<crate::signatures::NotSigned>() {
        return exit::PARTIAL as u8;
    }
    let io = error.chain().find_map(|cause| {
        let io = cause.downcast_ref::<io::Error>().map(io::Error::kind);
        io.or_else(|| {
            let errno = cause.downcast_ref::<rustix::io::Errno>()?;
            Some(io::Error::from(*errno).kind())
        })
    });
    io.map_or(exit::DATA_ERR, exit::for_io) as u8
}

#[derive(Clone, Copy, Default, clap::ValueEnum)]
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

impl Status {
    pub fn new(mode: Progress, color: ColorChoice, quiet: bool, version: &str) -> Self {
        let tty = io::stderr().is_terminal();
        let live = (!quiet
            && (matches!(mode, Progress::Always) || matches!(mode, Progress::Auto) && tty))
            .then(|| Live::stderr(Theme::detect(tty, color, None)));
        let mut events = matches!(mode, Progress::Json).then(|| Events::stderr("xsum", version));
        if let Some(events) = &mut events {
            let _ = events.start(&[]);
        }
        Self { events, live }
    }

    pub fn progress(&mut self, phase: &str, count: usize, total: usize) {
        if let Some(events) = &mut self.events {
            let _ = events.progress(&[
                ("phase", phase.into()),
                ("files", count.into()),
                ("total_files", total.into()),
            ]);
        }
        if let Some(live) = &mut self.live {
            let theme = live.theme();
            let text = format!("{phase}  {count}/{total}");
            let columns = live.columns();
            let width = x_term::text::width(&text);
            let row = if columns > width + 12 && total > 0 {
                let bar = theme.bar(
                    count as f64 / total as f64,
                    (columns - width - 2).min(24),
                    if count == total {
                        Role::Done
                    } else {
                        Role::Bar
                    },
                );
                format!("{bar}  {text}")
            } else {
                x_term::text::truncate(&text, columns, theme.ellipsis())
            };
            let _ = live.draw_text(&[row]);
        }
    }

    pub fn note(&mut self, message: &str) {
        if let Some(events) = &mut self.events {
            let _ = events.item(&[("message", message.into())]);
        } else {
            eprintln!("xsum: {message}");
        }
    }

    pub fn clear(&mut self) {
        if let Some(mut live) = self.live.take() {
            let _ = live.clear();
        }
    }

    pub fn finish(mut self, result: anyhow::Result<u8>) -> u8 {
        self.clear();
        let code = match result {
            Ok(code) => code,
            Err(error) => {
                if let Some(events) = &mut self.events {
                    let _ = events.error("xsum", &format!("{error:#}"), &[]);
                } else {
                    eprintln!("xsum: {error:#}");
                }
                exit_code(&error)
            }
        };
        if let Some(events) = &mut self.events {
            let _ = events.done(i32::from(code), &[]);
        }
        code
    }
}
