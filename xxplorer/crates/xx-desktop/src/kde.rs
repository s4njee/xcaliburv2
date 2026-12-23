//! Plasma's global settings, `kdeglobals`, read as KConfig cascades them: the user's file in
//! `$XDG_CONFIG_HOME` over the system defaults in each `$XDG_CONFIG_DIRS`. Backlog B13 reads
//! the accent colour from it; B14's single-click setting lives here too.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// An sRGB colour as Plasma writes it (`61,174,233`).
pub type Rgb = [u8; 3];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KdeGlobals {
    /// (group, key) → value; a group nested as `[Colors:View][Inactive]` is `Colors:View/Inactive`.
    values: HashMap<(String, String), String>,
}

/// The user's `kdeglobals`, the one Plasma's System Settings writes (and the one to watch).
pub fn user_file() -> PathBuf {
    crate::xdg::config_home().join("kdeglobals")
}

impl KdeGlobals {
    /// The merged settings; missing files are skipped.
    pub fn load() -> Self {
        let mut files: Vec<PathBuf> = crate::xdg::config_dirs()
            .into_iter()
            .rev()
            .map(|dir| dir.join("kdeglobals"))
            .collect();
        files.push(user_file());
        Self::from_files(&files)
    }

    /// Later files override earlier ones key by key.
    pub fn from_files(files: &[impl AsRef<Path>]) -> Self {
        let mut merged = Self::default();
        for file in files {
            if let Ok(text) = std::fs::read_to_string(file) {
                merged.values.extend(Self::parse(&text).values);
            }
        }
        merged
    }

    pub fn parse(text: &str) -> Self {
        let mut values = HashMap::new();
        let mut group = String::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                // `[Colors:View][Inactive]`, `[General][$i]` (an immutability marker).
                group = line
                    .split(']')
                    .filter_map(|part| part.strip_prefix('['))
                    .filter(|part| !part.starts_with('$'))
                    .collect::<Vec<_>>()
                    .join("/");
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            // `Key[$e]` (shell expansion) and `Key[de]` (a translation): keep plain keys only.
            let key = key.trim();
            if key.contains('[') {
                continue;
            }
            values.insert((group.clone(), key.to_owned()), value.trim().to_owned());
        }
        Self { values }
    }

    pub fn get(&self, group: &str, key: &str) -> Option<&str> {
        self.values
            .get(&(group.to_owned(), key.to_owned()))
            .map(String::as_str)
    }

    /// Every key in `group` with its value, sorted by key.
    pub fn entries(&self, group: &str) -> Vec<(&str, &str)> {
        let mut entries: Vec<(&str, &str)> = (self.values.iter())
            .filter(|((g, _), _)| g == group)
            .map(|((_, k), v)| (k.as_str(), v.as_str()))
            .collect();
        entries.sort();
        entries
    }

    /// Every group that has a key, sorted.
    pub fn groups(&self) -> Vec<&str> {
        let mut groups: Vec<&str> = self.values.keys().map(|(g, _)| g.as_str()).collect();
        groups.sort();
        groups.dedup();
        groups
    }

    /// Plasma's accent colour: the one picked in System Settings → Colours (`AccentColor`),
    /// else the colour scheme's selection colour, which is what Plasma uses when the accent
    /// comes from the scheme. None outside Plasma.
    pub fn accent(&self) -> Option<Rgb> {
        self.get("General", "AccentColor")
            .and_then(parse_colour)
            .or_else(|| {
                self.get("Colors:Selection", "BackgroundNormal")
                    .and_then(parse_colour)
            })
    }
}

impl KdeGlobals {
    /// The general font's size in points (`[General] font=Noto Sans,10,…`, a QFont string),
    /// None when Plasma's default is in use. Pixel-sized fonts (`-1` points) give None too.
    pub fn font_points(&self) -> Option<f32> {
        let size: f32 = self
            .get("General", "font")?
            .split(',')
            .nth(1)?
            .trim()
            .parse()
            .ok()?;
        (size > 0.).then_some(size)
    }
}

impl KdeGlobals {
    /// Whether a single click opens files and folders (`[KDE] SingleClick`, off by default
    /// since Plasma 5.26), as Dolphin follows it.
    pub fn single_click(&self) -> bool {
        self.get("KDE", "SingleClick")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
    }

    /// KFormat's unit dialect for sizes (`[Locale] BinaryUnitDialect`): 0 binary KiB (KFormat's
    /// default), 1 JEDEC (KB of 1,024 bytes), 2 metric (KB of 1,000); None when not set.
    pub fn binary_unit_dialect(&self) -> Option<u8> {
        self.get("Locale", "BinaryUnitDialect")
            .and_then(|v| v.trim().parse().ok())
            .filter(|v| *v <= 2)
    }

    /// System Settings ▸ Animation speed (`[KDE] AnimationDurationFactor`): 1 by default,
    /// 0 for "Instant" (animations off, the reduced-motion choice).
    pub fn animation_factor(&self) -> f32 {
        self.get("KDE", "AnimationDurationFactor")
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|f| f.is_finite() && *f >= 0.)
            .unwrap_or(1.)
    }
}

/// Plasma's default general font size, which xxplorer's design sizes correspond to.
pub const DEFAULT_FONT_POINTS: f32 = 10.;

/// `r,g,b`, `r,g,b,a` or `#rrggbb`, as KConfig stores colours.
pub fn parse_colour(value: &str) -> Option<Rgb> {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix('#') {
        if hex.len() != 6 {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
        return Some([byte(0)?, byte(2)?, byte(4)?]);
    }
    let parts: Vec<u8> = value
        .split(',')
        .map(|p| p.trim().parse().ok())
        .collect::<Option<_>>()?;
    match parts.as_slice() {
        [r, g, b] | [r, g, b, _] => Some([*r, *g, *b]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_unit_dialect_when_set() {
        let dialect = |text: &str| KdeGlobals::parse(text).binary_unit_dialect();
        assert_eq!(dialect("[Locale]\nBinaryUnitDialect=2\n"), Some(2));
        assert_eq!(dialect("[Locale]\nBinaryUnitDialect=9\n"), None);
        assert_eq!(dialect("[General]\nBinaryUnitDialect=1\n"), None);
        assert_eq!(dialect(""), None);
    }

    #[test]
    fn colours_in_every_kconfig_spelling() {
        assert_eq!(parse_colour("61,174,233"), Some([61, 174, 233]));
        assert_eq!(parse_colour(" 1, 2, 3, 255 "), Some([1, 2, 3]));
        assert_eq!(parse_colour("#3daee9"), Some([61, 174, 233]));
        assert_eq!(parse_colour("300,0,0"), None);
        assert_eq!(parse_colour("#3dae"), None);
        assert_eq!(parse_colour("blue"), None);
    }

    #[test]
    fn the_accent_prefers_the_picked_colour_over_the_scheme() {
        let scheme = "[Colors:Selection]\nBackgroundNormal=61,174,233\n\n[General]\nColorScheme=BreezeDark\n";
        assert_eq!(KdeGlobals::parse(scheme).accent(), Some([61, 174, 233]));
        let picked = format!("{scheme}AccentColor=233,61,100\n");
        assert_eq!(KdeGlobals::parse(&picked).accent(), Some([233, 61, 100]));
        assert_eq!(
            KdeGlobals::parse("[General]\nfont=Noto Sans,10\n").accent(),
            None
        );
    }

    #[test]
    fn font_size_from_the_qfont_string() {
        let font = |line: &str| KdeGlobals::parse(&format!("[General]\n{line}\n")).font_points();
        assert_eq!(
            font("font=Noto Sans,12,-1,5,400,0,0,0,0,0,0,0,0,0,0,1"),
            Some(12.)
        );
        assert_eq!(font("font=Inter,10.5,-1,5,50,0,0,0,0,0"), Some(10.5));
        assert_eq!(
            font("font=Pixel,-1,14,5,50,0,0,0,0,0"),
            None,
            "a pixel size"
        );
        assert_eq!(font("font=Broken"), None);
        assert_eq!(font("ColorScheme=BreezeDark"), None);
    }

    #[test]
    fn single_click_is_off_unless_set() {
        assert!(!KdeGlobals::parse("").single_click());
        assert!(KdeGlobals::parse("[KDE]\nSingleClick=true\n").single_click());
        assert_eq!(KdeGlobals::parse("").animation_factor(), 1.);
        assert_eq!(
            KdeGlobals::parse("[KDE]\nAnimationDurationFactor=0\n").animation_factor(),
            0.
        );
        assert_eq!(
            KdeGlobals::parse("[KDE]\nAnimationDurationFactor=0.5\n").animation_factor(),
            0.5
        );
        assert!(!KdeGlobals::parse("[KDE]\nSingleClick=false\n").single_click());
        assert!(
            !KdeGlobals::parse("[General]\nSingleClick=true\n").single_click(),
            "only the KDE group counts"
        );
    }

    #[test]
    fn groups_nest_and_markers_are_ignored() {
        let globals = KdeGlobals::parse(
            "# comment\n[Colors:View][Inactive]\nBackgroundNormal=1,2,3\n[General][$i]\nSingleClick=false\nName[de]=Hallo\nPath[$e]=$HOME\n",
        );
        assert_eq!(
            globals.get("Colors:View/Inactive", "BackgroundNormal"),
            Some("1,2,3")
        );
        assert_eq!(globals.get("General", "SingleClick"), Some("false"));
        assert_eq!(globals.get("General", "Name"), None);
        assert_eq!(globals.get("General", "Path"), None);
    }

    #[test]
    fn the_users_file_overrides_the_system_defaults_key_by_key() {
        let dir = tempfile::tempdir().unwrap();
        let system = dir.path().join("system");
        let user = dir.path().join("user");
        std::fs::write(
            &system,
            "[Colors:Selection]\nBackgroundNormal=1,1,1\n[General]\nAccentColor=2,2,2\n",
        )
        .unwrap();
        std::fs::write(&user, "[Colors:Selection]\nBackgroundNormal=3,3,3\n").unwrap();
        let merged = KdeGlobals::from_files(&[&system, &user, &dir.path().join("missing")]);
        assert_eq!(
            merged.get("Colors:Selection", "BackgroundNormal"),
            Some("3,3,3")
        );
        assert_eq!(
            merged.accent(),
            Some([2, 2, 2]),
            "the system's AccentColor still applies"
        );
    }
}
