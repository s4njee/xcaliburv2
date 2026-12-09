//! View properties (plan §5 "Views"): mode, sort, zoom and list columns, remembered per folder
//! like Dolphin's view properties, with a default for folders never customised.
//!
//! Stored in `$XDG_STATE_HOME/xxplorer/views`, one folder per line:
//! `<settings>\t<escaped path>`. An empty path marks the folder defaults, `@global`
//! marks the active global override and `@icons` holds the icon style. Absolute paths are bytes, with backslashes, tabs and
//! newlines escaped.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::entry::Entry;
use crate::sort::natural_cmp;

/// Which icons stand for an item's kind (plan §6.2): the design's line glyphs, one of the four
/// bundled raster sets (`crates/xx-ui/assets/kind-icons`), or the desktop's icon theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum IconStyle {
    Line,
    #[default]
    Flat,
    Soft3d,
    /// macOS-like: light Finder folders and white pages.
    Sonoma,
    /// macOS dark-mode-like: slate folders and charcoal pages.
    Graphite,
    System,
}

impl IconStyle {
    pub const ALL: [IconStyle; 6] = [
        IconStyle::Line,
        IconStyle::Flat,
        IconStyle::Soft3d,
        IconStyle::Sonoma,
        IconStyle::Graphite,
        IconStyle::System,
    ];

    pub fn token(self) -> &'static str {
        match self {
            IconStyle::Line => "line",
            IconStyle::Flat => "flat",
            IconStyle::Soft3d => "soft3d",
            IconStyle::Sonoma => "sonoma",
            IconStyle::Graphite => "graphite",
            IconStyle::System => "system",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            IconStyle::Line => "Line",
            IconStyle::Flat => "Flat paper",
            IconStyle::Soft3d => "Soft 3D",
            IconStyle::Sonoma => "Sonoma",
            IconStyle::Graphite => "Graphite",
            IconStyle::System => "System theme",
        }
    }

    /// The bundled raster set's folder name, for the styles that have one.
    pub fn bundled_set(self) -> Option<&'static str> {
        match self {
            IconStyle::Flat | IconStyle::Soft3d | IconStyle::Sonoma | IconStyle::Graphite => {
                Some(self.token())
            }
            IconStyle::Line | IconStyle::System => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ViewMode {
    #[default]
    List,
    Icons,
    Columns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SortKey {
    #[default]
    Name,
    Column(Column),
}

impl SortKey {
    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Column(column) => column.label(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SortSpec {
    pub key: SortKey,
    pub descending: bool,
    pub folders_first: bool,
    /// Sorting rules from settings (S3), not a folder's view property: never saved with it.
    pub natural: bool,
    pub case_sensitive: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            descending: false,
            folders_first: true,
            natural: true,
            case_sensitive: false,
        }
    }
}

impl SortSpec {
    /// Total order for the listing. Folders stay on top in both directions (as in Dolphin);
    /// equal keys fall back to ascending natural name, then the raw path.
    pub fn cmp(&self, a: &Entry, b: &Entry) -> Ordering {
        self.cmp_hidden(a, b, false)
    }

    /// [`SortSpec::cmp`], with hidden items after the others when `hidden_last` (settings
    /// backlog S1). Folders first still comes first, so hidden folders end the folders.
    pub fn cmp_hidden(&self, a: &Entry, b: &Entry, hidden_last: bool) -> Ordering {
        if self.folders_first && a.is_dir != b.is_dir {
            return b.is_dir.cmp(&a.is_dir);
        }
        if hidden_last && a.hidden != b.hidden {
            return a.hidden.cmp(&b.hidden);
        }
        let names =
            |x: &str, y: &str| crate::sort::name_cmp(x, y, self.natural, self.case_sensitive);
        let name = || names(&a.display_name, &b.display_name);
        // Media columns: items with a value come first in both directions, so reversing a
        // column of song lengths doesn't bury the songs under every folder-less text file.
        if let SortKey::Column(c) = self.key
            && c.is_media()
        {
            match (media_value(a, c), media_value(b, c)) {
                (Some(_), None) => return Ordering::Less,
                (None, Some(_)) => return Ordering::Greater,
                _ => {}
            }
        }
        let key = match self.key {
            SortKey::Name => name(),
            SortKey::Column(Column::Modified) => a.modified.cmp(&b.modified),
            SortKey::Column(Column::Size) => size_key(a).cmp(&size_key(b)),
            SortKey::Column(Column::Kind) => {
                let (ta, tb) = (a.type_name.as_deref(), b.type_name.as_deref());
                match (ta, tb) {
                    (Some(x), Some(y)) => natural_cmp(x, y),
                    _ => ta.is_some().cmp(&tb.is_some()).reverse(),
                }
            }
            SortKey::Column(Column::Created) => a.created.cmp(&b.created),
            SortKey::Column(Column::Accessed) => a.accessed.cmp(&b.accessed),
            SortKey::Column(Column::Permissions) => a.mode.cmp(&b.mode),
            SortKey::Column(Column::Owner) => a.owner.cmp(&b.owner),
            SortKey::Column(Column::Group) => a.group.cmp(&b.group),
            SortKey::Column(Column::Path) => a.path.cmp(&b.path),
            SortKey::Column(Column::OriginalLocation) => {
                let folder = |e: &Entry| e.trash.as_ref().map(|t| t.folder().to_path_buf());
                folder(a).cmp(&folder(b))
            }
            SortKey::Column(Column::Deleted) => {
                let at = |e: &Entry| e.trash.as_ref().and_then(|t| t.deleted);
                at(a).cmp(&at(b))
            }
            SortKey::Column(Column::Extension) => match (a.path.extension(), b.path.extension()) {
                (Some(a), Some(b)) => natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()),
                (a, b) => a.cmp(&b),
            },
            SortKey::Column(c) => match (media_value(a, c), media_value(b, c)) {
                (Some(MediaValue::Num(x)), Some(MediaValue::Num(y))) => x.cmp(&y),
                (Some(MediaValue::Text(x)), Some(MediaValue::Text(y))) => {
                    crate::sort::name_cmp(x, y, true, false)
                }
                _ => Ordering::Equal,
            },
        };
        let key = if self.descending { key.reverse() } else { key };
        key.then_with(|| {
            if self.key == SortKey::Name {
                Ordering::Equal
            } else {
                name()
            }
        })
        .then_with(|| a.path.cmp(&b.path))
    }

    /// Clicking a column header: same key flips the direction, a new key starts ascending
    /// (dates and sizes start descending, newest/largest first, as Finder does).
    pub fn clicked(self, key: SortKey) -> Self {
        if key == self.key {
            Self {
                descending: !self.descending,
                ..self
            }
        } else {
            Self {
                key,
                descending: matches!(
                    key,
                    SortKey::Column(
                        Column::Modified
                            | Column::Created
                            | Column::Accessed
                            | Column::Size
                            | Column::Deleted
                            | Column::Dimensions
                            | Column::DateTaken
                            | Column::Length
                            | Column::Bitrate
                            | Column::Pages
                    )
                ),
                ..self
            }
        }
    }
}

enum MediaValue<'a> {
    Num(i64),
    Text(&'a str),
}

/// A media column's value for sorting; None when the entry has none (or isn't read yet).
fn media_value(e: &Entry, c: Column) -> Option<MediaValue<'_>> {
    let m = e.media.as_deref()?;
    match c {
        Column::Dimensions => m
            .dimensions
            .map(|(w, h)| MediaValue::Num(i64::from(w) * i64::from(h))),
        Column::DateTaken => m.taken.map(MediaValue::Num),
        Column::Camera => text(&m.camera),
        Column::Length => m.duration_ms.map(|d| MediaValue::Num(d as i64)),
        Column::Bitrate => m.bitrate.map(|b| MediaValue::Num(b.into())),
        Column::Artist => text(&m.artist),
        Column::Album => text(&m.album),
        Column::Title => text(&m.title),
        Column::Pages => m.pages.map(|p| MediaValue::Num(p.into())),
        Column::Authors => text(&m.authors),
        _ => None,
    }
}

fn text(s: &Option<Box<str>>) -> Option<MediaValue<'_>> {
    s.as_deref().map(MediaValue::Text)
}

fn size_key(e: &Entry) -> u64 {
    if e.is_dir {
        e.child_count.unwrap_or(0) as u64
    } else {
        e.size
    }
}

/// Optional list-view columns besides Name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Column {
    Modified,
    Size,
    Kind,
    Permissions,
    Extension,
    Created,
    Accessed,
    Owner,
    Group,
    Path,
    /// Trash only: the folder an item was deleted from.
    OriginalLocation,
    /// Trash only: when it was deleted.
    Deleted,
    // Media and document columns (`Column::MEDIA`), read by `xx-meta` in the background.
    Dimensions,
    DateTaken,
    Camera,
    Length,
    Bitrate,
    Artist,
    Album,
    Title,
    Pages,
    Authors,
}

impl Column {
    pub const ALL: [Column; 22] = [
        Column::Modified,
        Column::Size,
        Column::Kind,
        Column::Permissions,
        Column::Extension,
        Column::Created,
        Column::Accessed,
        Column::Owner,
        Column::Group,
        Column::Path,
        Column::OriginalLocation,
        Column::Deleted,
        Column::Dimensions,
        Column::DateTaken,
        Column::Camera,
        Column::Length,
        Column::Bitrate,
        Column::Artist,
        Column::Album,
        Column::Title,
        Column::Pages,
        Column::Authors,
    ];

    /// Media and document columns, read from the files themselves (`xx-meta`).
    pub const MEDIA: [Column; 10] = [
        Column::Dimensions,
        Column::DateTaken,
        Column::Camera,
        Column::Length,
        Column::Bitrate,
        Column::Artist,
        Column::Album,
        Column::Title,
        Column::Pages,
        Column::Authors,
    ];

    /// The Trash view's columns when it has no settings of its own (as in Dolphin).
    pub const TRASH: [Column; 4] = [
        Column::OriginalLocation,
        Column::Deleted,
        Column::Size,
        Column::Kind,
    ];

    /// Columns that only mean something in Trash.
    pub fn trash_only(self) -> bool {
        matches!(self, Column::OriginalLocation | Column::Deleted)
    }

    /// Columns whose values come from inside the files (`Column::MEDIA`).
    pub fn is_media(self) -> bool {
        Column::MEDIA.contains(&self)
    }

    pub fn label(self) -> &'static str {
        match self {
            Column::Modified => "Date modified",
            Column::Size => "Size",
            Column::Kind => "Kind",
            Column::Permissions => "Permissions",
            Column::Extension => "Extension",
            Column::Created => "Date created",
            Column::Accessed => "Date accessed",
            Column::Owner => "Owner",
            Column::Group => "Group",
            Column::Path => "Path",
            Column::OriginalLocation => "Original location",
            Column::Deleted => "Deletion time",
            Column::Dimensions => "Dimensions",
            Column::DateTaken => "Date taken",
            Column::Camera => "Camera",
            Column::Length => "Length",
            Column::Bitrate => "Bit rate",
            Column::Artist => "Artist",
            Column::Album => "Album",
            Column::Title => "Title",
            Column::Pages => "Pages",
            Column::Authors => "Authors",
        }
    }

    /// Width in px from the design (`Name 1fr | Date modified 190 | Size 96 | Kind 150`).
    pub fn default_width(self) -> u16 {
        match self {
            Column::Modified => 190,
            Column::Size => 96,
            Column::Kind => 150,
            Column::Permissions => 110,
            Column::Extension => 80,
            Column::Created | Column::Accessed => 190,
            Column::Owner | Column::Group => 90,
            Column::Path => 200,
            Column::OriginalLocation => 260,
            Column::Deleted => 190,
            Column::Dimensions => 110,
            Column::DateTaken => 190,
            Column::Camera => 160,
            Column::Length | Column::Bitrate => 90,
            Column::Artist | Column::Album | Column::Authors => 160,
            Column::Title => 200,
            Column::Pages => 70,
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            Column::Modified => "modified",
            Column::Size => "size",
            Column::Kind => "kind",
            Column::Permissions => "perms",
            Column::Extension => "ext",
            Column::Created => "created",
            Column::Accessed => "accessed",
            Column::Owner => "owner",
            Column::Group => "group",
            Column::Path => "path",
            Column::OriginalLocation => "origin",
            Column::Deleted => "deleted",
            Column::Dimensions => "dims",
            Column::DateTaken => "taken",
            Column::Camera => "camera",
            Column::Length => "length",
            Column::Bitrate => "bitrate",
            Column::Artist => "artist",
            Column::Album => "album",
            Column::Title => "title",
            Column::Pages => "pages",
            Column::Authors => "authors",
        }
    }

    pub fn from_token(t: &str) -> Option<Self> {
        Column::ALL.into_iter().find(|c| c.token() == t)
    }
}

/// Icon-view zoom: icon area in px per level; the design's 64 px is the default.
pub const ICON_SIZES: [f32; 7] = [32., 48., 64., 96., 128., 192., 256.];
pub const DEFAULT_ICON_ZOOM: u8 = 2;
/// List/column-view zoom: (row height, icon size); the design's 32/16 is the default.
pub const ROW_SIZES: [(f32, f32); 3] = [(32., 16.), (40., 22.), (48., 32.)];
/// Row heights in a dense theme (Blackbird's 26px compact rows), same icon sizes.
pub const ROW_SIZES_DENSE: [(f32, f32); 3] = [(26., 16.), (32., 22.), (40., 32.)];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ViewSettings {
    pub mode: ViewMode,
    pub sort: SortSpec,
    pub icon_zoom: u8,
    pub list_zoom: u8,
    pub columns: Vec<Column>,
    column_widths: BTreeMap<Column, u16>,
    pane_widths: [u16; 2],
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            mode: ViewMode::List,
            sort: SortSpec::default(),
            icon_zoom: DEFAULT_ICON_ZOOM,
            list_zoom: 0,
            columns: vec![Column::Modified, Column::Size, Column::Kind],
            column_widths: BTreeMap::new(),
            // Content widths of 210/240 px plus 4 px padding per side and a 1 px border.
            pane_widths: [219, 249],
        }
    }
}

impl ViewSettings {
    pub fn icon_size(&self) -> f32 {
        ICON_SIZES[(self.icon_zoom as usize).min(ICON_SIZES.len() - 1)]
    }

    pub fn row_size(&self) -> (f32, f32) {
        self.row_size_for(false)
    }

    /// Row height and icon size at this zoom, in a dense theme or not.
    pub fn row_size_for(&self, dense: bool) -> (f32, f32) {
        let sizes = if dense { ROW_SIZES_DENSE } else { ROW_SIZES };
        sizes[(self.list_zoom as usize).min(sizes.len() - 1)]
    }

    /// Ctrl+=/− on the current view. Returns whether anything changed.
    pub fn zoom(&mut self, delta: i32) -> bool {
        let (level, max) = match self.mode {
            ViewMode::Icons => (&mut self.icon_zoom, ICON_SIZES.len() - 1),
            ViewMode::List | ViewMode::Columns => (&mut self.list_zoom, ROW_SIZES.len() - 1),
        };
        let next = (*level as i32 + delta).clamp(0, max as i32) as u8;
        let changed = next != *level;
        *level = next;
        changed
    }

    /// The current view's zoom level and its highest level (the status bar's slider, B17).
    pub fn zoom_level(&self) -> (u8, u8) {
        match self.mode {
            ViewMode::Icons => (self.icon_zoom, (ICON_SIZES.len() - 1) as u8),
            ViewMode::List | ViewMode::Columns => (self.list_zoom, (ROW_SIZES.len() - 1) as u8),
        }
    }

    /// Set the current view's zoom level (clamped). Returns whether anything changed.
    pub fn set_zoom_level(&mut self, level: u8) -> bool {
        let (current, _) = self.zoom_level();
        self.zoom(i32::from(level) - i32::from(current))
    }

    pub fn reset_zoom(&mut self) {
        match self.mode {
            ViewMode::Icons => self.icon_zoom = DEFAULT_ICON_ZOOM,
            ViewMode::List | ViewMode::Columns => self.list_zoom = 0,
        }
    }

    pub fn toggle_column(&mut self, c: Column) {
        if let Some(i) = self.columns.iter().position(|x| *x == c) {
            self.columns.remove(i);
        } else {
            self.columns.push(c);
        }
    }

    pub fn move_column(&mut self, column: Column, target: Column) {
        let Some(from) = self.columns.iter().position(|c| *c == column) else {
            return;
        };
        let Some(to) = self.columns.iter().position(|c| *c == target) else {
            return;
        };
        self.columns.remove(from);
        self.columns.insert(to, column);
    }

    pub fn column_width(&self, column: Column) -> u16 {
        self.column_widths
            .get(&column)
            .copied()
            .unwrap_or_else(|| column.default_width())
    }

    pub fn set_column_width(&mut self, column: Column, width: u16) {
        let width = width.clamp(56, 640);
        if width == column.default_width() {
            self.column_widths.remove(&column);
        } else {
            self.column_widths.insert(column, width);
        }
    }

    pub fn pane_width(&self, first: bool) -> u16 {
        self.pane_widths[usize::from(!first)]
    }

    pub fn set_pane_width(&mut self, first: bool, width: u16) {
        self.pane_widths[usize::from(!first)] = width.clamp(160, 480);
    }

    fn encode(&self) -> String {
        let mode = match self.mode {
            ViewMode::List => "list",
            ViewMode::Icons => "icons",
            ViewMode::Columns => "columns",
        };
        let key = match self.sort.key {
            SortKey::Name => "name",
            SortKey::Column(column) => column.token(),
        };
        let cols: Vec<&str> = self.columns.iter().map(|c| c.token()).collect();
        let widths = self
            .column_widths
            .iter()
            .map(|(c, w)| format!("{}:{w}", c.token()))
            .collect::<Vec<_>>();
        format!(
            "{mode} {key} {} {} z{} l{} cols={} widths={} panes={},{}",
            if self.sort.descending { "desc" } else { "asc" },
            if self.sort.folders_first {
                "folders-first"
            } else {
                "mixed"
            },
            self.icon_zoom,
            self.list_zoom,
            cols.join(","),
            widths.join(","),
            self.pane_width(true),
            self.pane_width(false),
        )
    }

    /// Lenient: unknown tokens are ignored so older/newer files still load.
    fn decode(s: &str) -> Self {
        let mut v = ViewSettings::default();
        for tok in s.split_ascii_whitespace() {
            match tok {
                "list" => v.mode = ViewMode::List,
                "icons" => v.mode = ViewMode::Icons,
                "columns" => v.mode = ViewMode::Columns,
                "name" => v.sort.key = SortKey::Name,
                "asc" => v.sort.descending = false,
                "desc" => v.sort.descending = true,
                "folders-first" => v.sort.folders_first = true,
                "mixed" => v.sort.folders_first = false,
                t => {
                    if let Some(column) = Column::from_token(t) {
                        v.sort.key = SortKey::Column(column);
                    } else if let Some(cols) = t.strip_prefix("cols=") {
                        v.columns.clear();
                        for c in cols.split(',').filter_map(Column::from_token) {
                            if !v.columns.contains(&c) {
                                v.columns.push(c);
                            }
                        }
                    } else if let Some(widths) = t.strip_prefix("widths=") {
                        for (c, w) in widths.split(',').filter_map(|w| w.split_once(':')) {
                            if let (Some(c), Ok(w)) = (Column::from_token(c), w.parse()) {
                                v.set_column_width(c, w);
                            }
                        }
                    } else if let Some((first, rest)) =
                        t.strip_prefix("panes=").and_then(|p| p.split_once(','))
                    {
                        if let (Ok(first), Ok(rest)) = (first.parse(), rest.parse()) {
                            v.set_pane_width(true, first);
                            v.set_pane_width(false, rest);
                        }
                    } else if let Some(z) = t.strip_prefix('z').and_then(|z| z.parse().ok()) {
                        v.icon_zoom = z;
                    } else if let Some(z) = t.strip_prefix('l').and_then(|z| z.parse().ok()) {
                        v.list_zoom = z;
                    }
                }
            }
        }
        v
    }
}

/// Per-folder view properties plus the default for folders never customised.
#[derive(Debug, Default)]
pub struct ViewStore {
    pub default: ViewSettings,
    global: Option<ViewSettings>,
    pub icon_style: IconStyle,
    folders: HashMap<PathBuf, ViewSettings>,
    file: Option<PathBuf>,
}

impl ViewStore {
    /// `$XDG_STATE_HOME/xxplorer/views` (callers pass the state dir; xx-core has no XDG code).
    pub fn load(file: PathBuf) -> Self {
        let mut store = std::fs::read(&file)
            .map(|b| Self::parse(&b))
            .unwrap_or_default();
        store.file = Some(file);
        store
    }

    pub fn parse(bytes: &[u8]) -> Self {
        let mut store = ViewStore::default();
        for line in bytes.split(|&b| b == b'\n') {
            let Some(tab) = line.iter().position(|&b| b == b'\t') else {
                continue;
            };
            let settings = ViewSettings::decode(&String::from_utf8_lossy(&line[..tab]));
            let path = unescape(&line[tab + 1..]);
            if path == b"@icons" {
                store.icon_style = IconStyle::from_token(&String::from_utf8_lossy(&line[..tab]))
                    .unwrap_or_default();
            } else if path == b"@system-icons" {
                // Written before icon styles: only ever "system".
                if &line[..tab] == b"system" {
                    store.icon_style = IconStyle::System;
                }
            } else if path == b"@global" {
                store.global = Some(settings);
            } else if path.is_empty() {
                store.default = settings;
            } else {
                store
                    .folders
                    .insert(PathBuf::from(OsStr::from_bytes(&path)), settings);
            }
        }
        store
    }

    pub fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(self.default.encode().as_bytes());
        out.extend_from_slice(b"\t\n");
        if self.icon_style != IconStyle::default() {
            out.extend_from_slice(self.icon_style.token().as_bytes());
            out.extend_from_slice(b"\t@icons\n");
        }
        if let Some(settings) = &self.global {
            out.extend_from_slice(settings.encode().as_bytes());
            out.extend_from_slice(b"\t@global\n");
        }
        let mut folders: Vec<_> = self.folders.iter().collect();
        folders.sort_by(|a, b| a.0.cmp(b.0));
        for (path, s) in folders {
            out.extend_from_slice(s.encode().as_bytes());
            out.push(b'\t');
            escape(path.as_os_str().as_bytes(), &mut out);
            out.push(b'\n');
        }
        out
    }

    /// Settings for `dir`: its own if it has any, else the default.
    pub fn get(&self, dir: &Path) -> ViewSettings {
        self.global
            .as_ref()
            .or_else(|| self.folders.get(dir))
            .cloned()
            .unwrap_or_else(|| self.default.clone())
    }

    /// Whether `dir` has settings of its own (not global mode's, not the default).
    pub fn has_own(&self, dir: &Path) -> bool {
        self.global.is_none() && self.folders.contains_key(dir)
    }

    /// Update the active scope. In folder mode the last-used settings also seed new folders.
    pub fn set(&mut self, dir: &Path, settings: ViewSettings) {
        if self.global.is_some() {
            self.global = Some(settings);
        } else {
            self.default = settings.clone();
            self.folders.insert(dir.to_path_buf(), settings);
        }
    }

    pub fn is_global(&self) -> bool {
        self.global.is_some()
    }

    pub fn toggle_global(&mut self, current: ViewSettings) {
        self.global = if self.global.is_some() {
            None
        } else {
            Some(current)
        };
    }

    /// Write atomically (temp file + rename) so a crash never leaves a torn file.
    pub fn save(&self) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = file.with_extension("tmp");
        std::fs::write(&tmp, self.serialize())?;
        std::fs::rename(&tmp, file)
    }
}

pub(crate) fn escape(bytes: &[u8], out: &mut Vec<u8>) {
    for &b in bytes {
        match b {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b => out.push(b),
        }
    }
}

pub(crate) fn unescape(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut it = bytes.iter();
    while let Some(&b) = it.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        match it.next() {
            Some(b't') => out.push(b'\t'),
            Some(b'n') => out.push(b'\n'),
            Some(&o) => out.push(o),
            None => out.push(b'\\'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn trash_columns_sort_by_origin_and_deletion_time() {
        use crate::entry::TrashInfo;
        let trashed = |name: &str, from: &str, when: &str| {
            let mut entry = e(name, false, 1, 0);
            entry.trash = Some(Box::new(TrashInfo::new(
                PathBuf::from(from).join(name),
                when,
            )));
            entry
        };
        let old = trashed("a", "/home/me/Pictures", "2026-01-02T03:04:05");
        let new = trashed("b", "/home/me/Documents", "2026-11-30T10:21:00");
        let newest_first = SortSpec::default().clicked(SortKey::Column(Column::Deleted));
        assert!(newest_first.descending, "deletion time starts newest first");
        assert_eq!(newest_first.cmp(&new, &old), Ordering::Less);
        let by_origin = SortSpec::default().clicked(SortKey::Column(Column::OriginalLocation));
        assert_eq!(
            by_origin.cmp(&new, &old),
            Ordering::Less,
            "Documents before Pictures"
        );
        assert!(Column::Deleted.trash_only() && !Column::Size.trash_only());
        assert_eq!(Column::from_token("origin"), Some(Column::OriginalLocation));
    }

    fn e(name: &str, dir: bool, size: u64, age: u64) -> Entry {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 - age);
        Entry::new(PathBuf::from("/d").join(name), dir, size, Some(t))
    }

    fn sorted(spec: SortSpec, mut v: Vec<Entry>) -> Vec<String> {
        v.sort_by(|a, b| spec.cmp(a, b));
        v.into_iter().map(|e| e.display_name).collect()
    }

    #[test]
    fn media_columns_sort_with_missing_values_last() {
        use crate::media::Media;
        use std::sync::Arc;
        let with = |name: &str, media: Option<Media>| {
            let mut x = e(name, false, 1, 1);
            x.media = media.map(Arc::new);
            x
        };
        let dims = |w, h| Media {
            dimensions: Some((w, h)),
            ..Media::default()
        };
        let items = || {
            vec![
                with("unread.txt", None),
                with("small.png", Some(dims(10, 10))),
                with("nothing.bin", Some(Media::default())),
                with("wide.png", Some(dims(400, 3))),
                with("big.png", Some(dims(100, 100))),
            ]
        };
        let by_dims = SortSpec::default().clicked(SortKey::Column(Column::Dimensions));
        assert!(by_dims.descending, "dimensions start largest first");
        assert_eq!(
            sorted(by_dims, items()),
            [
                "big.png",
                "wide.png",
                "small.png",
                "nothing.bin",
                "unread.txt"
            ]
        );
        let ascending = by_dims.clicked(SortKey::Column(Column::Dimensions));
        assert_eq!(
            sorted(ascending, items()),
            [
                "small.png",
                "wide.png",
                "big.png",
                "nothing.bin",
                "unread.txt"
            ],
            "items without a value stay last in both directions"
        );

        let artist = |name: &str, who: &str| {
            with(
                name,
                Some(Media {
                    artist: Some(who.into()),
                    ..Media::default()
                }),
            )
        };
        let songs = vec![
            artist("1.mp3", "band 10"),
            artist("2.mp3", "Band 9"),
            artist("3.mp3", "abba"),
        ];
        let by_artist = SortSpec::default().clicked(SortKey::Column(Column::Artist));
        assert!(!by_artist.descending);
        assert_eq!(sorted(by_artist, songs), ["3.mp3", "2.mp3", "1.mp3"]);

        assert!(
            Column::MEDIA
                .iter()
                .all(|c| c.is_media() && Column::ALL.contains(c))
        );
        assert!(!Column::Size.is_media());
        for c in Column::ALL {
            assert_eq!(Column::from_token(c.token()), Some(c), "{c:?}");
        }
    }

    #[test]
    fn sort_keys_and_directions() {
        let items = || {
            vec![
                e("b.txt", false, 10, 1),
                e("a.txt", false, 30, 3),
                e("c.txt", false, 20, 2),
                e("dir", true, 0, 9),
            ]
        };
        let spec = SortSpec::default();
        assert_eq!(sorted(spec, items()), ["dir", "a.txt", "b.txt", "c.txt"]);
        let desc = spec.clicked(SortKey::Name);
        assert_eq!(sorted(desc, items()), ["dir", "c.txt", "b.txt", "a.txt"]);
        let size = spec.clicked(SortKey::Column(Column::Size));
        assert!(size.descending);
        assert_eq!(sorted(size, items()), ["dir", "a.txt", "c.txt", "b.txt"]);
        let newest = spec.clicked(SortKey::Column(Column::Modified));
        assert_eq!(sorted(newest, items()), ["dir", "b.txt", "c.txt", "a.txt"]);
        let mixed = SortSpec {
            folders_first: false,
            ..spec
        };
        assert_eq!(sorted(mixed, items()), ["a.txt", "b.txt", "c.txt", "dir"]);
    }

    #[test]
    fn kind_sort_uses_type_names_then_name() {
        let mut a = e("z.md", false, 1, 1);
        a.type_name = Some("Markdown document".into());
        let mut b = e("a.toml", false, 1, 1);
        b.type_name = Some("TOML document".into());
        let mut c = e("b.md", false, 1, 1);
        c.type_name = Some("Markdown document".into());
        let spec = SortSpec::default().clicked(SortKey::Column(Column::Kind));
        assert_eq!(sorted(spec, vec![a, b, c]), ["b.md", "z.md", "a.toml"]);
    }

    #[test]
    fn store_round_trips_byte_paths() {
        let mut s = ViewStore::default();
        let weird = PathBuf::from(OsStr::from_bytes(b"/tmp/a\tb\\c\nd\xff"));
        let mut v = ViewSettings {
            mode: ViewMode::Icons,
            icon_zoom: 4,
            ..ViewSettings::default()
        };
        v.sort = v.sort.clicked(SortKey::Column(Column::Size));
        v.toggle_column(Column::Kind);
        v.toggle_column(Column::Permissions);
        v.move_column(Column::Permissions, Column::Modified);
        v.set_column_width(Column::Permissions, 138);
        v.set_pane_width(true, 275);
        s.icon_style = IconStyle::Soft3d;
        s.set(&weird, v.clone());
        s.set(Path::new("/home"), ViewSettings::default());
        let back = ViewStore::parse(&s.serialize());
        assert_eq!(back.get(&weird), v);
        assert_eq!(back.icon_style, IconStyle::Soft3d);
        assert_eq!(back.get(Path::new("/home")), ViewSettings::default());
        // The last set becomes the default for unknown folders.
        assert_eq!(back.get(Path::new("/elsewhere")), ViewSettings::default());
        assert_eq!(
            v.columns,
            [Column::Permissions, Column::Modified, Column::Size]
        );
    }

    #[test]
    fn icon_style_reads_the_old_system_icons_line() {
        let old = ViewStore::parse(b"\t\nsystem\t@system-icons\n");
        assert_eq!(old.icon_style, IconStyle::System);
        let new = ViewStore::parse(&old.serialize());
        assert_eq!(new.icon_style, IconStyle::System);
        assert_eq!(
            ViewStore::parse(b"bogus\t@icons\n").icon_style,
            IconStyle::Flat
        );
        // Line was the default before the bundled sets; a saved choice of it is kept.
        let line = ViewStore {
            icon_style: IconStyle::Line,
            ..ViewStore::default()
        };
        assert_eq!(
            ViewStore::parse(&line.serialize()).icon_style,
            IconStyle::Line
        );
        assert!(
            !String::from_utf8_lossy(&ViewStore::default().serialize()).contains("@icons"),
            "the default style isn't written"
        );
    }

    #[test]
    fn global_overrides_existing_folders_until_disabled() {
        let a = Path::new("/a");
        let b = Path::new("/b");
        let mut store =
            ViewStore::parse(b"icons name asc folders-first z2 l0 cols=modified,size,kind\t/a\n");
        store.toggle_global(store.get(a));
        let mut global = store.get(b);
        global.mode = ViewMode::Columns;
        store.set(b, global.clone());

        let mut store = ViewStore::parse(&store.serialize());
        assert!(store.is_global());
        assert_eq!(store.get(a), global);
        assert_eq!(store.get(b), global);
        store.toggle_global(global);
        assert_eq!(store.get(a).mode, ViewMode::Icons);
        assert_eq!(store.get(b), ViewSettings::default());
    }

    #[test]
    fn store_saves_atomically_and_tolerates_junk() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("state/views");
        let mut s = ViewStore::load(f.clone());
        s.set(
            Path::new("/x"),
            ViewSettings {
                mode: ViewMode::Columns,
                ..Default::default()
            },
        );
        s.save().unwrap();
        assert!(!f.with_extension("tmp").exists());
        let back = ViewStore::load(f.clone());
        assert_eq!(back.get(Path::new("/x")).mode, ViewMode::Columns);
        std::fs::write(&f, b"garbage\nicons bogus z99\t/y\n").unwrap();
        let junk = ViewStore::load(f);
        assert_eq!(junk.get(Path::new("/y")).mode, ViewMode::Icons);
        assert_eq!(junk.get(Path::new("/y")).icon_size(), 256.);
    }

    #[test]
    fn zoom_levels_for_the_slider() {
        let mut v = ViewSettings::default();
        assert_eq!(v.zoom_level(), (0, 2));
        assert!(v.set_zoom_level(2));
        assert_eq!(v.row_size(), (48., 32.));
        assert_eq!(
            v.row_size_for(true),
            (40., 32.),
            "dense rows keep their icon size"
        );
        assert!(
            !v.set_zoom_level(9),
            "clamped to the top level, already there"
        );
        v.mode = ViewMode::Icons;
        assert_eq!(v.zoom_level(), (DEFAULT_ICON_ZOOM, 6));
        assert!(v.set_zoom_level(0));
        assert_eq!(v.icon_size(), 32.);
        v.mode = ViewMode::List;
        assert_eq!(v.zoom_level(), (2, 2), "each view keeps its own level");
    }

    #[test]
    fn zoom_clamps_per_view() {
        let mut v = ViewSettings::default();
        assert!(v.zoom(1));
        assert_eq!(v.row_size(), (40., 22.));
        assert!(v.zoom(5));
        assert!(!v.zoom(1));
        v.mode = ViewMode::Icons;
        assert!(v.zoom(-1));
        assert_eq!(v.icon_size(), 48.);
        v.reset_zoom();
        assert_eq!(v.icon_size(), 64.);
    }
}
