//! xc's colours and glyphs: the suite's look from `x-term`, set up from xc's options.
//!
//! Colour is automatic unless `--color` or the configuration says otherwise. Colours come from
//! the suite's palette, then `XCAL_COLORS`, then `XC_COLORS` (`bar=#ff2052,size=214`). Glyphs
//! fall back to ASCII outside a UTF-8 locale.

use std::sync::OnceLock;

pub use x_term::{Depth, Role, Theme};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum ColorChoice {
    #[default]
    Auto,
    Always,
    Never,
}

impl From<ColorChoice> for x_term::ColorChoice {
    fn from(choice: ColorChoice) -> Self {
        match choice {
            ColorChoice::Auto => Self::Auto,
            ColorChoice::Always => Self::Always,
            ColorChoice::Never => Self::Never,
        }
    }
}

static CHOICE: OnceLock<ColorChoice> = OnceLock::new();

/// Sets `--color` for the run, from the command line or the configuration.
pub fn configure(choice: ColorChoice) {
    let _ = CHOICE.set(choice);
}

/// What a stream that is (`tty`) or is not a terminal can show.
pub fn detect(tty: bool) -> Theme {
    let choice = CHOICE.get().copied().unwrap_or_default();
    Theme::detect(tty, choice.into(), Some("XC_COLORS"))
}

/// No colour, with the locale's glyphs: for logs and pipes.
pub fn plain() -> Theme {
    Theme::plain(x_term::theme::utf8_locale(&x_term::color::ProcessEnv))
}

/// `role`'s colour for the terminal interface.
pub fn tui_colour(theme: &Theme, role: Role) -> Option<ratatui::style::Color> {
    use ratatui::style::Color;
    let rgb = theme.color(role);
    match theme.depth {
        Depth::None => None,
        Depth::Basic | Depth::Ansi256 => Some(Color::Indexed(x_term::color::nearest_256(rgb))),
        Depth::TrueColor => Some(Color::Rgb(rgb.0, rgb.1, rgb.2)),
    }
}
