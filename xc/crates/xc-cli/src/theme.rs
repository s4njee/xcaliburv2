//! Colours and glyphs for xc's terminal output, after later pip and the
//! xs record: crimson for work in progress and for errors, green for what
//! is done, greys for secondary text, and heavy-line bars.
//!
//! Colour is automatic unless explicitly requested or disabled. Glyphs
//! fall back to ASCII outside a UTF-8 locale.

use console::measure_text_width;
use std::sync::OnceLock;

/// How many colours the terminal takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    None,
    Ansi256,
    TrueColor,
}

/// What a piece of text is, which decides its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Work in progress and errors: crimson.
    Accent,
    /// Finished work: green.
    Done,
    /// The unfilled part of a bar.
    Track,
    /// Secondary text: labels, separators, the ratio.
    Muted,
    /// Byte counts, green as pip shows them.
    Size,
    /// Times: elapsed and remaining.
    Time,
    /// Bold, in the text colour.
    Strong,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum ColorChoice {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Palette {
    Dark,
    Light,
}

type Swatch = ((u8, u8, u8), u8);

impl Role {
    const ALL: [Self; 7] = [
        Self::Accent,
        Self::Done,
        Self::Track,
        Self::Muted,
        Self::Size,
        Self::Time,
        Self::Strong,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::Accent => "accent",
            Self::Done => "done",
            Self::Track => "track",
            Self::Muted => "muted",
            Self::Size => "size",
            Self::Time => "time",
            Self::Strong => "strong",
        }
    }
    fn colour(self, palette: Palette) -> Swatch {
        match palette {
            Palette::Dark => match self {
                Self::Accent => ((251, 113, 133), 210),
                Self::Done | Self::Size => ((94, 203, 119), 78),
                Self::Track => ((75, 75, 75), 239),
                Self::Muted => ((158, 158, 158), 247),
                Self::Time => ((34, 211, 238), 44),
                Self::Strong => ((238, 238, 238), 255),
            },
            Palette::Light => match self {
                Self::Accent => ((155, 23, 50), 125),
                Self::Done | Self::Size => ((26, 111, 52), 22),
                Self::Track => ((220, 220, 220), 253),
                Self::Muted => ((86, 86, 86), 240),
                Self::Time => ((0, 105, 126), 24),
                Self::Strong => ((28, 28, 28), 234),
            },
        }
    }
}

struct Settings {
    choice: ColorChoice,
    overrides: [Option<Swatch>; Role::ALL.len()],
}

static SETTINGS: OnceLock<Settings> = OnceLock::new();

pub fn configure(choice: ColorChoice) {
    let overrides = std::env::var("XC_COLORS")
        .ok()
        .map_or([None; Role::ALL.len()], |s| parse_overrides(&s));
    let _ = SETTINGS.set(Settings { choice, overrides });
}

fn parse_overrides(value: &str) -> [Option<Swatch>; Role::ALL.len()] {
    let mut result = [None; Role::ALL.len()];
    for (key, value) in value
        .split([',', ':'])
        .filter_map(|item| item.split_once('='))
    {
        let Some(role) = Role::ALL.iter().position(|role| role.name() == key.trim()) else {
            continue;
        };
        let value = value.trim();
        let colour = if let Some(hex) = value.strip_prefix('#') {
            if hex.len() != 6 {
                continue;
            }
            let Ok(hex) = u32::from_str_radix(hex, 16) else {
                continue;
            };
            let rgb = ((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
            let index = (16..=255)
                .min_by_key(|&i| {
                    let other = xterm(i);
                    [
                        rgb.0.abs_diff(other.0),
                        rgb.1.abs_diff(other.1),
                        rgb.2.abs_diff(other.2),
                    ]
                    .iter()
                    .map(|&d| u32::from(d).pow(2))
                    .sum::<u32>()
                })
                .unwrap();
            (rgb, index)
        } else if let Ok(index) = value.parse::<u8>() {
            (xterm(index), index)
        } else {
            continue;
        };
        result[role] = Some(colour);
    }
    result
}

fn xterm(index: u8) -> (u8, u8, u8) {
    const BASIC: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (128, 0, 0),
        (0, 128, 0),
        (128, 128, 0),
        (0, 0, 128),
        (128, 0, 128),
        (0, 128, 128),
        (192, 192, 192),
        (128, 128, 128),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (0, 0, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match index {
        0..=15 => BASIC[index as usize],
        16..=231 => {
            let cube = (index - 16) as usize;
            (LEVELS[cube / 36], LEVELS[cube / 6 % 6], LEVELS[cube % 6])
        }
        _ => {
            let gray = (index - 232) * 10 + 8;
            (gray, gray, gray)
        }
    }
}

fn light_background(value: &str) -> bool {
    let Some(index) = value
        .rsplit(';')
        .next()
        .and_then(|n| n.trim().parse::<u8>().ok())
    else {
        return false;
    };
    let (r, g, b) = xterm(index);
    2126 * u32::from(r) + 7152 * u32::from(g) + 722 * u32::from(b) >= 165 * 10_000
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub depth: Depth,
    pub unicode: bool,
    pub(crate) palette: Palette,
}

/// Whether the locale's character set is UTF-8.
fn utf8_locale() -> bool {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|value| !value.is_empty())
        .is_some_and(|value| {
            let value = value.to_string_lossy().to_ascii_lowercase();
            value.contains("utf-8") || value.contains("utf8")
        })
}

impl Theme {
    /// No colour, with the locale's glyphs: for logs and pipes.
    pub fn plain() -> Self {
        Self {
            depth: Depth::None,
            unicode: utf8_locale(),
            palette: Palette::Dark,
        }
    }

    /// What a stream that is (`tty`) or is not a terminal can show.
    pub fn detect(tty: bool) -> Self {
        let env = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let choice = SETTINGS
            .get()
            .map_or(ColorChoice::Auto, |settings| settings.choice);
        let force = env("CLICOLOR_FORCE").is_some_and(|s| s != "0");
        let coloured = match choice {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => {
                force
                    || (tty
                        && env("NO_COLOR").is_none()
                        && env("CLICOLOR").is_none_or(|s| s != "0")
                        && env("TERM").is_none_or(|term| term != "dumb"))
            }
        };
        let depth = if !coloured {
            Depth::None
        } else if env("COLORTERM").is_some_and(|value| {
            let value = value.to_string_lossy();
            value == "truecolor" || value == "24bit"
        }) {
            Depth::TrueColor
        } else {
            Depth::Ansi256
        };
        Self {
            depth,
            unicode: utf8_locale(),
            palette: if std::env::var("COLORFGBG").is_ok_and(|s| light_background(&s)) {
                Palette::Light
            } else {
                Palette::Dark
            },
        }
    }

    fn swatch(&self, role: Role) -> Swatch {
        SETTINGS
            .get()
            .and_then(|s| s.overrides[role as usize])
            .unwrap_or_else(|| role.colour(self.palette))
    }

    pub fn tui_colour(&self, role: Role) -> Option<ratatui::style::Color> {
        use ratatui::style::Color;
        let ((r, g, b), index) = self.swatch(role);
        match self.depth {
            Depth::None => None,
            Depth::Ansi256 => Some(Color::Indexed(index)),
            Depth::TrueColor => Some(Color::Rgb(r, g, b)),
        }
    }

    fn start(&self, role: Role, bold: bool) -> Option<String> {
        let ((r, g, b), index) = self.swatch(role);
        let bold = if bold || role == Role::Strong {
            "1;"
        } else {
            ""
        };
        match self.depth {
            Depth::None => None,
            Depth::TrueColor => Some(format!("\x1b[{bold}38;2;{r};{g};{b}m")),
            Depth::Ansi256 => Some(format!("\x1b[{bold}38;5;{index}m")),
        }
    }

    /// `text` in `role`'s colour.
    pub fn paint(&self, role: Role, text: &str) -> String {
        self.style(role, false, text)
    }

    /// `text` in `role`'s colour, bold.
    pub fn bold(&self, role: Role, text: &str) -> String {
        self.style(role, true, text)
    }

    fn style(&self, role: Role, bold: bool, text: &str) -> String {
        match self.start(role, bold) {
            Some(start) if !text.is_empty() => format!("{start}{text}\x1b[0m"),
            _ => text.to_owned(),
        }
    }

    fn glyph(&self, unicode: &'static str, ascii: &'static str) -> &'static str {
        if self.unicode { unicode } else { ascii }
    }

    /// Joins fields: ` · `.
    pub fn separator(&self) -> String {
        format!(" {} ", self.paint(Role::Muted, self.glyph("·", "|")))
    }

    pub fn arrow(&self) -> &'static str {
        self.glyph("→", "->")
    }

    pub fn check(&self) -> &'static str {
        self.glyph("✓", "+")
    }

    pub fn failed(&self) -> &'static str {
        self.glyph("×", "x")
    }

    pub fn ellipsis(&self) -> &'static str {
        self.glyph("…", "~")
    }

    /// Frame `n` of the spinner.
    pub fn spinner(&self, n: usize) -> &'static str {
        const BRAILLE: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        const ASCII: [&str; 4] = ["|", "/", "-", "\\"];
        if self.unicode {
            BRAILLE[n % BRAILLE.len()]
        } else {
            ASCII[n % ASCII.len()]
        }
    }

    /// A bar `width` cells wide, `fraction` of it filled in `fill`: heavy
    /// lines, a half cell at the edge, and a thin grey track. The two
    /// parts differ by shape even without colour.
    pub fn bar(&self, fraction: f64, width: usize, fill: Role) -> String {
        let cells = fraction.clamp(0.0, 1.0) * width as f64;
        let full = (cells as usize).min(width);
        let half = full < width && cells - full as f64 >= 0.5;
        let rest = width - full - usize::from(half);
        let mut done = self.glyph("━", "#").repeat(full);
        if half {
            done.push_str(self.glyph("╸", ">"));
        }
        let track = self.glyph("─", "-");
        format!(
            "{}{}",
            self.paint(fill, &done),
            self.paint(Role::Track, &track.repeat(rest))
        )
    }

    /// The tail of `text` that fits in `width` columns, after an ellipsis
    /// when it is cut, so that a path keeps its file name.
    pub fn fit_left(&self, text: &str, width: usize) -> String {
        if measure_text_width(text) <= width {
            return text.to_owned();
        }
        if width == 0 {
            return String::new();
        }
        let ellipsis = self.ellipsis();
        let room = width.saturating_sub(measure_text_width(ellipsis));
        let mut tail: Vec<char> = Vec::new();
        let mut used = 0;
        for c in text.chars().rev() {
            let w = measure_text_width(c.encode_utf8(&mut [0; 4]));
            if used + w > room {
                break;
            }
            used += w;
            tail.push(c);
        }
        let tail: String = tail.into_iter().rev().collect();
        format!("{ellipsis}{tail}")
    }

    /// An error in pip's layout: `error: code`, then the message with its
    /// causes under `×`, `│` and `╰─>`.
    pub fn error(&self, code: &str, layers: &[String], hint: Option<&str>) -> String {
        let accent = |text: &str| self.paint(Role::Accent, text);
        let mut out = format!(
            "{} {}\n",
            self.bold(Role::Accent, "error:"),
            self.bold(Role::Strong, code)
        );
        let Some((first, rest)) = layers.split_first() else {
            return out;
        };
        out.push('\n');
        let indent = |text: &str, by: &str| text.replace('\n', &format!("\n{by}"));
        out.push_str(&format!(
            "{} {}\n",
            accent(self.glyph("×", "x")),
            indent(first, "  ")
        ));
        if let Some((last, middle)) = rest.split_last() {
            for layer in middle {
                out.push_str(&format!(
                    "{} {}\n",
                    accent(self.glyph("│", "|")),
                    indent(layer, "  ")
                ));
            }
            out.push_str(&format!(
                "{} {}\n",
                accent(self.glyph("╰─>", "`->")),
                indent(last, "    ")
            ));
        }
        if let Some(hint) = hint {
            out.push_str(&format!("\n{} {hint}\n", self.bold(Role::Muted, "hint:")));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(depth: Depth, unicode: bool) -> Theme {
        Theme {
            depth,
            unicode,
            palette: Palette::Dark,
        }
    }

    #[test]
    fn both_palettes_meet_the_text_contrast_target_in_rgb_and_256_color() {
        fn luminance(rgb: (u8, u8, u8)) -> f64 {
            let linear = |c: u8| {
                let s = f64::from(c) / 255.0;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(rgb.0) + 0.7152 * linear(rgb.1) + 0.0722 * linear(rgb.2)
        }
        for (palette, bg) in [
            (Palette::Dark, (17, 17, 17)),
            (Palette::Light, (255, 255, 255)),
        ] {
            let background = luminance(bg);
            for role in Role::ALL.into_iter().filter(|&role| role != Role::Track) {
                let (rgb, indexed) = role.colour(palette);
                for foreground in [luminance(rgb), luminance(xterm(indexed))] {
                    let contrast =
                        (foreground.max(background) + 0.05) / (foreground.min(background) + 0.05);
                    assert!(contrast >= 4.5, "{palette:?} {role:?}: {contrast:.2}:1");
                }
            }
        }
        assert!(light_background("0;default;15"));
        assert!(!light_background("15;0"));
        let colors = parse_overrides("accent=#123456,ignored=7:track=245,muted=bogus");
        assert_eq!(colors[Role::Accent as usize].unwrap().0, (18, 52, 86));
        assert_eq!(colors[Role::Track as usize], Some((xterm(245), 245)));
        assert!(colors[Role::Muted as usize].is_none());
    }

    #[test]
    fn bars_fill_in_half_cells_and_keep_their_width() {
        let plain = theme(Depth::None, true);
        assert_eq!(plain.bar(0.0, 4, Role::Accent), "────");
        assert_eq!(plain.bar(0.5, 4, Role::Accent), "━━──");
        assert_eq!(plain.bar(0.625, 4, Role::Accent), "━━╸─");
        assert_eq!(plain.bar(1.0, 4, Role::Accent), "━━━━");
        assert_eq!(plain.bar(7.0, 4, Role::Accent), "━━━━");
        assert_eq!(
            theme(Depth::None, false).bar(0.625, 4, Role::Accent),
            "##>-"
        );
        let colour = theme(Depth::TrueColor, true).bar(0.5, 4, Role::Accent);
        assert_eq!(
            colour,
            "\x1b[38;2;251;113;133m━━\x1b[0m\x1b[38;2;75;75;75m──\x1b[0m"
        );
        assert_eq!(measure_text_width(&colour), 4);
        assert!(
            theme(Depth::Ansi256, true)
                .bar(1.0, 2, Role::Done)
                .contains("38;5;78")
        );
    }

    #[test]
    fn long_paths_keep_their_end() {
        let t = theme(Depth::None, true);
        assert_eq!(
            t.fit_left("project/data/server.log", 40),
            "project/data/server.log"
        );
        assert_eq!(t.fit_left("project/data/server.log", 12), "…/server.log");
        assert_eq!(measure_text_width(&t.fit_left("漢字漢字漢字.txt", 7)), 7);
        assert_eq!(theme(Depth::None, false).fit_left("abcdef", 4), "~def");
    }

    #[test]
    fn errors_read_like_pip() {
        let t = theme(Depth::None, true);
        assert_eq!(
            t.error("io", &["opening x.zip".into(), "No such file".into()], None),
            "error: io\n\n× opening x.zip\n╰─> No such file\n"
        );
        assert_eq!(
            t.error("corrupt", &["a".into(), "b".into(), "c\nd".into()], None),
            "error: corrupt\n\n× a\n│ b\n╰─> c\n    d\n"
        );
        assert_eq!(
            t.error("conflict", &["exists".into()], Some("Use --overwrite.")),
            "error: conflict\n\n× exists\n\nhint: Use --overwrite.\n"
        );
        let coloured = theme(Depth::Ansi256, true).error("io", &["x".into()], None);
        assert!(coloured.starts_with("\x1b[1;38;5;210merror:\x1b[0m \x1b[1;38;5;255mio\x1b[0m"));
    }
}
