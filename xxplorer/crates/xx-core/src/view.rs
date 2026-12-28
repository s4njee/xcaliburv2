//! View properties (plan §5 "Views"): mode, sort, zoom and list columns, remembered per folder
//! like Dolphin's view properties, with a default for folders never customised.
//!
//! Stored in `$XDG_STATE_HOME/xxplorer/views`, one folder per line:
//! `<settings>\t<escaped path>`. An empty path marks the folder defaults, `@global`
//! marks the active global override and `@icons` holds the icon style. Absolute paths are bytes, with backslashes, tabs and
//! newlines escaped.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::entry::Entry;
use crate::group::GroupBy;
use crate::sort::natural_cmp;
#[cfg(windows)]
#[path = "view_windows.rs"]
mod windows;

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
            IconStyle::System if cfg!(target_os = "macos") => "macOS",
            IconStyle::System if cfg!(windows) => "Windows",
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
    Gallery,
}

impl ViewMode {
    pub const ALL: [ViewMode; 4] = [
        ViewMode::List,
        ViewMode::Icons,
        ViewMode::Columns,
        ViewMode::Gallery,
    ];

    /// The word for it in `config.toml` (`[view] default_mode`, S16).
    pub fn token(self) -> &'static str {
        match self {
            ViewMode::List => "list",
            ViewMode::Icons => "icons",
            ViewMode::Columns => "columns",
            ViewMode::Gallery => "gallery",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.token() == token)
    }
}

/// S16: what a folder with no view of its own opens in, when one is chosen in Settings (else
/// the last-used view). The rest (sorting, groups, widths) is still the last-used view's.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NewFolderView {
    pub mode: ViewMode,
    pub icon_zoom: u8,
    pub list_zoom: u8,
    pub columns: Vec<Column>,
}

impl Default for NewFolderView {
    fn default() -> Self {
        let view = ViewSettings::default();
        Self {
            mode: view.mode,
            icon_zoom: view.icon_zoom,
            list_zoom: view.list_zoom,
            columns: view.columns,
        }
    }
}

/// Put `column` where `target` is in `columns`, as dropping one header on another does: one
/// from before it goes after it, one from after it goes before. A column not shown yet is
/// added there (S17's list in Settings). Nothing when `target` isn't shown, or is `column`.
/// Whether anything changed.
pub fn place_column(columns: &mut Vec<Column>, column: Column, target: Column) -> bool {
    let Some(to) = columns.iter().position(|c| *c == target) else {
        return false;
    };
    if column == target {
        return false;
    }
    if let Some(from) = columns.iter().position(|c| *c == column) {
        columns.remove(from);
    }
    columns.insert(to, column);
    true
}

/// What [`ViewStore::forget_folders`] took away, for [`ViewStore::restore_folders`].
#[derive(Debug, Default, Clone)]
pub struct Forgotten {
    folders: HashMap<PathBuf, ViewSettings>,
    below: HashMap<PathBuf, ViewSettings>,
}

impl Forgotten {
    /// How many folders had a view of their own.
    pub fn len(&self) -> usize {
        self.folders.len()
    }

    pub fn is_empty(&self) -> bool {
        self.folders.is_empty() && self.below.is_empty()
    }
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

    /// Size and Kind define their own placement for folders.
    pub fn allows_folders_first(self) -> bool {
        !matches!(self, Self::Column(Column::Size | Column::Kind))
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
    /// What folders show in the Size column, which is what they sort by (S4). A setting too.
    pub folder_size: crate::config::FolderSize,
}

/// A row's Size cell, for sorting: bytes (files, and measured folders) come first in both
/// directions, then item counts, then rows with nothing shown.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Shown {
    Bytes(u64),
    Items(u32),
    Nothing,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            descending: false,
            folders_first: true,
            natural: true,
            case_sensitive: false,
            folder_size: crate::config::FolderSize::Items,
        }
    }
}

impl SortSpec {
    /// Total order for the listing. Size and Kind override the folders-first preference;
    /// equal keys fall back to ascending name, then the raw path.
    pub fn cmp(&self, a: &Entry, b: &Entry) -> Ordering {
        self.cmp_hidden(a, b, false)
    }

    /// [`SortSpec::cmp`], with hidden items after the others when `hidden_last` (settings
    /// backlog S1). When applied, folders first takes precedence over hidden items last.
    pub fn cmp_hidden(&self, a: &Entry, b: &Entry, hidden_last: bool) -> Ordering {
        if self.folders_first && self.key.allows_folders_first() && a.is_dir != b.is_dir {
            return b.is_dir.cmp(&a.is_dir);
        }
        if hidden_last && a.hidden != b.hidden {
            return a.hidden.cmp(&b.hidden);
        }
        let names =
            |x: &str, y: &str| crate::sort::name_cmp(x, y, self.natural, self.case_sensitive);
        let name = || names(&a.display_name, &b.display_name);
        // Sizes sort as they are shown (S4): an item count is never compared with bytes, and
        // rows with nothing shown stay last when the direction changes.
        if self.key == SortKey::Column(Column::Size) {
            let rank = |shown: &Shown| match shown {
                Shown::Bytes(_) => 0,
                Shown::Items(_) => 1,
                Shown::Nothing => 2,
            };
            let (x, y) = (self.shown(a), self.shown(b));
            if rank(&x) != rank(&y) {
                return rank(&x).cmp(&rank(&y));
            }
        }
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
        // Items outside the cloud stay below those in it, in both directions.
        if self.key == SortKey::Column(Column::CloudStatus)
            && a.cloud_state().is_some() != b.cloud_state().is_some()
        {
            return b.cloud_state().is_some().cmp(&a.cloud_state().is_some());
        }
        let key = match self.key {
            SortKey::Name => name(),
            SortKey::Column(Column::Modified) => a.modified.cmp(&b.modified),
            SortKey::Column(Column::Size) => self.shown(a).cmp(&self.shown(b)),
            SortKey::Column(Column::Kind) => {
                // Folder is one kind group. Reverse its placement with the other kinds
                // instead of pinning it above them even when the user reverses the column.
                b.is_dir.cmp(&a.is_dir).then_with(|| {
                    if a.is_dir {
                        Ordering::Equal
                    } else {
                        names(
                            a.type_name.as_deref().unwrap_or("File"),
                            b.type_name.as_deref().unwrap_or("File"),
                        )
                    }
                })
            }
            SortKey::Column(Column::Created) => a.created.cmp(&b.created),
            SortKey::Column(Column::Accessed) => a.accessed.cmp(&b.accessed),
            SortKey::Column(Column::Permissions) if cfg!(windows) => {
                a.permissions().cmp(&b.permissions())
            }
            SortKey::Column(Column::Permissions) => a.mode.cmp(&b.mode),
            SortKey::Column(Column::Owner) => {
                let named = |e: &Entry| e.owner_name.as_deref().unwrap_or_default().to_lowercase();
                (a.owner.cmp(&b.owner)).then_with(|| named(a).cmp(&named(b)))
            }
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
            SortKey::Column(Column::CloudStatus) => a.cloud_state().cmp(&b.cloud_state()),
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

    /// What the Size column shows for `e`.
    fn shown(&self, e: &Entry) -> Shown {
        use crate::config::FolderSize;
        match (e.is_dir, self.folder_size) {
            (false, _) => Shown::Bytes(e.size),
            (true, FolderSize::Size) => e.dir_size.map_or(Shown::Nothing, Shown::Bytes),
            (true, FolderSize::Items) => e.child_count.map_or(Shown::Nothing, Shown::Items),
            (true, FolderSize::None) => Shown::Nothing,
        }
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
        Column::Track => m.track.map(|n| MediaValue::Num(n.into())),
        Column::Title => text(&m.title),
        Column::Pages => m.pages.map(|p| MediaValue::Num(p.into())),
        Column::Authors => text(&m.authors),
        _ => None,
    }
}

fn text(s: &Option<Box<str>>) -> Option<MediaValue<'_>> {
    s.as_deref().map(MediaValue::Text)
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
    /// A song's number on its album (V21).
    Track,
    Title,
    Pages,
    Authors,
    /// macOS only: whether an item in a cloud folder is here, in the cloud or on its way.
    CloudStatus,
}

impl Column {
    pub const ALL: [Column; 24] = [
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
        Column::Track,
        Column::Title,
        Column::Pages,
        Column::Authors,
        Column::CloudStatus,
    ];

    /// Media and document columns, read from the files themselves (`xx-meta`).
    pub const MEDIA: [Column; 11] = [
        Column::Dimensions,
        Column::DateTaken,
        Column::Camera,
        Column::Length,
        Column::Bitrate,
        Column::Artist,
        Column::Album,
        Column::Track,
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

    /// Columns this system has values for.
    pub fn is_available(self) -> bool {
        match self {
            Column::CloudStatus => cfg!(target_os = "macos"),
            // Windows keeps a group with each item, but nothing uses it.
            Column::Group => !cfg!(windows),
            _ => true,
        }
    }

    /// The columns the header menu offers at its top level, in its order; the media ones are
    /// in its submenu (`Column::MEDIA`). Trash's own only `in_trash`. Settings ▸ View offers
    /// the same for new folders (S17), so the two lists can't drift apart.
    pub fn choosable(in_trash: bool) -> Vec<Column> {
        Column::ALL
            .into_iter()
            .filter(|c| !c.is_media() && (!c.trash_only() || in_trash) && c.is_available())
            .collect()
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
            Column::Permissions if cfg!(windows) => "Attributes",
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
            Column::Track => "Track",
            Column::Title => "Title",
            Column::Pages => "Pages",
            Column::Authors => "Authors",
            Column::CloudStatus => "Cloud status",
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
            // "COMPUTER\\ann"
            Column::Owner if cfg!(windows) => 180,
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
            Column::Pages | Column::Track => 70,
            Column::CloudStatus => 150,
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
            Column::Track => "track",
            Column::Title => "title",
            Column::Pages => "pages",
            Column::Authors => "authors",
            Column::CloudStatus => "cloud",
        }
    }

    pub fn from_token(t: &str) -> Option<Self> {
        Column::ALL.into_iter().find(|c| c.token() == t)
    }
}

/// What a folder is optimised for (V21, Explorer's "Optimise this folder for"): each type sets
/// the view, the columns and the sort, and leaves zoom, widths and grouping alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FolderType {
    General,
    Pictures,
    Music,
    Videos,
}

impl FolderType {
    pub const ALL: [FolderType; 4] = [
        FolderType::General,
        FolderType::Pictures,
        FolderType::Music,
        FolderType::Videos,
    ];

    pub fn token(self) -> &'static str {
        match self {
            FolderType::General => "general",
            FolderType::Pictures => "pictures",
            FolderType::Music => "music",
            FolderType::Videos => "videos",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            FolderType::General => "General items",
            FolderType::Pictures => "Pictures",
            FolderType::Music => "Music",
            FolderType::Videos => "Videos",
        }
    }

    /// The view, columns and sort: (mode, columns, sort key, descending).
    fn preset(self) -> (ViewMode, &'static [Column], SortKey, bool) {
        match self {
            FolderType::General => (
                ViewMode::List,
                &[Column::Modified, Column::Size, Column::Kind],
                SortKey::Name,
                false,
            ),
            // Oldest first, as a roll of film.
            FolderType::Pictures => (
                ViewMode::Icons,
                &[
                    Column::DateTaken,
                    Column::Dimensions,
                    Column::Size,
                    Column::Kind,
                ],
                SortKey::Column(Column::DateTaken),
                false,
            ),
            // In album order.
            FolderType::Music => (
                ViewMode::List,
                &[
                    Column::Track,
                    Column::Title,
                    Column::Artist,
                    Column::Album,
                    Column::Length,
                ],
                SortKey::Column(Column::Track),
                false,
            ),
            FolderType::Videos => (
                ViewMode::List,
                &[
                    Column::Length,
                    Column::Dimensions,
                    Column::Modified,
                    Column::Size,
                ],
                SortKey::Name,
                false,
            ),
        }
    }

    /// Give `view` this type's view, columns and sort.
    pub fn apply(self, view: &mut ViewSettings) {
        let (mode, columns, key, descending) = self.preset();
        view.mode = mode;
        view.columns = columns.to_vec();
        view.sort.key = key;
        view.sort.descending = descending;
    }

    /// The type whose view, columns and sort `view` has, if any.
    pub fn of(view: &ViewSettings) -> Option<Self> {
        Self::ALL.into_iter().find(|t| {
            let (mode, columns, key, descending) = t.preset();
            view.mode == mode
                && view.columns == columns
                && view.sort.key == key
                && view.sort.descending == descending
        })
    }

    /// What a folder mostly holds: the type of more than half its files, counting at least
    /// three. `files` gives each file's type, None for anything else; folders and sidecars
    /// (see [`FolderType::is_sidecar`]) are left out by the caller.
    pub fn detect(files: impl IntoIterator<Item = Option<FolderType>>) -> Option<Self> {
        let (mut all, mut counts) = (0usize, [0usize; 4]);
        for kind in files {
            all += 1;
            if let Some(kind) = kind {
                counts[kind as usize] += 1;
            }
        }
        if all < 3 {
            return None;
        }
        Self::ALL
            .into_iter()
            .find(|t| *t != FolderType::General && counts[*t as usize] * 2 > all)
    }

    /// Files that ride along with pictures and music and say nothing about the folder: a
    /// photo's XMP or AAE edits, a video's THM thumbnail, an album's CUE sheet or rip log.
    pub fn is_sidecar(name: &str) -> bool {
        name.rsplit_once('.').is_some_and(|(_, ext)| {
            ["xmp", "aae", "thm", "cue", "log", "m3u", "m3u8", "nfo"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        })
    }
}

/// Icon-view zoom: icon area in px per level; the design's 64 px is the default.
pub const ICON_SIZES: [f32; 9] = [32., 48., 64., 96., 128., 192., 256., 384., 512.];
pub const DEFAULT_ICON_ZOOM: u8 = 2;
pub const DEFAULT_STRIP_ZOOM: u8 = 1;
/// List/column-view zoom: (row height, icon size); the design's 32/16 is the default.
pub const ROW_SIZES: [(f32, f32); 6] = [
    (32., 16.),
    (40., 22.),
    (48., 32.),
    (64., 48.),
    (80., 64.),
    (112., 96.),
];
/// Row heights in a dense theme (Blackbird's 26px compact rows), same icon sizes.
pub const ROW_SIZES_DENSE: [(f32, f32); 6] = [
    (26., 16.),
    (32., 22.),
    (40., 32.),
    (56., 48.),
    (72., 64.),
    (104., 96.),
];
/// Row heights in Dark: OpenCode's 28 px rows and the 2 px between them.
pub const ROW_SIZES_PANELS: [(f32, f32); 6] = [
    (30., 16.),
    (38., 22.),
    (46., 32.),
    (62., 48.),
    (78., 64.),
    (110., 96.),
];

/// The macOS themes': Finder's 24 px rows for 16 px icons, then Dense's steps.
pub const ROW_SIZES_MAC: [(f32, f32); 6] = [
    (24., 16.),
    (30., 22.),
    (40., 32.),
    (56., 48.),
    (72., 64.),
    (104., 96.),
];

/// Which of the row heights a theme uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rows {
    Normal,
    Dense,
    Panels,
    Mac,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ViewSettings {
    pub mode: ViewMode,
    pub sort: SortSpec,
    /// The list and icon views show groups with headings (MAC-A14).
    pub group: Option<GroupBy>,
    /// Pictures of what is in the files, in place of their icons (S28).
    pub thumbnails: bool,
    pub icon_zoom: u8,
    pub list_zoom: u8,
    /// The thumbnails of the gallery's strip, among [`ICON_SIZES`].
    pub strip_zoom: u8,
    pub columns: Vec<Column>,
    column_widths: BTreeMap<Column, u16>,
    pane_widths: [u16; 2],
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            mode: ViewMode::List,
            sort: SortSpec::default(),
            group: None,
            thumbnails: true,
            icon_zoom: DEFAULT_ICON_ZOOM,
            list_zoom: 0,
            strip_zoom: DEFAULT_STRIP_ZOOM,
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

    pub fn strip_size(&self) -> f32 {
        ICON_SIZES[(self.strip_zoom as usize).min(ICON_SIZES.len() - 1)]
    }

    pub fn row_size(&self) -> (f32, f32) {
        self.row_size_for(Rows::Normal)
    }

    /// Row height and icon size at this zoom, in a theme's kind of rows.
    pub fn row_size_for(&self, rows: Rows) -> (f32, f32) {
        let sizes = match rows {
            Rows::Normal => ROW_SIZES,
            Rows::Dense => ROW_SIZES_DENSE,
            Rows::Panels => ROW_SIZES_PANELS,
            Rows::Mac => ROW_SIZES_MAC,
        };
        sizes[(self.list_zoom as usize).min(sizes.len() - 1)]
    }

    /// Ctrl+=/− on the current view. Returns whether anything changed.
    pub fn zoom(&mut self, delta: i32) -> bool {
        let (level, max) = match self.mode {
            ViewMode::Icons => (&mut self.icon_zoom, ICON_SIZES.len() - 1),
            ViewMode::Gallery => (&mut self.strip_zoom, ICON_SIZES.len() - 1),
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
            ViewMode::Gallery => (self.strip_zoom, (ICON_SIZES.len() - 1) as u8),
            ViewMode::List | ViewMode::Columns => (self.list_zoom, (ROW_SIZES.len() - 1) as u8),
        }
    }

    /// The icon size the current view's zoom gives, in design units: what the status bar's
    /// zoom slider is labelled with (UI-7).
    pub fn zoom_icon_size(&self) -> f32 {
        match self.mode {
            ViewMode::Icons => self.icon_size(),
            ViewMode::Gallery => self.strip_size(),
            ViewMode::List | ViewMode::Columns => self.row_size().1,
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
            ViewMode::Gallery => self.strip_zoom = DEFAULT_STRIP_ZOOM,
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
        if self.columns.contains(&column) {
            place_column(&mut self.columns, column, target);
        }
    }

    pub fn column_width(&self, column: Column) -> u16 {
        self.column_widths
            .get(&column)
            .copied()
            .unwrap_or_else(|| column.default_width())
    }

    /// The width the user dragged `column` to, if they did.
    pub fn chosen_column_width(&self, column: Column) -> Option<u16> {
        self.column_widths.get(&column).copied()
    }

    pub fn set_column_width(&mut self, column: Column, width: u16) {
        let width = width.clamp(*COLUMN_WIDTHS.start(), *COLUMN_WIDTHS.end());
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
            ViewMode::Gallery => "gallery",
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
        let group = (self.group).map_or_else(String::new, |by| format!(" group={}", by.token()));
        let thumbnails = if self.thumbnails {
            ""
        } else {
            " no-thumbnails"
        };
        format!(
            "{mode} {key} {} {} z{} l{} g{} cols={} widths={} panes={},{}{group}{thumbnails}",
            if self.sort.descending { "desc" } else { "asc" },
            if self.sort.folders_first {
                "folders-first"
            } else {
                "mixed"
            },
            self.icon_zoom,
            self.list_zoom,
            self.strip_zoom,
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
                "gallery" => v.mode = ViewMode::Gallery,
                "name" => v.sort.key = SortKey::Name,
                "asc" => v.sort.descending = false,
                "desc" => v.sort.descending = true,
                "folders-first" => v.sort.folders_first = true,
                "mixed" => v.sort.folders_first = false,
                "no-thumbnails" => v.thumbnails = false,
                t => {
                    if let Some(by) = t.strip_prefix("group=") {
                        v.group = GroupBy::from_token(by);
                    } else if let Some(column) = Column::from_token(t) {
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
                    } else if let Some(z) = t.strip_prefix('g').and_then(|z| z.parse().ok()) {
                        v.strip_zoom = z;
                    }
                }
            }
        }
        v
    }
}

/// How narrow and how wide a List view column can be, in design units.
pub const COLUMN_WIDTHS: std::ops::RangeInclusive<u16> = 56..=640;

/// Per-folder view properties plus the default for folders never customised.
#[derive(Debug, Default)]
pub struct ViewStore {
    /// The last-used view, which folders with none of their own take unless `new_folders`.
    pub default: ViewSettings,
    /// The view chosen in Settings for folders with none of their own (S16); from
    /// `config.toml`, so never saved here.
    pub new_folders: Option<NewFolderView>,
    global: Option<ViewSettings>,
    pub icon_style: IconStyle,
    folders: HashMap<PathBuf, ViewSettings>,
    /// Views applied to everything below a folder (S15's "Apply to all sub-folders"): a
    /// folder with no view of its own takes the nearest one above it.
    below: HashMap<PathBuf, ViewSettings>,
    file: Option<PathBuf>,
    /// The last change meant for folders already open: its number, and the folder it reaches
    /// down from, if not everywhere.
    pushed: (u64, Option<PathBuf>),
}

/// How the lines of `below` are marked in the file: real paths start with `/`.
#[cfg(unix)]
const BELOW: &[u8] = b"@below";

impl ViewStore {
    /// The file's name in the state folder.
    pub const FILE: &str = if cfg!(windows) {
        "views.windows-v1"
    } else {
        "views"
    };

    /// `$XDG_STATE_HOME/xxplorer/views` (callers pass the state dir; xx-core has no XDG code).
    #[cfg(unix)]
    pub fn load(file: PathBuf) -> Self {
        let mut store = std::fs::read(&file)
            .map(|b| Self::parse(&b))
            .unwrap_or_default();
        store.file = Some(file);
        store
    }

    #[cfg(unix)]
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
            } else if let Some(dir) = path.strip_prefix(BELOW)
                && dir.starts_with(b"/")
            {
                store
                    .below
                    .insert(PathBuf::from(OsStr::from_bytes(dir)), settings);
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

    #[cfg(unix)]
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
        let mut below: Vec<_> = self.below.iter().collect();
        below.sort_by(|a, b| a.0.cmp(b.0));
        for (path, s) in below {
            out.extend_from_slice(s.encode().as_bytes());
            out.push(b'\t');
            out.extend_from_slice(BELOW);
            escape(path.as_os_str().as_bytes(), &mut out);
            out.push(b'\n');
        }
        out
    }

    /// Settings for `dir`: global mode's, else its own, else what was applied to a folder
    /// above it, else the view for new folders.
    pub fn get(&self, dir: &Path) -> ViewSettings {
        self.global
            .as_ref()
            .or_else(|| self.folders.get(dir))
            .or_else(|| dir.ancestors().skip(1).find_map(|up| self.below.get(up)))
            .cloned()
            .unwrap_or_else(|| self.for_new_folder())
    }

    /// The view a folder with none of its own opens in (S16): the one chosen in Settings,
    /// with the last-used view's sorting and widths, else the last-used view.
    pub fn for_new_folder(&self) -> ViewSettings {
        let mut view = self.default.clone();
        // Turned off for a folder, not for the next ones.
        view.thumbnails = true;
        if let Some(chosen) = &self.new_folders {
            view.mode = chosen.mode;
            view.icon_zoom = chosen.icon_zoom.min(ICON_SIZES.len() as u8 - 1);
            view.list_zoom = chosen.list_zoom.min(ROW_SIZES.len() as u8 - 1);
            view.columns.clone_from(&chosen.columns);
        }
        view
    }

    /// Whether `dir` opens in the view for new folders: no view of its own, none for all
    /// folders, and none applied from a folder above it. Only these take a folder type from
    /// what they hold (V21).
    pub fn is_new(&self, dir: &Path) -> bool {
        self.global.is_none()
            && !self.folders.contains_key(dir)
            && !dir
                .ancestors()
                .skip(1)
                .any(|up| self.below.contains_key(up))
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

    fn push(&mut self, below: Option<&Path>) {
        self.pushed = (self.pushed.0 + 1, below.map(Path::to_path_buf));
    }

    /// The number of the last change meant for folders already open.
    pub fn pushes(&self) -> u64 {
        self.pushed.0
    }

    /// Whether a view that shows `dir`, and has followed up to push `seen`, takes the saved view
    /// again. Two panes each keep their own sorting and view, so what one of them saves is for
    /// the next time a folder opens. Only the view for all folders is shared, and what was asked
    /// for several folders at once reaches those that are open.
    pub fn reaches(&self, dir: &Path, seen: u64) -> bool {
        let (number, below) = &self.pushed;
        self.is_global() || *number != seen && below.as_ref().is_none_or(|top| dir.starts_with(top))
    }

    /// The view chosen in Settings for folders with none of their own (S16).
    pub fn set_new_folders(&mut self, chosen: Option<NewFolderView>) {
        if self.new_folders != chosen {
            self.new_folders = chosen;
            self.push(None);
        }
    }

    /// S15: give `dir` and every folder below it `settings`, as Dolphin's "Apply to all
    /// sub-folders": those with a view of their own get it, and the rest take it from `dir`
    /// (not the view for new folders). How many folders below with their own view changed.
    /// Nothing in global mode.
    pub fn apply_below(&mut self, dir: &Path, settings: &ViewSettings) -> usize {
        if self.global.is_some() {
            return 0;
        }
        let mut below = 0;
        for (path, own) in &mut self.folders {
            if path != dir && path.starts_with(dir) && own != settings {
                *own = settings.clone();
                below += 1;
            }
        }
        // This one covers whatever was applied further down.
        self.below.retain(|path, _| !path.starts_with(dir));
        self.below.insert(dir.to_path_buf(), settings.clone());
        self.set(dir, settings.clone());
        self.push(Some(dir));
        below
    }

    /// How many folders have a view of their own.
    pub fn folder_count(&self) -> usize {
        self.folders.len()
    }

    /// S15: forget every folder's own view, and what was applied below folders; they take
    /// the view for new folders (or the global one) again. What was forgotten, for
    /// [`Self::restore_folders`].
    pub fn forget_folders(&mut self) -> Forgotten {
        self.push(None);
        Forgotten {
            folders: std::mem::take(&mut self.folders),
            below: std::mem::take(&mut self.below),
        }
    }

    /// Undo [`Self::forget_folders`]; a folder given a view since keeps the newer one.
    pub fn restore_folders(&mut self, forgotten: Forgotten) {
        self.push(None);
        for (path, settings) in forgotten.folders {
            self.folders.entry(path).or_insert(settings);
        }
        for (path, settings) in forgotten.below {
            self.below.entry(path).or_insert(settings);
        }
    }

    /// Global mode on or off; turning it on starts from `current`.
    pub fn set_global(&mut self, on: bool, current: ViewSettings) {
        if on != self.global.is_some() {
            self.toggle_global(current);
        }
    }

    pub fn toggle_global(&mut self, current: ViewSettings) {
        self.push(None);
        self.global = if self.global.is_some() {
            None
        } else {
            Some(current)
        };
    }

    /// Write atomically (temp file + rename) so a crash never leaves a torn file.
    #[cfg(unix)]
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// V21: a folder type sets the view, the columns and the sort, and is recognised again.
    #[test]
    fn folder_types_set_view_columns_and_sort() {
        let mut view = ViewSettings {
            icon_zoom: 4,
            ..ViewSettings::default()
        };
        assert_eq!(FolderType::of(&view), Some(FolderType::General));
        FolderType::Pictures.apply(&mut view);
        assert_eq!(view.mode, ViewMode::Icons);
        assert_eq!(view.sort.key, SortKey::Column(Column::DateTaken));
        assert_eq!(view.columns[0], Column::DateTaken);
        assert_eq!(view.icon_zoom, 4, "zoom stays");
        assert_eq!(FolderType::of(&view), Some(FolderType::Pictures));
        FolderType::Music.apply(&mut view);
        assert_eq!(view.mode, ViewMode::List);
        assert_eq!(view.sort.key, SortKey::Column(Column::Track));
        assert!(
            view.columns
                .starts_with(&[Column::Track, Column::Title, Column::Artist])
        );
        FolderType::Videos.apply(&mut view);
        assert!(view.columns.contains(&Column::Length));
        view.columns.push(Column::Owner);
        assert_eq!(FolderType::of(&view), None, "changed after: no type");
        for t in FolderType::ALL {
            assert_eq!(FolderType::from_token(t.token()), Some(t));
        }
        assert_eq!(Column::from_token("track"), Some(Column::Track));
        assert!(Column::Track.is_media());
    }

    /// V21: more than half the files, and at least three, decide the type.
    #[test]
    fn folders_that_are_mostly_one_kind_are_recognised() {
        use FolderType::{Music, Pictures, Videos};
        assert_eq!(FolderType::detect([Some(Pictures); 3]), Some(Pictures));
        assert_eq!(FolderType::detect([Some(Pictures); 2]), None, "too few");
        // An album with its cover.
        let album = [Some(Music), Some(Music), Some(Music), Some(Pictures)];
        assert_eq!(FolderType::detect(album), Some(Music));
        assert_eq!(
            FolderType::detect([Some(Videos), Some(Videos), None, None]),
            None,
            "half"
        );
        assert_eq!(
            FolderType::detect([Some(Videos), Some(Videos), Some(Music), None, Some(Videos)]),
            Some(Videos)
        );
        assert_eq!(FolderType::detect([None; 5]), None);
        assert!(FolderType::is_sidecar("IMG_0001.XMP"));
        assert!(!FolderType::is_sidecar("IMG_0001.jpg"));
    }

    /// V21: only folders that open in the view for new folders are recognised.
    #[test]
    fn only_folders_without_a_view_are_new() {
        let mut store = ViewStore::default();
        assert!(store.is_new(Path::new("/m/a")));
        store.set(Path::new("/m/a"), ViewSettings::default());
        assert!(!store.is_new(Path::new("/m/a")));
        assert!(store.is_new(Path::new("/m/b")));
        store.apply_below(Path::new("/m"), &ViewSettings::default());
        assert!(!store.is_new(Path::new("/m/b/c")), "covered from above");
    }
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
    fn cloud_status_sorts_what_needs_attention_first() {
        use crate::cloud::CloudState;
        let with = |name: &str, state: Option<CloudState>| {
            let mut x = e(name, false, 1, 1);
            x.cloud = state.map(Into::into);
            x
        };
        let items = || {
            let mut unread = with("d-flag-only", None);
            unread.online_only = true;
            vec![
                with("a-local", None),
                with("b-here", Some(CloudState::Downloaded)),
                with("c-broken", Some(CloudState::Problem)),
                unread,
                with("e-going", Some(CloudState::Uploading)),
            ]
        };
        let by = SortSpec::default().clicked(SortKey::Column(Column::CloudStatus));
        assert_eq!(
            sorted(by, items()),
            ["c-broken", "e-going", "d-flag-only", "b-here", "a-local"]
        );
        let back = by.clicked(SortKey::Column(Column::CloudStatus));
        assert_eq!(
            sorted(back, items()),
            ["b-here", "d-flag-only", "e-going", "c-broken", "a-local"]
        );
        assert_eq!(Column::from_token("cloud"), Some(Column::CloudStatus));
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
        assert_eq!(sorted(size, items()), ["a.txt", "c.txt", "b.txt", "dir"]);
        assert_eq!(
            sorted(size.clicked(SortKey::Column(Column::Size)), items()),
            ["b.txt", "c.txt", "a.txt", "dir"]
        );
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
        let mut archive = e("backup.zip", false, 1, 1);
        archive.type_name = Some("Archive".into());
        let folder = e("docs", true, 4096, 1);
        let unknown = e("binary", false, 1, 1);
        let files = vec![a, b, c, archive, folder, unknown];
        let key = SortKey::Column(Column::Kind);
        let spec = SortSpec::default().clicked(key);
        assert!(spec.folders_first, "the Name preference is unchanged");
        assert_eq!(
            sorted(spec, files.clone()),
            ["docs", "backup.zip", "binary", "b.md", "z.md", "a.toml"]
        );
        assert_eq!(
            sorted(spec.clicked(key), files),
            ["a.toml", "b.md", "z.md", "binary", "backup.zip", "docs"]
        );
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
    fn thumbnails_are_turned_off_for_one_folder() {
        let card = Path::new("/media/card");
        let mut s = ViewStore::default();
        let off = ViewSettings {
            thumbnails: false,
            ..ViewSettings::default()
        };
        s.set(card, off.clone());
        let mut s = ViewStore::parse(&s.serialize());
        assert!(!s.get(card).thumbnails);
        assert!(s.get(Path::new("/elsewhere")).thumbnails);
        // Unless it's asked for everywhere, or below.
        s.apply_below(card, &off);
        assert!(!s.get(&card.join("DCIM")).thumbnails);
        s.toggle_global(off);
        assert!(!s.get(Path::new("/elsewhere")).thumbnails);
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
    fn gallery_mode_persists_per_folder_with_a_strip_size_of_its_own() {
        let mut store = ViewStore::default();
        let folder = Path::new("/photos");
        let mut view = ViewSettings {
            mode: ViewMode::Gallery,
            ..ViewSettings::default()
        };
        assert_eq!(view.strip_size(), 48.);
        assert!(view.zoom(-1));
        assert_eq!(view.strip_size(), 32.);
        assert_eq!(view.icon_size(), ViewSettings::default().icon_size());
        assert_eq!(view.row_size(), ViewSettings::default().row_size());
        store.set(folder, view.clone());
        store.set(Path::new("/notes"), ViewSettings::default());
        let restored = ViewStore::parse(&store.serialize());
        assert_eq!(restored.get(folder), view);
        assert_eq!(restored.get(Path::new("/notes")).mode, ViewMode::List);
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

    /// S15: apply below a folder, forget all, undo the forgetting; global mode keeps them.
    #[test]
    fn folder_views_apply_below_and_are_forgotten_and_restored() {
        let mut store = ViewStore::default();
        let (top, child, deep, other) = (
            Path::new("/p"),
            Path::new("/p/a"),
            Path::new("/p/a/b"),
            Path::new("/q"),
        );
        let icons = ViewSettings {
            mode: ViewMode::Icons,
            ..Default::default()
        };
        let list = ViewSettings::default();
        for dir in [child, deep, other] {
            store.set(dir, list.clone());
        }
        assert_eq!(store.apply_below(top, &icons), 2);
        for dir in [top, child, deep] {
            assert_eq!(store.get(dir).mode, ViewMode::Icons, "{}", dir.display());
        }
        assert_eq!(store.get(other).mode, ViewMode::List);
        assert_eq!(store.folder_count(), 4);
        // Global mode leaves them as they are, and applies nothing below.
        store.set_global(true, list.clone());
        assert_eq!(store.apply_below(top, &list), 0);
        store.set_global(false, list.clone());
        assert_eq!(store.get(deep).mode, ViewMode::Icons);
        // Forget, then a folder gets a view of its own, then Undo: the newer one stays.
        let forgotten = store.forget_folders();
        assert_eq!((forgotten.len(), store.folder_count()), (4, 0));
        assert!(!store.has_own(child));
        store.set(child, list.clone());
        store.restore_folders(forgotten);
        assert_eq!(store.folder_count(), 4);
        assert_eq!(store.get(child).mode, ViewMode::List);
        assert_eq!(store.get(deep).mode, ViewMode::Icons);
    }

    /// S17: a column dropped on another goes there, as the header's drag does; one not shown
    /// yet is added there.
    #[test]
    fn columns_are_placed_where_they_are_dropped() {
        use Column::{Created, Kind, Modified, Size};
        let mut columns = vec![Modified, Size, Kind];
        assert!(place_column(&mut columns, Modified, Kind), "down: after it");
        assert_eq!(columns, [Size, Kind, Modified]);
        assert!(place_column(&mut columns, Modified, Size), "up: before it");
        assert_eq!(columns, [Modified, Size, Kind]);
        assert!(
            place_column(&mut columns, Created, Size),
            "a new one goes before it"
        );
        assert_eq!(columns, [Modified, Created, Size, Kind]);
        assert!(!place_column(&mut columns, Size, Size));
        assert!(
            !place_column(&mut columns, Size, Column::Owner),
            "not onto a hidden one"
        );
        assert_eq!(columns, [Modified, Created, Size, Kind]);
        // The header's own drag never adds one.
        let mut view = ViewSettings::default();
        view.move_column(Created, Size);
        assert_eq!(view.columns, [Modified, Size, Kind]);
        view.move_column(Kind, Modified);
        assert_eq!(view.columns, [Kind, Modified, Size]);
        // What the header menu offers: no media columns (their submenu), Trash's own only there.
        let offered = Column::choosable(false);
        assert!(offered.contains(&Created) && !offered.contains(&Column::Dimensions));
        assert!(!offered.contains(&Column::Deleted));
        assert!(Column::choosable(true).contains(&Column::Deleted));
    }

    /// S16: folders with no view of their own open in the one chosen for new folders, and
    /// folders with their own, or below one given "Apply to all sub-folders", keep theirs.
    #[test]
    fn new_folders_open_in_the_chosen_view_and_others_keep_theirs() {
        let mut store = ViewStore::default();
        let (own, fresh, top, under) = (
            Path::new("/own"),
            Path::new("/fresh"),
            Path::new("/top"),
            Path::new("/top/x/y"),
        );
        let columns = ViewSettings {
            mode: ViewMode::Columns,
            list_zoom: 3,
            ..Default::default()
        };
        store.set(own, columns.clone());
        // Unchosen: the last-used view, as before.
        assert_eq!(store.get(fresh), columns);
        store.new_folders = Some(NewFolderView {
            mode: ViewMode::Icons,
            icon_zoom: 4,
            list_zoom: 1,
            columns: vec![Column::Size, Column::Created],
        });
        let opened = store.get(fresh);
        assert_eq!(
            (opened.mode, opened.icon_size(), opened.list_zoom),
            (ViewMode::Icons, 128., 1)
        );
        assert_eq!(opened.columns, [Column::Size, Column::Created]);
        assert!(
            !store.has_own(fresh),
            "opening a folder gives it no view of its own"
        );
        assert_eq!(store.get(own), columns, "a folder's own view is untouched");
        // A view applied below a folder covers its new sub-folders, not the chosen one.
        store.apply_below(top, &columns);
        assert_eq!(store.get(under), columns);
        // Saved and read back; the chosen view comes from config.toml, so it isn't saved.
        let mut back = ViewStore::parse(&store.serialize());
        assert_eq!(back.get(under), columns);
        assert_eq!(back.new_folders, None);
        back.new_folders.clone_from(&store.new_folders);
        assert_eq!(back.get(fresh), store.get(fresh));
        // Forgetting takes what was applied below too, and Undo brings it back.
        let forgotten = store.forget_folders();
        assert_eq!(store.get(under).mode, ViewMode::Icons);
        assert!(!forgotten.is_empty());
        store.restore_folders(forgotten);
        assert_eq!(store.get(under), columns);
        // An out-of-range zoom from a hand-edited file is clamped.
        store.new_folders = Some(NewFolderView {
            icon_zoom: 200,
            ..NewFolderView::default()
        });
        assert_eq!(store.get(fresh).icon_zoom as usize, ICON_SIZES.len() - 1);
        assert_eq!(
            ViewMode::from_token("gallery").map(ViewMode::token),
            Some("gallery")
        );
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
        assert_eq!(junk.get(Path::new("/y")).icon_size(), 512.);
    }

    #[test]
    fn zoom_levels_for_the_slider() {
        let mut v = ViewSettings::default();
        assert_eq!(v.zoom_level(), (0, 5));
        assert!(v.set_zoom_level(2));
        assert_eq!(v.row_size(), (48., 32.));
        assert_eq!(
            v.row_size_for(Rows::Dense),
            (40., 32.),
            "dense rows keep their icon size"
        );
        assert!(v.set_zoom_level(5));
        assert_eq!(v.row_size(), (112., 96.));
        assert!(
            !v.set_zoom_level(9),
            "clamped to the top level, already there"
        );
        v.mode = ViewMode::Icons;
        assert_eq!(v.zoom_level(), (DEFAULT_ICON_ZOOM, 8));
        assert_eq!(v.zoom_icon_size(), ICON_SIZES[DEFAULT_ICON_ZOOM as usize]);
        assert!(v.set_zoom_level(0));
        assert_eq!(v.icon_size(), 32.);
        v.mode = ViewMode::List;
        assert_eq!(v.zoom_level(), (5, 5), "each view keeps its own level");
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
