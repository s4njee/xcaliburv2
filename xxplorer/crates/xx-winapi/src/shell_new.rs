//! Read-only ShellNew, document association labels and local Templates folder locators.

use crate::known_folders::KnownFolder;
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf, Prefix},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND,
        ERROR_SUCCESS,
    },
    Storage::FileSystem::GetDriveTypeW,
    System::{
        Environment::ExpandEnvironmentStringsW,
        Registry::{
            HKEY, HKEY_CLASSES_ROOT, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, REG_BINARY,
            REG_EXPAND_SZ, REG_SZ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
        },
        WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
    },
    UI::Shell::Common::{
        PERCEIVED_TYPE_AUDIO, PERCEIVED_TYPE_IMAGE, PERCEIVED_TYPE_TEXT, PERCEIVED_TYPE_VIDEO,
    },
    UI::Shell::{
        ASSOCSTR, ASSOCSTR_CONTENTTYPE, ASSOCSTR_FRIENDLYDOCNAME, AssocGetPerceivedType,
        AssocQueryStringW,
    },
};

const MAX_DATA: usize = 1024 * 1024;
const MAX_TOTAL_DATA: usize = 8 * MAX_DATA;
const MAX_ITEMS: usize = 256;
const MAX_KEYS: u32 = 65_536;
const MAX_PATH_UNITS: usize = 32_767;

#[derive(Clone, Debug)]
pub enum ShellSeed {
    Empty,
    Data(Vec<u8>),
    FileName(PathBuf),
    /// An entry supplied by Explorer's application integration. Never execute registry
    /// text or treat a wizard's placeholder NullFile as a standalone recipe.
    Explorer,
}

#[derive(Clone, Debug)]
pub struct ShellTemplate {
    pub extension: OsString,
    pub label: String,
    pub seed: ShellSeed,
}

#[derive(Debug, Default)]
pub struct ShellTemplates {
    pub entries: Vec<ShellTemplate>,
    pub incomplete: bool,
}

#[derive(Debug, Default)]
pub struct Association {
    pub friendly_name: Option<String>,
    pub content_type: Option<String>,
    pub perceived: Option<Perceived>,
}

/// What Windows takes the files of an extension for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Perceived {
    Text,
    Image,
    Audio,
    Video,
}

/// Query strings only by registry extension, not by a pathname or a document's target.
pub fn association(extension: &OsStr) -> Association {
    if !valid_extension(extension) {
        return Association::default();
    }
    let _apartment = crate::openers::own_apartment();
    Association {
        friendly_name: assoc_string(extension, ASSOCSTR_FRIENDLYDOCNAME),
        content_type: assoc_string(extension, ASSOCSTR_CONTENTTYPE),
        perceived: perceived(extension),
    }
}

fn perceived(extension: &OsStr) -> Option<Perceived> {
    let extension = wide(extension);
    let (mut kind, mut flags) = (0, 0);
    // SAFETY: the extension is NUL-terminated, both numbers are writable, and the name of the
    // kind isn't asked for.
    let status = unsafe {
        AssocGetPerceivedType(extension.as_ptr(), &mut kind, &mut flags, ptr::null_mut())
    };
    match kind {
        _ if status < 0 => None,
        PERCEIVED_TYPE_TEXT => Some(Perceived::Text),
        PERCEIVED_TYPE_IMAGE => Some(Perceived::Image),
        PERCEIVED_TYPE_AUDIO => Some(Perceived::Audio),
        PERCEIVED_TYPE_VIDEO => Some(Perceived::Video),
        _ => None,
    }
}

fn assoc_string(extension: &OsStr, field: ASSOCSTR) -> Option<String> {
    let extension = wide(extension);
    let mut size = 0u32;
    // SAFETY: the extension is NUL-terminated. The first call asks only for capacity.
    unsafe {
        AssocQueryStringW(
            0,
            field,
            extension.as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            &mut size,
        )
    };
    if !(2..=4096).contains(&size) {
        return None;
    }
    let mut output = vec![0u16; size as usize];
    // SAFETY: the size and output allocation describe the same initialized UTF-16 buffer.
    let status = unsafe {
        AssocQueryStringW(
            0,
            field,
            extension.as_ptr(),
            ptr::null(),
            output.as_mut_ptr(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let end = output.iter().position(|&code| code == 0)?;
    let value = String::from_utf16_lossy(&output[..end]);
    (!value.trim().is_empty() && !value.chars().any(char::is_control)).then_some(value)
}

pub fn shell_templates() -> io::Result<ShellTemplates> {
    // Once for all of them.
    let _apartment = crate::openers::own_apartment();
    let root = Key(HKEY_CLASSES_ROOT, false);
    enumerate(&root, |ext| association(ext).friendly_name)
}

fn enumerate(
    root: &Key,
    friendly: impl Fn(&OsStr) -> Option<String>,
) -> io::Result<ShellTemplates> {
    let mut catalog = ShellTemplates::default();
    let mut inline_bytes: usize = 0;
    for index in 0..MAX_KEYS {
        let Some(extension) = root.child_name(index)? else {
            return Ok(catalog);
        };
        if !valid_extension(&extension) {
            continue;
        }
        match shell_seed(root, &extension) {
            Ok(Some(seed)) => {
                if let ShellSeed::Data(bytes) = &seed {
                    inline_bytes = inline_bytes.saturating_add(bytes.len());
                }
                if catalog.entries.len() == MAX_ITEMS || inline_bytes > MAX_TOTAL_DATA {
                    catalog.incomplete = true;
                    return Ok(catalog);
                }
                let label = friendly(&extension)
                    .unwrap_or_else(|| format!("{} file", extension.to_string_lossy()));
                catalog.entries.push(ShellTemplate {
                    extension,
                    label,
                    seed,
                });
            }
            Ok(None) => (),
            Err(_) => catalog.incomplete = true,
        }
    }
    catalog.incomplete = true;
    Ok(catalog)
}

fn shell_seed(root: &Key, extension: &OsStr) -> io::Result<Option<ShellSeed>> {
    let Some(ext) = Key::open(root.0, extension)? else {
        return Ok(None);
    };
    if let Some(prog) = ext.string(None)?
        && valid_key_name(&prog)
    {
        let mut nested = prog.clone();
        nested.push("\\ShellNew");
        if let Some(key) = Key::open(ext.0, &nested)?
            && let Some(seed) = read_seed(&key)?
        {
            return Ok(Some(seed));
        }
        if let Some(key) = Key::open(ext.0, OsStr::new("ShellNew"))?
            && let Some(seed) = read_seed(&key)?
        {
            return Ok(Some(seed));
        }
        prog_id_seed(root, &prog)
    } else if let Some(key) = Key::open(ext.0, OsStr::new("ShellNew"))? {
        read_seed(&key)
    } else {
        Ok(None)
    }
}

fn prog_id_seed(root: &Key, id: &OsStr) -> io::Result<Option<ShellSeed>> {
    let mut nested = id.to_os_string();
    nested.push("\\ShellNew");
    Key::open(root.0, &nested)?.map_or(Ok(None), |key| read_seed(&key))
}

fn read_seed(key: &Key) -> io::Result<Option<ShellSeed>> {
    if key.value_info(Some("Handler"))?.is_some() || key.value_info(Some("Command"))?.is_some() {
        return Ok(Some(ShellSeed::Explorer));
    }
    if key.value_info(Some("NullFile"))?.is_some() {
        return Ok(Some(ShellSeed::Empty));
    }
    if let Some(path) = key.string(Some("FileName"))? {
        if path.is_empty() {
            return Err(invalid("Empty Windows ShellNew template path"));
        }
        return Ok(Some(ShellSeed::FileName(path.into())));
    }
    if let Some((kind, bytes)) = key.value(Some("Data"), MAX_DATA)? {
        if kind != REG_BINARY {
            return Err(invalid("Windows ShellNew Data is not binary"));
        }
        return Ok(Some(ShellSeed::Data(bytes)));
    }
    Ok(None)
}

fn valid_extension(ext: &OsStr) -> bool {
    let units: Vec<_> = ext.encode_wide().collect();
    matches!(units.as_slice(), [46, rest @ ..] if !rest.is_empty()
        && rest.len() <= 64 && !rest.contains(&46))
        && crate::file_identity::valid_component(ext)
        && ext.encode_wide().last().is_some_and(|u| u != 32)
}

fn valid_key_name(name: &OsStr) -> bool {
    crate::file_identity::valid_component(name) && name.encode_wide().take(256).count() < 256
}

pub(crate) struct Key(HKEY, bool);

impl Key {
    pub(crate) fn open(parent: HKEY, name: &OsStr) -> io::Result<Option<Self>> {
        let name = wide(name);
        let mut key = ptr::null_mut();
        // SAFETY: key is a live out-pointer and the path is NUL-terminated. Open read-only.
        let status = unsafe {
            RegOpenKeyExW(
                parent,
                name.as_ptr(),
                0,
                KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE,
                &mut key,
            )
        };
        match status {
            ERROR_SUCCESS => Ok(Some(Self(key, true))),
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
            status => Err(os_error(status)),
        }
    }

    pub(crate) fn inside(&self, name: &OsStr) -> io::Result<Option<Self>> {
        Self::open(self.0, name)
    }

    pub(crate) fn child_name(&self, index: u32) -> io::Result<Option<OsString>> {
        let mut buf = [0u16; 256];
        let mut count = buf.len() as u32;
        // SAFETY: count is in UTF-16 code units, and all unused optional outputs are null.
        let status = unsafe {
            RegEnumKeyExW(
                self.0,
                index,
                buf.as_mut_ptr(),
                &mut count,
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        match status {
            ERROR_SUCCESS if (count as usize) < buf.len() => {
                Ok(Some(OsString::from_wide(&buf[..count as usize])))
            }
            ERROR_NO_MORE_ITEMS => Ok(None),
            status => Err(os_error(status)),
        }
    }

    fn value_info(&self, name: Option<&str>) -> io::Result<Option<(u32, u32)>> {
        let name = name.map(|name| wide(OsStr::new(name)));
        let (mut kind, mut len) = (0, 0);
        // SAFETY: optional value name is NUL-terminated when present. Query metadata only.
        let status = unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                ptr::null(),
                &mut kind,
                ptr::null_mut(),
                &mut len,
            )
        };
        match status {
            ERROR_SUCCESS => Ok(Some((kind, len))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            status => Err(os_error(status)),
        }
    }

    fn value(&self, name: Option<&str>, limit: usize) -> io::Result<Option<(u32, Vec<u8>)>> {
        let Some((mut kind, mut len)) = self.value_info(name)? else {
            return Ok(None);
        };
        if len as usize > limit {
            return Err(invalid("Windows ShellNew value is too large"));
        }
        let mut output = vec![0u8; (len as usize).max(1)];
        let name = name.map(|name| wide(OsStr::new(name)));
        // SAFETY: len is the logical writable capacity and we reserved at least that much.
        let status = unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                ptr::null(),
                &mut kind,
                output.as_mut_ptr(),
                &mut len,
            )
        };
        match status {
            ERROR_SUCCESS if len as usize <= output.len() => {
                output.truncate(len as usize);
                Ok(Some((kind, output)))
            }
            ERROR_FILE_NOT_FOUND => Ok(None),
            ERROR_MORE_DATA => Err(invalid("Windows ShellNew value grew during discovery")),
            status => Err(os_error(status)),
        }
    }

    pub(crate) fn string(&self, name: Option<&str>) -> io::Result<Option<OsString>> {
        let Some((kind, bytes)) = self.value(name, MAX_PATH_UNITS * 2)? else {
            return Ok(None);
        };
        let (units, rest) = bytes.as_chunks::<2>();
        if !rest.is_empty() || !matches!(kind, REG_SZ | REG_EXPAND_SZ) {
            return Err(invalid("Invalid Windows ShellNew registry string"));
        }
        let mut units: Vec<_> = units.iter().map(|&raw| u16::from_le_bytes(raw)).collect();
        if units.last() == Some(&0) {
            units.pop();
        }
        if units.contains(&0) {
            return Err(invalid("Embedded NUL in Windows ShellNew registry string"));
        }
        if kind == REG_EXPAND_SZ {
            units.push(0);
            expand(&units).map(Some)
        } else {
            Ok(Some(OsString::from_wide(&units)))
        }
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the guard owns the successful RegOpenKeyExW return value.
        if self.1 {
            unsafe { RegCloseKey(self.0) };
        }
    }
}

fn expand(units: &[u16]) -> io::Result<OsString> {
    // SAFETY: the input is NUL-terminated; null output requests the required capacity.
    let len = unsafe { ExpandEnvironmentStringsW(units.as_ptr(), ptr::null_mut(), 0) };
    if !(1..=MAX_PATH_UNITS as u32).contains(&len) {
        return Err(invalid("Expanded Windows template path is too long"));
    }
    let mut output = vec![0u16; len as usize];
    // SAFETY: the buffer has exactly len writable UTF-16 units, including the terminator.
    let written = unsafe { ExpandEnvironmentStringsW(units.as_ptr(), output.as_mut_ptr(), len) };
    if written == 0 || written > len || output[written as usize - 1] != 0 {
        return Err(invalid("Could not expand the Windows template path"));
    }
    Ok(OsString::from_wide(&output[..written as usize - 1]))
}

#[derive(Debug, Default)]
pub struct TemplateFolders {
    pub personal: Option<PathBuf>,
    pub common: Option<PathBuf>,
    pub windows_shell_new: Option<PathBuf>,
}

pub fn template_folders() -> TemplateFolders {
    TemplateFolders {
        personal: KnownFolder::Templates.path().ok(),
        common: KnownFolder::CommonTemplates.path().ok(),
        windows_shell_new: KnownFolder::Windows
            .path()
            .ok()
            .map(|folder| folder.join("ShellNew")),
    }
}

/// Reject UNC, device paths and drive mappings to remote shares before any file open.
pub fn is_local_template_path(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let letter = match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) if path.is_absolute() => letter,
        _ => return false,
    };
    let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: root is a NUL-terminated Windows drive-root query, not a UNC pathname.
    matches!(
        unsafe { GetDriveTypeW(root.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK
    )
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn os_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_VOLATILE, RegCreateKeyExW,
        RegDeleteTreeW, RegSetValueExW,
    };

    struct Fixture(Vec<u16>, Key);

    impl Fixture {
        fn create() -> io::Result<Self> {
            let path = wide(OsStr::new(&format!(
                "Software\\xxplorer-ShellNew-test-{}",
                std::process::id()
            )));
            Ok(Self(path.clone(), create(HKEY_CURRENT_USER, &path)?))
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            // SAFETY: this exact ephemeral subtree belongs to this test fixture.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, self.0.as_ptr()) };
        }
    }

    fn create(parent: HKEY, path: &[u16]) -> io::Result<Key> {
        let mut handle = ptr::null_mut();
        // SAFETY: path is NUL-terminated and handle is a writable output.
        let status = unsafe {
            RegCreateKeyExW(
                parent,
                path.as_ptr(),
                0,
                ptr::null_mut(),
                REG_OPTION_VOLATILE,
                KEY_READ | KEY_WRITE,
                ptr::null(),
                &mut handle,
                ptr::null_mut(),
            )
        };
        if status == ERROR_SUCCESS {
            Ok(Key(handle, true))
        } else {
            Err(os_error(status))
        }
    }

    fn set(key: &Key, value: Option<&str>, kind: u32, data: &[u8]) -> io::Result<()> {
        let name = value.map(|value| wide(OsStr::new(value)));
        // SAFETY: the optional name is NUL-terminated and data has the supplied byte length.
        let status = unsafe {
            RegSetValueExW(
                key.0,
                name.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                0,
                kind,
                data.as_ptr(),
                data.len() as u32,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(os_error(status))
        }
    }

    fn string(value: &str) -> Vec<u8> {
        wide(OsStr::new(value))
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    #[test]
    fn handles_nested_progid_precedence_data_filename_and_command_without_execution()
    -> io::Result<()> {
        let fixture = Fixture::create()?;
        let root = &fixture.1;
        let ext = create(root.0, &wide(OsStr::new(".empty")))?;
        set(&ext, None, REG_SZ, &string("Test.Empty"))?;
        let empty = create(ext.0, &wide(OsStr::new("Test.Empty\\ShellNew")))?;
        set(&empty, Some("NullFile"), REG_SZ, &[])?;
        set(
            &empty,
            Some("FileName"),
            REG_SZ,
            &string(r"\\host\share\ignored"),
        )?;
        set(&empty, Some("Data"), REG_BINARY, b"ignored")?;
        let data = create(root.0, &wide(OsStr::new(".data\\ShellNew")))?;
        set(&data, Some("Data"), REG_BINARY, b"\x00\xfffile")?;
        let filename = create(root.0, &wide(OsStr::new(".file\\ShellNew")))?;
        set(
            &filename,
            Some("FileName"),
            REG_EXPAND_SZ,
            &string(r"%WINDIR%\ShellNew\test.dat"),
        )?;
        set(&filename, Some("Data"), REG_BINARY, b"ignored")?;
        let command = create(root.0, &wide(OsStr::new(".command\\ShellNew")))?;
        set(
            &command,
            Some("Command"),
            REG_SZ,
            &string("fixture-only-not-an-application"),
        )?;
        let handler = create(root.0, &wide(OsStr::new(".wizard\\ShellNew")))?;
        set(&handler, Some("NullFile"), REG_SZ, &[])?;
        set(
            &handler,
            Some("Handler"),
            REG_SZ,
            &string("fixture-only-not-a-handler"),
        )?;
        let catalog = enumerate(root, |_| Some("Fixture".into()))?;
        assert!(!catalog.incomplete);
        assert_eq!(catalog.entries.len(), 5);
        let entry = |ext: &str| {
            &catalog
                .entries
                .iter()
                .find(|e| e.extension == ext)
                .unwrap()
                .seed
        };
        assert!(matches!(entry(".empty"), ShellSeed::Empty));
        assert!(matches!(entry(".data"), ShellSeed::Data(data) if data == b"\x00\xfffile"));
        assert!(matches!(entry(".command"), ShellSeed::Explorer));
        assert!(matches!(entry(".wizard"), ShellSeed::Explorer));
        assert!(matches!(entry(".file"), ShellSeed::FileName(path)
            if path.is_absolute() && path.ends_with("ShellNew/test.dat")));
        assert!(!is_local_template_path(Path::new(
            r"\\invalid.example\share\fixture"
        )));
        assert!(!is_local_template_path(Path::new(r"\\.\PhysicalDrive0")));
        Ok(())
    }
}
