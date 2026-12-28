//! WIN-P01 path rules. Native I/O paths must never be reconstructed from their display text.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf, Prefix};

/// Why a proposed new component cannot be used. Not a filter for existing file names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NameError {
    Empty,
    DotComponent,
    ForbiddenCharacter,
    TrailingSpaceOrDot,
    ReservedDevice,
    TooLong,
}

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "a name cannot be empty",
            Self::DotComponent => "a name cannot be . or ..",
            Self::ForbiddenCharacter => "a name contains a character Windows does not allow",
            Self::TrailingSpaceOrDot => "a name cannot end with a space or dot",
            Self::ReservedDevice => "this name is reserved for a Windows device",
            Self::TooLong => "a name cannot exceed 255 UTF-16 units",
        })
    }
}

impl std::error::Error for NameError {}

/// Check a new name, including the NTFS component limit. A filesystem can impose further limits.
pub fn validate_new_name(name: &OsStr) -> Result<(), NameError> {
    let units = name.encode_wide().collect::<Vec<_>>();
    if units.is_empty() {
        return Err(NameError::Empty);
    }
    if units.len() > 255 {
        return Err(NameError::TooLong);
    }
    if matches!(units.as_slice(), [46] | [46, 46]) {
        return Err(NameError::DotComponent);
    }
    if units.iter().copied().any(forbidden) {
        return Err(NameError::ForbiddenCharacter);
    }
    if matches!(units.last(), Some(32 | 46)) {
        return Err(NameError::TrailingSpaceOrDot);
    }
    if reserved_device(&units) {
        return Err(NameError::ReservedDevice);
    }
    Ok(())
}

/// `name` as Windows takes it: what no name may have is written as `_`. For names that come from
/// elsewhere, such as an archive.
pub fn usable_name(name: &OsStr) -> Result<OsString, NameError> {
    let mut units: Vec<u16> = (name.encode_wide())
        .map(|unit| {
            if forbidden(unit) {
                u16::from(b'_')
            } else {
                unit
            }
        })
        .collect();
    if matches!(units.as_slice(), [46] | [46, 46]) {
        return Err(NameError::DotComponent);
    }
    for unit in units.iter_mut().rev() {
        if !matches!(unit, 32 | 46) {
            break;
        }
        *unit = u16::from(b'_');
    }
    if reserved_device(&units) {
        units.insert(0, u16::from(b'_'));
    }
    let name = OsString::from_wide(&units);
    validate_new_name(&name).map(|()| name)
}

fn forbidden(unit: u16) -> bool {
    unit < 32 || b"<>:\"/\\|?*".iter().any(|&ascii| u16::from(ascii) == unit)
}

fn ascii_equal(units: &[u16], ascii: &[u8]) -> bool {
    units.len() == ascii.len()
        && units.iter().zip(ascii).all(|(&unit, &expected)| {
            u8::try_from(unit).is_ok_and(|byte| byte.eq_ignore_ascii_case(&expected))
        })
}

fn reserved_device(units: &[u16]) -> bool {
    let stem = units
        .split(|&unit| unit == u16::from(b'.'))
        .next()
        .unwrap_or_default();
    let end = stem.iter().rposition(|&unit| unit != u16::from(b' '));
    let stem = &stem[..end.map_or(0, |end| end + 1)];
    [
        b"CON".as_slice(),
        b"PRN",
        b"AUX",
        b"NUL",
        b"CONIN$",
        b"CONOUT$",
    ]
    .iter()
    .any(|alias| ascii_equal(stem, alias))
        || matches!(stem, [head @ .., number] if
            (ascii_equal(head, b"COM") || ascii_equal(head, b"LPT")) &&
            matches!(number, 0x31..=0x39 | 0x00b9 | 0x00b2 | 0x00b3 | 0x2074..=0x2079))
}

fn prefix_kind(path: &Path) -> Option<Prefix<'_>> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => Some(prefix.kind()),
        _ => None,
    }
}

pub(super) fn is_folder_path(path: &Path) -> bool {
    path.is_absolute()
        && matches!(
            prefix_kind(path),
            Some(
                Prefix::Disk(_)
                    | Prefix::VerbatimDisk(_)
                    | Prefix::UNC(..)
                    | Prefix::VerbatimUNC(..)
            )
        )
}

fn invalid_path(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}

fn check_path_kind(path: &Path) -> io::Result<()> {
    let prefix = prefix_kind(path);
    if matches!(prefix, Some(Prefix::DeviceNS(_) | Prefix::Verbatim(_))) {
        return Err(invalid_path("device paths are not supported"));
    }
    if prefix.is_none() {
        let mut units = path.as_os_str().encode_wide();
        let is_separator = |unit| matches!(unit, 47 | 92);
        if units.next().is_some_and(is_separator) && units.next().is_some_and(is_separator) {
            return Err(invalid_path("a UNC path needs a server and share name"));
        }
    }
    if let Some(Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share)) = prefix
        && (server.is_empty()
            || share.is_empty()
            || server
                .encode_wide()
                .chain(share.encode_wide())
                .any(forbidden))
    {
        return Err(invalid_path("invalid UNC server or share name"));
    }
    Ok(())
}

/// Validate a stored absolute filesystem path without resolving it or changing its spelling.
/// Literal legacy components are accepted in a verbatim path, not as Win32 aliases.
pub fn validate_persisted_path(path: &Path) -> io::Result<()> {
    check_path_kind(path)?;
    if !is_folder_path(path) {
        return Err(invalid_path("expected a full drive or UNC share path"));
    }
    let verbatim = matches!(
        prefix_kind(path),
        Some(Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(..))
    );
    for component in path.components() {
        match component {
            Component::Normal(name) => {
                if name.encode_wide().any(forbidden) {
                    return Err(invalid_path(
                        "stored path contains a stream or invalid character",
                    ));
                }
                if !verbatim {
                    validate_new_name(name)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
                }
            }
            Component::ParentDir | Component::CurDir => {
                return Err(invalid_path("stored path contains a relative component"));
            }
            Component::Prefix(_) | Component::RootDir => {}
        }
    }
    Ok(())
}

/// Resolve an explicitly requested folder without touching the filesystem. Ordinary paths
/// use the pinned Rust stdlib's Windows `GetFullPathNameW` behavior, including per-drive cwd.
/// Explicit verbatim paths keep their literal components, including legacy names.
pub fn resolve_folder_argument(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(invalid_path("a folder path cannot be empty"));
    }
    check_path_kind(path)?;
    let verbatim = matches!(
        prefix_kind(path),
        Some(Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(..))
    );
    for c in path.components() {
        if let Component::Normal(name) = c {
            if name.encode_wide().any(forbidden) {
                return Err(invalid_path(
                    "a folder path cannot contain streams or invalid characters",
                ));
            }
            if !verbatim && let Err(error) = validate_new_name(name) {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, error));
            }
        }
    }
    Ok(folder_io_path(&std::path::absolute(path)?)?.into_owned())
}

/// Put an absolute drive/share path into the verbatim namespace before enumeration.
/// Joining a returned child name to this parent then preserves its literal NTFS name.
pub(super) fn folder_io_path(path: &Path) -> io::Result<Cow<'_, Path>> {
    if !is_folder_path(path) {
        return Err(invalid_path("expected a full drive or UNC share path"));
    }
    check_path_kind(path)?;
    if path.components().any(|component| {
        matches!(component, Component::Normal(name) if name.encode_wide().any(|unit| matches!(unit, 0 | 58)))
    }) {
        return Err(invalid_path("a folder path cannot contain a stream or null"));
    }
    let mut units = path.as_os_str().encode_wide();
    let prefix = match prefix_kind(path) {
        Some(Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(..)) => return Ok(Cow::Borrowed(path)),
        Some(Prefix::Disk(_)) => r"\\?\",
        Some(Prefix::UNC(..)) => {
            units.next();
            units.next();
            r"\\?\UNC\"
        }
        _ => unreachable!("validated drive or share path"),
    };
    // Normal Win32 input accepts slash separators. The verbatim namespace does not.
    let wide: Vec<_> = prefix
        .encode_utf16()
        .chain(units.map(|unit| if unit == 47 { 92 } else { unit }))
        .collect();
    Ok(Cow::Owned(PathBuf::from(OsString::from_wide(&wide))))
}

/// `path` without the `\\?\` prefix, if it names the same item without it: how the app spells
/// paths, so that two ways to one folder compare equal.
pub fn ordinary(path: PathBuf) -> PathBuf {
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    let plain = match prefix_kind(&path) {
        Some(Prefix::VerbatimDisk(_)) => units[4..].to_vec(),
        Some(Prefix::VerbatimUNC(..)) => [92, 92].into_iter().chain(units[8..].to_vec()).collect(),
        _ => return path,
    };
    let plain = PathBuf::from(OsString::from_wide(&plain));
    match resolve_folder_argument(&plain) {
        Ok(same) if same.as_os_str() == path.as_os_str() => plain,
        _ => path,
    }
}

/// Display verbatim drive and UNC paths without changing the path used for I/O.
pub fn display_folder(path: &Path) -> String {
    let display = path.to_string_lossy();
    match prefix_kind(path) {
        Some(Prefix::VerbatimUNC(..)) => match display.strip_prefix(r"\\?\UNC\") {
            Some(rest) => format!(r"\\{rest}"),
            None => display.into_owned(),
        },
        Some(Prefix::VerbatimDisk(_)) => {
            display.strip_prefix(r"\\?\").unwrap_or(&display).to_owned()
        }
        _ => display.into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_from_elsewhere_is_made_usable() {
        let usable = |name: &str| usable_name(OsStr::new(name)).map(|n| n.into_string().unwrap());
        for (name, expected) in [
            ("notes.txt", "notes.txt"),
            ("a:b", "a_b"),
            ("a.txt::$DATA", "a.txt__$DATA"),
            ("nul.tar.gz", "_nul.tar.gz"),
            ("COM\u{b9}", "_COM\u{b9}"),
            ("end. .", "end___"),
            ("...", "___"),
            (" . ", "___"),
        ] {
            assert_eq!(usable(name).unwrap(), expected, "{name}");
        }
        assert_eq!(usable(".."), Err(NameError::DotComponent));
        assert_eq!(usable(&"x".repeat(256)), Err(NameError::TooLong));
        // The mark in front makes this one too long.
        assert!(usable(&format!("nul.{}", "x".repeat(251))).is_err());
    }

    #[test]
    fn ordinary_paths_name_the_same_item() {
        let ordinary = |path: &str| super::ordinary(path.into()).into_os_string();
        assert_eq!(ordinary(r"\\?\C:\a b\c"), r"C:\a b\c");
        assert_eq!(ordinary(r"\\?\C:\"), r"C:\");
        assert_eq!(ordinary(r"\\?\UNC\host\share\a"), r"\\host\share\a");
        // Without the prefix Windows would read these as another item.
        for kept in [r"\\?\C:\a.", r"\\?\C:\a \b", r"\\?\C:\NUL", r"C:\a"] {
            assert_eq!(ordinary(kept), kept);
        }
    }

    use std::time::{SystemTime, UNIX_EPOCH};
    use std::{env, fs, process::Command};

    #[test]
    fn checks_new_names_as_utf16_without_touching_the_filesystem() {
        for (name, expected) in [
            ("", NameError::Empty),
            (".", NameError::DotComponent),
            ("..", NameError::DotComponent),
            ("a:b", NameError::ForbiddenCharacter),
            ("a\0b", NameError::ForbiddenCharacter),
            ("a\u{1f}b", NameError::ForbiddenCharacter),
            ("a/b", NameError::ForbiddenCharacter),
            (r"a\b", NameError::ForbiddenCharacter),
            ("a.", NameError::TrailingSpaceOrDot),
            ("a ", NameError::TrailingSpaceOrDot),
            ("CON", NameError::ReservedDevice),
            ("prn.jpg", NameError::ReservedDevice),
            ("Aux", NameError::ReservedDevice),
            ("NUL .txt", NameError::ReservedDevice),
            ("com9.zip", NameError::ReservedDevice),
            ("LPT¹.zip", NameError::ReservedDevice),
            ("COM⁹", NameError::ReservedDevice),
            ("CONOUT$", NameError::ReservedDevice),
        ] {
            assert_eq!(
                validate_new_name(OsStr::new(name)),
                Err(expected),
                "{name:?}"
            );
        }
        for name in [".git", "CONifer.txt", "COM0", "LPT10", "雪.txt"] {
            assert_eq!(validate_new_name(OsStr::new(name)), Ok(()), "{name:?}");
        }
        assert_eq!(validate_new_name(&OsString::from_wide(&[0xd800])), Ok(()));
        assert_eq!(
            validate_new_name(OsStr::new(&("😀".repeat(127) + "a"))),
            Ok(())
        );
        assert_eq!(
            validate_new_name(OsStr::new(&"😀".repeat(128))),
            Err(NameError::TooLong)
        );
    }

    #[test]
    fn limits_requested_paths_to_file_namespaces_without_ads() -> io::Result<()> {
        for bad in [
            "",
            r"\\.\C:\",
            r"\\?\GLOBALROOT\Device",
            r"//./NUL",
            r"\\host",
            r"\\?\UNC\host",
            r"C:\dir:stream:$DATA",
            r"C:\NUL.txt",
            r"C:\folder.",
            r"\\?\C:\folder:stream",
            r"\\host\share:stream\dir",
        ] {
            assert_eq!(
                resolve_folder_argument(Path::new(bad)).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{bad:?}"
            );
        }
        for (input, expected_io, expected_display) in [
            (r"C:/Users/雪", r"\\?\C:\Users\雪", r"C:\Users\雪"),
            (
                r"\\host\share\folder",
                r"\\?\UNC\host\share\folder",
                r"\\host\share\folder",
            ),
            (
                r"\\?\UNC\host\share\folder. ",
                r"\\?\UNC\host\share\folder. ",
                r"\\host\share\folder. ",
            ),
            (r"\\?\C:\NUL.txt", r"\\?\C:\NUL.txt", r"C:\NUL.txt"),
        ] {
            let resolved = resolve_folder_argument(Path::new(input))?;
            assert_eq!(resolved.as_os_str(), expected_io);
            assert_eq!(display_folder(&resolved), expected_display);
        }
        Ok(())
    }

    /// Run in a subprocess on an NTFS directory so tests do not change the harness's cwd.
    #[test]
    fn expands_relative_paths_with_native_windows_cwd() -> io::Result<()> {
        let key = "XXPLORER_P01_CWD_TEST_CHILD";
        if env::var_os(key).is_some() {
            let cwd = env::current_dir()?;
            let Some(Prefix::Disk(drive)) = prefix_kind(&cwd) else {
                return Err(io::Error::other("expected a drive-based test directory"));
            };
            let drive = char::from(drive);
            let leaf = OsString::from_wide(&[b'f' as u16, 0xd800]);
            let mut drive_relative = OsString::from(format!("{drive}:"));
            drive_relative.push(&leaf);
            for argument in [&leaf, &drive_relative] {
                assert_eq!(
                    resolve_folder_argument(Path::new(argument))?,
                    folder_io_path(&cwd.join(&leaf))?.as_ref()
                );
            }
            assert_eq!(
                resolve_folder_argument(Path::new(r"\parent\..\child"))?.as_os_str(),
                OsStr::new(&format!(r"\\?\{drive}:\child")),
            );
            return Ok(());
        }
        let run = Command::new(env::current_exe()?)
            .args([
                "--exact",
                "windows_path::tests::expands_relative_paths_with_native_windows_cwd",
            ])
            .env(key, "1")
            .current_dir(env::temp_dir())
            .output()?;
        assert!(
            run.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        Ok(())
    }

    #[test]
    fn browses_real_long_paths_and_legacy_names_without_win32_normalization() -> io::Result<()> {
        use crate::windows_listing::{enter_child, read_folder};

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = env::temp_dir().join(format!("xxplorer-p01-{}-{nonce}", std::process::id()));
        let root = folder_io_path(&root)?.into_owned();
        fs::create_dir(&root)?;
        let result = (|| -> io::Result<()> {
            let mut folder = root.clone();
            for i in 0..134 {
                folder.push(format!("{i:03}-{}", "p".repeat(230)));
                fs::create_dir(&folder)?;
                if i == 1 || i == 133 {
                    for existing in ["NUL.txt", "album. "] {
                        fs::create_dir(folder.join(existing))?;
                        assert!(validate_new_name(OsStr::new(existing)).is_err());
                    }
                    let rows = read_folder(&folder)?;
                    assert_eq!(rows.len(), 2);
                    for row in rows {
                        assert!(row.can_enter());
                        assert!(enter_child(&row.path)?.is_empty());
                        assert_eq!(row.path, folder.join(&row.name));
                    }
                }
            }
            assert!(folder.as_os_str().encode_wide().count() > 31_000);
            assert!(!display_folder(&folder).starts_with(r"\\?\"));
            Ok(())
        })();
        let cleanup = fs::remove_dir_all(&root);
        result.and(cleanup)
    }
}
