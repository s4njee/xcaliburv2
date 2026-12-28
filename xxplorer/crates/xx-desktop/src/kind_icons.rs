//! xxplorer's own kind icons (the Flat paper, Soft 3D, Sonoma and Graphite sets in
//! `crates/xx-ui/assets/kind-icons`, plan §6.2): which icon stands for a MIME type, an entry kind
//! or a well-known folder. The sets use freedesktop icon names, so a type's icon-name list
//! ([`crate::mime::MimeDb::icon_names`]) is tried in order against them; aliases catch the
//! common types whose own name differs from the icon that should show.

use std::path::{Path, PathBuf};

use xx_core::EntryKind;

/// Every icon in each set, as `<name>.png` (`scripts/icons/catalog.py` generates them).
pub const NAMES: &[&str] = &[
    "application-epub+zip",
    "application-javascript",
    "application-json",
    "application-pdf",
    "application-pgp-encrypted",
    "application-pgp-keys",
    "application-sql",
    "application-x-bittorrent",
    "application-x-cd-image",
    "application-x-desktop",
    "application-x-executable",
    "application-x-firmware",
    "application-x-ipynb+json",
    "application-x-mswinurl",
    "application-x-partial-download",
    "application-x-rpm",
    "application-x-sharedlib",
    "application-x-sqlite3",
    "application-x-subrip",
    "application-x-trash",
    "application-x-virtualbox-vdi",
    "application-x-x509-ca-cert",
    "application-xml",
    "audio-midi",
    "audio-x-generic",
    "audio-x-mpegurl",
    "computer",
    "drive-harddisk",
    "drive-removable-media",
    "folder",
    "folder-books",
    "folder-cloud",
    "folder-development",
    "folder-documents",
    "folder-download",
    "folder-games",
    "folder-git",
    "folder-important",
    "folder-locked",
    "folder-music",
    "folder-open",
    "folder-pictures",
    "folder-publicshare",
    "folder-recent",
    "folder-remote",
    "folder-templates",
    "folder-videos",
    "font-x-generic",
    "image-gif",
    "image-svg+xml",
    "image-x-dcraw",
    "image-x-generic",
    "image-x-psd",
    "inode-symlink",
    "media-optical",
    "message-rfc822",
    "model-x-generic",
    "network-server",
    "network-workgroup",
    "package-x-generic",
    "text-calendar",
    "text-css",
    "text-csv",
    "text-html",
    "text-markdown",
    "text-rust",
    "text-vcard",
    "text-x-chdr",
    "text-x-config",
    "text-x-csrc",
    "text-x-generic",
    "text-x-log",
    "text-x-makefile",
    "text-x-patch",
    "text-x-python",
    "text-x-script",
    "unknown",
    "user-desktop",
    "user-home",
    "user-trash",
    "user-trash-full",
    "video-x-generic",
    "x-office-document",
    "x-office-drawing",
    "x-office-presentation",
    "x-office-spreadsheet",
];

/// Icon names (as `MimeDb::icon_names` gives them) that should show one of ours. Only a type's
/// own name goes here, never a common ancestor such as `application-zip` or `text-plain`:
/// that would also catch every subtype (docx and epub are zips).
const ALIASES: &[(&str, &str)] = &[
    // Code without an icon of its own: the generic source page.
    ("text-x-c++src", "text-x-csrc"),
    ("text-x-c++hdr", "text-x-chdr"),
    ("text-x-go", "text-x-csrc"),
    ("text-x-java", "text-x-csrc"),
    ("text-x-kotlin", "text-x-csrc"),
    ("text-x-csharp", "text-x-csrc"),
    ("text-x-swift", "text-x-csrc"),
    ("text-x-scala", "text-x-csrc"),
    ("text-x-haskell", "text-x-csrc"),
    ("text-x-lua", "text-x-csrc"),
    ("text-x-dart", "text-x-csrc"),
    ("text-x-zig", "text-x-csrc"),
    ("application-x-php", "text-x-csrc"),
    ("text-x-rust", "text-rust"),
    ("text-x-python3", "text-x-python"),
    ("application-x-shellscript", "text-x-script"),
    ("text-x-shellscript", "text-x-script"),
    ("application-x-perl", "text-x-script"),
    ("application-x-ruby", "text-x-script"),
    ("text-javascript", "application-javascript"),
    ("application-x-javascript", "application-javascript"),
    ("application-ecmascript", "application-javascript"),
    ("application-x-typescript", "application-javascript"),
    ("text-x-typescript", "application-javascript"),
    ("application-xhtml+xml", "text-html"),
    ("text-x-scss", "text-css"),
    ("text-x-sass", "text-css"),
    ("text-x-less", "text-css"),
    ("text-xml", "application-xml"),
    ("text-x-markdown", "text-markdown"),
    ("text-x-diff", "text-x-patch"),
    ("text-x-cmake", "text-x-makefile"),
    ("application-x-sql", "application-sql"),
    ("application-vnd.sqlite3", "application-x-sqlite3"),
    ("text-tab-separated-values", "text-csv"),
    // Config formats.
    ("application-toml", "text-x-config"),
    ("text-x-toml", "text-x-config"),
    ("application-yaml", "text-x-config"),
    ("application-x-yaml", "text-x-config"),
    ("text-x-yaml", "text-x-config"),
    ("text-x-ini", "text-x-config"),
    ("text-x-dbus-service", "text-x-config"),
    ("text-x-systemd-unit", "text-x-config"),
    // Packages and binaries. A PIE executable's ancestor is the shared library type, so its
    // own name has to win first.
    ("application-vnd.debian.binary-package", "application-x-rpm"),
    ("application-x-deb", "application-x-rpm"),
    ("application-vnd.flatpak", "application-x-rpm"),
    ("application-vnd.flatpak.ref", "application-x-rpm"),
    ("application-x-arch-pkg", "application-x-rpm"),
    ("application-vnd.appimage", "application-x-executable"),
    ("application-x-iso9660-appimage", "application-x-executable"),
    ("application-x-pie-executable", "application-x-executable"),
    (
        "application-x-ms-dos-executable",
        "application-x-executable",
    ),
    ("application-x-msdownload", "application-x-executable"),
    (
        "application-vnd.microsoft.portable-executable",
        "application-x-executable",
    ),
    ("application-x-msi", "application-x-executable"),
    ("application-x-object", "application-x-sharedlib"),
    ("application-x-iso9660-image", "application-x-cd-image"),
    ("application-x-raw-disk-image", "application-x-cd-image"),
    ("application-x-qemu-disk", "application-x-virtualbox-vdi"),
    (
        "application-x-virtualbox-vmdk",
        "application-x-virtualbox-vdi",
    ),
    (
        "application-x-virtualbox-vhd",
        "application-x-virtualbox-vdi",
    ),
    (
        "application-x-virtualbox-vhdx",
        "application-x-virtualbox-vdi",
    ),
    // Media.
    ("image-x-xcf", "image-x-psd"),
    ("image-vnd.adobe.photoshop", "image-x-psd"),
    ("application-x-krita", "image-x-psd"),
    ("image-openraster", "image-x-psd"),
    ("image-svg+xml-compressed", "image-svg+xml"),
    ("audio-x-midi", "audio-midi"),
    ("audio-x-scpls", "audio-x-mpegurl"),
    ("application-vnd.apple.mpegurl", "audio-x-mpegurl"),
    ("application-xspf+xml", "audio-x-mpegurl"),
    ("text-vtt", "application-x-subrip"),
    ("text-x-ssa", "application-x-subrip"),
    ("application-x-blender", "model-x-generic"),
    // Documents, mail, contacts.
    ("text-directory", "text-vcard"),
    ("text-x-vcard", "text-vcard"),
    ("application-mbox", "message-rfc822"),
    ("application-pgp-signature", "application-pgp-encrypted"),
    ("application-x-gnupg-keyring", "application-pgp-keys"),
    ("application-x-pem-key", "application-pgp-keys"),
    ("application-x-pkcs12", "application-pgp-keys"),
    ("application-pkix-cert", "application-x-x509-ca-cert"),
    ("application-x-pem-file", "application-x-x509-ca-cert"),
    ("inode-directory", "folder"),
    ("application-octet-stream", "unknown"),
];

/// The first of `candidates` (best first) that is one of ours, directly or by alias; "unknown"
/// when none is.
pub fn pick(candidates: &[String]) -> &'static str {
    candidates
        .iter()
        .find_map(|c| {
            NAMES
                .iter()
                .find(|n| **n == c.as_str())
                .copied()
                .or_else(|| {
                    ALIASES
                        .iter()
                        .find(|(a, _)| *a == c.as_str())
                        .map(|(_, n)| *n)
                })
        })
        .unwrap_or("unknown")
}

/// The icon for an entry whose MIME type isn't known yet (guessed from its name).
pub fn for_kind(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Folder => "folder",
        EntryKind::Code => "text-x-csrc",
        EntryKind::Document => "text-x-generic",
        EntryKind::Image => "image-x-generic",
        EntryKind::Video => "video-x-generic",
        EntryKind::Audio => "audio-x-generic",
        EntryKind::Archive => "package-x-generic",
        EntryKind::Other => "unknown",
    }
}

/// Folders with an icon of their own: home and the XDG user directories, from
/// `user-dirs.dirs` (`contents`, None when the file is missing) with xdg-user-dirs' defaults
/// for the ones it doesn't set. A directory set to `$HOME` is disabled and gets none. Windows has
/// no such file: it says itself where the account's folders are, which OneDrive moves.
pub fn special_folders(home: &Path, contents: Option<&str>) -> Vec<(PathBuf, &'static str)> {
    const DIRS: &[(&str, &str, &str)] = &[
        ("XDG_DESKTOP_DIR", "Desktop", "user-desktop"),
        ("XDG_DOWNLOAD_DIR", "Downloads", "folder-download"),
        ("XDG_TEMPLATES_DIR", "Templates", "folder-templates"),
        ("XDG_PUBLICSHARE_DIR", "Public", "folder-publicshare"),
        ("XDG_DOCUMENTS_DIR", "Documents", "folder-documents"),
        ("XDG_MUSIC_DIR", "Music", "folder-music"),
        ("XDG_PICTURES_DIR", "Pictures", "folder-pictures"),
        ("XDG_VIDEOS_DIR", "Videos", "folder-videos"),
    ];
    let own = |name| {
        if home == crate::xdg::home() {
            crate::places::own_folder(home, name)
        } else {
            home.join(name)
        }
    };
    let mut out = vec![(home.to_path_buf(), "user-home")];
    for (key, default, icon) in DIRS {
        let configured = contents.and_then(|c| {
            c.lines().find_map(|line| {
                let value = line.trim().strip_prefix(key)?.strip_prefix('=')?;
                Some(value.trim().trim_matches('"').to_owned())
            })
        });
        let path = match configured.as_deref() {
            None => own(default),
            Some("$HOME") | Some("$HOME/") => continue,
            Some(v) => match v.strip_prefix("$HOME/") {
                Some(rel) => home.join(rel),
                None if v.starts_with('/') => PathBuf::from(v),
                None => continue,
            },
        };
        out.push((path, icon));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn names_are_sorted_unique_and_aliases_point_at_them() {
        assert!(NAMES.windows(2).all(|w| w[0] < w[1]), "keep NAMES sorted");
        for (from, to) in ALIASES {
            assert!(NAMES.contains(to), "{from} -> {to}: not an icon");
            assert!(!NAMES.contains(from), "{from} is an icon itself");
        }
    }

    #[test]
    fn picks_the_first_candidate_we_have() {
        // A PDF: its own icon.
        assert_eq!(
            pick(&names(&["application-pdf", "x-office-document"])),
            "application-pdf"
        );
        // docx: its zip ancestor is skipped, the generic office icon wins.
        assert_eq!(
            pick(&names(&[
                "application-vnd.openxmlformats-officedocument.wordprocessingml.document",
                "application-zip",
                "x-office-document",
                "application-x-generic",
            ])),
            "x-office-document"
        );
        // A PIE binary is an executable, not its shared-library ancestor.
        assert_eq!(
            pick(&names(&[
                "application-x-pie-executable",
                "application-x-sharedlib"
            ])),
            "application-x-executable"
        );
        // Plain-text subtypes fall through text-plain to the generic text page.
        assert_eq!(
            pick(&names(&["text-x-readme", "text-plain", "text-x-generic"])),
            "text-x-generic"
        );
        assert_eq!(
            pick(&names(&["text-x-toml", "text-plain"])),
            "text-x-config"
        );
        // Scripts are executables to shared-mime-info; the script's own name comes first.
        assert_eq!(
            pick(&names(&["text-x-shellscript", "application-x-executable"])),
            "text-x-script"
        );
        assert_eq!(pick(&names(&["application-x-weird"])), "unknown");
        assert_eq!(pick(&[]), "unknown");
    }

    #[test]
    fn special_folders_follow_user_dirs() {
        let home = Path::new("/home/u");
        let dirs = special_folders(
            home,
            Some(
                "# comment\nXDG_DOWNLOAD_DIR=\"$HOME/Incoming\"\nXDG_PUBLICSHARE_DIR=\"$HOME\"\n\
                 XDG_MUSIC_DIR=\"/srv/music\"\n",
            ),
        );
        let icon = |p: &str| {
            dirs.iter()
                .find(|(d, _)| d == Path::new(p))
                .map(|(_, i)| *i)
        };
        assert_eq!(icon("/home/u"), Some("user-home"));
        assert_eq!(icon("/home/u/Incoming"), Some("folder-download"));
        assert_eq!(icon("/home/u/Downloads"), None);
        assert_eq!(icon("/srv/music"), Some("folder-music"));
        assert_eq!(icon("/home/u/Pictures"), Some("folder-pictures"));
        assert!(!dirs.iter().any(|(_, i)| *i == "folder-publicshare"));
        // No file: the defaults.
        let none = special_folders(home, None);
        assert!(none.contains(&(PathBuf::from("/home/u/Desktop"), "user-desktop")));
    }
}
