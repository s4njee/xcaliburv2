//! Colour depth and how colours are written: 24-bit, the 256 of xterm, or the 16 basic ones.

use std::str::FromStr;

/// A 24-bit colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// `#rrggbb`, or an xterm-256 index such as `203`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some(hex) = text.strip_prefix('#') {
            if hex.len() != 6 {
                return None;
            }
            let value = u32::from_str_radix(hex, 16).ok()?;
            return Some(Self((value >> 16) as u8, (value >> 8) as u8, value as u8));
        }
        text.parse::<u8>().ok().map(xterm)
    }

    /// The colour `amount` of the way from `self` to `to` (0 is `self`, 1 is `to`).
    pub fn blend(self, to: Rgb, amount: f32) -> Rgb {
        let mix = |a: u8, b: u8| {
            (f32::from(a) + (f32::from(b) - f32::from(a)) * amount.clamp(0.0, 1.0)).round() as u8
        };
        Rgb(mix(self.0, to.0), mix(self.1, to.1), mix(self.2, to.2))
    }

    /// Relative luminance (WCAG 2), for contrast checks.
    pub fn luminance(self) -> f64 {
        let linear = |c: u8| {
            let s = f64::from(c) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.0) + 0.7152 * linear(self.1) + 0.0722 * linear(self.2)
    }

    /// The contrast ratio between two colours (WCAG 2), from 1 to 21.
    pub fn contrast(self, other: Rgb) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

/// How many colours a stream takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Depth {
    /// No colour: a pipe, `NO_COLOR`, `TERM=dumb` or `--color=never`.
    None,
    /// The 16 basic colours: a terminal that claims nothing more.
    Basic,
    /// The 256 of xterm-256color.
    Ansi256,
    /// 24-bit colour, where `COLORTERM` says so.
    TrueColor,
}

/// `--color=auto|always|never`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColorChoice {
    #[default]
    Auto,
    Always,
    Never,
}

impl FromStr for ColorChoice {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        match text {
            "auto" => Ok(Self::Auto),
            "always" => Ok(Self::Always),
            "never" => Ok(Self::Never),
            other => Err(format!(
                "unknown colour choice {other:?}: use auto, always or never"
            )),
        }
    }
}

/// Reads the environment; tests pass their own.
pub trait Env {
    fn var(&self, name: &str) -> Option<String>;
}

/// The process environment.
pub struct ProcessEnv;

impl Env for ProcessEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
    }
}

impl<F: Fn(&str) -> Option<String>> Env for F {
    fn var(&self, name: &str) -> Option<String> {
        self(name)
    }
}

impl Depth {
    /// What a stream that is (`tty`) or is not a terminal can show, after `choice` and the
    /// environment: `CLICOLOR_FORCE` forces colour, `NO_COLOR`, `CLICOLOR=0` and `TERM=dumb`
    /// turn it off; `COLORTERM=truecolor` (or `24bit`) gives 24-bit colour, a `TERM` naming 256
    /// colours (or none at all, with colour forced) the xterm 256, anything else the basic 16.
    pub fn detect(tty: bool, choice: ColorChoice, env: &impl Env) -> Depth {
        let set = |name| env.var(name).filter(|value| !value.is_empty());
        let coloured = match choice {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => {
                set("CLICOLOR_FORCE").is_some_and(|value| value != "0")
                    || (tty
                        && set("NO_COLOR").is_none()
                        && set("CLICOLOR").is_none_or(|value| value != "0")
                        && set("TERM").is_none_or(|term| term != "dumb"))
            }
        };
        if !coloured {
            return Depth::None;
        }
        let colorterm = set("COLORTERM").unwrap_or_default().to_ascii_lowercase();
        if colorterm == "truecolor" || colorterm == "24bit" {
            return Depth::TrueColor;
        }
        match set("TERM") {
            Some(term) if term.contains("256") || term.contains("direct") => Depth::Ansi256,
            // Forced colour with no TERM (a CI log, say) gets the 256; the 16 only where a
            // terminal names itself and claims no more.
            None => Depth::Ansi256,
            Some(_) => Depth::Basic,
        }
    }

    /// The SGR parameters that set the foreground to `rgb` (`None` without colour).
    pub fn foreground(self, rgb: Rgb) -> Option<String> {
        match self {
            Depth::None => None,
            Depth::Basic => Some(nearest_basic(rgb).to_string()),
            Depth::Ansi256 => Some(format!("38;5;{}", nearest_256(rgb))),
            Depth::TrueColor => Some(format!("38;2;{};{};{}", rgb.0, rgb.1, rgb.2)),
        }
    }
}

/// The colour of xterm-256 index `index`.
pub fn xterm(index: u8) -> Rgb {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match index {
        0..=15 => {
            let (r, g, b) = BASIC[usize::from(index)];
            Rgb(r, g, b)
        }
        16..=231 => {
            let cube = usize::from(index - 16);
            Rgb(LEVELS[cube / 36], LEVELS[cube / 6 % 6], LEVELS[cube % 6])
        }
        _ => {
            let grey = (index - 232) * 10 + 8;
            Rgb(grey, grey, grey)
        }
    }
}

/// xterm's 16 basic colours.
const BASIC: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (205, 0, 0),
    (0, 205, 0),
    (205, 205, 0),
    (0, 0, 238),
    (205, 0, 205),
    (0, 205, 205),
    (229, 229, 229),
    (127, 127, 127),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (92, 92, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

fn distance(a: Rgb, b: Rgb) -> u32 {
    let d = |x: u8, y: u8| u32::from(x.abs_diff(y)).pow(2);
    d(a.0, b.0) + d(a.1, b.1) + d(a.2, b.2)
}

/// The xterm-256 index nearest `rgb`, from the 6x6x6 cube or the grey ramp (never the basic
/// 16, whose look each terminal chooses).
pub fn nearest_256(rgb: Rgb) -> u8 {
    (16..=255)
        .min_by_key(|&index| distance(rgb, xterm(index)))
        .unwrap_or(16)
}

/// The SGR code of the basic colour that reads as `rgb`: chosen by hue, since each terminal
/// draws the basic 16 its own way. Bright (90–97) where `rgb` is light. A grey takes bright
/// black (90); near-white and near-black take the terminal's own text colour (39), as plain
/// white or black vanish on one background or the other.
pub fn nearest_basic(rgb: Rgb) -> u8 {
    let (r, g, b) = (i32::from(rgb.0), i32::from(rgb.1), i32::from(rgb.2));
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    if max - min < 40 {
        return if (50..=200).contains(&max) { 90 } else { 39 };
    }
    let chroma = f64::from(max - min);
    let hue = if max == r {
        60.0 * (f64::from(g - b) / chroma).rem_euclid(6.0)
    } else if max == g {
        60.0 * (f64::from(b - r) / chroma + 2.0)
    } else {
        60.0 * (f64::from(r - g) / chroma + 4.0)
    };
    // red, yellow, green, cyan, blue, magenta: SGR 31, 33, 32, 36, 34, 35.
    let code = match ((hue + 30.0) / 60.0) as u32 % 6 {
        0 => 1,
        1 => 3,
        2 => 2,
        3 => 6,
        4 => 4,
        _ => 5,
    };
    if max >= 200 { 90 + code } else { 30 + code }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        }
    }

    #[test]
    fn depth_follows_the_choice_and_the_environment() {
        let term = [("TERM", "xterm-256color")];
        assert_eq!(
            Depth::detect(true, ColorChoice::Auto, &env(&term)),
            Depth::Ansi256
        );
        assert_eq!(
            Depth::detect(false, ColorChoice::Auto, &env(&term)),
            Depth::None
        );
        assert_eq!(
            Depth::detect(false, ColorChoice::Always, &env(&term)),
            Depth::Ansi256
        );
        assert_eq!(
            Depth::detect(true, ColorChoice::Never, &env(&term)),
            Depth::None
        );
        let no_color = [("TERM", "xterm-256color"), ("NO_COLOR", "1")];
        assert_eq!(
            Depth::detect(true, ColorChoice::Auto, &env(&no_color)),
            Depth::None
        );
        // An empty NO_COLOR is unset, as no-color.org says.
        let empty = [("TERM", "xterm-256color"), ("NO_COLOR", "")];
        assert_eq!(
            Depth::detect(true, ColorChoice::Auto, &env(&empty)),
            Depth::Ansi256
        );
        assert_eq!(
            Depth::detect(true, ColorChoice::Auto, &env(&[("TERM", "dumb")])),
            Depth::None
        );
        assert_eq!(
            Depth::detect(
                true,
                ColorChoice::Auto,
                &env(&[("TERM", "dumb"), ("CLICOLOR", "0")])
            ),
            Depth::None
        );
        assert_eq!(
            Depth::detect(false, ColorChoice::Auto, &env(&[("CLICOLOR_FORCE", "1")])),
            Depth::Ansi256
        );
        assert_eq!(
            Depth::detect(true, ColorChoice::Auto, &env(&[("TERM", "xterm")])),
            Depth::Basic
        );
        let truecolor = [("TERM", "xterm"), ("COLORTERM", "truecolor")];
        assert_eq!(
            Depth::detect(true, ColorChoice::Auto, &env(&truecolor)),
            Depth::TrueColor
        );
    }

    #[test]
    fn colours_are_written_at_every_depth() {
        let crimson = Rgb(220, 20, 60);
        assert_eq!(
            Depth::TrueColor.foreground(crimson).unwrap(),
            "38;2;220;20;60"
        );
        assert_eq!(Depth::Ansi256.foreground(crimson).unwrap(), "38;5;161");
        assert_eq!(Depth::Basic.foreground(crimson).unwrap(), "91");
        assert_eq!(nearest_basic(Rgb(176, 16, 48)), 31);
        assert_eq!(nearest_basic(Rgb(0, 105, 126)), 36);
        assert_eq!(nearest_basic(Rgb(238, 238, 238)), 39);
        assert_eq!(Depth::None.foreground(crimson), None);
        assert_eq!(nearest_basic(Rgb(75, 75, 75)), 90);
        assert_eq!(nearest_basic(Rgb(94, 203, 119)), 92);
        assert_eq!(nearest_basic(Rgb(255, 176, 32)), 93);
        assert_eq!(nearest_256(Rgb(238, 238, 238)), 255);
    }

    #[test]
    fn colours_parse_from_hex_or_an_index() {
        assert_eq!(Rgb::parse("#123456"), Some(Rgb(0x12, 0x34, 0x56)));
        assert_eq!(Rgb::parse("245"), Some(xterm(245)));
        assert_eq!(Rgb::parse("#12345"), None);
        assert_eq!(Rgb::parse("crimson"), None);
        assert_eq!(Rgb(0, 0, 0).blend(Rgb(200, 100, 50), 0.5), Rgb(100, 50, 25));
        assert!((Rgb(0, 0, 0).contrast(Rgb(255, 255, 255)) - 21.0).abs() < 0.01);
    }
}
