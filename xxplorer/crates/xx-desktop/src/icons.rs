//! Freedesktop icon themes (Icon Theme Specification): find the file for an icon name and size
//! in the user's theme (Breeze on Plasma), its `Inherits` chain, then `hicolor`.
//!
//! Each theme's relevant directories (MimeTypes, Places, Devices, Applications) are scanned once
//! into a name → candidates index, so a lookup is a hash probe instead of hundreds of `stat`s.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirType {
    Fixed,
    Scalable,
    Threshold,
}

#[derive(Debug, Clone)]
struct Dir {
    size: u32,
    min: u32,
    max: u32,
    threshold: u32,
    ty: DirType,
}

impl Dir {
    fn matches(&self, size: u32) -> bool {
        match self.ty {
            DirType::Fixed => self.size == size,
            DirType::Scalable => (self.min..=self.max).contains(&size),
            DirType::Threshold => {
                self.size.saturating_sub(self.threshold) <= size
                    && size <= self.size + self.threshold
            }
        }
    }

    fn distance(&self, size: u32) -> u32 {
        match self.ty {
            DirType::Fixed => self.size.abs_diff(size),
            DirType::Scalable => {
                if size < self.min {
                    self.min - size
                } else {
                    size.saturating_sub(self.max)
                }
            }
            DirType::Threshold => {
                let lo = self.size.saturating_sub(self.threshold);
                let hi = self.size + self.threshold;
                if size < lo {
                    lo - size
                } else {
                    size.saturating_sub(hi)
                }
            }
        }
    }
}

#[derive(Debug, Default)]
struct ThemeIndex {
    dirs: Vec<Dir>,
    /// icon name → (dir index, file), in directory order.
    icons: HashMap<String, Vec<(usize, PathBuf)>>,
}

impl ThemeIndex {
    fn lookup(&self, name: &str, size: u32) -> Option<&Path> {
        let cands = self.icons.get(name)?;
        if let Some((_, p)) = cands.iter().find(|(d, _)| self.dirs[*d].matches(size)) {
            return Some(p);
        }
        cands
            .iter()
            .min_by_key(|(d, _)| self.dirs[*d].distance(size))
            .map(|(_, p)| p.as_path())
    }
}

/// Contexts worth indexing for a file manager; Applications for the "Open with" menu.
const CONTEXTS: &[&str] = &[
    "MimeTypes",
    "Places",
    "Devices",
    "Mimetypes",
    "Applications",
];
const EXTS: &[&str] = &["svg", "png"];

pub struct IconTheme {
    pub name: String,
    chain: Vec<ThemeIndex>,
    /// `<data dir>/pixmaps`, the spec's last resort for application icons.
    pixmaps: Vec<PathBuf>,
    cache: Mutex<HashMap<(String, u32), Option<PathBuf>>>,
}

impl IconTheme {
    /// Load `name` and its inheritance chain from the standard base directories.
    pub fn load(name: &str) -> Self {
        Self::load_from(name, &base_dirs())
    }

    pub fn load_from(name: &str, bases: &[PathBuf]) -> Self {
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut queue = vec![name.to_string()];
        while let Some(t) = queue.first().cloned() {
            queue.remove(0);
            if !seen.insert(t.clone()) {
                continue;
            }
            let Some((index, inherits)) = load_theme(&t, bases) else {
                continue;
            };
            chain.push(index);
            // Depth-first per the spec: parents before the rest of the queue.
            for (i, parent) in inherits.into_iter().enumerate() {
                queue.insert(i, parent);
            }
        }
        if !seen.contains("hicolor")
            && let Some((index, _)) = load_theme("hicolor", bases)
        {
            chain.push(index);
        }
        let pixmaps = bases
            .iter()
            .filter(|b| b.file_name().is_some_and(|n| n == "icons"))
            .filter_map(|b| Some(b.parent()?.join("pixmaps")))
            .filter(|p| p.is_dir())
            .collect();
        Self {
            name: name.to_string(),
            chain,
            pixmaps,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// File for the first of `names` found at (or nearest to) `size` px.
    pub fn lookup_any(&self, names: &[String], size: u32) -> Option<PathBuf> {
        names.iter().find_map(|n| self.lookup(n, size))
    }

    pub fn lookup(&self, name: &str, size: u32) -> Option<PathBuf> {
        let key = (name.to_string(), size);
        if let Some(hit) = self.cache.lock().unwrap().get(&key) {
            return hit.clone();
        }
        let found = self
            .chain
            .iter()
            .find_map(|t| t.lookup(name, size))
            .map(Path::to_path_buf);
        self.cache.lock().unwrap().insert(key, found.clone());
        found
    }

    /// File for a desktop entry's `Icon=` value at (or nearest to) `size` px: an absolute path
    /// as is, else a theme name (a stray `.png`/`.svg` suffix is tolerated), else
    /// `<data dir>/pixmaps/<name>.{png,svg}`. XPM files are skipped; they can't be drawn.
    pub fn app_icon(&self, icon: &str, size: u32) -> Option<PathBuf> {
        let icon = icon.trim();
        if icon.is_empty() {
            return None;
        }
        let path = Path::new(icon);
        if path.is_absolute() {
            let drawable = path
                .extension()
                .is_some_and(|e| EXTS.iter().any(|x| e.eq_ignore_ascii_case(x)));
            return (drawable && path.is_file()).then(|| path.to_path_buf());
        }
        let name = EXTS
            .iter()
            .find_map(|x| icon.strip_suffix(&format!(".{x}")))
            .unwrap_or(icon);
        self.lookup(name, size).or_else(|| {
            self.pixmaps.iter().find_map(|dir| {
                EXTS.iter()
                    .map(|x| dir.join(format!("{name}.{x}")))
                    .find(|p| p.is_file())
            })
        })
    }

    pub fn is_empty(&self) -> bool {
        self.chain.iter().all(|t| t.icons.is_empty())
    }
}

/// `$HOME/.icons`, `$XDG_DATA_DIRS/icons` (user data dir first), `/usr/share/pixmaps`.
pub fn base_dirs() -> Vec<PathBuf> {
    let mut v = vec![crate::xdg::home().join(".icons")];
    v.extend(
        crate::xdg::data_search_path()
            .into_iter()
            .map(|d| d.join("icons")),
    );
    v
}

/// The configured theme: `[Icons] Theme=` in kdeglobals, else Breeze (Breeze Dark for dark
/// colour schemes, as Plasma's default look does). `XXPLORER_ICON_THEME` overrides.
pub fn configured_theme(dark: bool) -> String {
    if let Ok(t) = std::env::var("XXPLORER_ICON_THEME")
        && !t.is_empty()
    {
        return t;
    }
    let kde = std::fs::read_to_string(crate::xdg::config_home().join("kdeglobals"))
        .ok()
        .and_then(|text| ini_value(&text, "Icons", "Theme"));
    kde.unwrap_or_else(|| if dark { "breeze-dark" } else { "breeze" }.into())
}

fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut in_section = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_section = s == section;
        } else if in_section
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            return Some(v.trim().to_string());
        }
    }
    None
}

fn load_theme(name: &str, bases: &[PathBuf]) -> Option<(ThemeIndex, Vec<String>)> {
    let roots: Vec<PathBuf> = bases
        .iter()
        .map(|b| b.join(name))
        .filter(|r| r.is_dir())
        .collect();
    let text = roots
        .iter()
        .find_map(|r| std::fs::read_to_string(r.join("index.theme")).ok())?;
    let sections = parse_ini(&text);
    let main = sections.get("Icon Theme")?;
    let inherits: Vec<String> = main
        .get("Inherits")
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let mut index = ThemeIndex::default();
    let names = main.get("Directories").cloned().unwrap_or_default();
    for sub in names.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let Some(sec) = sections.get(sub) else {
            continue;
        };
        let context = sec.get("Context").map(String::as_str).unwrap_or("");
        if !CONTEXTS.contains(&context) {
            continue;
        }
        if sec.get("Scale").is_some_and(|s| s.trim() != "1") {
            continue;
        }
        let num = |k: &str| sec.get(k).and_then(|v| v.trim().parse::<u32>().ok());
        let Some(size) = num("Size") else {
            continue;
        };
        let ty = match sec.get("Type").map(|s| s.trim()) {
            Some("Fixed") => DirType::Fixed,
            Some("Scalable") => DirType::Scalable,
            _ => DirType::Threshold,
        };
        let dir = Dir {
            size,
            min: num("MinSize").unwrap_or(size),
            max: num("MaxSize").unwrap_or(size),
            threshold: num("Threshold").unwrap_or(2),
            ty,
        };
        let di = index.dirs.len();
        index.dirs.push(dir);
        for root in &roots {
            let Ok(rd) = std::fs::read_dir(root.join(sub)) else {
                continue;
            };
            for f in rd.flatten() {
                let path = f.path();
                let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                    continue;
                };
                if !EXTS.contains(&ext) {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                index
                    .icons
                    .entry(stem.to_string())
                    .or_default()
                    .push((di, path));
            }
        }
    }
    Some((index, inherits))
}

fn parse_ini(text: &str) -> HashMap<String, HashMap<String, String>> {
    let mut out: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut cur = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            cur = s.to_string();
        } else if let Some((k, v)) = line.split_once('=') {
            out.entry(cur.clone())
                .or_default()
                .entry(k.trim().to_string())
                .or_insert_with(|| v.trim().to_string());
        }
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"<svg/>").unwrap();
    }

    fn fixture() -> (tempfile::TempDir, Vec<PathBuf>) {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("icons");
        std::fs::create_dir_all(base.join("child")).unwrap();
        std::fs::write(
            base.join("child/index.theme"),
            "[Icon Theme]\nName=Child\nInherits=parent\nDirectories=mimetypes/16,mimetypes/64,actions/16\n\
             [mimetypes/16]\nSize=16\nContext=MimeTypes\nType=Fixed\n\
             [mimetypes/64]\nSize=64\nContext=MimeTypes\nType=Fixed\n\
             [actions/16]\nSize=16\nContext=Actions\nType=Fixed\n",
        )
        .unwrap();
        touch(&base.join("child/mimetypes/16/text-plain.svg"));
        touch(&base.join("child/mimetypes/64/text-plain.svg"));
        touch(&base.join("child/actions/16/edit-copy.svg"));
        std::fs::create_dir_all(base.join("parent")).unwrap();
        std::fs::write(
            base.join("parent/index.theme"),
            "[Icon Theme]\nName=Parent\nDirectories=places/scalable\n\
             [places/scalable]\nSize=48\nMinSize=8\nMaxSize=512\nContext=Places\nType=Scalable\n",
        )
        .unwrap();
        touch(&base.join("parent/places/scalable/folder.svg"));
        std::fs::create_dir_all(base.join("hicolor")).unwrap();
        touch(&base.join("hicolor/48x48/mimetypes/application-x-thing.png"));
        std::fs::write(
            base.join("hicolor/index.theme"),
            "[Icon Theme]\nName=Hicolor\nDirectories=48x48/mimetypes,scalable/apps\n\
             [48x48/mimetypes]\nSize=48\nContext=MimeTypes\nType=Threshold\n\
             [scalable/apps]\nSize=128\nMinSize=8\nMaxSize=512\nContext=Applications\nType=Scalable\n",
        )
        .unwrap();
        touch(&base.join("hicolor/scalable/apps/org.example.Viewer.svg"));
        touch(&d.path().join("pixmaps/oldapp.png"));
        touch(&d.path().join("pixmaps/ancient.xpm"));
        (d, vec![base])
    }

    #[test]
    fn sizes_inheritance_and_hicolor() {
        let (d, bases) = fixture();
        let t = IconTheme::load_from("child", &bases);
        let p = |n: &str, s| {
            t.lookup(n, s)
                .map(|p| p.strip_prefix(d.path()).unwrap().display().to_string())
        };
        assert_eq!(
            p("text-plain", 16).as_deref(),
            Some("icons/child/mimetypes/16/text-plain.svg")
        );
        assert_eq!(
            p("text-plain", 60).as_deref(),
            Some("icons/child/mimetypes/64/text-plain.svg")
        );
        assert_eq!(
            p("folder", 128).as_deref(),
            Some("icons/parent/places/scalable/folder.svg")
        );
        assert_eq!(
            p("application-x-thing", 32).as_deref(),
            Some("icons/hicolor/48x48/mimetypes/application-x-thing.png")
        );
        assert_eq!(p("edit-copy", 16), None, "Actions context isn't indexed");
        assert_eq!(p("missing", 16), None);
        assert!(
            t.lookup_any(&["nope".into(), "text-plain".into()], 16)
                .is_some()
        );
    }

    #[test]
    fn app_icons_from_paths_themes_and_pixmaps() {
        let (d, bases) = fixture();
        let t = IconTheme::load_from("child", &bases);
        let rel = |p: Option<PathBuf>| p.map(|p| p.strip_prefix(d.path()).unwrap().to_path_buf());
        assert_eq!(
            rel(t.app_icon("org.example.Viewer", 32)),
            Some("icons/hicolor/scalable/apps/org.example.Viewer.svg".into())
        );
        assert_eq!(
            rel(t.app_icon("org.example.Viewer.svg", 32)),
            Some("icons/hicolor/scalable/apps/org.example.Viewer.svg".into()),
            "a file extension in Icon= is tolerated"
        );
        assert_eq!(
            rel(t.app_icon("oldapp", 32)),
            Some("pixmaps/oldapp.png".into())
        );
        let abs = d.path().join("pixmaps/oldapp.png");
        assert_eq!(t.app_icon(abs.to_str().unwrap(), 32), Some(abs));
        assert_eq!(t.app_icon("ancient", 32), None, "XPM can't be drawn");
        let xpm = d.path().join("pixmaps/ancient.xpm");
        assert_eq!(t.app_icon(xpm.to_str().unwrap(), 32), None);
        assert_eq!(t.app_icon("/nonexistent/x.png", 32), None);
        assert_eq!(t.app_icon("", 32), None);
    }

    #[test]
    fn ini_lookup() {
        assert_eq!(
            ini_value(
                "[General]\nTheme=x\n[Icons]\nTheme=Papirus\n",
                "Icons",
                "Theme"
            )
            .as_deref(),
            Some("Papirus")
        );
        assert_eq!(ini_value("[General]\nTheme=x\n", "Icons", "Theme"), None);
    }

    #[test]
    fn real_breeze_if_present() {
        // Breeze itself, not just the hicolor fallback every system has.
        if !base_dirs()
            .iter()
            .any(|b| b.join("breeze/index.theme").is_file())
        {
            return;
        }
        let t = IconTheme::load("breeze");
        assert!(t.lookup("folder", 64).is_some());
        assert!(t.lookup("text-plain", 16).is_some());
    }
}
