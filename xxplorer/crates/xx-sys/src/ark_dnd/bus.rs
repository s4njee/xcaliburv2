use std::path::Path;

use zbus::blocking::Connection;
use zbus::names::BusName;
use zbus::zvariant::ObjectPath;

use super::*;

const INTERFACE: &str = "org.kde.ark.DndExtract";
const METHOD: &str = "extractSelectedFilesTo";

/// One drag out of an Ark window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArkDrag {
    service: BusName<'static>,
    object: ObjectPath<'static>,
}

/// The Ark drag in a drop's paths, if that's what it is. A drop holds either files or one
/// Ark marker, never both.
pub fn from_paths(paths: &[PathBuf]) -> Option<ArkDrag> {
    match paths {
        [one] => parse(one),
        _ => None,
    }
}

fn parse(path: &Path) -> Option<ArkDrag> {
    let rest = path.as_os_str().as_encoded_bytes().strip_prefix(MARKER)?;
    let split = rest.iter().position(|&b| b == 0)?;
    let service = std::str::from_utf8(&rest[..split]).ok()?;
    let object = std::str::from_utf8(&rest[split + 1..]).ok()?;
    Some(ArkDrag {
        service: BusName::try_from(service).ok()?.into_owned(),
        object: ObjectPath::try_from(object).ok()?.into_owned(),
    })
}

/// The marker GPUI builds for an Ark drag (for tests, and to document the format).
pub fn marker(service: &str, object: &str) -> PathBuf {
    let bytes = [MARKER, service.as_bytes(), b"\0", object.as_bytes()].concat();
    PathBuf::from(crate::os_string(bytes))
}

/// Why Ark couldn't be asked to extract.
#[derive(Debug)]
pub enum Error {
    NotUtf8,
    Ark(zbus::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotUtf8 => f.write_str("Ark can only extract into a folder whose name is UTF-8"),
            Self::Ark(e) => write!(f, "Ark didn't answer ({e})"),
        }
    }
}

impl std::error::Error for Error {}

impl From<zbus::Error> for Error {
    fn from(e: zbus::Error) -> Self {
        Self::Ark(e)
    }
}

impl ArkDrag {
    /// Ask Ark to extract the dragged items into `folder`. Ark answers as soon as its extract
    /// job starts; the files appear as it works. Blocks on D-Bus: call off the UI thread.
    pub fn extract_to(&self, folder: &Path) -> Result<(), Error> {
        let folder = folder.to_str().ok_or(Error::NotUtf8)?;
        let conn = Connection::session()?;
        conn.call_method(
            Some(&self.service),
            &self.object,
            Some(INTERFACE),
            METHOD,
            &(folder,),
        )?;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn a_marker_round_trips() {
        let paths = vec![marker(":1.234", "/DndExtract/1")];
        let drag = from_paths(&paths).expect("an Ark drag");
        assert_eq!(drag.service.as_str(), ":1.234");
        assert_eq!(drag.object.as_str(), "/DndExtract/1");
        assert!(is_ark_marker(&paths));
    }

    #[test]
    fn real_paths_are_not_ark_drags() {
        let paths = vec![PathBuf::from("/home/a/x-kde-ark-dndextract")];
        assert_eq!(from_paths(&paths), None);
        assert!(!is_ark_marker(&paths));
        assert_eq!(from_paths(&[]), None);
    }

    #[test]
    fn a_marker_among_files_is_not_trusted() {
        let paths = vec![marker(":1.2", "/DndExtract/1"), PathBuf::from("/tmp/a")];
        assert_eq!(from_paths(&paths), None);
        assert!(is_ark_marker(&paths));
    }

    #[test]
    fn malformed_markers_are_refused() {
        for (service, object) in [
            ("", "/DndExtract/1"),
            (":1.2", ""),
            (":1.2", "DndExtract"),
            ("not a bus name", "/DndExtract/1"),
        ] {
            assert_eq!(
                from_paths(&[marker(service, object)]),
                None,
                "{service:?} {object:?}"
            );
        }
        let no_split = PathBuf::from("\0x-kde-ark-dndextract\0:1.2");
        assert_eq!(from_paths(&[no_split]), None);
    }

    #[test]
    fn a_folder_that_isnt_utf8_is_refused_before_dbus() {
        let drag = from_paths(&[marker(":1.2", "/DndExtract/1")]).unwrap();
        let folder = Path::new(OsStr::from_bytes(b"/tmp/\xff"));
        assert!(matches!(drag.extract_to(folder), Err(Error::NotUtf8)));
    }
}
