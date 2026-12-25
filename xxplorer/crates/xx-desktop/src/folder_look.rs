//! A folder's own icon or colour (V8), kept as Dolphin keeps it: `Icon=` under
//! `[Desktop Entry]` in the folder's `.directory`, naming an icon of the theme or a picture. A
//! colour is one of the theme's coloured folders, `folder-red` and the like.

use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

const FILE: &str = ".directory";
const GROUP: &str = "[Desktop Entry]";
/// Dolphin's own files are a few hundred bytes.
const LIMIT: u64 = 64 << 10;

/// A colour that folders come in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FolderColour {
    /// The icon's name in Breeze and the themes made after it.
    pub icon: &'static str,
    pub label: &'static str,
    /// For a theme without that icon: Breeze's colour.
    pub rgb: [u8; 3],
}

const fn colour(icon: &'static str, label: &'static str, rgb: [u8; 3]) -> FolderColour {
    FolderColour { icon, label, rgb }
}

pub const COLOURS: &[FolderColour] = &[
    colour("folder-red", "Red", [0xda, 0x44, 0x53]),
    colour("folder-orange", "Orange", [0xf6, 0x74, 0x00]),
    colour("folder-yellow", "Yellow", [0xfd, 0xbc, 0x4b]),
    colour("folder-green", "Green", [0x2e, 0xcc, 0x71]),
    colour("folder-cyan", "Cyan", [0x1a, 0xbc, 0x9c]),
    colour("folder-blue", "Blue", [0x3d, 0xae, 0xe9]),
    colour("folder-violet", "Violet", [0x9b, 0x59, 0xb6]),
    colour("folder-magenta", "Magenta", [0xe9, 0x3d, 0x9a]),
    colour("folder-brown", "Brown", [0x9b, 0x6b, 0x43]),
    colour("folder-grey", "Grey", [0x7f, 0x8c, 0x8d]),
    colour("folder-black", "Black", [0x4d, 0x4d, 0x4d]),
];

/// The theme's folders with something on them, that every set here has too.
pub const EMBLEMS: &[(&str, &str)] = &[
    ("folder-documents", "Documents"),
    ("folder-pictures", "Pictures"),
    ("folder-music", "Music"),
    ("folder-videos", "Videos"),
    ("folder-download", "Downloads"),
    ("folder-books", "Books"),
    ("folder-games", "Games"),
    ("folder-development", "Development"),
    ("folder-git", "Git"),
    ("folder-cloud", "Cloud"),
    ("folder-important", "Important"),
    ("folder-locked", "Locked"),
];

/// How a folder asks to be drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderLook {
    Colour(FolderColour),
    /// An icon of the theme, by name.
    Named(String),
    /// A picture file.
    Picture(PathBuf),
}

impl FolderLook {
    /// What `Icon=` in the folder `dir` means. None: nothing, or a place not to look in.
    pub fn parse(dir: &Path, icon: &str) -> Option<Self> {
        let icon = icon.trim();
        let icon = icon.strip_prefix("file://").unwrap_or(icon);
        if icon.is_empty() || icon.contains('\0') {
            return None;
        }
        if let Some(c) = (COLOURS.iter()).find(|c| c.icon == icon || gray(c.icon) == Some(icon)) {
            return Some(Self::Colour(*c));
        }
        if !icon.contains('/') {
            return Some(Self::Named(icon.to_owned()));
        }
        // Dolphin writes a picture inside the folder as `./name`.
        let path = dir.join(icon);
        // Looking in `/net` alone would ask a server that the folder's maker chose.
        let automounts = ["net", "afs", "Network"];
        let mut parts = path.components();
        parts.next();
        let elsewhere = matches!(parts.next(), Some(Component::Normal(top))
            if automounts.iter().any(|a| top == *a));
        let climbs = path.components().any(|c| c == Component::ParentDir);
        (!elsewhere && !climbs).then_some(Self::Picture(path))
    }

    /// The value for `Icon=` in the folder `dir`: a picture in it by its name there, so that the
    /// two can move together.
    pub fn value(&self, dir: &Path) -> Option<String> {
        Some(match self {
            Self::Colour(c) => c.icon.to_owned(),
            Self::Named(name) => name.clone(),
            Self::Picture(path) => match path.strip_prefix(dir) {
                Ok(inside) => format!("./{}", inside.to_str()?),
                Err(_) => path.to_str()?.to_owned(),
            },
        })
    }
}

/// `folder-gray`, in some themes.
fn gray(icon: &str) -> Option<&'static str> {
    (icon == "folder-grey").then_some("folder-gray")
}

/// How the folder `dir` asks to be drawn. Blocking.
pub fn read(dir: &Path) -> Option<FolderLook> {
    let file = dir.join(FILE);
    xx_core::cloud::local(&file).ok()?;
    let text = String::from_utf8(contents(&file).ok()??).ok()?;
    let values = crate::kde::KdeGlobals::parse(&text);
    FolderLook::parse(dir, values.get("Desktop Entry", "Icon")?)
}

/// The file's bytes, None when there is none.
fn contents(file: &Path) -> io::Result<Option<Vec<u8>>> {
    let meta = match std::fs::symlink_metadata(file) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    // A pipe would never answer, and what a link leads to isn't this folder's.
    if !meta.is_file() || meta.len() > LIMIT {
        return Err(io::Error::other("its .directory isn't an ordinary file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file)?
        .take(LIMIT)
        .read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// Have `dir` drawn as `look`, or as any folder. The rest of its `.directory` stays as it is,
/// and one left with nothing goes. Blocking.
pub fn write(dir: &Path, look: Option<&FolderLook>) -> io::Result<()> {
    let value = match look {
        Some(look) => Some((look.value(dir)).ok_or_else(|| {
            io::Error::other("the picture's name has characters that can't be written down")
        })?),
        None => None,
    };
    if value.as_ref().is_some_and(|v| v.contains(['\n', '\r'])) {
        return Err(io::Error::other(
            "the picture's name has a line break in it",
        ));
    }
    let file = dir.join(FILE);
    let old = contents(&file)?;
    let new = with_icon(old.as_deref().unwrap_or_default(), value.as_deref());
    if old.as_deref().unwrap_or_default() == new {
        return Ok(());
    }
    if new.is_empty() {
        return std::fs::remove_file(&file);
    }
    // Whole or not at all.
    let mut temp = tempfile::Builder::new()
        .prefix(".directory.")
        .tempfile_in(dir)?;
    temp.write_all(&new)?;
    #[cfg(unix)]
    {
        let permissions = match std::fs::metadata(&file) {
            Ok(meta) => meta.permissions(),
            // As a file made the usual way: others who can open the folder see its look.
            Err(_) => std::os::unix::fs::PermissionsExt::from_mode(0o644),
        };
        temp.as_file().set_permissions(permissions)?;
    }
    temp.as_file().sync_all()?;
    if old.is_none() {
        // One made in the meantime stays.
        temp.persist_noclobber(&file).map_err(|e| e.error)?;
    } else {
        temp.persist(&file).map_err(|e| e.error)?;
    }
    Ok(())
}

/// `text` with `Icon=` set to `value` or taken out. Empty when only empty groups are left.
fn with_icon(text: &[u8], value: Option<&str>) -> Vec<u8> {
    let mut lines: Vec<Vec<u8>> = text
        .split_inclusive(|b| *b == b'\n')
        .map(<[u8]>::to_vec)
        .collect();
    let is_group = |line: &[u8]| line.trim_ascii().starts_with(b"[");
    let is_icon = |line: &[u8]| {
        let key = line.split(|b| *b == b'=').next().unwrap_or_default();
        key.trim_ascii() == b"Icon" && line.contains(&b'=')
    };
    let start = (lines.iter()).position(|l| l.trim_ascii() == GROUP.as_bytes());
    if let Some(start) = start {
        let end = (lines[start + 1..].iter())
            .position(|l| is_group(l))
            .map_or(lines.len(), |n| start + 1 + n);
        let mut index = 0;
        lines.retain(|line| {
            let icon = index > start && index < end && is_icon(line);
            index += 1;
            !icon
        });
    }
    if let Some(value) = value {
        let start = start.unwrap_or_else(|| {
            if let Some(last) = lines.last_mut()
                && !last.ends_with(b"\n")
            {
                last.push(b'\n');
            }
            lines.push(format!("{GROUP}\n").into_bytes());
            lines.len() - 1
        });
        if !lines[start].ends_with(b"\n") {
            lines[start].push(b'\n');
        }
        lines.insert(start + 1, format!("Icon={value}\n").into_bytes());
    } else if (lines.iter()).all(|l| l.trim_ascii().is_empty() || is_group(l)) {
        return Vec::new();
    }
    lines.concat()
}

/// Not on Windows, where a folder's look is in its `desktop.ini`.
#[cfg(windows)]
pub fn writable(_: &Path) -> bool {
    false
}

/// Whether `dir` could be written to by this user. Blocking.
#[cfg(unix)]
pub fn writable(dir: &Path) -> bool {
    std::ffi::CString::new(dir.as_os_str().as_encoded_bytes())
        .is_ok_and(|dir| rustix::fs::access(&dir, rustix::fs::Access::WRITE_OK).is_ok())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn icon(text: &str, value: Option<&str>) -> String {
        String::from_utf8(with_icon(text.as_bytes(), value)).unwrap()
    }

    #[test]
    fn only_the_icon_changes_in_the_file() {
        assert_eq!(icon("", Some("a")), "[Desktop Entry]\nIcon=a\n");
        assert_eq!(icon("[Desktop Entry]\nIcon=a\n", None), "");
        // Dolphin's view settings, a comment, another group's Icon and a last line cut short.
        let dolphin = "# mine\n[Dolphin]\nViewMode=1\nIcon=no\n\n[Settings]\nHidden=true";
        let set = icon(dolphin, Some("folder-red"));
        assert_eq!(
            set,
            format!("{dolphin}\n[Desktop Entry]\nIcon=folder-red\n")
        );
        assert_eq!(
            icon(&set, Some("b")),
            format!("{dolphin}\n[Desktop Entry]\nIcon=b\n")
        );
        assert_eq!(icon(&set, None), format!("{dolphin}\n[Desktop Entry]\n"));
        // Its neighbours in the group stay, translations of it too.
        assert_eq!(
            icon(
                "[Desktop Entry]\nName=x\nIcon = a\nIcon[de]=c\n[Z]\nIcon=z\n",
                Some("b")
            ),
            "[Desktop Entry]\nIcon=b\nName=x\nIcon[de]=c\n[Z]\nIcon=z\n"
        );
        let odd = b"[Dolphin]\nX=\xff\n";
        assert!(with_icon(odd, Some("a")).starts_with(odd), "bytes stay");
    }

    #[test]
    fn a_look_is_written_read_and_taken_back() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path();
        assert_eq!(read(dir), None);
        let red = FolderLook::Colour(COLOURS[0]);
        write(dir, Some(&red)).unwrap();
        assert_eq!(read(dir), Some(red));
        let named = FolderLook::Named("folder-music".into());
        write(dir, Some(&named)).unwrap();
        assert_eq!(read(dir), Some(named));
        let picture = FolderLook::Picture(dir.join("cover a.png"));
        write(dir, Some(&picture)).unwrap();
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert_eq!(text, "[Desktop Entry]\nIcon=./cover a.png\n");
        assert_eq!(read(dir), Some(picture));
        write(dir, None).unwrap();
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0, "nothing left");
        write(dir, None).unwrap();
    }

    #[test]
    fn what_cannot_be_written_changes_nothing() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("folder");
        std::fs::create_dir(&dir).unwrap();
        let red = FolderLook::Colour(COLOURS[0]);
        let bad = FolderLook::Picture("/a\nExec=x.png".into());
        assert!(write(&dir, Some(&bad)).is_err());
        // Somebody else's file behind a link.
        let theirs = d.path().join("theirs");
        std::fs::write(&theirs, "[A]\nb=c\n").unwrap();
        symlink(&theirs, dir.join(FILE)).unwrap();
        assert!(write(&dir, Some(&red)).is_err());
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "[A]\nb=c\n");
        std::fs::remove_file(dir.join(FILE)).unwrap();
        assert!(writable(&dir));
        std::fs::set_permissions(&dir, PermissionsExt::from_mode(0o500)).unwrap();
        if !writable(&dir) {
            assert!(write(&dir, Some(&red)).is_err());
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        }
        std::fs::set_permissions(&dir, PermissionsExt::from_mode(0o700)).unwrap();
    }

    #[test]
    fn a_folder_cannot_send_the_app_to_a_server() {
        let at = |icon| FolderLook::parse(Path::new("/home/me/f"), icon);
        assert_eq!(at("/net/evil/a.png"), None);
        assert_eq!(at("../../net/evil/a.png"), None);
        assert_eq!(at("  "), None);
        assert_eq!(at("folder-gray"), at("folder-grey"));
        assert_eq!(
            at("file:///home/me/a.png"),
            Some(FolderLook::Picture("/home/me/a.png".into()))
        );
    }
}
