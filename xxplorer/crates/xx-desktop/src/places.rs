//! Sidebar places from KDE's `user-places.xbel` (plan §4.5), the file Dolphin and KDE file
//! dialogs share, so bookmarks stay in sync. Falls back to XDG user dirs when it is missing.

use std::collections::BTreeSet;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use quick_xml::Reader;
use quick_xml::events::Event;
use xx_core::servers::ServerOptions;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceTarget {
    Path(PathBuf),
    Trash,
    Recent,
    Network,
    /// A remote bookmark or a desktop URL scheme.
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub title: String,
    pub target: PlaceTarget,
    /// The bookmark's address as stored (`file:///home/u`, `trash:/`, `smb://nas/share`).
    pub href: String,
    /// Freedesktop icon name from the bookmark (`user-home`, `folder-downloads`, ...).
    pub icon: String,
    pub hidden: bool,
}

/// Dolphin's place groups. Each can be hidden as a whole: `GroupState-<name>-IsHidden` in the
/// file's root metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Places,
    Remote,
    RecentlySaved,
    SearchFor,
    Devices,
    RemovableDevices,
    Tags,
}

impl Group {
    pub const ALL: [Group; 7] = [
        Group::Places,
        Group::Remote,
        Group::RecentlySaved,
        Group::SearchFor,
        Group::Devices,
        Group::RemovableDevices,
        Group::Tags,
    ];

    fn name(self) -> &'static str {
        match self {
            Group::Places => "Places",
            Group::Remote => "Remote",
            Group::RecentlySaved => "RecentlySaved",
            Group::SearchFor => "SearchFor",
            Group::Devices => "Devices",
            Group::RemovableDevices => "RemovableDevices",
            Group::Tags => "Tags",
        }
    }

    fn key(self) -> String {
        format!("GroupState-{}-IsHidden", self.name())
    }

    /// The group a bookmark belongs to, by its address (as KIO's places model sorts them).
    pub fn of(target: &PlaceTarget) -> Group {
        match target {
            PlaceTarget::Path(_) | PlaceTarget::Trash => Group::Places,
            PlaceTarget::Recent => Group::RecentlySaved,
            PlaceTarget::Network => Group::Remote,
            PlaceTarget::Other(href) => match href.split(':').next() {
                Some("timeline" | "search" | "baloosearch") => Group::SearchFor,
                Some("tags") => Group::Tags,
                _ => Group::Remote,
            },
        }
    }
}

/// Everything the sidebar reads from `user-places.xbel`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Places {
    pub places: Vec<Place>,
    pub hidden_groups: BTreeSet<Group>,
    /// Devices hidden in Dolphin, by UDI (the udisks2 object path for block devices).
    pub hidden_devices: BTreeSet<String>,
    /// Favourite servers' own options (N17), by the bookmark's address; only those set.
    pub server_options: Vec<(String, ServerOptions)>,
}

impl Places {
    /// The options kept with the favourite at `address` (exactly as stored).
    pub fn options_for(&self, address: &str) -> ServerOptions {
        self.server_options
            .iter()
            .find(|(href, _)| href == address)
            .map(|(_, options)| options.clone())
            .unwrap_or_default()
    }

    /// Whether anything is hidden, so "Show All Entries" has something to show.
    pub fn any_hidden(&self) -> bool {
        !self.hidden_groups.is_empty()
            || !self.hidden_devices.is_empty()
            || self.places.iter().any(|p| p.hidden)
    }
}

pub fn places_file() -> PathBuf {
    file_in(&crate::xdg::data_home())
}

/// Dolphin's file on Linux. A Mac and Windows have no Dolphin to share it with, so there it is
/// with xxplorer's other files (MAC-P6), unless an earlier version's couldn't be moved.
fn file_in(data_home: &Path) -> PathBuf {
    let shared = data_home.join("user-places.xbel");
    if cfg!(target_os = "linux") {
        return shared;
    }
    let own = data_home.join("xxplorer/user-places.xbel");
    if !own.exists() && shared.exists() {
        shared
    } else {
        own
    }
}

/// Move the file of an earlier version into xxplorer's folder, once. A link stays where the user
/// put it and is still used.
#[cfg(target_os = "macos")]
pub fn move_old_file() -> std::io::Result<()> {
    move_old_file_in(&crate::xdg::data_home())
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn move_old_file_in(data_home: &Path) -> std::io::Result<()> {
    let old = data_home.join("user-places.xbel");
    let own = data_home.join("xxplorer/user-places.xbel");
    let there = old.symlink_metadata().is_ok_and(|meta| meta.is_file());
    if !there || own.symlink_metadata().is_ok() {
        return Ok(());
    }
    std::fs::create_dir_all(data_home.join("xxplorer"))?;
    // A second name first: it fails rather than replace a file made meanwhile.
    std::fs::hard_link(&old, &own)?;
    std::fs::remove_file(&old)
}

/// Read places from `user-places.xbel`, or a default set if it doesn't exist or is empty.
pub fn load() -> Vec<Place> {
    read().places
}

/// Read the whole places file; default places when it is missing or lists none.
pub fn read() -> Places {
    read_from(&places_file())
}

pub fn read_from(file: &Path) -> Places {
    let mut all = std::fs::read_to_string(file)
        .map(|t| parse_all(&t))
        .unwrap_or_default();
    if all.places.is_empty() {
        all.places = defaults(&crate::xdg::home());
    }
    all
}

pub fn parse(xml: &str) -> Vec<Place> {
    parse_all(xml).places
}

#[derive(Default)]
struct Item {
    separator: bool,
    href: String,
    title: String,
    icon: String,
    hidden: String,
    udi: String,
    options: ServerOptions,
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    None,
    Title,
    Hidden,
    Udi,
    Group(Group),
}

pub fn parse_all(xml: &str) -> Places {
    let mut r = Reader::from_str(xml);
    let mut out = Places::default();
    let mut cur: Option<Item> = None;
    let mut field = Field::None;
    let mut text = String::new();
    // Inside xxplorer's own metadata (N17), and the element being read there.
    let mut in_ours = false;
    let mut ours: Option<String> = None;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) if in_ours => {
                text.clear();
                field = Field::None;
                ours = Some(e.name().as_ref().to_owned());
            }
            Ok(Event::Text(t)) if ours.is_some() => text.push_str(&t.xml10_content()),
            Ok(Event::End(e)) if in_ours => {
                if e.name().as_ref() == "metadata" {
                    in_ours = false;
                } else if let (Some(name), Some(c)) = (ours.take(), cur.as_mut()) {
                    c.options.set_field(&name, &text);
                }
                text.clear();
            }
            Ok(Event::Start(e))
                if e.name().as_ref() == "metadata"
                    && e.attributes().flatten().any(|a| {
                        a.key.as_ref() == "owner"
                            && a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                .is_ok_and(|v| v == XX_OWNER)
                    }) =>
            {
                in_ours = true;
            }
            Ok(Event::Start(e)) => {
                text.clear();
                field = Field::None;
                match e.name().as_ref() {
                    "bookmark" => {
                        let href = e
                            .attributes()
                            .flatten()
                            .find(|a| a.key.as_ref() == "href")
                            .and_then(|a| {
                                a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                    .ok()
                                    .map(|v| v.into_owned())
                            })
                            .unwrap_or_default();
                        cur = Some(Item {
                            href,
                            ..Item::default()
                        });
                    }
                    "separator" => {
                        cur = Some(Item {
                            separator: true,
                            ..Item::default()
                        });
                    }
                    "title" => field = Field::Title,
                    "IsHidden" => field = Field::Hidden,
                    "UDI" => field = Field::Udi,
                    name if cur.is_none() => {
                        if let Some(group) = Group::ALL.into_iter().find(|g| g.key() == name) {
                            field = Field::Group(group);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) if e.name().as_ref() == "bookmark:icon" => {
                if let Some(c) = cur.as_mut()
                    && let Some(a) = e.attributes().flatten().find(|a| a.key.as_ref() == "name")
                {
                    c.icon = a
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                }
            }
            Ok(Event::Text(t)) if field != Field::None => text.push_str(&t.xml10_content()),
            Ok(Event::GeneralRef(g)) if field != Field::None => {
                text.push_str(&crate::xml_ref_text(&g))
            }
            Ok(Event::End(e)) => {
                match (field, cur.as_mut()) {
                    (Field::Title, Some(c)) => c.title.push_str(&text),
                    (Field::Hidden, Some(c)) => c.hidden.push_str(&text),
                    (Field::Udi, Some(c)) => c.udi.push_str(&text),
                    (Field::Group(group), None) if text.trim() == "true" => {
                        out.hidden_groups.insert(group);
                    }
                    _ => {}
                }
                field = Field::None;
                text.clear();
                let name = e.name();
                if (name.as_ref() == "bookmark" || name.as_ref() == "separator")
                    && let Some(item) = cur.take()
                {
                    let hidden = item.hidden.trim() == "true";
                    if item.separator {
                        let udi = item.udi.trim();
                        if hidden && !udi.is_empty() {
                            out.hidden_devices.insert(udi.to_owned());
                        }
                        continue;
                    }
                    if !item.options.is_default() {
                        out.server_options
                            .push((item.href.clone(), item.options.clone()));
                    }
                    let target = target_for(&item.href);
                    let title = if item.title.is_empty() {
                        fallback_title(&target)
                    } else {
                        item.title
                    };
                    out.places.push(Place {
                        title,
                        target,
                        href: item.href,
                        icon: item.icon,
                        hidden,
                    });
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

fn target_for(href: &str) -> PlaceTarget {
    if let Ok(u) = url::Url::parse(href) {
        match u.scheme() {
            "file" => {
                if let Some(p) = xx_core::paths::from_file_url(&u) {
                    return PlaceTarget::Path(p);
                }
            }
            "trash" => return PlaceTarget::Trash,
            "recentlyused" | "recentdocuments" => return PlaceTarget::Recent,
            "remote" => return PlaceTarget::Network,
            _ => {}
        }
    }
    PlaceTarget::Other(href.to_string())
}

fn fallback_title(t: &PlaceTarget) -> String {
    match t {
        PlaceTarget::Path(p) => p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".into()),
        PlaceTarget::Trash => TRASH.into(),
        PlaceTarget::Recent => "Recent".into(),
        PlaceTarget::Network => "Network".into(),
        PlaceTarget::Other(u) => u.clone(),
    }
}

/// What the system calls it.
const TRASH: &str = if cfg!(windows) {
    "Recycle Bin"
} else {
    "Trash"
};

/// Where the account's own folders are: Windows lets each be moved, as OneDrive does.
#[cfg(windows)]
pub fn own_folder(home: &Path, name: &str) -> PathBuf {
    use xx_winapi::known_folders::KnownFolder;
    let known = match name {
        "Desktop" => KnownFolder::Desktop,
        "Documents" => KnownFolder::Documents,
        "Downloads" => KnownFolder::Downloads,
        "Music" => KnownFolder::Music,
        "Pictures" => KnownFolder::Pictures,
        "Public" => KnownFolder::Public,
        "Templates" => KnownFolder::Templates,
        "Videos" => KnownFolder::Videos,
        _ => return home.join(name),
    };
    known.path().unwrap_or_else(|_| home.join(name))
}

#[cfg(unix)]
pub fn own_folder(home: &Path, name: &str) -> PathBuf {
    home.join(name)
}

/// The icon name of a folder of apps.
const APPLICATIONS: &str = "applications-other";

pub fn defaults(home: &Path) -> Vec<Place> {
    let place = |title: &str, path: PathBuf, icon: &str| Place {
        title: title.into(),
        href: href_for_path(&path).unwrap_or_default(),
        target: PlaceTarget::Path(path),
        icon: icon.into(),
        hidden: false,
    };
    let mut v = vec![place("Home", home.to_path_buf(), "user-home")];
    if cfg!(target_os = "macos") {
        v.push(place("Applications", "/Applications".into(), APPLICATIONS));
    }
    for (dir, icon) in [
        ("Desktop", "user-desktop"),
        ("Documents", "folder-documents"),
        ("Downloads", "folder-downloads"),
        ("Pictures", "folder-pictures"),
        (
            if cfg!(target_os = "macos") {
                "Movies"
            } else {
                "Videos"
            },
            "folder-videos",
        ),
    ] {
        let p = own_folder(home, dir);
        if p.is_dir() {
            v.push(place(dir, p, icon));
        }
    }
    v.push(Place {
        title: TRASH.into(),
        target: PlaceTarget::Trash,
        href: "trash:/".into(),
        icon: "user-trash".into(),
        hidden: false,
    });
    v
}

/// A folder's bookmark address, as Dolphin writes it (`file:///home/u`, no trailing slash).
/// Non-UTF-8 names are percent-encoded, so the bytes survive.
pub fn href_for_path(path: &Path) -> Option<String> {
    url::Url::from_file_path(path).ok().map(String::from)
}

/// What the Edit dialog shows as a place's location: the folder's path when it is valid
/// UTF-8, otherwise the stored address (which keeps every byte).
pub fn location_text(place: &Place) -> String {
    match &place.target {
        PlaceTarget::Path(path) => match path.to_str() {
            Some(text) => text.to_owned(),
            None => place.href.clone(),
        },
        _ => place.href.clone(),
    }
}

/// The bookmark address for a location typed in the Edit dialog: an absolute path, `~/…`, or
/// a URL with a scheme (`file:`, `trash:`, `smb:`, `sftp:` …). None if it is neither.
pub fn parse_location(text: &str, home: &Path) -> Option<String> {
    let text = text.trim();
    let path = if text == "~" {
        Some(home.to_path_buf())
    } else if let Some(rest) = text.strip_prefix("~/") {
        Some(home.join(rest))
    } else if let Some(rest) = text.strip_prefix(r"~\").filter(|_| cfg!(windows)) {
        Some(home.join(rest))
    } else if Path::new(text).is_absolute() {
        Some(PathBuf::from(text))
    } else {
        None
    };
    if let Some(path) = path {
        return href_for_path(&path);
    }
    let url = url::Url::parse(text).ok()?;
    if url.scheme() == "file" {
        // Normalised, so the same folder never gets two spellings.
        return href_for_path(&xx_core::paths::from_file_url(&url)?);
    }
    (url.scheme().len() > 1 && url.password().is_none()).then(|| url.to_string())
}

/// Escape text for XML content/attributes.
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

static PLACES_WRITER: Mutex<()> = Mutex::new(());

const KDE_METADATA: &str = "<metadata owner=\"http://www.kde.org\">";

/// The `<bookmark>` element shared with Dolphin.
fn bookmark_xml(title: &str, href: &str, icon: &str, system: bool) -> String {
    let id = format!(
        "{}/{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        std::process::id()
    );
    let system = if system {
        "<isSystemItem>true</isSystemItem>"
    } else {
        ""
    };
    format!(
        " <bookmark href=\"{}\">\n  <title>{}</title>\n  <info>\n   <metadata owner=\"http://freedesktop.org\">\n    <bookmark:icon name=\"{icon}\"/>\n   </metadata>\n   <metadata owner=\"http://www.kde.org\">\n    <ID>{id}</ID>{system}\n   </metadata>\n  </info>\n </bookmark>\n",
        xml_escape(href),
        xml_escape(title)
    )
}

/// Append `path` to the places file (creating a minimal one if needed). Returns false if it is
/// already there. Written atomically (temp file + rename) so a crash never truncates the file
/// Dolphin and the KDE file dialogs read.
pub fn add_to_file(file: &Path, title: &str, path: &Path) -> std::io::Result<bool> {
    let href = href_for_path(path).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "not an absolute path")
    })?;
    add_bookmark(
        file,
        title,
        &href,
        "folder",
        &PlaceTarget::Path(path.to_path_buf()),
    )
}

/// The folders pinned to Explorer's Quick access. Not for the UI thread.
#[cfg(windows)]
pub fn pinned_in_explorer() -> std::io::Result<Vec<PathBuf>> {
    xx_winapi::quick_access::pinned()
}

/// Add each of `folders` that isn't there yet, in order, with the name and icon it has among the
/// usual places. A new file gets Home before them and the Trash after, and no other defaults but on
/// Windows.
/// Returns how many were added.
pub fn import_folders(file: &Path, folders: &[PathBuf]) -> std::io::Result<usize> {
    let home = crate::xdg::home();
    let usual = defaults(&home);
    let as_place = |path: &PathBuf| {
        (usual.iter())
            .find(|place| place.target == PlaceTarget::Path(path.clone()))
            .map(|place| (place.title.clone(), place.icon.clone()))
            .unwrap_or_else(|| {
                let target = PlaceTarget::Path(path.clone());
                (fallback_title(&target), "folder".into())
            })
    };
    if folders.is_empty() {
        return Ok(0);
    }
    if !cfg!(windows) && !file.exists() {
        edit_file(file, |text| {
            // The defaults this file would stand for, without the ones Finder hasn't got.
            let mut text = text.to_owned();
            for place in &usual {
                let keep = place.target == PlaceTarget::Trash
                    || place.target == PlaceTarget::Path(home.clone());
                if !keep && let Some(range) = find_bookmark(&text, &place.target) {
                    text = splice(&text, whole_lines(&text, range), "");
                }
            }
            Ok(Some(text))
        })?;
    }
    let mut added = 0;
    for path in folders {
        let Some(href) = href_for_path(path) else {
            continue;
        };
        let (title, icon) = as_place(path);
        let target = PlaceTarget::Path(path.clone());
        if add_bookmark(file, &title, &href, &icon, &target)? {
            added += 1;
            // The Trash stays last.
            move_place(file, &target, Some(&PlaceTarget::Trash))?;
        }
    }
    Ok(added)
}

/// Put the bookmark for `target` just before the one for `before`, or last. Returns false if
/// nothing moved.
pub fn move_place(
    file: &Path,
    target: &PlaceTarget,
    before: Option<&PlaceTarget>,
) -> std::io::Result<bool> {
    edit_file(file, |text| {
        if before == Some(target) {
            return Ok(None);
        }
        let Some(range) = find_bookmark(text, target) else {
            return Ok(None);
        };
        let range = whole_lines(text, range);
        let moved = text[range.clone()].to_owned();
        let rest = splice(text, range, "");
        let at = match before {
            Some(before) => match find_bookmark(&rest, before) {
                Some(next) => whole_lines(&rest, next).start,
                None => return Ok(None),
            },
            None => closing_xbel(&rest)?,
        };
        Ok(Some(splice(&rest, at..at, &moved)))
    })
}

/// `range` with the indentation before it and the line break after it.
fn whole_lines(text: &str, range: Range<usize>) -> Range<usize> {
    let line = text[..range.start].rfind('\n').map_or(0, |i| i + 1);
    let start = if text[line..range.start].trim().is_empty() {
        line
    } else {
        range.start
    };
    let end = range.end + usize::from(text[range.end..].starts_with('\n'));
    start..end
}

/// Add a password-free SMB/NFS/SFTP address the same way Dolphin stores a network bookmark.
pub fn add_server_to_file(file: &Path, title: &str, server: &url::Url) -> std::io::Result<bool> {
    if !matches!(server.scheme(), "smb" | "sftp" | "nfs")
        || server.host_str().is_none()
        || server.password().is_some()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid network address",
        ));
    }
    add_bookmark(
        file,
        title,
        server.as_str(),
        "folder-remote",
        &PlaceTarget::Other(server.to_string()),
    )
}

fn add_bookmark(
    file: &Path,
    title: &str,
    href: &str,
    icon: &str,
    target: &PlaceTarget,
) -> std::io::Result<bool> {
    edit_file(file, |text| {
        if parse(text).iter().any(|p| &p.target == target) {
            return Ok(None);
        }
        let end = closing_xbel(text)?;
        let bm = bookmark_xml(title, href, icon, false);
        Ok(Some(format!("{}{}{}", &text[..end], bm, &text[end..])))
    })
}

fn initial_places() -> String {
    let mut text = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE xbel>\n<xbel xmlns:bookmark=\"http://www.freedesktop.org/standards/desktop-bookmarks\">\n".to_owned();
    for place in defaults(&crate::xdg::home()) {
        if place.href.is_empty() {
            continue;
        }
        text.push_str(&bookmark_xml(&place.title, &place.href, &place.icon, true));
    }
    text.push_str("</xbel>\n");
    text
}

/// Read the places file (or the defaults it stands for when missing), let `edit` rewrite the
/// text, and write the result atomically. `edit` returns None when nothing changes.
fn edit_file(
    file: &Path,
    edit: impl FnOnce(&str) -> std::io::Result<Option<String>>,
) -> std::io::Result<bool> {
    let _guard = PLACES_WRITER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => initial_places(),
        Err(error) => return Err(error),
    };
    match edit(&text)? {
        Some(new) if new != text => {
            write_atomic(file, &new)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn closing_xbel(text: &str) -> std::io::Result<usize> {
    text.rfind("</xbel>").ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "no </xbel> in places file")
    })
}

/// The byte ranges of each `<tag …>…</tag>` element in `text`.
fn elements(text: &str, tag: &str) -> Vec<Range<usize>> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = text[at..].find(&open) {
        let start = at + i;
        let after = start + open.len();
        // `<bookmark:icon` and `<separator/>` are not what we're after.
        if !matches!(
            text.as_bytes().get(after),
            Some(b' ' | b'>' | b'\n' | b'\t' | b'\r')
        ) {
            at = after;
            continue;
        }
        let Some(len) = text[start..].find(&close) else {
            break;
        };
        let end = start + len + close.len();
        out.push(start..end);
        at = end;
    }
    out
}

/// The first bookmark element for `target`.
fn find_bookmark(text: &str, target: &PlaceTarget) -> Option<Range<usize>> {
    elements(text, "bookmark").into_iter().find(|range| {
        parse(&format!("<xbel>{}</xbel>", &text[range.clone()]))
            .first()
            .is_some_and(|p| &p.target == target)
    })
}

fn splice(text: &str, range: Range<usize>, with: &str) -> String {
    format!("{}{}{}", &text[..range.start], with, &text[range.end..])
}

/// Set `<key>value</key>` in the KDE metadata of `chunk` (a bookmark, separator or the root
/// `<info>` region), adding the element, the metadata block or an `<info>` as needed. `close`
/// is where a missing `<info>` goes (the element's end tag).
fn set_kde_meta(chunk: &str, key: &str, value: &str, close: &str) -> String {
    let open = format!("<{key}>");
    let end = format!("</{key}>");
    if let Some(s) = chunk.find(&open)
        && let Some(len) = chunk[s..].find(&end)
    {
        return splice(chunk, s + open.len()..s + len, value);
    }
    let empty = format!("<{key}/>");
    if let Some(s) = chunk.find(&empty) {
        return splice(chunk, s..s + empty.len(), &format!("{open}{value}{end}"));
    }
    let indent = |at: usize| {
        let line = chunk[..at].rfind('\n').map_or(0, |i| i + 1);
        let pad = &chunk[line..at];
        if pad.trim().is_empty() {
            pad.to_owned()
        } else {
            String::new()
        }
    };
    if let Some(s) = chunk.find(KDE_METADATA) {
        let at = s + KDE_METADATA.len();
        return splice(
            chunk,
            at..at,
            &format!("\n{} {open}{value}{end}", indent(s)),
        );
    }
    if let Some(s) = chunk.find("<info>") {
        let at = s + "<info>".len();
        let pad = indent(s);
        return splice(
            chunk,
            at..at,
            &format!("\n{pad} {KDE_METADATA}\n{pad}  {open}{value}{end}\n{pad} </metadata>"),
        );
    }
    let at = chunk.rfind(close).unwrap_or(chunk.len());
    splice(
        chunk,
        at..at,
        &format!("<info>{KDE_METADATA}{open}{value}{end}</metadata></info>"),
    )
}

/// Who xxplorer's own metadata in a bookmark belongs to (N17). Dolphin keeps blocks it doesn't
/// know (`spikes/places-metadata/RESULTS.md`).
const XX_OWNER: &str = "https://xxplorer.dev";

/// Keep `options` with the favourite for `target` (N17), in its xxplorer metadata block,
/// replacing what was there; the defaults remove the block. Returns false if no bookmark
/// matched.
pub fn set_server_options(
    file: &Path,
    target: &PlaceTarget,
    options: &ServerOptions,
) -> std::io::Result<bool> {
    edit_file(file, |text| {
        let Some(range) = find_bookmark(text, target) else {
            return Ok(None);
        };
        let mut chunk = text[range.clone()].to_owned();
        let open = format!("<metadata owner=\"{XX_OWNER}\">");
        if let Some(start) = chunk.find(&open)
            && let Some(len) = chunk[start..].find("</metadata>")
        {
            let block = whole_lines(&chunk, start..start + len + "</metadata>".len());
            chunk = splice(&chunk, block, "");
        }
        if !options.is_default() {
            let at = match chunk.rfind("</info>") {
                Some(at) => at,
                None => {
                    let close = chunk.rfind("</bookmark>").unwrap_or(chunk.len());
                    chunk = splice(&chunk, close..close, "<info></info>");
                    close + "<info>".len()
                }
            };
            let line = chunk[..at].rfind('\n').map_or(0, |i| i + 1);
            let pad = if chunk[line..at].trim().is_empty() {
                chunk[line..at].to_owned()
            } else {
                String::new()
            };
            let fields: String = options
                .to_fields()
                .iter()
                .map(|(name, value)| format!("{pad}  <{name}>{value}</{name}>\n"))
                .collect();
            let block = format!(" {open}\n{fields}{pad} </metadata>\n{pad}");
            chunk = splice(&chunk, at..at, &block);
        }
        Ok(Some(splice(text, range, &chunk)))
    })
}

/// Remove the bookmark pointing at `path`. Returns false if none matched.
pub fn remove_from_file(file: &Path, path: &Path) -> std::io::Result<bool> {
    remove_place(file, &PlaceTarget::Path(path.to_path_buf()))
}

/// Remove the bookmark for `target`. Returns false if none matched.
pub fn remove_place(file: &Path, target: &PlaceTarget) -> std::io::Result<bool> {
    edit_file(file, |text| {
        let Some(range) = find_bookmark(text, target) else {
            return Ok(None);
        };
        // Take the element's own line with it.
        Ok(Some(splice(text, whole_lines(text, range), "")))
    })
}

/// Hide or show a bookmark, as Dolphin's Hide does (`IsHidden` in its KDE metadata).
pub fn set_place_hidden(file: &Path, target: &PlaceTarget, hidden: bool) -> std::io::Result<bool> {
    edit_file(file, |text| {
        let Some(range) = find_bookmark(text, target) else {
            return Ok(None);
        };
        let chunk = set_kde_meta(
            &text[range.clone()],
            "IsHidden",
            bool_text(hidden),
            "</bookmark>",
        );
        Ok(Some(splice(text, range, &chunk)))
    })
}

/// Dolphin's Edit…: a new label and address for the bookmark for `target`.
pub fn edit_place(
    file: &Path,
    target: &PlaceTarget,
    title: &str,
    href: &str,
) -> std::io::Result<bool> {
    edit_file(file, |text| {
        let Some(range) = find_bookmark(text, target) else {
            return Ok(None);
        };
        let new_target = target_for(href);
        if &new_target != target && parse(text).iter().any(|p| p.target == new_target) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "another place already points there",
            ));
        }
        let chunk = &text[range.clone()];
        let tag_end = chunk.find('>').unwrap_or(chunk.len());
        let tag = &chunk[..tag_end];
        let href_attr = format!("href=\"{}\"", xml_escape(href));
        let tag = match tag.find("href=") {
            Some(s) => {
                let quote = tag[s + 5..].chars().next().unwrap_or('"');
                let value_end = tag[s + 6..]
                    .find(quote)
                    .map_or(tag.len(), |i| s + 6 + i + 1);
                splice(tag, s..value_end, &href_attr)
            }
            None => format!("{tag} {href_attr}"),
        };
        let body = &chunk[tag_end..];
        let title_xml = format!("<title>{}</title>", xml_escape(title));
        let body = if let Some(s) = body.find("<title>")
            && let Some(len) = body[s..].find("</title>")
        {
            splice(body, s..s + len + "</title>".len(), &title_xml)
        } else if let Some(s) = body.find("<title/>") {
            splice(body, s..s + "<title/>".len(), &title_xml)
        } else {
            splice(body, 1..1, &title_xml)
        };
        Ok(Some(splice(text, range, &format!("{tag}{body}"))))
    })
}

/// Hide or show a whole group (Dolphin's Hide Section), in the file's root metadata.
pub fn set_group_hidden(file: &Path, group: Group, hidden: bool) -> std::io::Result<bool> {
    edit_file(file, |text| {
        let open = text.find("<xbel").ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "no <xbel> in places file")
        })?;
        let body = open + text[open..].find('>').map_or(0, |i| i + 1);
        // The root `<info>` comes before the first child element.
        let first = ["<bookmark ", "<separator", "<folder"]
            .iter()
            .filter_map(|tag| text[body..].find(tag))
            .min()
            .map_or_else(|| closing_xbel(text), |i| Ok(body + i))?;
        let region = &text[body..first];
        let value = bool_text(hidden);
        let key = group.key();
        let new = if region.contains("<info>") {
            set_kde_meta(region, &key, value, "</info>")
        } else {
            format!(
                "\n <info>\n  {KDE_METADATA}\n   <{key}>{value}</{key}>\n  </metadata>\n </info>{region}"
            )
        };
        Ok(Some(splice(text, body..first, &new)))
    })
}

/// Hide or show a device, by its UDI, as Dolphin records it: a `<separator>` carrying the UDI.
pub fn set_device_hidden(file: &Path, udi: &str, hidden: bool) -> std::io::Result<bool> {
    edit_file(file, |text| {
        let udi_xml = format!("<UDI>{}</UDI>", xml_escape(udi));
        let value = bool_text(hidden);
        if let Some(range) = elements(text, "separator")
            .into_iter()
            .find(|range| text[range.clone()].contains(&udi_xml))
        {
            let chunk = set_kde_meta(&text[range.clone()], "IsHidden", value, "</separator>");
            return Ok(Some(splice(text, range, &chunk)));
        }
        if !hidden {
            return Ok(None);
        }
        let end = closing_xbel(text)?;
        let separator = format!(
            " <separator>\n  <info>\n   {KDE_METADATA}\n    {udi_xml}\n    <isSystemItem>true</isSystemItem>\n    <IsHidden>true</IsHidden>\n   </metadata>\n  </info>\n </separator>\n"
        );
        Ok(Some(splice(text, end..end, &separator)))
    })
}

fn bool_text(on: bool) -> &'static str {
    if on { "true" } else { "false" }
}

fn write_atomic(file: &Path, contents: &str) -> std::io::Result<()> {
    let dir = file
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(contents.as_bytes())?;
    if let Ok(meta) = std::fs::metadata(file) {
        temp.as_file().set_permissions(meta.permissions())?;
    }
    temp.as_file().sync_all()?;
    temp.persist(file).map_err(|error| error.error)?;
    std::fs::File::open(dir)?.sync_all()
}

/// The folder that stands for the Trash: the home one, though the view shows every disk's.
pub fn trash_files_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        return crate::xdg::home().join(".Trash");
    }
    crate::xdg::data_home().join("Trash/files")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const XBEL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE xbel>
<xbel xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks">
 <info><metadata owner="http://www.kde.org"><kde_places_version>4</kde_places_version></metadata></info>
 <bookmark href="file:///home/u">
  <title>Home</title>
  <info><metadata owner="http://freedesktop.org"><bookmark:icon name="user-home"/></metadata>
  <metadata owner="http://www.kde.org"><ID>1/0</ID><isSystemItem>true</isSystemItem></metadata></info>
 </bookmark>
 <bookmark href="file:///home/u/My%20Projects"><title>Proj &amp; Co</title></bookmark>
 <bookmark href="trash:/"><title>Trash</title><info><metadata owner="http://freedesktop.org"><bookmark:icon name="user-trash"/></metadata></info></bookmark>
 <bookmark href="remote:/"><title>Network</title></bookmark>
 <bookmark href="recentlyused:/files"><title>Recent Files</title></bookmark>
 <bookmark href="file:///mnt/old"><title>old</title><info><metadata owner="http://www.kde.org"><IsHidden>true</IsHidden></metadata></info></bookmark>
 <bookmark href="sftp://mars/"><title></title></bookmark>
</xbel>"#;

    /// MAC-P6
    #[test]
    fn the_old_places_file_moves_once_and_replaces_nothing() {
        let data = tempfile::tempdir().unwrap();
        let old = data.path().join("user-places.xbel");
        let own = data.path().join("xxplorer/user-places.xbel");
        let mac = cfg!(target_os = "macos");
        move_old_file_in(data.path()).unwrap();
        assert!(!own.exists(), "nothing to move");
        assert_eq!(file_in(data.path()), if mac { &*own } else { &*old });

        std::fs::write(&old, XBEL).unwrap();
        assert_eq!(file_in(data.path()), old, "used until it is moved");
        move_old_file_in(data.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&own).unwrap(), XBEL);
        assert!(!old.exists());
        assert_eq!(file_in(data.path()), if mac { &*own } else { &*old });

        // Another file at the old place later is someone else's.
        std::fs::write(&old, "other").unwrap();
        move_old_file_in(data.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&own).unwrap(), XBEL);
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "other");

        // A link to a file kept elsewhere stays.
        std::fs::remove_file(&own).unwrap();
        std::fs::rename(&old, data.path().join("elsewhere")).unwrap();
        std::os::unix::fs::symlink("elsewhere", &old).unwrap();
        move_old_file_in(data.path()).unwrap();
        assert!(old.is_symlink() && !own.exists());
        assert_eq!(file_in(data.path()), old);
    }

    #[test]
    fn parses_kde_places() {
        let p = parse(XBEL);
        assert_eq!(p.len(), 7);
        assert_eq!(
            p[0],
            Place {
                title: "Home".into(),
                target: PlaceTarget::Path("/home/u".into()),
                href: "file:///home/u".into(),
                icon: "user-home".into(),
                hidden: false
            }
        );
        assert_eq!(p[1].title, "Proj & Co");
        assert_eq!(p[1].target, PlaceTarget::Path("/home/u/My Projects".into()));
        assert_eq!(p[2].target, PlaceTarget::Trash);
        assert_eq!(p[3].target, PlaceTarget::Network);
        assert_eq!(p[4].target, PlaceTarget::Recent);
        assert!(p[5].hidden);
        assert_eq!(p[6].target, PlaceTarget::Other("sftp://mars/".into()));
        assert_eq!(p[6].title, "sftp://mars/");
    }

    #[test]
    fn add_and_remove_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("user-places.xbel");
        std::fs::write(&f, XBEL).unwrap();
        let target = Path::new("/home/u/Work & Play");
        assert!(add_to_file(&f, "Work & Play", target).unwrap());
        assert!(!add_to_file(&f, "dup", target).unwrap(), "no duplicates");
        let p = parse(&std::fs::read_to_string(&f).unwrap());
        assert_eq!(p.len(), 8);
        assert_eq!(p[7].title, "Work & Play");
        assert_eq!(p[7].target, PlaceTarget::Path(target.into()));

        assert!(remove_from_file(&f, target).unwrap());
        let after = std::fs::read_to_string(&f).unwrap();
        assert_eq!(after, XBEL, "removal restores the original bytes");
        assert!(!remove_from_file(&f, target).unwrap());
    }

    #[test]
    fn add_creates_a_missing_file() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("sub/user-places.xbel");
        assert!(add_to_file(&f, "x", Path::new("/x")).unwrap());
        let places = parse(&std::fs::read_to_string(&f).unwrap());
        assert!(
            places
                .iter()
                .any(|place| place.target == PlaceTarget::Trash)
        );
        assert_eq!(
            places.last().unwrap().target,
            PlaceTarget::Path("/x".into())
        );
    }

    #[test]
    fn saves_remote_places_without_passwords_or_duplicates() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("user-places.xbel");
        std::fs::write(&file, XBEL).unwrap();
        let address = url::Url::parse("smb://nas/Work%20%26%20Play").unwrap();
        assert!(add_server_to_file(&file, "Work & Play", &address).unwrap());
        assert!(!add_server_to_file(&file, "Duplicate", &address).unwrap());
        let with_password = url::Url::parse("smb://user:secret@nas/share").unwrap();
        assert!(add_server_to_file(&file, "Private", &with_password).is_err());
        let written = std::fs::read_to_string(&file).unwrap();
        let places = parse(&written);
        assert_eq!(places[7].title, "Work & Play");
        assert_eq!(places[7].target, PlaceTarget::Other(address.to_string()));
        assert_eq!(places[7].icon, "folder-remote");
        assert!(!written.contains("secret"));
    }

    /// The bookmark for `title` in the file's places.
    fn place(file: &Path, title: &str) -> Place {
        read_from(file)
            .places
            .into_iter()
            .find(|p| p.title == title)
            .unwrap()
    }

    #[test]
    fn reads_hidden_groups_and_devices() {
        let xml = r#"<xbel>
 <info><metadata owner="http://www.kde.org">
  <GroupState-Places-IsHidden>false</GroupState-Places-IsHidden>
  <GroupState-Remote-IsHidden>true</GroupState-Remote-IsHidden>
 </metadata></info>
 <bookmark href="file:///a"><title>a</title></bookmark>
 <separator><info><metadata owner="http://www.kde.org"><UDI>/dev/one</UDI><IsHidden>true</IsHidden></metadata></info></separator>
 <separator><info><metadata owner="http://www.kde.org"><UDI>/dev/two</UDI></metadata></info></separator>
</xbel>"#;
        let all = parse_all(xml);
        assert_eq!(all.places.len(), 1, "separators are devices, not places");
        assert_eq!(all.hidden_groups, BTreeSet::from([Group::Remote]));
        assert_eq!(all.hidden_devices, BTreeSet::from(["/dev/one".to_owned()]));
        assert!(all.any_hidden());
    }

    #[test]
    fn hide_and_show_round_trip_through_dolphins_keys() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("user-places.xbel");
        std::fs::write(&f, XBEL).unwrap();
        let projects = PlaceTarget::Path("/home/u/My Projects".into());
        // No KDE metadata on this one yet: an <info> is added.
        assert!(set_place_hidden(&f, &projects, true).unwrap());
        assert!(place(&f, "Proj & Co").hidden);
        // Home has KDE metadata: IsHidden goes inside it.
        let home = PlaceTarget::Path("/home/u".into());
        assert!(set_place_hidden(&f, &home, true).unwrap());
        assert!(place(&f, "Home").hidden);
        assert!(
            !set_place_hidden(&f, &home, true).unwrap(),
            "no change, no write"
        );
        assert!(set_place_hidden(&f, &home, false).unwrap());
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(!place(&f, "Home").hidden);
        assert!(
            text.contains("<IsHidden>false</IsHidden>"),
            "as Dolphin writes it"
        );
        // The already hidden /mnt/old can be shown again.
        let old = PlaceTarget::Path("/mnt/old".into());
        assert!(set_place_hidden(&f, &old, false).unwrap());
        assert!(!place(&f, "old").hidden);
        assert_eq!(parse(&std::fs::read_to_string(&f).unwrap()).len(), 7);
    }

    #[test]
    fn edit_changes_label_and_address() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("user-places.xbel");
        std::fs::write(&f, XBEL).unwrap();
        let projects = PlaceTarget::Path("/home/u/My Projects".into());
        assert!(edit_place(&f, &projects, "Work <1>", "file:///home/u/Work").unwrap());
        let edited = place(&f, "Work <1>");
        assert_eq!(edited.target, PlaceTarget::Path("/home/u/Work".into()));
        // Another place's address is refused rather than making a duplicate.
        let work = PlaceTarget::Path("/home/u/Work".into());
        assert!(edit_place(&f, &work, "x", "file:///home/u").is_err());
        // A bookmark with an empty title gets one.
        let mars = PlaceTarget::Other("sftp://mars/".into());
        assert!(edit_place(&f, &mars, "Mars", "sftp://mars/").unwrap());
        assert_eq!(place(&f, "Mars").target, mars);
        assert_eq!(parse(&std::fs::read_to_string(&f).unwrap()).len(), 7);
    }

    #[test]
    fn sections_and_devices_hide_in_the_root_and_separators() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("user-places.xbel");
        // The root <info> exists (kde_places_version): the key goes inside it.
        std::fs::write(&f, XBEL).unwrap();
        assert!(set_group_hidden(&f, Group::Remote, true).unwrap());
        assert!(set_group_hidden(&f, Group::Devices, true).unwrap());
        assert!(set_group_hidden(&f, Group::Devices, false).unwrap());
        let all = read_from(&f);
        assert_eq!(all.hidden_groups, BTreeSet::from([Group::Remote]));
        assert_eq!(all.places.len(), 7);
        // No root <info> at all: one is added before the first bookmark.
        let bare = "<xbel>\n <bookmark href=\"file:///a\"><title>a</title></bookmark>\n</xbel>\n";
        std::fs::write(&f, bare).unwrap();
        assert!(set_group_hidden(&f, Group::Places, true).unwrap());
        assert_eq!(read_from(&f).hidden_groups, BTreeSet::from([Group::Places]));
        // Devices: a separator is added for an unknown UDI, then flipped in place.
        let udi = "/org/freedesktop/UDisks2/block_devices/sdb1";
        assert!(
            !set_device_hidden(&f, udi, false).unwrap(),
            "nothing to show"
        );
        assert!(set_device_hidden(&f, udi, true).unwrap());
        assert!(read_from(&f).hidden_devices.contains(udi));
        assert!(set_device_hidden(&f, udi, false).unwrap());
        let text = std::fs::read_to_string(&f).unwrap();
        assert_eq!(text.matches("<separator>").count(), 1);
        assert!(read_from(&f).hidden_devices.is_empty());
        assert_eq!(read_from(&f).places.len(), 1);
    }

    #[test]
    fn locations_typed_in_edit() {
        let home = Path::new("/home/u");
        assert_eq!(
            parse_location("~/Work", home).as_deref(),
            Some("file:///home/u/Work")
        );
        assert_eq!(parse_location("/", home).as_deref(), Some("file:///"));
        assert_eq!(
            parse_location("file:///home/u/a%20b/", home).as_deref(),
            Some("file:///home/u/a%20b")
        );
        assert_eq!(
            parse_location("smb://nas/share", home).as_deref(),
            Some("smb://nas/share")
        );
        assert_eq!(parse_location("relative/dir", home), None);
        assert_eq!(parse_location("smb://u:pw@nas/share", home), None);
        // A non-UTF-8 folder shows (and round-trips) as its address.
        use std::os::unix::ffi::OsStrExt;
        let odd = Path::new(std::ffi::OsStr::from_bytes(b"/home/u/\xff"));
        let href = href_for_path(odd).unwrap();
        let shown = location_text(&Place {
            title: "odd".into(),
            target: PlaceTarget::Path(odd.into()),
            href: href.clone(),
            icon: String::new(),
            hidden: false,
        });
        assert_eq!(shown, href);
        assert_eq!(
            target_for(&parse_location(&shown, home).unwrap()),
            PlaceTarget::Path(odd.into())
        );
    }

    #[test]
    fn removes_any_kind_of_place() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("user-places.xbel");
        std::fs::write(&f, XBEL).unwrap();
        assert!(remove_place(&f, &PlaceTarget::Trash).unwrap());
        assert!(remove_place(&f, &PlaceTarget::Other("sftp://mars/".into())).unwrap());
        let left = parse(&std::fs::read_to_string(&f).unwrap());
        assert_eq!(left.len(), 5);
        assert!(left.iter().all(|p| p.target != PlaceTarget::Trash));
    }

    #[test]
    fn moving_a_place_keeps_everything_about_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("user-places.xbel");
        std::fs::write(&file, XBEL).unwrap();
        let projects = PlaceTarget::Path("/home/u/My Projects".into());
        let home = PlaceTarget::Path("/home/u".into());
        let order = || -> Vec<String> {
            let places = read_from(&file).places;
            places.into_iter().map(|place| place.title).collect()
        };
        assert!(move_place(&file, &projects, Some(&home)).unwrap());
        assert_eq!(order()[..3], ["Proj & Co", "Home", "Trash"]);
        assert!(move_place(&file, &home, None).unwrap());
        assert_eq!(order().last().unwrap(), "Home");
        let last = read_from(&file).places.pop().unwrap();
        assert_eq!(last.icon, "user-home", "its icon goes with it");
        assert!(!move_place(&file, &home, Some(&home)).unwrap());
        let gone = PlaceTarget::Path("/nowhere".into());
        assert!(!move_place(&file, &home, Some(&gone)).unwrap());
        assert!(!move_place(&file, &gone, None).unwrap());
        assert_eq!(order().len(), 7);
    }

    #[cfg(unix)]
    #[test]
    fn imported_folders_stand_between_home_and_the_trash() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("user-places.xbel");
        let folders = ["/srv/b".into(), "/srv/a".into()];
        assert_eq!(import_folders(&file, &folders).unwrap(), 2);
        let titles = || -> Vec<String> {
            let places = read_from(&file).places;
            places.into_iter().map(|place| place.title).collect()
        };
        assert_eq!(titles(), ["Home", "b", "a", "Trash"]);
        let more = ["/srv/a".into(), "/srv/c".into()];
        assert_eq!(import_folders(&file, &more).unwrap(), 1);
        assert_eq!(titles(), ["Home", "b", "a", "c", "Trash"]);
        assert_eq!(import_folders(&dir.path().join("none"), &[]).unwrap(), 0);
        assert!(!dir.path().join("none").exists());
    }

    #[cfg(windows)]
    #[test]
    fn folders_from_explorer_join_the_usual_ones() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("user-places.xbel");
        let usual = defaults(&crate::xdg::home());
        let documents = own_folder(&crate::xdg::home(), "Documents");
        let folders = [documents, r"C:\work\b".into(), r"C:\work\a".into()];
        assert_eq!(import_folders(&file, &folders).unwrap(), 2);
        let titles: Vec<_> = (read_from(&file).places.into_iter())
            .map(|place| place.title)
            .collect();
        assert_eq!(titles.len(), usual.len() + 2);
        assert_eq!(titles[titles.len() - 3..], ["b", "a", TRASH]);
    }

    #[test]
    fn garbage_is_empty_not_a_panic() {
        assert!(parse("<<<not xml").is_empty());
    }

    /// N17: a favourite's options go in xxplorer's own block in its bookmark, are read back,
    /// replaced whole, and removed with the defaults; Dolphin's edits (title, hiding) keep
    /// them, and the block is never written into another bookmark.
    #[test]
    fn a_favourites_options_are_kept_in_its_bookmark() {
        use xx_core::servers::NfsVersion;
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("user-places.xbel");
        std::fs::write(&f, XBEL).unwrap();
        let options = ServerOptions {
            read_only: true,
            nfs_version: Some(NfsVersion::V4_2),
            ..ServerOptions::default()
        };
        // A bookmark with no <info> at all gets one.
        let mars = PlaceTarget::Other("sftp://mars/".into());
        assert!(set_server_options(&f, &mars, &options).unwrap());
        assert_eq!(read_from(&f).options_for("sftp://mars/"), options);
        assert!(set_server_options(&f, &mars, &ServerOptions::default()).unwrap());
        // A favourite as xxplorer adds them: the block sits with the others.
        let address = url::Url::parse("sftp://mars/home").unwrap();
        assert!(add_server_to_file(&f, "home on mars", &address).unwrap());
        let mars = PlaceTarget::Other("sftp://mars/home".into());
        assert!(set_server_options(&f, &mars, &options).unwrap());
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(
            text.contains(
                "   <metadata owner=\"https://xxplorer.dev\">\n    <ReadOnly>true</ReadOnly>\n"
            ),
            "{text}"
        );
        let read = read_from(&f);
        assert_eq!(read.options_for("sftp://mars/home"), options);
        assert_eq!(read.server_options.len(), 1);
        assert_eq!(read.places.len(), parse(XBEL).len() + 1);

        // Dolphin-style edits keep them.
        assert!(set_place_hidden(&f, &mars, true).unwrap());
        assert!(edit_place(&f, &mars, "Mars", "sftp://mars/home").unwrap());
        assert_eq!(read_from(&f).options_for("sftp://mars/home"), options);

        // Replaced whole, then gone with the defaults.
        let other = ServerOptions {
            smb_encrypt: true,
            ..ServerOptions::default()
        };
        assert!(set_server_options(&f, &mars, &other).unwrap());
        assert_eq!(read_from(&f).options_for("sftp://mars/home"), other);
        assert_eq!(
            std::fs::read_to_string(&f)
                .unwrap()
                .matches(XX_OWNER)
                .count(),
            1
        );
        assert!(set_server_options(&f, &mars, &ServerOptions::default()).unwrap());
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(!text.contains(XX_OWNER), "{text}");
        assert!(read_from(&f).server_options.is_empty());
        assert!(
            !set_server_options(&f, &PlaceTarget::Other("smb://none/x".into()), &options).unwrap()
        );
    }

    /// The block as Dolphin leaves it after its own rewrite (the spike's output): read as
    /// written, and other owners' elements of the same names are not taken for ours.
    #[test]
    fn options_are_read_from_xxplorers_block_only() {
        let xml = r#"<xbel>
 <bookmark href="smb://nas/media"><title>media</title><info>
  <metadata owner="http://www.kde.org"><ID>1/2</ID><IsHidden>false</IsHidden></metadata>
  <metadata owner="https://xxplorer.dev">
   <ReadOnly>true</ReadOnly>
   <SmbMinVersion>3.0</SmbMinVersion>
   <SmbEncrypt>true</SmbEncrypt>
  </metadata>
 </info></bookmark>
 <bookmark href="smb://nas/other"><title>other</title><info>
  <metadata owner="http://example.org"><ReadOnly>true</ReadOnly></metadata>
 </info></bookmark>
</xbel>"#;
        let all = parse_all(xml);
        assert_eq!(all.places.len(), 2);
        assert_eq!(all.places[0].title, "media");
        assert!(!all.places[0].hidden);
        let media = all.options_for("smb://nas/media");
        assert!(media.read_only && media.smb_encrypt);
        assert_eq!(media.smb_min, Some(xx_core::servers::SmbMin::Smb3));
        assert!(all.options_for("smb://nas/other").is_default());
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn drive_and_share_paths_are_places() {
        let home = Path::new(r"C:\Users\u");
        for (typed, href) in [
            (r"D:\My Files", "file:///D:/My%20Files"),
            (r"\\nas\media\x", "file://nas/media/x"),
            (r"~\Music", "file:///C:/Users/u/Music"),
            ("~/Music", "file:///C:/Users/u/Music"),
            ("smb://nas/share", "smb://nas/share"),
        ] {
            assert_eq!(
                parse_location(typed, home).as_deref(),
                Some(href),
                "{typed}"
            );
        }
        assert_eq!(parse_location(r"\no\drive", home), None);
        let to = PlaceTarget::Path(r"D:\My Files".into());
        assert_eq!(target_for("file:///D:/My%20Files"), to);
    }

    #[test]
    fn places_start_with_the_accounts_folders_and_are_kept_in_our_folder() {
        let home = crate::xdg::home();
        let places = defaults(&home);
        assert_eq!(places[0].target, PlaceTarget::Path(home));
        assert!(places.iter().all(|place| !place.href.is_empty()));
        assert_eq!(places.last().unwrap().title, "Recycle Bin");
        let file = file_in(Path::new(r"C:\data"));
        assert_eq!(file, Path::new(r"C:\data\xxplorer\user-places.xbel"));

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("user-places.xbel");
        assert_eq!(read_from(&file).places, places);
    }
}
