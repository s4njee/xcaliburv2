//! macOS's own Trash: `~/.Trash`, and `.Trashes/<uid>` on every other volume.
//!
//! `NSFileManager` moves an item in with a rename, picks a free name, and notes where it came
//! from in the folder's `.DS_Store` about two seconds later. Finder's Put Back reads that note,
//! and so do we. The call picks the name, so an interrupted move is found by its inode.
//!
//! macOS lets an app *list* `~/.Trash` only with Full Disk Access. Moving items in, and back
//! out by a path we know, needs no permission, so Trash and Undo always work.

use std::collections::HashMap;
use std::ffi::{CStr, CString, OsStr, OsString, c_char};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, ensure};
use objc2::rc::{Retained, autoreleasepool};
use objc2_foundation::{
    NSError, NSFeatureUnsupportedError, NSFileManager, NSFileReadNoPermissionError,
    NSFileWriteNoPermissionError, NSSearchPathDirectory, NSSearchPathDomainMask, NSURL,
};

use super::{Place, PrepareMove, TrashEntry, Trashed};
use crate::coordinate::{self, Access};
use crate::report::{NoTrash, TrashHidden};
use crate::tree::{Dir, Inode, PinnedDir, Stamp};

/// The volume that holds every user's home folder. Paths work with and without it in front.
const DATA_VOLUME: &str = "/System/Volumes/Data";

/// Where the items trashed since xxplorer started came from, until `.DS_Store` says so.
static RECENT: Mutex<Option<HashMap<Inode, (Stamp, PathBuf)>>> = Mutex::new(None);

fn remember(stamp: Stamp, original: PathBuf) {
    RECENT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_default()
        .insert(stamp.inode, (stamp, original));
}

fn remembered(stamp: Stamp) -> Option<PathBuf> {
    let recent = RECENT.lock().unwrap_or_else(PoisonError::into_inner);
    let (then, original) = recent.as_ref()?.get(&stamp.inode)?;
    then.matches_after_rename(stamp).then(|| original.clone())
}

/// Rely on `.DS_Store` again, as after a restart.
#[cfg(test)]
pub(super) fn forget(volume: &Path) {
    let dev = std::fs::metadata(volume).unwrap().dev();
    let mut recent = RECENT.lock().unwrap_or_else(PoisonError::into_inner);
    recent
        .get_or_insert_default()
        .retain(|inode, _| inode.dev != dev);
}

fn url(path: &Path) -> io::Result<Retained<NSURL>> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let start = NonNull::new(path.as_ptr().cast_mut()).expect("a string has an address");
    // SAFETY: the path is NUL-terminated and copied by the call.
    Ok(unsafe {
        NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(start, false, None)
    })
}

fn path_of(url: &NSURL) -> Option<PathBuf> {
    Some(PathBuf::from(url.path()?.to_string()))
}

fn failed(error: &NSError, path: &Path) -> anyhow::Error {
    let code = error.code();
    if code == NSFeatureUnsupportedError {
        return NoTrash(path.to_owned()).into();
    }
    if code == NSFileWriteNoPermissionError || code == NSFileReadNoPermissionError {
        return io::Error::from_raw_os_error(libc::EACCES).into();
    }
    anyhow::anyhow!("{}", error.localizedDescription())
}

/// The Trash that items in `folder` go to. It is created if need be: macOS says a disk whose
/// Trash was never used has none, exactly as it does for one that can't have any.
pub(super) fn folder_for(folder: &Path) -> anyhow::Result<PathBuf> {
    autoreleasepool(|_| {
        NSFileManager::defaultManager()
            .URLForDirectory_inDomain_appropriateForURL_create_error(
                NSSearchPathDirectory::TrashDirectory,
                NSSearchPathDomainMask::UserDomainMask,
                Some(&*url(folder)?),
                true,
            )
            .map_err(|error| failed(&error, folder))
            .and_then(|url| path_of(&url).context("macOS gave no path for the Trash"))
    })
}

/// macOS writes its Put Back notes about two seconds after an item is trashed, and keeps only
/// one Trash folder's waiting: trashing on another disk before then loses them (measured).
const NOTES_DELAY: Duration = Duration::from_secs(3);
/// A busy Mac takes longer, so the notes are looked for, up to this.
const NOTES_LIMIT: Duration = Duration::from_secs(10);

/// The Trash folder last used.
struct Last {
    folder: PathBuf,
    when: Instant,
    /// Where the item went, once that is known.
    item: Option<PathBuf>,
}

#[derive(Default)]
struct Turns {
    last: Option<Last>,
    /// Folders whose notes never came. They aren't waited for again.
    silent: Vec<PathBuf>,
}

/// Also makes callers take turns.
static TURNS: Mutex<Turns> = Mutex::new(Turns {
    last: None,
    silent: Vec::new(),
});

/// The turn to move something to `folder`, a Trash. Can take `NOTES_LIMIT`, so check the item after.
fn turn(folder: &Path) -> MutexGuard<'static, Turns> {
    let mut turns = TURNS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(last) = turns.last.take_if(|last| last.folder != folder) {
        std::thread::sleep(NOTES_DELAY.saturating_sub(last.when.elapsed()));
        while !turns.silent.contains(&last.folder)
            && last.item.as_deref().and_then(noted) == Some(false)
        {
            if last.when.elapsed() > NOTES_LIMIT {
                turns.silent.push(last.folder.clone());
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    turns.last = Some(Last {
        folder: folder.to_owned(),
        when: Instant::now(),
        item: None,
    });
    turns
}

/// Whether macOS has noted where `item`, in a Trash, came from. None if that can't be told: the
/// Trash may not be read, or the item has left it.
fn noted(item: &Path) -> Option<bool> {
    let files = Dir::open_absolute(item.parent()?).ok()?;
    let inode = files.stamp(item.file_name()?).ok()??.inode;
    let store = match files.open_file(OsStr::new(STORE)) {
        Ok(file) => read_store(file).ok()?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(false),
        Err(_) => return None,
    };
    let is_it = |name: &String| {
        (files.stamp(OsStr::new(name))).is_ok_and(|s| s.is_some_and(|s| s.inode == inode))
    };
    Some(put_back(&store).keys().any(is_it))
}

/// Move `path` to its Trash.
fn trash_item(path: &Path) -> anyhow::Result<PathBuf> {
    autoreleasepool(|_| {
        let mut stored = None;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&*url(path)?, Some(&mut stored))
            .map_err(|error| failed(&error, path))?;
        stored
            .and_then(|url| path_of(&url))
            .context("macOS didn't say where it put the item. Look in the Trash")
    })
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .map(|home| home.join(".Trash"))
}

/// `path` is directly inside a system Trash.
pub(super) fn holds(path: &Path) -> bool {
    path.parent().is_some_and(is_folder)
}

fn is_folder(folder: &Path) -> bool {
    let uid = rustix::process::geteuid().as_raw().to_string();
    home().is_some_and(|home| home == folder)
        || folder.file_name() == Some(OsStr::new(&uid))
            && folder.parent().and_then(Path::file_name) == Some(OsStr::new(".Trashes"))
}

fn source_changed(then: Stamp, now: Option<Stamp>) -> anyhow::Error {
    // `Trash::put_now` looks again if only the date moved. This tells what else it was.
    #[cfg(test)]
    eprintln!("{then:#?} became {now:#?}");
    anyhow::anyhow!(then.difference(now)).context("Source changed while moving it to the Trash")
}

/// Move `name` in. `identity` is the item, already unlocked.
pub(super) fn move_in(
    source: &PinnedDir,
    name: &OsStr,
    identity: Stamp,
    verify: &mut dyn FnMut(&Dir, &OsStr, Stamp) -> anyhow::Result<()>,
    prepare: Option<PrepareMove<'_>>,
) -> anyhow::Result<(Dir, OsString, Trashed)> {
    let parent = source.open()?;
    let original = source.path.0.join(name);
    let folder = folder_for(&source.path.0)?;
    ensure!(
        !original.starts_with(&folder),
        "Item is already in the Trash"
    );
    let claim = coordinate::claim(&original, Access::Move, &mut coordinate::patience())?;
    verify(&parent, name, identity)?;
    if let Some(prepare) = prepare {
        // Only a guess: macOS adds the time to the name if it is taken.
        prepare(&folder.join(name)).context("Recording the Trash move before publishing")?;
    }
    let mut turn = turn(&folder);
    // macOS takes a path, so look once more at what it leads to.
    let now = source.open()?.stamp(name)?;
    if now != Some(identity) {
        return Err(source_changed(identity, now));
    }
    let stored = trash_item(&original)?;
    if let Some(last) = &mut turn.last {
        last.item = Some(stored.clone());
    }
    drop(turn);
    if crate::quirks::take(crate::quirks::CRASH_AFTER_TRASH) {
        return Err(crate::quirks::crashed().into());
    }
    let key = stored.file_name().context("Missing Trash filename")?;
    let files = Dir::open_search(stored.parent().context("Missing Trash folder")?)?;
    let now = files.stamp(key)?;
    let result = now
        .filter(|stamp| identity.matches_after_rename(*stamp))
        .ok_or_else(|| source_changed(identity, now))
        .and_then(|stamp| verify(&files, key, stamp).map(|()| stamp));
    let identity = match result {
        Ok(stamp) => stamp,
        Err(error) => {
            files
                .rename(key, &parent, name)
                .context("Could not return the changed item from the Trash")?;
            parent.sync()?;
            return Err(error);
        }
    };
    if let Some(claim) = claim {
        claim.moved(&stored);
    }
    remember(identity, original);
    // One flush covers both folders: they are on the same volume.
    parent.sync()?;
    let key = key.to_owned();
    Ok((
        files,
        key,
        Trashed {
            path: stored,
            identity,
        },
    ))
}

/// Everything in the Trash on this Mac, or only on `volumes`.
pub(super) fn entries(volumes: Option<&[PathBuf]>) -> anyhow::Result<Vec<TrashEntry>> {
    let mut folders = Vec::new();
    if let Some(volumes) = volumes {
        folders.extend(volumes.iter().cloned());
    } else {
        for root in super::mount_roots()? {
            folders.push(root);
        }
    }
    let uid = rustix::process::geteuid().as_raw().to_string();
    let mut entries = Vec::new();
    if volumes.is_none()
        && let Some(home) = home()
    {
        match std::fs::read_dir(&home) {
            Ok(_) => list(&home, Path::new("/"), &mut entries)?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) if matches!(err.raw_os_error(), Some(libc::EPERM | libc::EACCES)) => {
                return Err(TrashHidden.into());
            }
            Err(err) => return Err(err).context("Opening the Trash"),
        }
    }
    for root in folders {
        // Not there, or another app's permission: the rest can still be shown.
        let _ = list(&root.join(".Trashes").join(&uid), &root, &mut entries);
    }
    Ok(entries)
}

fn list(folder: &Path, root: &Path, entries: &mut Vec<TrashEntry>) -> anyhow::Result<()> {
    let files = Dir::open_absolute(folder)?;
    let names = files.names()?;
    // The records' names may be spelled differently, so let the volume match them up.
    let mut origins = HashMap::new();
    if let Ok(file) = files.open_file(OsStr::new(STORE)) {
        for (name, original) in put_back(&read_store(file)?) {
            if let Ok(Some(stamp)) = files.stamp(OsStr::new(&name)) {
                origins.insert(stamp.inode, original);
            }
        }
    }
    for name in names {
        // FAT volumes keep attributes in "._name". It goes wherever its file goes.
        let companion = name.as_bytes().strip_prefix(b"._").is_some_and(|of| {
            files
                .stamp(OsStr::from_bytes(of))
                .is_ok_and(|s| s.is_some())
        });
        if name == STORE || companion {
            continue;
        }
        let Ok(Some(identity)) = files.stamp(&name) else {
            continue;
        };
        let path = folder.join(&name);
        entries.push(TrashEntry {
            original: remembered(identity)
                .or_else(|| origins.get(&identity.inode).and_then(|at| at.under(root))),
            deletion_date: local_date(added(&path).unwrap_or_else(|| changed(&files, &name))),
            path,
            identity,
            place: Place::System,
        });
    }
    Ok(())
}

/// The item a journal says went to `stored`, wherever it is in that Trash now.
pub(super) fn find(
    stored: &Path,
    original: &Path,
    stamp: Stamp,
) -> anyhow::Result<Option<TrashEntry>> {
    let folder = stored.parent().context("Missing Trash folder")?;
    let files = match Dir::open_search(folder) {
        Ok(files) => files,
        Err(_) if !folder.exists() => return Ok(None),
        Err(err) => return Err(err),
    };
    let entry = |name: &OsStr| -> anyhow::Result<Option<TrashEntry>> {
        Ok(files
            .stamp(name)?
            .filter(|found| stamp.matches_after_rename(*found))
            .map(|identity| TrashEntry {
                path: folder.join(name),
                original: Some(original.to_owned()),
                deletion_date: local_date(changed(&files, name)),
                identity,
                place: Place::System,
            }))
    };
    if let Some(found) = entry(stored.file_name().context("Missing Trash filename")?)? {
        return Ok(Some(found));
    }
    if let Some(path) = path_of_inode(folder, stamp.inode)
        && path.parent() == Some(folder)
        && let Some(found) = entry(path.file_name().context("Missing Trash filename")?)?
    {
        return Ok(Some(found));
    }
    // FAT volumes can't look up an inode, but their Trash can be listed.
    if let Ok(files) = Dir::open_absolute(folder) {
        for name in files.names()? {
            if let Some(found) = entry(&name).ok().flatten() {
                return Ok(Some(found));
            }
        }
    }
    Ok(None)
}

unsafe extern "C" {
    fn fsgetpath(buf: *mut c_char, size: usize, fsid: *const libc::fsid_t, id: u64) -> isize;
}

/// Where the file with `inode` is now, on the volume that holds `folder`.
fn path_of_inode(folder: &Path, inode: Inode) -> Option<PathBuf> {
    let folder = CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut volume = std::mem::MaybeUninit::<libc::statfs>::uninit();
    let mut path = [0 as c_char; libc::PATH_MAX as usize];
    // SAFETY: both calls get terminated strings and buffers of the stated size, and the buffers
    // are read only after success.
    unsafe {
        if libc::statfs(folder.as_ptr(), volume.as_mut_ptr()) != 0 {
            return None;
        }
        let fsid = &raw const (*volume.as_ptr()).f_fsid;
        if fsgetpath(path.as_mut_ptr(), path.len(), fsid, inode.pair().1) <= 0 {
            return None;
        }
        let path = CStr::from_ptr(path.as_ptr()).to_bytes();
        Some(PathBuf::from(OsString::from_vec(path.to_vec())))
    }
}

/// When the item was added to the folder it is in: Finder's Date Added.
fn added(path: &Path) -> Option<SystemTime> {
    #[repr(C, packed(4))]
    struct Reply {
        length: u32,
        added: libc::timespec,
    }
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut list = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_ADDEDTIME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut reply = std::mem::MaybeUninit::<Reply>::zeroed();
    let size = size_of::<Reply>();
    // SAFETY: the path is terminated, and the reply has the size and layout asked for. All-zero
    // is a valid reply.
    let reply = unsafe {
        let options = libc::FSOPT_NOFOLLOW;
        let (list, buffer) = ((&raw mut list).cast(), reply.as_mut_ptr().cast());
        if libc::getattrlist(path.as_ptr(), list, buffer, size, options) != 0 {
            return None;
        }
        reply.assume_init()
    };
    let (length, added) = (reply.length, reply.added);
    (length as usize == size && added.tv_sec > 0)
        .then(|| UNIX_EPOCH + Duration::from_secs(added.tv_sec as u64))
}

fn changed(files: &Dir, name: &OsStr) -> SystemTime {
    let seconds = files.entry_metadata(name).map_or(0, |meta| meta.ctime());
    UNIX_EPOCH + Duration::from_secs(seconds.max(0) as u64)
}

fn local_date(time: SystemTime) -> String {
    jiff::Timestamp::try_from(time)
        .unwrap_or_default()
        .to_zoned(jiff::tz::TimeZone::system())
        .strftime("%Y-%m-%dT%H:%M:%S")
        .to_string()
}

const STORE: &str = ".DS_Store";
/// Finder's own files stay far below this, and a broken one shouldn't fill memory.
const STORE_LIMIT: u64 = 64 * 1024 * 1024;

fn read_store(file: std::fs::File) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut data = Vec::new();
    file.take(STORE_LIMIT).read_to_end(&mut data)?;
    Ok(data)
}

/// Where Put Back would put an item, as Finder records it.
#[derive(Default)]
struct Origin {
    /// Relative to the volume, with or without a slash in front.
    folder: Option<String>,
    name: Option<String>,
}

impl Origin {
    fn under(&self, root: &Path) -> Option<PathBuf> {
        let name = self.name.as_deref()?;
        let path = root
            .join(self.folder.as_deref()?.trim_matches('/'))
            .join(name);
        let path = match path.strip_prefix(DATA_VOLUME) {
            Ok(rest) => Path::new("/").join(rest),
            Err(_) => path,
        };
        let plain = path
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)));
        (plain && path.file_name() == Some(OsStr::new(name))).then_some(path)
    }
}

/// The `ptbL` (folder) and `ptbN` (name) records of a `.DS_Store`. It is another program's
/// file in an undocumented format, so anything unexpected just ends the reading.
fn put_back(data: &[u8]) -> HashMap<String, Origin> {
    let mut found = HashMap::new();
    let _ = Store { data }.walk(&mut found);
    found
}

/// A buddy allocator holding one B-tree. All numbers are big-endian, and block offsets count
/// from byte 4.
struct Store<'a> {
    data: &'a [u8],
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(head)
    }

    fn number(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.bytes(4)?.try_into().ok()?))
    }

    fn text(&mut self) -> Option<String> {
        let units = self.number()? as usize;
        let units: Vec<u16> = self
            .bytes(units.checked_mul(2)?)?
            .as_chunks()
            .0
            .iter()
            .map(|pair| u16::from_be_bytes(*pair))
            .collect();
        Some(String::from_utf16_lossy(&units))
    }
}

impl<'a> Store<'a> {
    fn at(&self, offset: usize, size: usize) -> Option<Reader<'a>> {
        let start = offset.checked_add(4)?;
        self.data.get(start..start.checked_add(size)?).map(Reader)
    }

    fn walk(&self, found: &mut HashMap<String, Origin>) -> Option<()> {
        let mut header = Reader(self.data);
        (header.number()? == 1 && header.bytes(4)? == b"Bud1").then_some(())?;
        let (offset, size) = (header.number()?, header.number()?);
        let mut root = self.at(offset as usize, size as usize)?;
        let count = root.number()? as usize;
        root.number()?;
        let mut blocks = Vec::new();
        // Addresses fill whole groups of 256.
        for _ in 0..count.checked_next_multiple_of(256)? {
            blocks.push(root.number()?);
        }
        let mut tree = None;
        for _ in 0..root.number()? {
            let length = usize::from(root.bytes(1)?[0]);
            let name = root.bytes(length)?;
            let block = root.number()?;
            if name == b"DSDB" {
                tree = Some(block);
            }
        }
        let block = |index: u32| {
            let address = *blocks.get(index as usize)?;
            self.at((address & !0x1f) as usize, 1 << (address & 0x1f))
        };
        let mut pending = vec![block(tree?)?.number()?];
        // Each block is in the tree once. More visits than that means a loop.
        for _ in 0..=count {
            let Some(node) = pending.pop() else {
                return Some(());
            };
            let mut node = block(node)?;
            let last = node.number()?;
            for _ in 0..node.number()? {
                if last != 0 {
                    pending.push(node.number()?);
                }
                Self::record(&mut node, found)?;
            }
            if last != 0 {
                pending.push(last);
            }
        }
        None
    }

    fn record(node: &mut Reader<'a>, found: &mut HashMap<String, Origin>) -> Option<()> {
        let name = node.text()?;
        let id = node.bytes(4)?;
        match node.bytes(4)? {
            b"bool" => node.bytes(1)?,
            b"long" | b"shor" | b"type" => node.bytes(4)?,
            b"comp" | b"dutc" => node.bytes(8)?,
            b"blob" => {
                let size = node.number()? as usize;
                node.bytes(size)?
            }
            b"ustr" => {
                let text = node.text()?;
                match id {
                    b"ptbL" => found.entry(name).or_default().folder = Some(text),
                    b"ptbN" => found.entry(name).or_default().name = Some(text),
                    _ => {}
                }
                &[]
            }
            _ => return None,
        };
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_back_paths_stay_inside_the_volume() {
        let origin = |folder: &str, name: &str| Origin {
            folder: Some(folder.into()),
            name: Some(name.into()),
        };
        let root = Path::new("/Volumes/USB");
        for folder in ["/a/b/", "a/b/", "a/b"] {
            assert_eq!(
                origin(folder, "f").under(root).as_deref(),
                Some(Path::new("/Volumes/USB/a/b/f"))
            );
        }
        assert_eq!(
            origin("/", "f").under(root).as_deref(),
            Some(Path::new("/Volumes/USB/f"))
        );
        assert_eq!(
            origin("System/Volumes/Data/Users/me/", "f")
                .under(Path::new("/"))
                .as_deref(),
            Some(Path::new("/Users/me/f"))
        );
        for (folder, name) in [("../x", "f"), ("/a", ".."), ("/a", "b/c"), ("/a", "")] {
            assert_eq!(origin(folder, name).under(root), None, "{folder} {name}");
        }
    }

    #[test]
    fn a_damaged_store_is_read_as_far_as_it_goes() {
        assert!(put_back(b"").is_empty());
        assert!(put_back(b"\0\0\0\x01Bud1\xff\xff\xff\xff\xff\xff\xff\xff").is_empty());
        let mut loops = b"\0\0\0\x01Bud1".to_vec();
        for number in [0x40_u32, 0x420, 0x40, 0] {
            loops.extend(number.to_be_bytes());
        }
        loops.resize(0x44, 0);
        // One block, which is both the tree's header and a node that points at itself.
        loops.extend(1_u32.to_be_bytes());
        loops.extend(0_u32.to_be_bytes());
        loops.extend((0x800_u32 | 5).to_be_bytes());
        loops.resize(0x44 + 8 + 256 * 4, 0);
        loops.extend(1_u32.to_be_bytes());
        loops.extend(b"\x04DSDB\0\0\0\0");
        loops.resize(0x1000, 0);
        assert!(put_back(&loops).is_empty());
    }
}
