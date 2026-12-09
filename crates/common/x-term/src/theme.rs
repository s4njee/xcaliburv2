//! What each piece of text is, and its colour.
//!
//! The suite's look (plan.md §5.2): a crimson bar (`#DC143C`) while work runs, green when it is
//! done, a grey track, sizes in green, times in cyan, secondary text in grey. Text colours keep
//! a contrast of at least 4.5:1 on their background, so text in the accent is a lighter crimson
//! than the bar on a dark background. Glyphs fall back to ASCII outside a UTF-8 locale.
//!
//! Every colour can be configured. A theme starts from its palette, then takes
//! `XCAL_COLORS` (for the whole suite), then the tool's own variable (`XC_COLORS`,
//! `XS_COLORS`), then anything the tool passes to [`Theme::with_colors`] from its
//! configuration. Each is a list such as `bar=#ff2052,size=214,track=#333333`: a role name, then
//! `#rrggbb` or an xterm-256 index. `XCAL_THEME=light` or `dark` overrides the palette that
//! `COLORFGBG` suggests.

use crate::color::{ColorChoice, Depth, Env, ProcessEnv, Rgb, xterm};
use crate::text::width;

/// What a piece of text is, which decides its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    /// Work in progress: the spinner, the verb of a running job.
    Accent,
    /// The filled part of a running bar.
    Bar,
    /// Finished work: a full bar, `✓`, the verb of a finished job.
    Done,
    /// The unfilled part of a bar.
    Track,
    /// Secondary text: labels, separators, counts beside the main figures.
    Muted,
    /// Byte counts.
    Size,
    /// Speeds.
    Rate,
    /// Elapsed and remaining times.
    Time,
    /// The percentage.
    Percent,
    /// Bold text in the text colour.
    Strong,
    /// Errors.
    Error,
    /// Warnings.
    Warning,
}

impl Role {
    pub const ALL: [Role; 12] = [
        Role::Accent,
        Role::Bar,
        Role::Done,
        Role::Track,
        Role::Muted,
        Role::Size,
        Role::Rate,
        Role::Time,
        Role::Percent,
        Role::Strong,
        Role::Error,
        Role::Warning,
    ];

    /// The name used in `XCAL_COLORS`.
    pub fn name(self) -> &'static str {
        match self {
            Role::Accent => "accent",
            Role::Bar => "bar",
            Role::Done => "done",
            Role::Track => "track",
            Role::Muted => "muted",
            Role::Size => "size",
            Role::Rate => "rate",
            Role::Time => "time",
            Role::Percent => "percent",
            Role::Strong => "strong",
            Role::Error => "error",
            Role::Warning => "warning",
        }
    }

    pub fn from_name(name: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|role| role.name() == name)
    }

    /// Whether the role is read as text, and so must keep its contrast. A bar's cells are not.
    pub fn is_text(self) -> bool {
        !matches!(self, Role::Bar | Role::Track)
    }

    /// Whether the role is drawn bold.
    pub fn is_bold(self) -> bool {
        matches!(self, Role::Strong | Role::Error)
    }
}

/// A dark or a light terminal background.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Palette {
    #[default]
    Dark,
    Light,
}

impl Palette {
    /// The background the palette is designed against, for contrast checks.
    pub fn background(self) -> Rgb {
        match self {
            Palette::Dark => Rgb(17, 17, 17),
            Palette::Light => Rgb(255, 255, 255),
        }
    }

    /// The suite's colour for `role` on this background.
    pub fn color(self, role: Role) -> Rgb {
        palette_color(self, role)
    }

    /// `light` or `dark` from `XCAL_THEME`, else what `COLORFGBG`'s background suggests.
    pub fn detect(env: &impl Env) -> Palette {
        match env.var("XCAL_THEME").as_deref().map(str::trim) {
            Some("light") => return Palette::Light,
            Some("dark") => return Palette::Dark,
            _ => {}
        }
        let light = env.var("COLORFGBG").is_some_and(|value| {
            value
                .rsplit(';')
                .next()
                .and_then(|n| n.trim().parse::<u8>().ok())
                .is_some_and(|index| {
                    let Rgb(r, g, b) = xterm(index);
                    2126 * u32::from(r) + 7152 * u32::from(g) + 722 * u32::from(b) >= 165 * 10_000
                })
        });
        if light { Palette::Light } else { Palette::Dark }
    }
}

/// The colours, glyphs and layout pieces for one stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub depth: Depth,
    pub unicode: bool,
    pub palette: Palette,
    colors: [Rgb; Role::ALL.len()],
}

/// Whether the locale's character set is UTF-8.
pub fn utf8_locale(env: &impl Env) -> bool {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .filter_map(|name| env.var(name))
        .find(|value| !value.is_empty())
        .is_some_and(|value| {
            let value = value.to_ascii_lowercase();
            value.contains("utf-8") || value.contains("utf8")
        })
}

impl Theme {
    /// A theme with `palette`'s colours and nothing configured.
    pub const fn new(depth: Depth, unicode: bool, palette: Palette) -> Theme {
        let mut colors = [Rgb(0, 0, 0); Role::ALL.len()];
        let mut i = 0;
        while i < Role::ALL.len() {
            colors[i] = palette_color(palette, Role::ALL[i]);
            i += 1;
        }
        Theme {
            depth,
            unicode,
            palette,
            colors,
        }
    }

    /// No colour, with `unicode` glyphs or ASCII: for logs and tests.
    pub const fn plain(unicode: bool) -> Theme {
        Theme::new(Depth::None, unicode, Palette::Dark)
    }

    /// What a stream that is (`tty`) or is not a terminal shows, from the process
    /// environment. `tool_colors` names the tool's own colour variable, such as `XC_COLORS`.
    pub fn detect(tty: bool, choice: ColorChoice, tool_colors: Option<&str>) -> Theme {
        Theme::detect_in(tty, choice, tool_colors, &ProcessEnv)
    }

    /// [`Theme::detect`] in the environment `env`.
    pub fn detect_in(
        tty: bool,
        choice: ColorChoice,
        tool_colors: Option<&str>,
        env: &impl Env,
    ) -> Theme {
        let mut theme = Theme::new(
            Depth::detect(tty, choice, env),
            utf8_locale(env),
            Palette::detect(env),
        );
        for name in std::iter::once("XCAL_COLORS").chain(tool_colors) {
            if let Some(spec) = env.var(name) {
                theme = theme.with_colors(&spec);
            }
        }
        theme
    }

    /// The theme with the colours `spec` sets (`bar=#ff2052,size=214`). Unknown roles and
    /// colours that do not parse are skipped, so a typo never stops a tool.
    pub fn with_colors(mut self, spec: &str) -> Theme {
        for (key, value) in spec
            .split([',', ':'])
            .filter_map(|item| item.split_once('='))
        {
            if let (Some(role), Some(rgb)) = (Role::from_name(key.trim()), Rgb::parse(value)) {
                self.colors[role as usize] = rgb;
            }
        }
        self
    }

    /// The theme with `role` drawn in `rgb`.
    pub fn with_color(mut self, role: Role, rgb: Rgb) -> Theme {
        self.colors[role as usize] = rgb;
        self
    }

    /// `role`'s colour.
    pub fn color(&self, role: Role) -> Rgb {
        self.colors[role as usize]
    }

    /// Whether anything is coloured.
    pub fn colored(&self) -> bool {
        self.depth != Depth::None
    }

    /// The SGR parameters for `rgb`, bold if asked (`None` without colour).
    pub fn sgr_rgb(&self, rgb: Rgb, bold: bool) -> Option<String> {
        let color = self.depth.foreground(rgb)?;
        Some(if bold { format!("1;{color}") } else { color })
    }

    /// The SGR parameters for `role`, bold where the role is or `bold` asks.
    pub fn sgr(&self, role: Role, bold: bool) -> Option<String> {
        self.sgr_rgb(self.color(role), bold || role.is_bold())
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
        match self.sgr(role, bold) {
            Some(sgr) if !text.is_empty() => format!("\x1b[{sgr}m{text}\x1b[0m"),
            _ => text.to_owned(),
        }
    }

    /// `unicode`, or `ascii` outside a UTF-8 locale.
    pub fn glyph(&self, unicode: &'static str, ascii: &'static str) -> &'static str {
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

    /// A bar `width` cells wide, `fraction` of it filled in `fill` ([`Role::Bar`] while work
    /// runs, [`Role::Done`] when it is done): heavy lines, a half cell at the edge, and a thin
    /// grey track. The two parts differ by shape even without colour (`━━╸──`, `##>--`).
    pub fn bar(&self, fraction: f64, width: usize, fill: Role) -> String {
        let (done, track) = self.bar_parts(fraction, width);
        format!(
            "{}{}",
            self.paint(fill, &done),
            self.paint(Role::Track, &track)
        )
    }

    /// The filled and the unfilled text of [`Theme::bar`], uncoloured.
    pub fn bar_parts(&self, fraction: f64, width: usize) -> (String, String) {
        let cells = fraction.clamp(0.0, 1.0) * width as f64;
        let full = (cells as usize).min(width);
        let half = full < width && cells - full as f64 >= 0.5;
        let rest = width - full - usize::from(half);
        let mut done = self.glyph("━", "#").repeat(full);
        if half {
            done.push_str(self.glyph("╸", ">"));
        }
        (done, self.glyph("─", "-").repeat(rest))
    }

    /// The tail of `text` that fits in `columns`, after an ellipsis when it is cut, so that a
    /// path keeps its file name.
    pub fn fit_left(&self, text: &str, columns: usize) -> String {
        crate::text::fit_left(text, columns, self.ellipsis())
    }

    /// An error in pip's layout: `error: code`, then the message with its causes under `×`,
    /// `│` and `╰─>`, and an optional hint.
    pub fn error(&self, code: &str, layers: &[String], hint: Option<&str>) -> String {
        let mark = |text: &str| self.paint(Role::Error, text);
        let mut out = format!(
            "{} {}\n",
            self.bold(Role::Error, "error:"),
            self.bold(Role::Strong, code)
        );
        let Some((first, rest)) = layers.split_first() else {
            return out;
        };
        out.push('\n');
        let indent = |text: &str, by: &str| text.replace('\n', &format!("\n{by}"));
        out.push_str(&format!(
            "{} {}\n",
            mark(self.glyph("×", "x")),
            indent(first, "  ")
        ));
        if let Some((last, middle)) = rest.split_last() {
            for layer in middle {
                out.push_str(&format!(
                    "{} {}\n",
                    mark(self.glyph("│", "|")),
                    indent(layer, "  ")
                ));
            }
            out.push_str(&format!(
                "{} {}\n",
                mark(self.glyph("╰─>", "`->")),
                indent(last, "    ")
            ));
        }
        if let Some(hint) = hint {
            out.push_str(&format!("\n{} {hint}\n", self.bold(Role::Muted, "hint:")));
        }
        out
    }

    /// `warning: message`, as every tool prints one.
    pub fn warning(&self, message: &str) -> String {
        format!("{} {message}", self.bold(Role::Warning, "warning:"))
    }

    /// The width of `text` on screen, colour codes left out.
    pub fn width(&self, text: &str) -> usize {
        width(text)
    }
}

const fn palette_color(palette: Palette, role: Role) -> Rgb {
    // A const fn, so `Theme::plain` can make constants.
    match palette {
        Palette::Dark => match role {
            Role::Accent | Role::Rate | Role::Error => Rgb(255, 84, 112),
            Role::Bar => Rgb(220, 20, 60),
            Role::Done | Role::Size => Rgb(94, 203, 119),
            Role::Track => Rgb(75, 75, 75),
            Role::Muted => Rgb(158, 158, 158),
            Role::Time => Rgb(34, 211, 238),
            Role::Percent | Role::Strong => Rgb(238, 238, 238),
            Role::Warning => Rgb(255, 176, 32),
        },
        Palette::Light => match role {
            Role::Accent | Role::Rate | Role::Error => Rgb(176, 16, 48),
            Role::Bar => Rgb(220, 20, 60),
            Role::Done | Role::Size => Rgb(26, 111, 52),
            Role::Track => Rgb(220, 220, 220),
            Role::Muted => Rgb(86, 86, 86),
            Role::Time => Rgb(0, 105, 126),
            Role::Percent | Role::Strong => Rgb(28, 28, 28),
            Role::Warning => Rgb(138, 80, 0),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::nearest_256;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        }
    }

    #[test]
    fn the_running_bar_is_crimson_and_turns_green() {
        let theme = Theme::new(Depth::TrueColor, true, Palette::Dark);
        assert_eq!(theme.color(Role::Bar), Rgb(0xDC, 0x14, 0x3C));
        assert_eq!(
            theme.bar(0.5, 4, Role::Bar),
            "\x1b[38;2;220;20;60m━━\x1b[0m\x1b[38;2;75;75;75m──\x1b[0m"
        );
        assert!(
            theme
                .bar(1.0, 2, Role::Done)
                .starts_with("\x1b[38;2;94;203;119m")
        );
        assert_eq!(Palette::Light.color(Role::Bar), Rgb(0xDC, 0x14, 0x3C));
    }

    #[test]
    fn text_colours_keep_their_contrast_in_rgb_and_256_colours() {
        for palette in [Palette::Dark, Palette::Light] {
            for role in Role::ALL.into_iter().filter(|role| role.is_text()) {
                let rgb = palette.color(role);
                for shown in [rgb, xterm(nearest_256(rgb))] {
                    let contrast = shown.contrast(palette.background());
                    assert!(
                        contrast >= 4.5,
                        "{palette:?} {role:?} {shown:?}: {contrast:.2}:1"
                    );
                }
            }
            // The bar is not text, but must still stand out from its track.
            assert!(
                palette
                    .color(Role::Bar)
                    .contrast(palette.color(Role::Track))
                    >= 1.5,
                "{palette:?}"
            );
        }
    }

    #[test]
    fn colours_are_configured_suite_wide_then_per_tool() {
        let vars = [
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("XCAL_COLORS", "bar=#ff2052,size=#ffaa00,nonsense=#000000"),
            ("XS_COLORS", "size=#00ff00:track=bogus"),
        ];
        let theme = Theme::detect_in(true, ColorChoice::Auto, Some("XS_COLORS"), &env(&vars));
        assert_eq!(theme.color(Role::Bar), Rgb(0xff, 0x20, 0x52));
        assert_eq!(theme.color(Role::Size), Rgb(0, 0xff, 0));
        assert_eq!(theme.color(Role::Track), Palette::Dark.color(Role::Track));
        assert_eq!(theme.depth, Depth::TrueColor);
        let other = Theme::detect_in(true, ColorChoice::Auto, Some("XC_COLORS"), &env(&vars));
        assert_eq!(other.color(Role::Size), Rgb(0xff, 0xaa, 0));
        assert_eq!(
            theme.with_color(Role::Time, Rgb(1, 2, 3)).color(Role::Time),
            Rgb(1, 2, 3)
        );
        assert_eq!(
            Theme::plain(true).with_colors("time=244").color(Role::Time),
            xterm(244)
        );
    }

    #[test]
    fn the_palette_follows_xcal_theme_then_colorfgbg() {
        assert_eq!(
            Palette::detect(&env(&[("COLORFGBG", "0;default;15")])),
            Palette::Light
        );
        assert_eq!(
            Palette::detect(&env(&[("COLORFGBG", "15;0")])),
            Palette::Dark
        );
        assert_eq!(
            Palette::detect(&env(&[("COLORFGBG", "15;0"), ("XCAL_THEME", "light")])),
            Palette::Light
        );
        assert_eq!(Palette::detect(&env(&[])), Palette::Dark);
    }

    #[test]
    fn bars_fill_in_half_cells_and_keep_their_width() {
        let plain = Theme::plain(true);
        assert_eq!(plain.bar(0.0, 4, Role::Bar), "────");
        assert_eq!(plain.bar(0.5, 4, Role::Bar), "━━──");
        assert_eq!(plain.bar(0.625, 4, Role::Bar), "━━╸─");
        assert_eq!(plain.bar(1.0, 4, Role::Bar), "━━━━");
        assert_eq!(plain.bar(7.0, 4, Role::Bar), "━━━━");
        assert_eq!(Theme::plain(false).bar(0.625, 4, Role::Bar), "##>-");
        let colored = Theme::new(Depth::Ansi256, true, Palette::Dark).bar(0.5, 4, Role::Bar);
        assert_eq!(width(&colored), 4);
    }

    #[test]
    fn errors_read_like_pip() {
        let t = Theme::plain(true);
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
        assert_eq!(
            Theme::plain(false).error("io", &["a".into(), "b".into()], None),
            "error: io\n\nx a\n`-> b\n"
        );
        assert_eq!(t.warning("skipped x"), "warning: skipped x");
    }
}
