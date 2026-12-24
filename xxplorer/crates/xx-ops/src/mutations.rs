//! Local creation and confirmed erasure using anchored directory handles.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
#[cfg(target_os = "macos")]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(any(target_os = "linux", test))]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::{fs, io};

use anyhow::{Context, ensure};

use crate::control::{JobControl, Reservation};
use crate::coordinate::{self, Access};
use crate::tree::{self, Kind, PinnedDir, Stamp, component};
use crate::undo::EntryRef;
use xx_core::names::Rules;

/// Attribute snapshot of the literal directory entry. Recheck it through an O_PATH
/// handle before editing, then perform the mutation through that same handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EntryAttributes {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub(crate) identity: (u64, u64, i64, i64),
}

impl From<&fs::Metadata> for EntryAttributes {
    fn from(meta: &fs::Metadata) -> Self {
        Self {
            mode: meta.mode(),
            uid: meta.uid(),
            gid: meta.gid(),
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        }
    }
}

impl EntryAttributes {
    pub(crate) fn open_current(self, path: &Path) -> io::Result<fs::File> {
        let file = open_attributes(path, rustix::fs::OFlags::empty())?;
        let meta = file.metadata()?;
        if meta.file_type().is_symlink() || Self::from(&meta) != self {
            return Err(io::Error::other("Item changed since Properties was opened"));
        }
        Ok(file)
    }

    pub fn chmod(self, path: &Path, mode: u32) -> io::Result<Self> {
        xx_core::shares::refuse_writes(path)?;
        let _queue = Reservation::acquire(HashSet::from([self.identity.0]), || Ok(()))?;
        let file = self.open_current(path)?;
        AttributeEdit::Permissions { mask: 0o7777, mode }.apply(&file, self)?;
        Ok(Self::from(&file.metadata()?))
    }

    pub fn chown(self, path: &Path, uid: Option<u32>, gid: Option<u32>) -> io::Result<Self> {
        xx_core::shares::refuse_writes(path)?;
        let edit = AttributeEdit::Ownership { uid, gid };
        edit.validate()?;
        let _queue = Reservation::acquire(HashSet::from([self.identity.0]), || Ok(()))?;
        let file = self.open_current(path)?;
        edit.apply(&file, self)?;
        Ok(Self::from(&file.metadata()?))
    }

    /// The permission bits a recursive chmod changes: only those the user edited, so each
    /// entry keeps its own other bits.
    pub fn permission_edit(self, mode: u32) -> AttributeEdit {
        AttributeEdit::Permissions {
            mask: (self.mode ^ mode) & 0o7777,
            mode,
        }
    }

    pub fn chmod_recursive(self, path: &Path, mode: u32) -> io::Result<AttributeReport> {
        let mask = (self.mode ^ mode) & 0o7777;
        self.edit_recursive(path, AttributeEdit::Permissions { mask, mode })
    }

    pub fn chown_recursive(
        self,
        path: &Path,
        uid: Option<u32>,
        gid: Option<u32>,
    ) -> io::Result<AttributeReport> {
        self.edit_recursive(path, AttributeEdit::Ownership { uid, gid })
    }

    fn edit_recursive(self, path: &Path, edit: AttributeEdit) -> io::Result<AttributeReport> {
        edit.validate()?;
        let _queue = Reservation::acquire(HashSet::from([self.identity.0]), || Ok(()))?;
        let root = self.open_current(path)?;
        if !root.metadata()?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "Expected a folder",
            ));
        }
        let entries = plan_attributes(&root)?;
        apply_attributes(&root, self, entries, edit)
    }
}

/// Recursive edits can encounter concurrent changes or entries owned by another user.
/// The report includes the root's actual final attributes and the first per-entry error.
pub struct AttributeReport {
    pub root: EntryAttributes,
    pub updated: usize,
    pub failed: usize,
    pub first_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AttributeEdit {
    Permissions { mask: u32, mode: u32 },
    Ownership { uid: Option<u32>, gid: Option<u32> },
}

impl AttributeEdit {
    pub(crate) fn validate(self) -> io::Result<()> {
        if let Self::Ownership { uid, gid } = self
            && (uid == Some(u32::MAX) || gid == Some(u32::MAX))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid owner or group ID",
            ));
        }
        Ok(())
    }

    /// Whether `now` already shows this edit applied to the entry recorded as `before`
    /// (same inode, the target attributes): how a resumed job recognises finished work.
    pub(crate) fn applied(self, before: EntryAttributes, now: EntryAttributes) -> bool {
        if (before.identity.0, before.identity.1) != (now.identity.0, now.identity.1) {
            return false;
        }
        match self {
            Self::Permissions { mask, mode } => {
                let target = ((before.mode & !mask) | (mode & mask)) & 0o7777;
                now.mode & 0o7777 == target && now.uid == before.uid && now.gid == before.gid
            }
            Self::Ownership { uid, gid } => {
                now.uid == uid.unwrap_or(before.uid)
                    && now.gid == gid.unwrap_or(before.gid)
                    && (now.mode & 0o777) == (before.mode & 0o777)
            }
        }
    }

    pub(crate) fn apply(self, file: &fs::File, current: EntryAttributes) -> io::Result<()> {
        use rustix::fs;
        use rustix::process::{Gid, Uid};

        match self {
            Self::Permissions { mask, mode } => {
                let permissions = ((current.mode & !mask) | (mode & mask)) & 0o7777;
                #[cfg(target_os = "linux")]
                {
                    // The O_PATH handle can pin a file even when its mode is 000.
                    std::fs::set_permissions(
                        Path::new(&format!("/proc/self/fd/{}", file.as_raw_fd())),
                        std::fs::Permissions::from_mode(permissions),
                    )
                }
                #[cfg(target_os = "macos")]
                fs::fchmod(file, fs::Mode::from_bits_truncate(permissions as u16))
                    .map_err(Into::into)
            }
            Self::Ownership { uid, gid } => {
                let uid = uid.map(Uid::from_raw);
                let gid = gid.map(Gid::from_raw);
                #[cfg(target_os = "linux")]
                return fs::chownat(file, "", uid, gid, fs::AtFlags::EMPTY_PATH)
                    .map_err(Into::into);
                #[cfg(target_os = "macos")]
                fs::fchown(file, uid, gid).map_err(Into::into)
            }
        }
    }
}

pub(crate) fn open_attributes(path: &Path, extra: rustix::fs::OFlags) -> io::Result<fs::File> {
    use rustix::fs::{Mode, OFlags, open};
    #[cfg(target_os = "linux")]
    let access = OFlags::PATH;
    #[cfg(target_os = "macos")]
    let access = OFlags::from_bits_retain(libc::O_EVTONLY as u32);
    let flags = access | OFlags::NOFOLLOW | OFlags::CLOEXEC | extra;
    if crate::tree::Elevated::now().is_some() {
        #[cfg(target_os = "linux")]
        return Ok(rustix::fs::openat2(
            rustix::fs::CWD,
            path,
            flags,
            Mode::empty(),
            rustix::fs::ResolveFlags::NO_SYMLINKS,
        )?
        .into());
        #[cfg(target_os = "macos")]
        {
            // The two can't be asked for together, and this one covers the last part as well.
            let flags = flags.difference(OFlags::NOFOLLOW) | OFlags::NOFOLLOW_ANY;
            return Ok(open(path, flags, Mode::empty())?.into());
        }
    }
    Ok(open(path, flags, Mode::empty())?.into())
}

#[cfg(target_os = "linux")]
pub(crate) fn open_descendant(root: &fs::File, relative: &Path) -> rustix::io::Result<fs::File> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
    openat2(
        root,
        relative,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .map(Into::into)
}

#[cfg(target_os = "macos")]
pub(crate) fn open_descendant(root: &fs::File, relative: &Path) -> rustix::io::Result<fs::File> {
    use rustix::fs::{Mode, OFlags, fstat, openat};
    use rustix::io::Errno;
    use std::path::Component;

    let device = fstat(root)?.st_dev;
    let mut current = rustix::io::dup(root)?;
    let mut components = relative.components().peekable();
    let base = OFlags::CLOEXEC;
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(Errno::INVAL);
        };
        let flags = if components.peek().is_some() {
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW
        } else {
            OFlags::SYMLINK | OFlags::from_bits_retain(libc::O_EVTONLY as u32)
        };
        current = openat(&current, name, base | flags, Mode::empty())?;
        if fstat(&current)?.st_dev != device {
            return Err(Errno::XDEV);
        }
    }
    Ok(current.into())
}

fn enqueue_children(fd: &fs::File, parent: &Path, pending: &mut Vec<PathBuf>) -> io::Result<()> {
    use rustix::fs::{Dir, Mode, OFlags, openat};
    use std::os::unix::ffi::OsStrExt;
    // A separate directory description is needed for handles opened only for attributes.
    let dir = openat(
        fd,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    for entry in Dir::new(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if !matches!(name, b"." | b"..") {
            pending.push(parent.join(OsStr::from_bytes(name)));
        }
    }
    Ok(())
}

pub(crate) fn plan_attributes(root: &fs::File) -> io::Result<Vec<(PathBuf, EntryAttributes)>> {
    let mut entries = Vec::new();
    let mut pending = Vec::new();
    let mut inodes = HashSet::new();
    enqueue_children(root, Path::new(""), &mut pending)?;
    while let Some(relative) = pending.pop() {
        let file = match open_descendant(root, &relative) {
            Ok(file) => file,
            Err(rustix::io::Errno::XDEV) => continue,
            Err(error) => return Err(error.into()),
        };
        let meta = file.metadata()?;
        if (!meta.is_dir() && !meta.is_file()) || !inodes.insert((meta.dev(), meta.ino())) {
            continue;
        }
        if meta.is_dir() {
            enqueue_children(&file, &relative, &mut pending)?;
        }
        entries.push((relative, EntryAttributes::from(&meta)));
    }
    Ok(entries)
}

fn apply_attributes(
    root: &fs::File,
    original: EntryAttributes,
    entries: Vec<(PathBuf, EntryAttributes)>,
    edit: AttributeEdit,
) -> io::Result<AttributeReport> {
    let mut report = AttributeReport {
        root: original,
        updated: 0,
        failed: 0,
        first_error: None,
    };
    let mut record = |path: &Path, result: io::Result<()>| match result {
        Ok(()) => report.updated += 1,
        Err(error) => {
            report.failed += 1;
            if report.first_error.is_none() {
                report.first_error = Some(format!("{} · {error}", path.display()));
            }
        }
    };
    // Update children before their parent, so drops in traversal permissions do not
    // prevent access to entries that were already checked during planning.
    for (relative, expected) in entries.into_iter().rev() {
        let result = (|| {
            let file = open_descendant(root, &relative)?;
            apply_if_current(&file, expected, edit)
        })();
        record(&relative, result);
    }
    record(Path::new("."), apply_if_current(root, original, edit));
    report.root = EntryAttributes::from(&root.metadata()?);
    Ok(report)
}

fn apply_if_current(
    file: &fs::File,
    expected: EntryAttributes,
    edit: AttributeEdit,
) -> io::Result<()> {
    let meta = file.metadata()?;
    if EntryAttributes::from(&meta) != expected {
        return Err(io::Error::other("Item changed after planning"));
    }
    edit.apply(file, expected)
}

pub fn make_folder(parent: &Path, name: &OsStr) -> anyhow::Result<PathBuf> {
    Ok(create_folder(parent, name)?.path())
}

pub(crate) fn create_folder(parent: &Path, name: &OsStr) -> anyhow::Result<EntryRef> {
    xx_core::shares::refuse_writes(parent)?;
    let name = component(Path::new(name))?;
    let parent = PinnedDir::resolve(parent)?;
    let _reservation = Reservation::acquire(HashSet::from([parent.inode.dev]), || Ok(()))?;
    publish_created(parent, name, |stage, item| {
        stage.mkdir(item, 0o777)?.sync()?;
        Ok(())
    })
}

/// Template contents are prepared and synced privately before the name becomes visible.
pub fn make_file(parent: &Path, name: &OsStr, template: Option<&Path>) -> anyhow::Result<PathBuf> {
    Ok(create_file(parent, name, template)?.path())
}

pub(crate) fn create_file(
    parent: &Path,
    name: &OsStr,
    template: Option<&Path>,
) -> anyhow::Result<EntryRef> {
    xx_core::shares::refuse_writes(parent)?;
    let name = component(Path::new(name))?;
    let parent = PinnedDir::resolve(parent)?;
    let template = template
        .map(|file| {
            let dir = PinnedDir::resolve(file.parent().context("Missing template folder")?)?;
            let name = file.file_name().context("Missing template filename")?;
            Ok::<_, anyhow::Error>((dir, name.to_owned()))
        })
        .transpose()?;
    let _reservation = Reservation::acquire(
        [parent.inode.dev]
            .into_iter()
            .chain(template.as_ref().map(|(dir, _)| dir.inode.dev))
            .collect(),
        || Ok(()),
    )?;
    publish_created(parent, name, |stage, item| {
        if let Some((folder, name)) = template {
            let source = folder.open()?;
            let identity = source.stamp(&name)?.context("Template no longer exists")?;
            ensure!(
                identity.kind == Kind::Regular,
                "Template must be a regular file"
            );
            tree::copy(&source, &name, stage, item, identity, &mut |_| Ok(()))?;
        } else {
            stage.create_file(item)?.sync_all()?;
        }
        Ok(())
    })
}

/// `name` in `parent`, with what `contents` holds: a file or a package that macOS keeps in a store
/// of its own, read-only and in folders that can't be listed (MAC-F12). It gets the permissions of
/// `like`.
#[cfg(target_os = "macos")]
pub(crate) fn create_from_store(
    parent: &Path,
    name: &OsStr,
    contents: &Path,
    like: &Path,
) -> anyhow::Result<EntryRef> {
    xx_core::shares::refuse_writes(parent)?;
    let name = component(Path::new(name))?;
    let parent = PinnedDir::resolve(parent)?;
    let contents = contents.canonicalize()?;
    let mode = fs::metadata(like)?.mode() & 0o777;
    let store = tree::Dir::open_search(contents.parent().context("Missing folder")?)?;
    let item = component(Path::new(contents.file_name().context("Missing name")?))?.to_owned();
    let _reservation = Reservation::acquire(HashSet::from([parent.inode.dev]), || Ok(()))?;
    publish_created(parent, name, |stage, staged| {
        let identity = store.stamp(&item)?.context("This version is gone")?;
        tree::copy(&store, &item, stage, staged, identity, &mut |_| Ok(()))?;
        make_writable(stage, staged)?;
        if identity.kind == Kind::Regular {
            tree::set_mode(&stage.open_file(staged)?, mode)?;
        }
        Ok(())
    })
}

#[cfg(target_os = "macos")]
fn make_writable(parent: &tree::Dir, name: &OsStr) -> anyhow::Result<()> {
    let stamp = parent.stamp(name)?.context("Copied item disappeared")?;
    let mode = parent.entry_metadata(name)?.mode() & 0o777;
    match stamp.kind {
        Kind::Directory => {
            let dir = parent.open(name)?;
            tree::set_mode(dir.as_file(), mode | 0o700)?;
            for child in dir.names()? {
                make_writable(&dir, &child)?;
            }
        }
        Kind::Regular => {
            tree::set_mode(&parent.open_file(name)?, mode | 0o600)?;
        }
        Kind::Symlink => {}
    }
    Ok(())
}

/// A symbolic link `name` in `parent` pointing at `target` (B11's Create New ▸ Link to File or
/// Folder…). Made in a private stage and published without replacing anything.
pub(crate) fn create_symlink(
    parent: &Path,
    name: &OsStr,
    target: &Path,
) -> anyhow::Result<EntryRef> {
    xx_core::shares::refuse_writes(parent)?;
    let name = component(Path::new(name))?;
    ensure!(!target.as_os_str().is_empty(), "The link needs a target");
    let parent = PinnedDir::resolve(parent)?;
    let _reservation = Reservation::acquire(HashSet::from([parent.inode.dev]), || Ok(()))?;
    publish_created(parent, name, |stage, item| {
        stage.symlink(item, target)?;
        Ok(())
    })
}

/// A Finder alias in `parent` that leads to `target` (MAC-F10), under the first free name of
/// "x alias", "x alias 2" and so on.
#[cfg(target_os = "macos")]
pub(crate) fn create_alias(parent: &Path, target: &Path) -> anyhow::Result<EntryRef> {
    xx_core::shares::refuse_writes(parent)?;
    let original = target.file_name().unwrap_or(OsStr::new("Computer"));
    let (data, info) = alias_to(target)?;
    for number in 1..10_000 {
        let mut name = original.to_owned();
        name.push(" alias");
        if number > 1 {
            name.push(format!(" {number}"));
        }
        let parent = PinnedDir::resolve(parent)?;
        let _reservation = Reservation::acquire(HashSet::from([parent.inode.dev]), || Ok(()))?;
        let made = publish_created(parent, &name, |stage, item| {
            let mut file = stage.create_file(item)?;
            write_alias(&mut file, &data, &info)?;
            Ok(())
        });
        match made {
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|error| error.kind() == io::ErrorKind::AlreadyExists) => {}
            made => return made,
        }
    }
    anyhow::bail!("No free name for the alias")
}

/// Make the alias at `path` lead to `target`. It stays the same file, with its name and tags.
/// An interruption leaves an alias that leads nowhere, as one in need of this did before.
#[cfg(target_os = "macos")]
pub fn repair_alias(path: &Path, target: &Path) -> anyhow::Result<()> {
    xx_core::shares::refuse_writes(path)?;
    ensure!(
        xx_core::alias::is_alias(path, &fs::symlink_metadata(path)?),
        "This is no longer an alias"
    );
    let (data, info) = alias_to(target)?;
    let parent = PinnedDir::resolve(path.parent().context("Missing folder")?)?;
    let _reservation = Reservation::acquire(HashSet::from([parent.inode.dev]), || Ok(()))?;
    let dir = parent.open()?;
    let name = component(Path::new(path.file_name().context("Missing name")?))?;
    let before = dir.stamp(name)?.context("The alias disappeared")?;
    ensure!(before.kind == Kind::Regular, "This is no longer an alias");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    ensure!(
        Stamp::of(&file.metadata()?)? == before,
        "The alias changed while it was repaired"
    );
    write_alias(&mut file, &data, &info)?;
    // Aliases from before bookmarks keep their old answer there.
    match rustix::fs::fremovexattr(&file, c"com.apple.ResourceFork") {
        Ok(()) | Err(rustix::io::Errno::NOATTR) => {}
        Err(error) => return Err(io::Error::from(error).into()),
    }
    tree::full_sync(&file)?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn alias_to(target: &Path) -> anyhow::Result<(Vec<u8>, [u8; 32])> {
    let scratch = tempfile::tempdir()?;
    xx_core::alias::contents(target, &scratch.path().join("alias")).context("Reading the original")
}

#[cfg(target_os = "macos")]
fn write_alias(file: &mut fs::File, data: &[u8], info: &[u8; 32]) -> io::Result<()> {
    use std::io::Write;
    file.write_all(data)?;
    // Not emptied first: on exFAT that would make it another file.
    file.set_len(data.len() as u64)?;
    rustix::fs::fsetxattr(
        &*file,
        c"com.apple.FinderInfo",
        info,
        rustix::fs::XattrFlags::empty(),
    )?;
    tree::full_sync(file)
}

/// A freedesktop link to `url` (`Type=Link`), as Dolphin's Create New ▸ Link to Location makes:
/// `name.desktop` in `parent`, readable by all, published without replacing anything.
pub(crate) fn create_url_link(parent: &Path, name: &OsStr, url: &str) -> anyhow::Result<EntryRef> {
    xx_core::shares::refuse_writes(parent)?;
    let title = name
        .to_str()
        .context("The link's name must be text")?
        .trim()
        .to_owned();
    ensure!(!title.is_empty(), "The link needs a name");
    ensure!(!url.trim().is_empty(), "The link needs an address");
    ensure!(
        !title.contains(['\n', '\r']) && !url.contains(['\n', '\r']),
        "Names and addresses are one line"
    );
    let mut file_name = OsString::from(&title);
    if !title.ends_with(".desktop") {
        file_name.push(".desktop");
    }
    let name = component(Path::new(&file_name))?;
    let parent = PinnedDir::resolve(parent)?;
    let _reservation = Reservation::acquire(HashSet::from([parent.inode.dev]), || Ok(()))?;
    let body = format!(
        "[Desktop Entry]\nEncoding=UTF-8\nIcon=text-html\nName={title}\nType=Link\nURL={}\n",
        url.trim()
    );
    publish_created(parent, name, |stage, item| {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let mut file = stage.create_file(item)?;
        file.write_all(body.as_bytes())?;
        file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
        file.sync_all()?;
        Ok(())
    })
}

fn publish_created(
    parent: PinnedDir,
    name: &OsStr,
    write: impl FnOnce(&tree::Dir, &OsStr) -> anyhow::Result<()>,
) -> anyhow::Result<EntryRef> {
    let dir = parent.open()?;
    crate::locked::refuse_folder(&dir, &parent.path.0)?;
    let temp = tempfile::Builder::new()
        .prefix(".xxpart-create-")
        .tempdir_in(&parent.path.0)?;
    let stage_name = temp.path().file_name().context("Missing creation stage")?;
    let stage = dir.open(stage_name)?;
    let item = OsStr::new("item");
    write(&stage, item)?;
    let prepared = stage.stamp(item)?.context("Created item disappeared")?;
    stage.sync()?;
    stage.rename(item, &dir, name)?;
    dir.sync()?;
    stage.sync()?;
    let stamp = dir
        .stamp(name)?
        .filter(|stamp| prepared.matches_after_rename(*stamp))
        .context("Created item changed after publication")?;
    Ok(EntryRef::new(parent, name, stamp))
}

/// Delete `name`, or nothing at all if something in it is locked and the user hasn't agreed.
pub(crate) fn erase(
    dir: &tree::Dir,
    name: &OsStr,
    path: PathBuf,
    unlock: bool,
    step: &mut dyn FnMut() -> io::Result<()>,
) -> anyhow::Result<()> {
    if !unlock {
        let itself = crate::locked::flags(dir, name)? != 0;
        let locked = crate::locked::count(dir, name)?;
        if locked > 0 {
            let inside = if itself { 0 } else { locked };
            return Err(crate::Locked { path, inside }.into());
        }
    }
    dir.erase(name, unlock, step)
        .map_err(|err| crate::locked::explain(dir, name, err.into()))
}

#[derive(Clone)]
pub struct ErasePlan {
    parent: PinnedDir,
    name: OsString,
    original: Stamp,
    locked: usize,
    unlock: bool,
}

impl ErasePlan {
    pub fn prepare(path: &Path) -> anyhow::Result<Self> {
        Self::prepare_with(path, &JobControl::default())
    }

    /// [`prepare`](Self::prepare), which reads the whole item, stopping when `control` says so.
    pub(crate) fn prepare_with(path: &Path, control: &JobControl) -> anyhow::Result<Self> {
        xx_core::shares::refuse_writes(path)?;
        let parent = PinnedDir::resolve(path.parent().context("Missing parent folder")?)?;
        let name = component(Path::new(
            path.file_name().context("Cannot erase a filesystem root")?,
        ))?;
        let dir = parent.open()?;
        let original = dir.stamp(name)?.context("Item no longer exists")?;
        tree::scan(&dir, name, original, Rules::EXACT, &mut |_| control.check())?;
        Ok(Self {
            locked: crate::locked::count(&dir, name)?,
            unlock: false,
            parent,
            name: name.to_os_string(),
            original,
        })
    }

    pub fn path(&self) -> PathBuf {
        self.parent.path.0.join(&self.name)
    }

    /// How many items this would delete are locked: ask before [`unlocking`](Self::unlocking).
    pub fn locked(&self) -> usize {
        self.locked
    }

    /// The user agreed to delete locked items too.
    pub fn unlocking(mut self) -> Self {
        self.unlock = true;
        self
    }

    pub fn run(&self) -> anyhow::Result<()> {
        self.run_with(&JobControl::default(), &mut || {})
    }

    /// [`run`](Self::run), stopping when `control` says so, with what came before gone. `step`
    /// is called before each file and folder goes.
    pub(crate) fn run_with(
        &self,
        control: &JobControl,
        step: &mut dyn FnMut(),
    ) -> anyhow::Result<()> {
        let _reservation =
            Reservation::acquire(HashSet::from([self.original.inode.dev]), || control.check())?;
        let dir = self.parent.open()?;
        let path = self.parent.path.0.join(&self.name);
        let _claim = coordinate::claim(&path, Access::Delete, &mut coordinate::patience())?;
        if dir.stamp(&self.name)? != Some(self.original) {
            return Err(io::Error::other("Item changed since planning").into());
        }
        // Refuse new nested mounts even if the selected folder itself has the same inode.
        tree::scan(&dir, &self.name, self.original, Rules::EXACT, &mut |_| {
            control.check()
        })?;
        erase(&dir, &self.name, path, self.unlock, &mut || {
            control.check()?;
            step();
            Ok(())
        })?;
        dir.sync()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::ffi::OsStrExt;

    use super::*;

    #[test]
    fn attribute_edits_refuse_stale_items_and_links() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("file");
        fs::write(&path, b"safe").unwrap();
        let attrs = EntryAttributes::from(&fs::symlink_metadata(&path).unwrap());
        // Linux can pin a mode-000 inode with O_PATH. Darwin requires a readable
        // handle so permission edits can remain bound to a verified inode.
        let mode = if cfg!(target_os = "macos") { 0o400 } else { 0 };
        let changed = attrs.chmod(&path, mode).unwrap();
        assert_eq!(changed.mode & 0o7777, mode);
        let changed = changed.chown(&path, None, Some(changed.gid)).unwrap();
        assert_eq!(changed.chmod(&path, 0o640).unwrap().mode & 0o7777, 0o640);

        let held = fixture.path().join("original");
        fs::rename(&path, &held).unwrap();
        std::os::unix::fs::symlink(&held, &path).unwrap();
        assert!(attrs.chmod(&path, 0o777).is_err());
        assert!(attrs.chown(&path, None, Some(attrs.gid)).is_err());
        let link = EntryAttributes::from(&fs::symlink_metadata(&path).unwrap());
        assert!(link.chmod(&path, 0o777).is_err());
        assert_eq!(fs::metadata(&held).unwrap().mode() & 0o7777, 0o640);

        fs::remove_file(&path).unwrap();
        fs::write(&path, b"replacement").unwrap();
        assert!(attrs.chmod(&path, 0o777).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"replacement");
    }

    #[test]
    fn recursive_permissions_preserve_unedited_bits_and_skip_symlinks() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("root");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        let name = if cfg!(target_os = "macos") {
            OsStr::new("raw-日本語")
        } else {
            OsStr::from_bytes(b"raw-\xff")
        };
        let inside = root.join(name);
        let outside = fixture.path().join("outside");
        fs::write(&inside, b"inside").unwrap();
        fs::write(&outside, b"outside").unwrap();
        fs::set_permissions(&inside, fs::Permissions::from_mode(0o640)).unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("external")).unwrap();

        let original = EntryAttributes::from(&fs::metadata(&root).unwrap());
        let report = original.chmod_recursive(&root, 0o715).unwrap();
        assert_eq!((report.updated, report.failed), (2, 0));
        assert_eq!(report.root.mode & 0o777, 0o715);
        assert_eq!(fs::metadata(inside).unwrap().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(outside).unwrap().mode() & 0o777, 0o640);

        let owned = report
            .root
            .chown_recursive(&root, None, Some(report.root.gid))
            .unwrap();
        assert_eq!((owned.updated, owned.failed), (2, 0));
    }

    #[test]
    fn recursive_edits_count_and_leave_replaced_entries_intact() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("root");
        fs::create_dir(&root).unwrap();
        let selected = root.join("file");
        fs::write(&selected, b"old").unwrap();
        let original = EntryAttributes::from(&fs::metadata(&root).unwrap());
        let handle = original.open_current(&root).unwrap();
        let entries = plan_attributes(&handle).unwrap();
        fs::rename(&selected, fixture.path().join("original")).unwrap();
        fs::write(&selected, b"replacement").unwrap();
        fs::set_permissions(&selected, fs::Permissions::from_mode(0o600)).unwrap();

        let report = apply_attributes(
            &handle,
            original,
            entries,
            AttributeEdit::Permissions {
                mask: 0o777,
                mode: 0o777,
            },
        )
        .unwrap();
        assert_eq!((report.updated, report.failed), (0, 2));
        assert_eq!(fs::metadata(selected).unwrap().mode() & 0o777, 0o600);
    }

    #[test]
    fn creates_only_one_component_and_never_overwrites() {
        let temp = tempfile::tempdir().unwrap();
        let folder = make_folder(temp.path(), OsStr::new("folder")).unwrap();
        let template = make_file(&folder, OsStr::new("template"), None).unwrap();
        fs::write(&template, b"template").unwrap();
        let result = make_file(&folder, OsStr::new("new"), Some(&template)).unwrap();
        assert_eq!(fs::read(result).unwrap(), b"template");
        assert!(make_file(&folder, OsStr::new("new"), None).is_err());
        assert!(make_folder(&folder, OsStr::new("../outside")).is_err());
        assert!(!temp.path().join("outside").exists());
    }

    #[test]
    fn confirmed_erase_refuses_a_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file");
        fs::write(&file, b"original").unwrap();
        let erase = ErasePlan::prepare(&file).unwrap();
        fs::rename(&file, temp.path().join("moved")).unwrap();
        fs::write(&file, b"new file").unwrap();
        assert!(erase.run().is_err());
        assert_eq!(fs::read(&file).unwrap(), b"new file");
    }

    #[test]
    fn erase_does_not_traverse_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let folder = make_folder(temp.path(), OsStr::new("folder")).unwrap();
        let outside = temp.path().join("keep");
        fs::write(&outside, b"kept").unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("link")).unwrap();
        ErasePlan::prepare(&folder).unwrap().run().unwrap();
        assert!(!folder.exists());
        assert_eq!(fs::read(outside).unwrap(), b"kept");
    }
}
