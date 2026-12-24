use crate::config::{ColorMode, Config};
use ratatui::{
    style::{Color, Modifier, Style},
    widgets::BorderType,
};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path, sync::OnceLock};
use unicode_width::UnicodeWidthChar;

const ROLES: [&str; 13] = [
    "background",
    "text",
    "muted",
    "cpu",
    "gpu",
    "memory",
    "disk",
    "network",
    "border",
    "focused_border",
    "selected",
    "selected_text",
    "grid",
];

const USAGE_LEVELS: usize = 9;
const DARK_USAGE: [(Color, u8); USAGE_LEVELS] = [
    (Color::Rgb(89, 216, 117), 77),
    (Color::Rgb(120, 216, 99), 113),
    (Color::Rgb(156, 216, 84), 149),
    (Color::Rgb(193, 216, 74), 185),
    (Color::Rgb(238, 211, 73), 221),
    (Color::Rgb(255, 181, 72), 215),
    (Color::Rgb(255, 146, 74), 209),
    (Color::Rgb(255, 111, 82), 202),
    (Color::Rgb(255, 82, 91), 196),
];
const LIGHT_USAGE: [(Color, u8); USAGE_LEVELS] = [
    (Color::Rgb(22, 101, 52), 22),
    (Color::Rgb(51, 102, 35), 28),
    (Color::Rgb(82, 102, 22), 58),
    (Color::Rgb(113, 100, 9), 100),
    (Color::Rgb(140, 96, 0), 94),
    (Color::Rgb(157, 80, 0), 130),
    (Color::Rgb(172, 63, 8), 166),
    (Color::Rgb(182, 43, 20), 160),
    (Color::Rgb(185, 28, 28), 124),
];

fn usage_palette(mode: ColorMode, background: (u8, u8, u8)) -> [Color; USAGE_LEVELS] {
    let (r, g, b) = background;
    let brightness = 2126 * u32::from(r) + 7152 * u32::from(g) + 722 * u32::from(b);
    let palette = if brightness >= 1_500_000 {
        LIGHT_USAGE
    } else {
        DARK_USAGE
    };
    palette.map(|(rgb, indexed)| match mode {
        ColorMode::Rgb => rgb,
        ColorMode::Indexed => Color::Indexed(indexed),
        ColorMode::Mono => Color::Reset,
    })
}

/// Level zero is reserved for a reading without a usable scale.
pub(crate) fn usage_level(ratio: f64) -> u8 {
    if !ratio.is_finite() {
        return 0;
    }
    1 + ((ratio.clamp(0.0, 0.85) / 0.85) * (USAGE_LEVELS - 1) as f64) as u8
}

/// A validated color, resolved once when reading YAML, never while drawing.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(try_from = "RawColor")]
struct ColorToken {
    rgb: (u8, u8, u8),
    indexed: u8,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawColor {
    Hex(String),
    Explicit(ExplicitColor),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExplicitColor {
    rgb: String,
    indexed: u8,
}

impl TryFrom<RawColor> for ColorToken {
    type Error = String;
    fn try_from(raw: RawColor) -> Result<Self, String> {
        let (hex, indexed) = match raw {
            RawColor::Hex(hex) => (hex, None),
            RawColor::Explicit(value) => (value.rgb, Some(value.indexed)),
        };
        let digits = hex.strip_prefix('#').unwrap_or("");
        if digits.len() != 6 || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("invalid color {hex:?}: use a quoted #RRGGBB value"));
        }
        let channel = |i| u8::from_str_radix(&digits[i..i + 2], 16).unwrap();
        let rgb = (channel(0), channel(2), channel(4));
        Ok(Self {
            rgb,
            indexed: indexed.unwrap_or_else(|| nearest_index(rgb)),
        })
    }
}

// Use the stable xterm cube/grays, not the terminal-customizable ANSI slots 0–15.
fn nearest_index(rgb: (u8, u8, u8)) -> u8 {
    (16u16..=255)
        .min_by_key(|&index| {
            let candidate = if index < 232 {
                let n = index - 16;
                let levels = [0i32, 95, 135, 175, 215, 255];
                (
                    levels[(n / 36) as usize],
                    levels[((n / 6) % 6) as usize],
                    levels[(n % 6) as usize],
                )
            } else {
                let gray = 8 + (index as i32 - 232) * 10;
                (gray, gray, gray)
            };
            (rgb.0 as i32 - candidate.0).pow(2)
                + (rgb.1 as i32 - candidate.1).pow(2)
                + (rgb.2 as i32 - candidate.2).pow(2)
        })
        .unwrap() as u8
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Border {
    #[default]
    Rounded,
    Plain,
    Double,
    Thick,
}

#[derive(Clone, Copy, Debug)]
struct Glyphs {
    meter_full: char,
    meter_empty: char,
    graph_grid: char,
    selection: char,
}

impl Default for Glyphs {
    fn default() -> Self {
        Self {
            meter_full: '━',
            meter_empty: '─',
            graph_grid: '·',
            selection: '>',
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlyphPatch {
    meter_full: Option<char>,
    meter_empty: Option<char>,
    graph_grid: Option<char>,
    selection: Option<char>,
}

#[derive(Clone, Debug)]
struct Tokens {
    colors: [ColorToken; 13],
    border: Border,
    glyphs: Glyphs,
    emphasis: bool,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemePatch {
    extends: Option<String>,
    #[serde(default, deserialize_with = "unique_map")]
    colors: BTreeMap<String, ColorToken>,
    border: Option<Border>,
    emphasis: Option<bool>,
    #[serde(default)]
    glyphs: GlyphPatch,
}

impl Tokens {
    fn apply(mut self, patch: ThemePatch) -> Result<Self, String> {
        for (role, color) in patch.colors {
            let index = ROLES
                .iter()
                .position(|&r| r == role)
                .ok_or_else(|| format!("unknown color token: {role}"))?;
            self.colors[index] = color;
        }
        if let Some(border) = patch.border {
            self.border = border;
        }
        if let Some(emphasis) = patch.emphasis {
            self.emphasis = emphasis;
        }
        for (name, value, target) in [
            (
                "meter_full",
                patch.glyphs.meter_full,
                &mut self.glyphs.meter_full,
            ),
            (
                "meter_empty",
                patch.glyphs.meter_empty,
                &mut self.glyphs.meter_empty,
            ),
            (
                "graph_grid",
                patch.glyphs.graph_grid,
                &mut self.glyphs.graph_grid,
            ),
            (
                "selection",
                patch.glyphs.selection,
                &mut self.glyphs.selection,
            ),
        ] {
            if let Some(value) = value {
                if value.is_control() || value.width() != Some(1) {
                    return Err(format!("glyph {name} must be one visible terminal cell"));
                }
                *target = value;
            }
        }
        Ok(self)
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    theme: Option<String>,
    #[serde(default, deserialize_with = "unique_map")]
    themes: BTreeMap<String, ThemePatch>,
    interval: Option<f64>,
    layout: Option<crate::config::LayoutPreset>,
    columns: Option<crate::config::Columns>,
    view: Option<crate::config::ViewOptions>,
    presets: Option<BTreeMap<String, crate::config::NamedLayout>>,
    workspace: Option<crate::config::Workspace>,
    drives: Option<crate::config::Listed>,
    btop_theme: Option<std::path::PathBuf>,
}

pub fn read_yaml(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let read = || {
        let mut yaml = String::new();
        std::fs::File::open(path)
            .map_err(|e| e.to_string())?
            .take(65_537)
            .read_to_string(&mut yaml)
            .map_err(|e| e.to_string())?;
        if yaml.len() > 65_536 {
            return Err("theme YAML exceeds 64 KiB".into());
        }
        Ok(yaml)
    };
    read().map_err(|error: String| format!("{}: {error}", path.display()))
}

fn unique_map<'de, D, T>(deserializer: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Unique<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Unique<T> {
        type Value = BTreeMap<String, T>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("a mapping without duplicate keys")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut access: A,
        ) -> Result<Self::Value, A::Error> {
            let mut map = BTreeMap::new();
            while let Some((key, value)) = access.next_entry::<String, T>()? {
                if map.contains_key(&key) {
                    return Err(serde::de::Error::custom(format!("duplicate key: {key}")));
                }
                map.insert(key, value);
            }
            Ok(map)
        }
    }
    deserializer.deserialize_map(Unique(std::marker::PhantomData))
}

/// Bundled and custom themes are fully validated before entering terminal raw mode.
#[derive(Clone, Debug)]
pub struct ThemeCatalog {
    entries: Vec<(String, Tokens)>,
    selected: usize,
}

impl Default for ThemeCatalog {
    fn default() -> Self {
        static BUILTINS: OnceLock<ThemeCatalog> = OnceLock::new();
        BUILTINS
            .get_or_init(|| {
                let mut file: ThemeFile =
                    serde_yaml_ng::from_str(include_str!("../themes/xtop.yaml"))
                        .expect("valid bundled xtop YAML");
                let patch = file.themes.remove("xtop").expect("xtop theme");
                assert!(ROLES.iter().all(|role| patch.colors.contains_key(*role)));
                let tokens = Tokens {
                    colors: [ColorToken {
                        rgb: (0, 0, 0),
                        indexed: 16,
                    }; 13],
                    border: Border::default(),
                    glyphs: Glyphs::default(),
                    emphasis: true,
                }
                .apply(patch)
                .expect("valid bundled xtop tokens");
                Self {
                    entries: vec![("xtop".into(), tokens)],
                    selected: 0,
                }
                .with_yaml(include_str!("../themes/holocss.yaml"))
                .expect("valid bundled HoloCSS YAML")
            })
            .clone()
    }
}

impl ThemeCatalog {
    pub fn name(&self) -> &str {
        &self.entries[self.selected].0
    }
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(name, _)| name.as_str())
    }
    pub fn select(&mut self, name: &str) -> Result<(), String> {
        self.selected = self
            .entries
            .iter()
            .position(|(n, _)| n == name)
            .ok_or_else(|| format!("unknown theme: {name:?}; use --list-themes"))?;
        Ok(())
    }
    pub fn cycle(&mut self, backwards: bool) {
        let count = self.entries.len();
        self.selected = (self.selected + if backwards { count - 1 } else { 1 }) % count;
    }
    pub fn load(self, path: &Path) -> Result<Self, String> {
        self.with_yaml(&read_yaml(path)?)
            .map_err(|error| format!("{}: {error}", path.display()))
    }
    /// Import color assignments as data. No shell expansion or execution.
    pub fn with_btop(mut self, text: &str) -> Result<Self, String> {
        let mut patch = ThemePatch::default();
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some(rest) = line.strip_prefix("theme[") else {
                continue;
            };
            let (key, value) = rest
                .split_once("]=")
                .ok_or_else(|| format!("btop line {}: expected theme[key]=\"#RRGGBB\"", i + 1))?;
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|s| s.split_once('"').map(|(v, _)| v))
                .ok_or_else(|| format!("btop line {}: expected quoted color", i + 1))?;
            let role = match key {
                "main_bg" => "background",
                "main_fg" => "text",
                "inactive_fg" => "muted",
                "cpu_box" | "cpu_end" => "cpu",
                "gpu_box" | "gpu_end" => "gpu",
                "mem_box" | "used_end" => "memory",
                "free_end" => "disk",
                "net_box" | "download_end" => "network",
                "proc_box" => "border",
                "hi_fg" => "focused_border",
                "selected_bg" => "selected",
                "selected_fg" => "selected_text",
                "graph_text" | "div_line" => "grid",
                _ => continue,
            };
            if value.is_empty() {
                continue;
            }
            let value = if value.len() == 3 && value.starts_with('#') {
                format!("#{}{}{}", &value[1..], &value[1..], &value[1..])
            } else {
                value.into()
            };
            patch.colors.insert(
                role.into(),
                ColorToken::try_from(RawColor::Hex(value))
                    .map_err(|e| format!("btop line {}: {e}", i + 1))?,
            );
        }
        if patch.colors.is_empty() {
            return Err("No supported btop theme colors found".into());
        }
        let base = self.entries[0].1.clone().apply(patch)?;
        self.entries.retain(|(name, _)| name != "btop-import");
        self.entries.push(("btop-import".into(), base));
        self.selected = self.entries.len() - 1;
        Ok(self)
    }
    pub fn with_yaml(mut self, yaml: &str) -> Result<Self, String> {
        let file: ThemeFile = serde_yaml_ng::from_str(yaml).map_err(|e| e.to_string())?;
        if let Some(interval) = file.interval {
            crate::config::parse_interval(&interval.to_string())?;
        }
        let _ = (
            file.layout,
            file.columns,
            file.view,
            file.presets,
            file.workspace,
            file.drives,
            file.btop_theme,
        );
        if self.entries.len() + file.themes.len() > 64 {
            return Err("at most 64 themes are supported".into());
        }
        for name in file.themes.keys() {
            if name.is_empty()
                || name.len() > 32
                || !name.starts_with(|c: char| c.is_ascii_lowercase())
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            {
                return Err(format!(
                    "invalid theme name: {name:?}; use lowercase letters, digits and hyphens (max 32)"
                ));
            }
            if self.names().any(|existing| existing == name) {
                return Err(format!(
                    "theme {name} already exists; give your custom theme a new name"
                ));
            }
        }
        // Resolve dependencies, including forward references; fail on unknown bases or cycles.
        let mut pending = file.themes;
        while !pending.is_empty() {
            let ready = pending.iter().find_map(|(name, patch)| {
                let base = patch.extends.as_deref().unwrap_or("xtop");
                self.entries
                    .iter()
                    .find(|(n, _)| n == base)
                    .map(|(_, tokens)| (name.clone(), tokens.clone()))
            });
            let Some((name, tokens)) = ready else {
                return Err(format!(
                    "unknown base theme or inheritance cycle in: {}",
                    pending.keys().cloned().collect::<Vec<_>>().join(", ")
                ));
            };
            let tokens = tokens
                .apply(pending.remove(&name).unwrap())
                .map_err(|e| format!("theme {name}: {e}"))?;
            self.entries.push((name, tokens));
        }
        if let Some(name) = file.theme {
            self.select(&name)?;
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub background: Color,
    pub text: Color,
    pub muted: Color,
    pub cpu: Color,
    pub gpu: Color,
    pub memory: Color,
    pub disk: Color,
    pub network: Color,
    pub border: Color,
    pub focused_border: Color,
    pub selected: Color,
    pub selected_text: Color,
    pub grid: Color,
    pub ascii: bool,
    pub meter_full: char,
    pub meter_empty: char,
    pub graph_grid: char,
    pub selection_marker: char,
    border_kind: Border,
    emphasis: bool,
    usage: [Color; USAGE_LEVELS],
    selected_usage: [Color; USAGE_LEVELS],
}

impl Theme {
    pub fn new(config: &Config) -> Self {
        let tokens = &config.themes.entries[config.themes.selected].1;
        let colors = tokens.colors.map(|token| match config.color {
            ColorMode::Rgb => Color::Rgb(token.rgb.0, token.rgb.1, token.rgb.2),
            ColorMode::Indexed => Color::Indexed(token.indexed),
            ColorMode::Mono => Color::Reset,
        });
        Self {
            background: colors[0],
            text: colors[1],
            muted: colors[2],
            cpu: colors[3],
            gpu: colors[4],
            memory: colors[5],
            disk: colors[6],
            network: colors[7],
            border: colors[8],
            focused_border: colors[9],
            selected: colors[10],
            selected_text: colors[11],
            grid: colors[12],
            ascii: config.ascii,
            meter_full: if config.ascii {
                '|'
            } else {
                tokens.glyphs.meter_full
            },
            meter_empty: if config.ascii {
                '.'
            } else {
                tokens.glyphs.meter_empty
            },
            graph_grid: if config.ascii {
                '.'
            } else {
                tokens.glyphs.graph_grid
            },
            selection_marker: if config.ascii {
                '>'
            } else {
                tokens.glyphs.selection
            },
            border_kind: tokens.border,
            emphasis: tokens.emphasis,
            usage: usage_palette(config.color, tokens.colors[0].rgb),
            selected_usage: usage_palette(config.color, tokens.colors[10].rgb),
        }
    }
    pub fn base(self) -> Style {
        Style::default().fg(self.text).bg(self.background)
    }
    pub fn muted(self) -> Style {
        self.base().fg(self.muted)
    }
    pub fn accent(self, color: Color) -> Style {
        self.base().fg(color)
    }
    pub fn value(self, color: Color) -> Style {
        let style = self.accent(color);
        if self.emphasis {
            style.add_modifier(Modifier::BOLD)
        } else {
            style
        }
    }
    pub(crate) fn usage_color(self, level: u8) -> Color {
        if level == 0 {
            self.muted
        } else {
            self.usage[usize::from(level - 1)]
        }
    }
    pub(crate) fn usage(self, ratio: Option<f64>) -> Color {
        self.usage_color(ratio.map_or(0, usage_level))
    }
    pub(crate) fn selected_usage(self, ratio: Option<f64>) -> Color {
        match ratio.map_or(0, usage_level) {
            0 => self.selected_text,
            level => self.selected_usage[usize::from(level - 1)],
        }
    }
    pub fn selection(self) -> Style {
        if self.selected == Color::Reset {
            self.base().add_modifier(Modifier::REVERSED)
        } else {
            self.base().fg(self.selected_text).bg(self.selected)
        }
    }
    pub fn border_type(self) -> BorderType {
        if self.ascii {
            return BorderType::Plain;
        }
        match self.border_kind {
            Border::Rounded => BorderType::Rounded,
            Border::Plain => BorderType::Plain,
            Border::Double => BorderType::Double,
            Border::Thick => BorderType::Thick,
        }
    }
}
