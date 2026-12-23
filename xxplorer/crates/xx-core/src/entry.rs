//! A directory entry as the views see it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crate::config::PermissionStyle;

/// Coarse kind used to pick an icon in the design's style (plan §3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EntryKind {
    Folder,
    Code,
    Document,
    Image,
    Video,
    Audio,
    Archive,
    #[default]
    Other,
}

impl EntryKind {
    /// Guess from the file name's extension; [`EntryKind::from_mime`] refines it once the type
    /// is known (globs or content sniffing, plan §6.2).
    pub fn from_name(name: &str, is_dir: bool) -> Self {
        if is_dir {
            return EntryKind::Folder;
        }
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "rs" | "toml" | "json" | "yaml" | "yml" | "js" | "ts" | "py" | "c" | "h" | "cpp"
            | "go" | "sh" | "lock" | "html" | "css" => EntryKind::Code,
            "md" | "txt" | "pdf" | "odt" | "doc" | "docx" | "rtf" => EntryKind::Document,
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "avif" | "heic" => EntryKind::Image,
            "mp4" | "mkv" | "webm" | "mov" | "avi" => EntryKind::Video,
            "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" => EntryKind::Audio,
            "zip" | "tar" | "gz" | "xz" | "zst" | "bz2" | "7z" | "rar" => EntryKind::Archive,
            _ => EntryKind::Other,
        }
    }

    /// Kind from a MIME type, for names the extension table doesn't know.
    pub fn from_mime(mime: &str) -> Option<Self> {
        let (media, sub) = mime.split_once('/')?;
        Some(match media {
            "inode" if sub == "directory" => EntryKind::Folder,
            "image" => EntryKind::Image,
            "video" => EntryKind::Video,
            "audio" => EntryKind::Audio,
            "text" if matches!(sub, "plain" | "markdown" | "x-readme") => EntryKind::Document,
            "text" => EntryKind::Code,
            "application" => match sub {
                "pdf" | "rtf" | "epub+zip" => EntryKind::Document,
                s if s.starts_with("vnd.oasis.opendocument") => EntryKind::Document,
                s if s.starts_with("vnd.openxmlformats") => EntryKind::Document,
                "zip"
                | "gzip"
                | "x-tar"
                | "x-xz"
                | "zstd"
                | "x-zstd-compressed-tar"
                | "x-bzip2"
                | "x-7z-compressed"
                | "vnd.rar"
                | "x-compressed-tar"
                | "x-xz-compressed-tar"
                | "x-bzip2-compressed-tar"
                | "x-zstd" => EntryKind::Archive,
                "json" | "xml" | "toml" | "javascript" | "x-shellscript" | "x-yaml"
                | "x-python" | "x-perl" | "x-ruby" | "sql" => EntryKind::Code,
                _ => return None,
            },
            _ => return None,
        })
    }
}

/// One listed item. Names are bytes on Linux; `display_name` is the lossy UTF-8 form,
/// or the name in the user's language for some folders on a Mac ([`crate::localized`]).
#[derive(Debug, Clone, Default)]
pub struct Entry {
    pub path: PathBuf,
    pub name: OsString,
    pub display_name: String,
    pub kind: EntryKind,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub owner: Option<u32>,
    pub group: Option<u32>,
    /// `st_mode` of the target (of the link itself when dangling); 0 when unknown.
    pub mode: u32,
    pub is_symlink: bool,
    /// A Finder alias. Its `kind` is the original's, if that is at hand ([`crate::alias`]).
    pub is_alias: bool,
    /// "Hide extension" is ticked for it in Finder (MAC-S3).
    pub hides_extension: bool,
    /// Finder's tags, with their colours (MAC-S1). Not read on Linux, where they aren't drawn.
    pub tags: Vec<crate::tags::Tag>,
    /// MIME type and its human description ("TOML document"), filled off the UI thread by the
    /// desktop layer. Interned, so 100k entries share a few hundred strings.
    pub mime: Option<Arc<str>>,
    pub type_name: Option<Arc<str>>,
    /// Folders: number of visible items inside, counted in the background.
    pub child_count: Option<u32>,
    /// Folders: the size of everything inside, when folders show their size (S4).
    pub dir_size: Option<u64>,
    /// Items in Trash: where they came from and when (B8). Boxed: most entries have none.
    pub trash: Option<Box<TrashInfo>>,
    /// A dotfile or listed in the folder's `.hidden`; drawn translucent when shown (B10).
    pub hidden: bool,
    /// A folder another filesystem is mounted on (its device differs from its parent's).
    pub mount_point: bool,
    /// Its contents are in the cloud, not on this computer ([`crate::cloud`]).
    pub online_only: bool,
    /// How it stands with its cloud provider (MAC-C2), asked for in the background. None: not a
    /// cloud item, or not asked yet.
    pub cloud: Option<crate::cloud::CloudStatus>,
    /// Media and document metadata for the extra list columns, read in the background only
    /// while such a column is shown or sorted on. None: not read yet.
    pub media: Option<Arc<crate::media::Media>>,
}

/// The name as drawn under `[files] extensions` (S2), or without its extension if the item itself
/// asks for that. Folders and dotfiles keep their whole name, except apps on a Mac; `known(mime)` says whether an app opens that type (for `hide-known`).
pub fn shown_name(
    e: &Entry,
    extensions: crate::config::Extensions,
    known: impl FnOnce(&str) -> bool,
) -> &str {
    use crate::config::Extensions;
    let name = e.display_name.as_str();
    let stem = match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() && (!e.is_dir || e.hides_extension) => {
            &name[..dot]
        }
        _ => return name,
    };
    let hide = match extensions {
        _ if e.hides_extension => true,
        Extensions::Show => false,
        Extensions::HideAll => true,
        Extensions::HideKnown => e
            .mime
            .as_deref()
            .is_some_and(|m| m != "application/octet-stream" && known(m)),
    };
    if hide { stem } else { name }
}

/// Who is looking, for "can this be opened" (the lock emblem, B10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub uid: u32,
    /// Primary and supplementary groups.
    pub groups: Vec<u32>,
}

impl Identity {
    pub fn current() -> Self {
        use rustix::process::{getegid, geteuid, getgroups};
        let mut groups: Vec<u32> = getgroups()
            .unwrap_or_default()
            .into_iter()
            .map(|g| g.as_raw())
            .collect();
        groups.push(getegid().as_raw());
        Self {
            uid: geteuid().as_raw(),
            groups,
        }
    }
}

/// A trashed item's `.trashinfo` (FreeDesktop Trash spec), for the Trash view's columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashInfo {
    /// Empty if nobody noted it (macOS, for items moved in by hand).
    pub original: PathBuf,
    pub deleted: Option<SystemTime>,
}

impl TrashInfo {
    /// `deletion_date` is the spec's `YYYY-MM-DDThh:mm:ss` in local time.
    pub fn new(original: PathBuf, deletion_date: &str) -> Self {
        let deleted = deletion_date
            .trim()
            .parse::<jiff::civil::DateTime>()
            .ok()
            .and_then(|at| at.to_zoned(jiff::tz::TimeZone::system()).ok())
            .map(|at| SystemTime::from(at.timestamp()));
        Self { original, deleted }
    }

    /// The folder the item was deleted from, as the "Original location" column shows it.
    pub fn folder(&self) -> &Path {
        self.original.parent().unwrap_or(&self.original)
    }
}

impl Entry {
    pub fn new(path: PathBuf, is_dir: bool, size: u64, modified: Option<SystemTime>) -> Self {
        let name = path.file_name().map(OsString::from).unwrap_or_default();
        let display_name = name.to_string_lossy().into_owned();
        let kind = EntryKind::from_name(&display_name, is_dir);
        Self {
            path,
            name,
            display_name,
            kind,
            is_dir,
            size,
            modified,
            created: None,
            accessed: None,
            owner: None,
            group: None,
            mode: 0,
            is_symlink: false,
            is_alias: false,
            hides_extension: false,
            tags: Vec::new(),
            mime: None,
            type_name: None,
            child_count: None,
            dir_size: None,
            trash: None,
            hidden: false,
            mount_point: false,
            online_only: false,
            cloud: None,
            media: None,
        }
    }

    /// How the item stands with its cloud provider. Whether the contents are here is known as
    /// soon as the item is listed; the rest comes later.
    pub fn cloud_state(&self) -> Option<crate::cloud::CloudState> {
        let known = self.cloud.as_ref().map(|status| status.state);
        known.or(self
            .online_only
            .then_some(crate::cloud::CloudState::OnlineOnly))
    }

    /// Whether `who` can read this (a folder: list and enter it). Unknown modes count as
    /// readable, so nothing is marked locked on a guess.
    pub fn readable_by(&self, who: &Identity) -> bool {
        if who.uid == 0 || self.mode == 0 {
            return true;
        }
        let bits = if self.owner == Some(who.uid) {
            (self.mode >> 6) & 0o7
        } else if self.group.is_some_and(|g| who.groups.contains(&g)) {
            (self.mode >> 3) & 0o7
        } else {
            self.mode & 0o7
        };
        let need = if self.is_dir { 0o5 } else { 0o4 };
        bits & need == need
    }

    /// Regular file (not a FIFO, socket or device): safe to open and read for sniffing.
    pub fn is_regular_file(&self) -> bool {
        self.mode & S_IFMT == S_IFREG
    }

    /// `ls -l`-style permissions, e.g. `drwxr-xr-x` (design preview pane).
    pub fn permissions(&self) -> String {
        permissions_as(self.mode, permission_style())
    }

    /// The icon view's meta line: "14 items" (or, measured, the size of what is inside) for
    /// folders, the size for files.
    pub fn meta(&self) -> String {
        if self.is_dir {
            if let Some(bytes) = self.dir_size {
                return format_size(bytes);
            }
            match self.child_count {
                Some(1) => "1 item".into(),
                Some(n) => format!("{n} items"),
                None => "—".into(),
            }
        } else {
            format_size(self.size)
        }
    }
}

pub const S_IFMT: u32 = 0o170000;
pub const S_IFREG: u32 = 0o100000;
pub const S_IFDIR: u32 = 0o040000;
pub const S_IFLNK: u32 = 0o120000;
pub const S_IFIFO: u32 = 0o010000;
pub const S_IFSOCK: u32 = 0o140000;
pub const S_IFCHR: u32 = 0o020000;
pub const S_IFBLK: u32 = 0o060000;

static PERMISSION_STYLE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// How [`Entry::permissions`] reads from now on (`[files] permissions`, S7).
pub fn set_permission_style(style: PermissionStyle) {
    PERMISSION_STYLE.store(style as u8, std::sync::atomic::Ordering::Relaxed);
}

fn permission_style() -> PermissionStyle {
    let now = PERMISSION_STYLE.load(std::sync::atomic::Ordering::Relaxed);
    (PermissionStyle::ALL.iter().copied())
        .find(|style| *style as u8 == now)
        .unwrap_or(PermissionStyle::Symbolic)
}

fn permissions_as(mode: u32, style: PermissionStyle) -> String {
    let numeric = || format!("{:03o}", mode & 0o7777);
    match style {
        PermissionStyle::Symbolic => format_permissions(mode),
        PermissionStyle::Numeric => numeric(),
        PermissionStyle::Combined => format!("{} {}", format_permissions(mode), numeric()),
    }
}

pub fn format_permissions(mode: u32) -> String {
    let t = match mode & S_IFMT {
        S_IFDIR => 'd',
        S_IFLNK => 'l',
        S_IFIFO => 'p',
        S_IFSOCK => 's',
        S_IFCHR => 'c',
        S_IFBLK => 'b',
        _ => '-',
    };
    let mut s = String::with_capacity(10);
    s.push(t);
    for (shift, special, special_ch) in [(6, 0o4000, 's'), (3, 0o2000, 's'), (0, 0o1000, 't')] {
        let bits = (mode >> shift) & 7;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        let x = bits & 1 != 0;
        s.push(match (mode & special != 0, x) {
            (true, true) => special_ch,
            (true, false) => special_ch.to_ascii_uppercase(),
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    s
}

impl Entry {
    /// Upper-case extension label for the icon view's page glyph ("TOML", "MD").
    pub fn extension_label(&self) -> Option<String> {
        if self.is_dir {
            return None;
        }
        let (stem, ext) = self.display_name.rsplit_once('.')?;
        (!stem.is_empty() && !ext.is_empty() && ext.len() <= 5).then(|| ext.to_ascii_uppercase())
    }
}

/// How sizes are written on Linux (S5): the units, and what a kilo is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SizeStyle {
    /// "1.2 KB" of 1,000 bytes, the design's.
    #[default]
    Decimal,
    /// "1.2 KiB" of 1,024 bytes, Plasma's KFormat default.
    Binary,
    /// "1.2 KB" of 1,024 bytes, KFormat's JEDEC dialect.
    Jedec,
}

static SIZE_STYLE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The style [`format_size`] writes in from now on; whether it changed. Set by the UI from
/// settings, as it is read in every view and job.
pub fn set_size_style(style: SizeStyle) -> bool {
    use std::sync::atomic::Ordering;
    SIZE_STYLE.swap(style as u8, Ordering::Relaxed) != style as u8
}

pub fn size_style() -> SizeStyle {
    match SIZE_STYLE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => SizeStyle::Binary,
        2 => SizeStyle::Jedec,
        _ => SizeStyle::Decimal,
    }
}

/// Human size in the chosen style: "1.2 KB", "182.4 MB", "3.4 GB" (on the Mac, as Finder).
pub fn format_size(bytes: u64) -> String {
    if cfg!(target_os = "macos") {
        return finder_size(bytes, crate::dates::decimal_point());
    }
    format_size_as(bytes, size_style())
}

/// One decimal from a kilo on, as the design and Plasma's KFormat write it.
pub fn format_size_as(bytes: u64, style: SizeStyle) -> String {
    let (kilo, units) = match style {
        SizeStyle::Decimal => (1000.0, ["KB", "MB", "GB", "TB", "PB"]),
        SizeStyle::Binary => (1024.0, ["KiB", "MiB", "GiB", "TiB", "PiB"]),
        SizeStyle::Jedec => (1024.0, ["KB", "MB", "GB", "TB", "PB"]),
    };
    if (bytes as f64) < kilo {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / kilo;
    let mut unit = 0;
    // Rounded, 1023.96 KiB would read "1024.0 KiB": move up once it would.
    while value >= kilo - 0.05 && unit < units.len() - 1 {
        value /= kilo;
        unit += 1;
    }
    format!("{value:.1} {}", units[unit])
}

/// As Finder writes it (MAC-A17): whole kilobytes, one decimal for megabytes, two from
/// gigabytes on, and none that are zeros.
pub fn finder_size(bytes: u64, point: &str) -> String {
    const UNITS: [(&str, u128, usize); 5] = [
        ("KB", 1_000, 0),
        ("MB", 1_000_000, 1),
        ("GB", 1_000_000_000, 2),
        ("TB", 1_000_000_000_000, 2),
        ("PB", 1_000_000_000_000_000, 2),
    ];
    match bytes {
        0 => return "Zero KB".into(),
        1 => return "1 byte".into(),
        2..1_000 => return format!("{bytes} bytes"),
        _ => {}
    }
    // The first unit in which it stays below 1,000 once rounded.
    let rounded = |(_, unit, places): (&str, u128, usize)| {
        let scale = 10_u128.pow(places as u32);
        let (whole, rest) = (
            u128::from(bytes) * scale / unit,
            u128::from(bytes) * scale % unit,
        );
        let up = rest * 2 >= unit;
        (whole + u128::from(up), scale)
    };
    let unit = (UNITS.into_iter())
        .find(|unit| {
            let (value, scale) = rounded(*unit);
            value < 1_000 * scale
        })
        .unwrap_or(UNITS[4]);
    let (value, scale) = rounded(unit);
    let mut text = (value / scale).to_string();
    if unit.2 > 0 && value % scale > 0 {
        let decimals = format!("{:0width$}", value % scale, width = unit.2);
        text.push_str(point);
        text.push_str(decimals.trim_end_matches('0'));
    }
    format!("{text} {}", unit.0)
}

/// A count with thousands grouped: "16,083,361".
pub fn format_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A count for a narrow column: exact below 10,000, then "438 k", "1.6 M".
pub fn format_count_short(n: u64) -> String {
    match n {
        0..10_000 => format_count(n),
        10_000..999_500 => format!("{} k", (n as f64 / 1e3).round()),
        999_500..9_950_000 => format!("{:.1} M", n as f64 / 1e6),
        _ => format!("{} M", (n as f64 / 1e6).round()),
    }
}

#[cfg(test)]
mod readable_tests {
    use super::*;

    #[test]
    fn sizes_as_finder_writes_them() {
        for (bytes, shown) in [
            (0, "Zero KB"),
            (1, "1 byte"),
            (999, "999 bytes"),
            (1_200, "1 KB"),
            (182_400, "182 KB"),
            (999_600, "1 MB"),
            (1_250_000, "1.3 MB"),
            (182_400_000, "182.4 MB"),
            (3_456_000_000, "3.46 GB"),
            (3_500_000_000, "3.5 GB"),
        ] {
            assert_eq!(finder_size(bytes, "."), shown);
        }
        assert_eq!(finder_size(1_500_000, ","), "1,5 MB");
    }

    /// Against Foundation's own formatter, which Finder uses.
    #[cfg(target_os = "macos")]
    #[test]
    fn sizes_match_macos_to_the_digit() {
        use objc2_foundation::{NSByteCountFormatter, NSByteCountFormatterCountStyle as Style};
        let mut bytes = 0_u64;
        let mut wrong = Vec::new();
        let halves = [
            1_250_000,
            1_350_000,
            2_345_000_000,
            2_355_000_000,
            999_500,
            999_950_000,
        ];
        for step in 0..20_000_u64 {
            let after = bytes;
            if let Some(half) = (step as usize)
                .checked_sub(19_990)
                .and_then(|i| halves.get(i))
            {
                bytes = *half;
            }
            let theirs =
                NSByteCountFormatter::stringFromByteCount_countStyle(bytes as i64, Style::File)
                    .to_string()
                    .replace(['\u{a0}', '\u{202f}'], " ");
            let ours = finder_size(bytes, crate::dates::decimal_point());
            if ours != theirs {
                wrong.push((bytes, ours, theirs));
            }
            // Every size up to 2,000, then ever larger ones, up to petabytes.
            bytes = if step < 2_000 {
                after + 1
            } else {
                after + after / 700 + step % 13
            };
        }
        assert!(
            wrong.is_empty(),
            "{} wrong: {:?}",
            wrong.len(),
            &wrong[..wrong.len().min(12)]
        );
    }

    fn with(mode: u32, owner: u32, group: u32, dir: bool) -> Entry {
        let mut e = Entry::new(PathBuf::from("/x"), dir, 0, None);
        e.mode = mode;
        e.owner = Some(owner);
        e.group = Some(group);
        e
    }

    #[test]
    fn owner_group_and_other_bits_decide() {
        let me = Identity {
            uid: 1000,
            groups: vec![1000, 998],
        };
        assert!(with(0o100600, 1000, 1, false).readable_by(&me));
        assert!(
            !with(0o100060, 1000, 998, false).readable_by(&me),
            "owner bits win"
        );
        assert!(
            with(0o100040, 0, 998, false).readable_by(&me),
            "supplementary group"
        );
        assert!(!with(0o100600, 0, 0, false).readable_by(&me));
        // Folders need read and search.
        assert!(!with(0o040644, 0, 0, true).readable_by(&me));
        assert!(with(0o040755, 0, 0, true).readable_by(&me));
        let root = Identity {
            uid: 0,
            groups: vec![0],
        };
        assert!(with(0o040000, 1000, 1000, true).readable_by(&root));
        assert!(
            with(0, 0, 0, false).readable_by(&me),
            "unknown mode is not locked"
        );
    }
}

#[cfg(test)]
mod trash_info_tests {
    use super::*;

    #[test]
    fn deletion_dates_are_local_times() {
        let info = TrashInfo::new(
            PathBuf::from("/home/me/Documents/a.txt"),
            "2026-11-30T10:21:00",
        );
        let expected = jiff::civil::date(2026, 11, 30)
            .at(10, 21, 0, 0)
            .to_zoned(jiff::tz::TimeZone::system())
            .unwrap();
        assert_eq!(info.deleted, Some(SystemTime::from(expected.timestamp())));
        assert_eq!(info.folder(), Path::new("/home/me/Documents"));
        assert_eq!(
            TrashInfo::new(PathBuf::from("/x"), "yesterday").deleted,
            None
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_from_names() {
        assert_eq!(EntryKind::from_name("Cargo.toml", false), EntryKind::Code);
        assert_eq!(
            EntryKind::from_name("README.md", false),
            EntryKind::Document
        );
        assert_eq!(
            EntryKind::from_name("backup.tar.zst", false),
            EntryKind::Archive
        );
        assert_eq!(EntryKind::from_name("demo.MP4", false), EntryKind::Video);
        assert_eq!(EntryKind::from_name("src", true), EntryKind::Folder);
        assert_eq!(EntryKind::from_name("Makefile", false), EntryKind::Other);
    }

    #[test]
    fn extension_labels() {
        let e = Entry::new("/p/Cargo.toml".into(), false, 0, None);
        assert_eq!(e.extension_label().as_deref(), Some("TOML"));
        let dot = Entry::new("/p/.bashrc".into(), false, 0, None);
        assert_eq!(dot.extension_label(), None);
    }

    #[test]
    fn permissions_strings() {
        assert_eq!(format_permissions(S_IFDIR | 0o755), "drwxr-xr-x");
        assert_eq!(format_permissions(S_IFREG | 0o600), "-rw-------");
        assert_eq!(format_permissions(S_IFREG | 0o4755), "-rwsr-xr-x");
        assert_eq!(format_permissions(S_IFDIR | 0o1777), "drwxrwxrwt");
        assert_eq!(format_permissions(S_IFREG | 0o2644), "-rw-r-Sr--");
        let read = |mode, style| permissions_as(S_IFREG | mode, style);
        assert_eq!(read(0o644, PermissionStyle::Symbolic), "-rw-r--r--");
        assert_eq!(read(0o644, PermissionStyle::Numeric), "644");
        assert_eq!(read(0o4755, PermissionStyle::Numeric), "4755");
        assert_eq!(read(0o40, PermissionStyle::Combined), "----r----- 040");
    }

    #[test]
    fn kinds_from_mime() {
        assert_eq!(EntryKind::from_mime("image/png"), Some(EntryKind::Image));
        assert_eq!(EntryKind::from_mime("text/x-csrc"), Some(EntryKind::Code));
        assert_eq!(
            EntryKind::from_mime("text/plain"),
            Some(EntryKind::Document)
        );
        assert_eq!(
            EntryKind::from_mime("application/zstd"),
            Some(EntryKind::Archive)
        );
        assert_eq!(EntryKind::from_mime("application/x-sharedlib"), None);
    }

    /// S5: the three styles, and a value that rounds up to the next unit.
    #[test]
    fn sizes_in_each_style() {
        use SizeStyle::*;
        let all = |bytes| [Decimal, Binary, Jedec].map(|style| format_size_as(bytes, style));
        assert_eq!(all(612), ["612 B", "612 B", "612 B"]);
        assert_eq!(all(1_000), ["1.0 KB", "1000 B", "1000 B"]);
        assert_eq!(all(1_536), ["1.5 KB", "1.5 KiB", "1.5 KB"]);
        assert_eq!(all(5 << 30), ["5.4 GB", "5.0 GiB", "5.0 GB"]);
        assert_eq!(all(999_960), ["1.0 MB", "976.5 KiB", "976.5 KB"]);
        assert_eq!(format_size_as(1_048_525, Binary), "1.0 MiB");
        assert_eq!(format_size_as(u64::MAX, Binary), "16384.0 PiB");
    }

    #[test]
    fn sizes_match_design() {
        if cfg!(not(target_os = "macos")) {
            assert_eq!(format_size(612), "612 B");
            assert_eq!(format_size(1_200), "1.2 KB");
        }
        assert_eq!(format_size(182_400_000), "182.4 MB");
        assert_eq!(format_size(3_400_000_000), "3.4 GB");
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1,000");
        assert_eq!(format_count(16_083_361), "16,083,361");
        assert_eq!(format_count_short(9_999), "9,999");
        assert_eq!(format_count_short(438_258), "438 k");
        assert_eq!(format_count_short(999_600), "1.0 M");
        assert_eq!(format_count_short(5_071_750), "5.1 M");
        assert_eq!(format_count_short(16_083_361), "16 M");
    }

    #[test]
    fn extensions_hide_by_setting() {
        use crate::config::Extensions::*;
        let mut e = Entry::new(PathBuf::from("/d/report.final.pdf"), false, 1, None);
        e.mime = Some("application/pdf".into());
        assert_eq!(shown_name(&e, Show, |_| true), "report.final.pdf");
        assert_eq!(shown_name(&e, HideAll, |_| false), "report.final");
        assert_eq!(shown_name(&e, HideKnown, |_| true), "report.final");
        assert_eq!(
            shown_name(&e, HideKnown, |_| false),
            "report.final.pdf",
            "no app"
        );
        e.mime = None;
        assert_eq!(
            shown_name(&e, HideKnown, |_| true),
            "report.final.pdf",
            "unknown"
        );
        for (name, dir) in [(".bashrc", false), ("trailing.", false), ("v1.2", true)] {
            let e = Entry::new(PathBuf::from(format!("/d/{name}")), dir, 1, None);
            assert_eq!(shown_name(&e, HideAll, |_| true), name);
        }
    }
}
