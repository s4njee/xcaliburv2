//! Copy a symbolic link or a junction as itself: the same text, leading wherever that leads from
//! its new place. Nothing here opens what a link leads to.

use super::links::{Marker, StableStagePath, wide_path};
use super::rename::RenameStamp;
use super::*;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use windows_sys::Win32::{
    Foundation::ERROR_PRIVILEGE_NOT_HELD,
    Storage::FileSystem::{
        CreateSymbolicLinkW, FILE_WRITE_DATA, SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE,
        SYMBOLIC_LINK_FLAG_DIRECTORY,
    },
    System::{
        IO::DeviceIoControl,
        Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT},
        SystemServices::{IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK},
    },
};

/// The most Windows keeps for one.
const MAX_DATA: usize = 16 * 1024;
const RELATIVE: u32 = 1;

/// What makes an entry a link.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkData {
    /// As the file system gives it and takes it back.
    raw: Vec<u8>,
    directory: bool,
    text: Text,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Text {
    tag: u32,
    /// Where it leads, for Windows.
    target: Vec<u16>,
    /// The same as it is shown.
    shown: Vec<u16>,
    relative: bool,
}

impl Text {
    fn parse(raw: &[u8]) -> Option<Self> {
        let short = |at: usize| {
            raw.get(at..at + 2)
                .map(|two| usize::from(u16::from_le_bytes([two[0], two[1]])))
        };
        let long = |at: usize| {
            raw.get(at..at + 4)
                .map(|four| u32::from_le_bytes([four[0], four[1], four[2], four[3]]))
        };
        let tag = long(0)?;
        if short(4)? + 8 != raw.len() {
            return None;
        }
        let (relative, names) = match tag {
            IO_REPARSE_TAG_SYMLINK => (long(16)? & RELATIVE != 0, 20),
            IO_REPARSE_TAG_MOUNT_POINT => (false, 16),
            _ => return None,
        };
        let name = |offset: usize, len: usize| {
            let start = names + offset;
            let (units, rest) = raw.get(start..start + len)?.as_chunks::<2>();
            rest.is_empty()
                .then(|| units.iter().map(|&unit| u16::from_le_bytes(unit)).collect())
        };
        Some(Self {
            tag,
            target: name(short(8)?, short(10)?)?,
            shown: name(short(12)?, short(14)?)?,
            relative,
        })
    }

    /// A folder that is another whole volume, which only an administrator can make.
    fn is_volume(&self) -> bool {
        let prefix = r"\??\Volume{".encode_utf16();
        self.tag == IO_REPARSE_TAG_MOUNT_POINT
            && self.target.iter().copied().take(11).eq(prefix)
            && self.target.last() == Some(&u16::from(b'\\'))
            && self.target.len() == 49
    }
}

/// The root of the volume that `link` is mounted for: `\\?\Volume{…}\`. None for other links.
pub(super) fn volume_of(link: &MetadataHandle) -> io::Result<Option<PathBuf>> {
    let mut target = LinkData::read(link, true)?.text;
    if !target.is_volume() {
        return Ok(None);
    }
    // `\??\`, as the system writes it, is `\\?\` in a path.
    target.target[1] = u16::from(b'\\');
    let root = PathBuf::from(OsString::from_wide(&target.target));
    Ok(crate::file_identity::guid_from_path(&root).map(|_| root))
}

/// The bytes of a link as the file system keeps them.
fn raw(tag: u32, target: &[u16], shown: &[u16], flags: Option<u32>) -> Option<Vec<u8>> {
    let units = |text: &[u16]| -> Vec<u8> { text.iter().flat_map(|u| u.to_le_bytes()).collect() };
    let (target, shown) = (units(target), units(shown));
    // A junction's names each have a zero after them.
    let end = if tag == IO_REPARSE_TAG_MOUNT_POINT {
        2
    } else {
        0
    };
    let mut body = Vec::new();
    for short in [0, target.len(), target.len() + end, shown.len()] {
        body.extend(u16::try_from(short).ok()?.to_le_bytes());
    }
    body.extend(flags.into_iter().flat_map(u32::to_le_bytes));
    body.extend(&target);
    body.resize(body.len() + end, 0);
    body.extend(&shown);
    body.resize(body.len() + end, 0);
    let mut raw = tag.to_le_bytes().to_vec();
    raw.extend(u16::try_from(body.len()).ok()?.to_le_bytes());
    raw.extend([0, 0]);
    raw.extend(body);
    (raw.len() <= MAX_DATA).then_some(raw)
}

impl LinkData {
    /// A junction to the folder `to`, which has to be a whole path on a drive.
    pub fn junction(to: &Path) -> io::Result<Self> {
        use std::path::{Component, Prefix};
        let on_a_drive = to.is_absolute()
            && matches!(to.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_)));
        let shown: Vec<u16> = to.as_os_str().encode_wide().collect();
        let target: Vec<u16> = r"\??\"
            .encode_utf16()
            .chain(shown.iter().copied())
            .collect();
        (on_a_drive && !shown.contains(&0))
            .then(|| raw(IO_REPARSE_TAG_MOUNT_POINT, &target, &shown, None))
            .flatten()
            .and_then(|raw| Self::from_bytes(raw, true))
            .ok_or_else(|| unsupported("This link can only lead to a folder on a drive"))
    }

    /// What [`bytes`](Self::bytes) gave, for a link to a folder or to a file.
    pub fn from_bytes(raw: Vec<u8>, directory: bool) -> Option<Self> {
        let text = Text::parse(&raw)?;
        (!text.is_volume()).then_some(Self {
            raw,
            directory,
            text,
        })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.raw
    }

    pub fn is_directory(&self) -> bool {
        self.directory
    }

    pub fn is_junction(&self) -> bool {
        self.text.tag == IO_REPARSE_TAG_MOUNT_POINT
    }

    /// Both lead to the same place in the same way.
    pub fn leads_as(&self, other: &Self) -> bool {
        (self.text.tag, self.directory, self.text.relative)
            == (other.text.tag, other.directory, other.text.relative)
            && self.text.target == other.text.target
    }

    fn read(link: &MetadataHandle, directory: bool) -> io::Result<Self> {
        let mut raw = vec![0u8; MAX_DATA];
        let mut written = 0;
        // SAFETY: the handle is the link itself; the buffer and the count are writable for the
        // sizes given and outlive this synchronous call.
        let ok = unsafe {
            DeviceIoControl(
                link.0.as_raw_handle(),
                FSCTL_GET_REPARSE_POINT,
                ptr::null(),
                0,
                raw.as_mut_ptr().cast(),
                raw.len() as u32,
                &mut written,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        raw.truncate(written as usize);
        let text = Text::parse(&raw).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "This link can't be understood")
        })?;
        Ok(Self {
            raw,
            directory,
            text,
        })
    }

    fn write(&self, entry: &MetadataHandle) -> io::Result<()> {
        let mut written = 0;
        // SAFETY: a synchronous call that reads the buffer for its length. The count is writable.
        let ok = unsafe {
            DeviceIoControl(
                entry.0.as_raw_handle(),
                FSCTL_SET_REPARSE_POINT,
                self.raw.as_ptr().cast(),
                self.raw.len() as u32,
                ptr::null_mut(),
                0,
                &mut written,
                ptr::null_mut(),
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

impl Directory {
    /// The link `name`, if it is still the one with this stamp and can be copied.
    pub fn link_data(&self, name: &OsStr, expected: RenameStamp) -> io::Result<LinkData> {
        let link = self.open_rename(name, 0, None)?;
        let data = LinkData::read(&link, expected.stamp.directory)?;
        if self.inspect_rename(name)? != expected
            || link.stamp()? != expected.stamp
            || Some(data.text.tag) != expected.reparse_tag
        {
            return Err(io::Error::other("The link changed"));
        }
        if data.text.is_volume() {
            return Err(unsupported("Another drive is connected to this folder"));
        }
        Ok(data)
    }

    /// Whether links can be made here at all.
    pub fn holds_links(&self) -> io::Result<bool> {
        Ok(!self.is_in_place()?)
    }

    /// Make `new` here, in a folder of our own, the link `name` of `from` is, with its dates.
    pub fn copy_link_from(
        &self,
        from: &Directory,
        name: &OsStr,
        expected: RenameStamp,
        new: &OsStr,
    ) -> io::Result<()> {
        self.publication_volume()?;
        let data = from.link_data(name, expected)?;
        let basic = from.open_rename(name, 0, None)?.basic_info()?;
        self.make_link(new, &data)?;
        copy::put_basic(&self.open_rename(new, FILE_WRITE_ATTRIBUTES, None)?, basic)
    }

    /// Make the link `new` here, in a folder of our own.
    pub fn make_link(&self, new: &OsStr, data: &LinkData) -> io::Result<()> {
        match self.write_link(new, data) {
            // Only an administrator may write one this way. In Developer Mode Windows makes one
            // for everybody, if it is asked by path.
            Err(error)
                if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD as i32)
                    && data.text.tag == IO_REPARSE_TAG_SYMLINK =>
            {
                let text = if data.text.relative || data.text.shown.is_empty() {
                    &data.text.target
                } else {
                    &data.text.shown
                };
                let to = PathBuf::from(OsString::from_wide(text));
                self.make_symbolic(new, &to, data.directory)?;
            }
            result => result?,
        }
        let made = self.open_rename(new, 0, None)?;
        let same = LinkData::read(&made, made.stamp()?.directory)?;
        if !same.leads_as(data) {
            return Err(io::Error::other("The new link leads somewhere else"));
        }
        Ok(())
    }

    fn write_link(&self, new: &OsStr, data: &LinkData) -> io::Result<()> {
        let entry = MetadataHandle(self.relative(
            new,
            ENTRY_ACCESS | DELETE | FILE_WRITE_ATTRIBUTES | FILE_WRITE_DATA,
            FILE_SHARE_READ,
            if data.directory {
                FILE_DIRECTORY_FILE
            } else {
                FILE_NON_DIRECTORY_FILE
            },
            FILE_CREATE,
            0,
        )?);
        data.write(&entry).inspect_err(|_| {
            // It is empty, and nobody else had it.
            let _ = transfer::unlink(&entry);
        })
    }

    /// Make the symbolic link `new` here, in a folder of our own. It holds `to` as it is written,
    /// and nothing looks whether that is there.
    pub fn make_symbolic(&self, new: &OsStr, to: &Path, directory: bool) -> io::Result<()> {
        // A child that can't be removed, so that no folder on the way can become a link itself.
        let _marker = Marker::new(self, OsStr::new(".xxpart-path-guard"))?;
        let folder = StableStagePath::open(self)?;
        let link = wide_path(&folder.path.join(new))?;
        let target = wide_path(to)?;
        let flags = SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE
            | if directory {
                SYMBOLIC_LINK_FLAG_DIRECTORY
            } else {
                0
            };
        // SAFETY: both are NUL-terminated UTF-16 for the entire call.
        if unsafe { CreateSymbolicLinkW(link.as_ptr(), target.as_ptr(), flags) } {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD as i32) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Windows lets only administrators make symbolic links, unless Developer Mode is on",
            ));
        }
        Err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn raw(tag: u32, target: &str, shown: &str, flags: Option<u32>) -> Vec<u8> {
        let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
        super::raw(tag, &units(target), &units(shown), flags).unwrap()
    }

    #[test]
    fn only_whole_and_known_links_are_understood() {
        let link = raw(IO_REPARSE_TAG_SYMLINK, r"..\a", r"..\a", Some(1));
        let text = Text::parse(&link).unwrap();
        assert!(text.relative && !text.is_volume());
        assert_eq!(text.target, r"..\a".encode_utf16().collect::<Vec<_>>());
        for cut in 0..link.len() {
            assert_eq!(Text::parse(&link[..cut]), None);
        }
        let mut far = link.clone();
        far[10] = 0xf0;
        assert_eq!(Text::parse(&far), None, "a name past the end");
        let other = raw(0x9000_001a, "a", "a", None);
        assert_eq!(Text::parse(&other), None);
        let volume = r"\??\Volume{12345678-1234-1234-1234-123456789abc}\";
        let mount = |target: &str| {
            let raw = raw(IO_REPARSE_TAG_MOUNT_POINT, target, "", None);
            Text::parse(&raw)
        };
        assert!(mount(volume).unwrap().is_volume());
        assert!(!mount(&format!("{volume}folder")).unwrap().is_volume());
        assert!(!mount(r"\??\C:\folder").unwrap().is_volume());
    }

    /// As in Developer Mode, where the direct way isn't allowed.
    #[test]
    fn a_symbolic_link_made_by_path_is_the_same() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = fs::canonicalize(temp.path())?;
        fs::write(folder.join("file"), b"x")?;
        fs::create_dir(folder.join("inside"))?;
        let make =
            |target: &PathBuf, link: &PathBuf| std::os::windows::fs::symlink_file(target, link);
        let targets = [
            PathBuf::from(r"..\file"),
            PathBuf::from("nowhere"),
            temp.path().join("file"),
        ];
        let (from, to) = (
            Directory::open_verbatim(&folder)?,
            Directory::open_verbatim(&folder.join("inside"))?,
        );
        for (index, target) in targets.iter().enumerate() {
            let name = format!("link{index}");
            let link = folder.join(&name);
            match make(target, &link) {
                Err(error) if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD as i32) => {
                    return Ok(());
                }
                result => result?,
            }
            let name = OsStr::new(&name);
            let data = from.link_data(name, from.inspect_rename(name)?)?;
            to.make_symbolic(name, target, false)?;
            let made = to.link_data(name, to.inspect_rename(name)?)?;
            assert_eq!(made.text.target, data.text.target);
            assert_eq!(fs::read_link(folder.join("inside").join(name))?, *target);
        }
        assert_eq!(fs::read_dir(folder.join("inside"))?.count(), targets.len());
        Ok(())
    }
}
