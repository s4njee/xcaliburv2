//! What the archive engine needs of a folder, on Windows: the counterpart of the Unix `tree`.
//! Everything is reached from held folders, by one name at a time, and nothing is replaced.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser};
use xx_core::names::Rules;
use xx_core::windows_path::validate_new_name;
use xx_winapi::directory::content::stamp_of;
use xx_winapi::directory::rename::RenameStamp;

use super::delete::ReadOnlyPolicy;
use super::rename::{Proof, decode, encode};
use super::transfer::look;
use super::{Directory, invalid_name};

/// A path as journals keep it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Bytes(pub PathBuf);

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&encode(self.0.as_os_str()).map_err(ser::Error::custom)?)
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Ok(Self(decode(&text).map_err(de::Error::custom)?.into()))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Inode {
    /// The volume.
    pub dev: u64,
    id: [u8; 16],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum Kind {
    Regular,
    Directory,
    Symlink,
}

/// Which item it is, and all that tells whether it changed.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Stamp {
    pub inode: Inode,
    pub kind: Kind,
    pub len: u64,
    proof: Proof,
}

/// A folder on a share can show its dates late, see [`Proof::is_still`]. The archive engine
/// compares what is in a folder on its own.
impl PartialEq for Stamp {
    fn eq(&self, live: &Self) -> bool {
        (self.inode, self.kind) == (live.inode, live.kind) && self.proof.is_still(live.proof)
    }
}

impl Eq for Stamp {}

/// A stamp is all there is to know of an item here.
pub(crate) type Meta = Stamp;

impl Stamp {
    fn new(found: RenameStamp) -> io::Result<Self> {
        const SYMLINK: u32 = 0xA000_000C;
        let proof = Proof::capture(found)?;
        let kind = match proof.reparse_tag {
            Some(SYMLINK) => Kind::Symlink,
            Some(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Junctions can't be archived",
                ));
            }
            None if proof.directory => Kind::Directory,
            None => Kind::Regular,
        };
        Ok(Self {
            inode: Inode {
                dev: proof.serial,
                id: proof.id,
            },
            kind,
            len: proof.len,
            proof,
        })
    }

    pub fn of(meta: &Meta) -> io::Result<Self> {
        Ok(*meta)
    }

    pub fn of_file(file: &File) -> io::Result<Self> {
        Self::new(stamp_of(file)?)
    }

    /// `live` is this item, unchanged but for its name and place.
    pub fn matches_after_rename(self, live: Self) -> bool {
        // A name that was just freed gives its creation time to the next item that takes it.
        (self.proof)
            .is_still_after_rename(live.proof.stamp(), true)
            .is_ok()
    }

    /// The permissions an archive gives it. Windows has none of this kind.
    pub fn mode(&self) -> u32 {
        match self.kind {
            Kind::Regular => 0o644,
            Kind::Directory => 0o755,
            Kind::Symlink => 0o777,
        }
    }

    /// Modified, in seconds since 1970.
    pub fn mtime(&self) -> i64 {
        const TO_1970: i64 = 11_644_473_600;
        self.proof.modified / 10_000_000 - TO_1970
    }
}

/// A folder to find again, and its path as the user had it.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PinnedDir {
    pub path: Bytes,
    pub inode: Inode,
    pin: super::PinnedDir,
}

impl PinnedDir {
    pub fn resolve(path: &Path) -> io::Result<Self> {
        let dir = super::Dir::open_shown(path)?;
        let pin = dir.pin()?;
        Ok(Self {
            path: Bytes(path.to_owned()),
            inode: inode(&pin),
            pin,
        })
    }

    pub fn open(&self) -> io::Result<Dir> {
        Ok(Dir(Arc::new(self.pin.open()?)))
    }
}

fn inode(pin: &super::PinnedDir) -> Inode {
    Inode {
        dev: pin.identity.volume_serial,
        id: pin.identity.file_id,
    }
}

pub(crate) fn component(name: &Path) -> io::Result<&OsStr> {
    let mut components = name.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(part)), None) if part == name.as_os_str() => Ok(part),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected one filename",
        )),
    }
}

/// Windows has no such permissions: a file gets those of the folder it is in.
pub(crate) fn set_mode(_: &File, _: u32) -> io::Result<bool> {
    Ok(false)
}

pub(crate) fn hand_over(file: &File) -> io::Result<()> {
    file.sync_all()
}

#[derive(Clone)]
pub(crate) struct Dir(Arc<super::Dir>);

impl Dir {
    fn native(&self) -> &Directory {
        &self.0.0
    }

    pub fn open(&self, name: &OsStr) -> io::Result<Self> {
        if name == "." {
            return Ok(self.clone());
        }
        Ok(Self(Arc::new(super::Dir(self.native().open_listed(name)?))))
    }

    /// Make a folder that is only for this job, hidden until it goes away.
    fn stage(&self, name: &str) -> io::Result<Self> {
        Ok(Self(Arc::new(self.0.create_stage(name)?)))
    }

    pub fn inode(&self) -> io::Result<Inode> {
        Ok(inode(&self.0.pin()?))
    }

    pub fn stamp(&self, name: &OsStr) -> io::Result<Option<Stamp>> {
        look(&self.0, name)?.map(Stamp::new).transpose()
    }

    /// Something has this name here, however it spells it.
    pub fn taken(&self, name: &OsStr) -> io::Result<bool> {
        let native = self.native();
        native.rename_name_occupied(name, native.name_case()?)
    }

    pub fn entry_metadata(&self, name: &OsStr) -> io::Result<Meta> {
        self.stamp(name)?
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    /// The names here, sorted.
    pub fn names(&self) -> io::Result<Vec<OsString>> {
        let names: BTreeSet<_> = (self.native().attribute_children(usize::MAX)?)
            .into_iter()
            .map(|child| child.name)
            .collect();
        Ok(names.into_iter().collect())
    }

    pub fn items(&self) -> io::Result<Vec<OsString>> {
        self.names()
    }

    pub fn mkdir(&self, name: &OsStr, _mode: u32) -> io::Result<()> {
        self.0.claim_folder(name).map(drop)
    }

    pub fn make(&self, name: &OsStr) -> io::Result<Self> {
        self.mkdir(name, 0o755)?;
        self.open(name)
    }

    pub fn create_file(&self, name: &OsStr) -> io::Result<File> {
        validate_new_name(name).map_err(invalid_name)?;
        self.native().create_file(name)
    }

    pub fn open_file(&self, name: &OsStr) -> io::Result<File> {
        self.native().read_file(name)
    }

    pub fn read_link(&self, name: &OsStr) -> io::Result<PathBuf> {
        fs::read_link(self.native().locator()?.join(name))
    }

    /// Give a file made by this job a second name.
    pub fn hardlink(&self, name: &OsStr, to: &Self, new: &OsStr) -> io::Result<()> {
        validate_new_name(new).map_err(invalid_name)?;
        let from = self.native().locator()?.join(name);
        let new = to.native().locator()?.join(new);
        let Err(error) = fs::hard_link(&from, &new) else {
            return Ok(());
        };
        const INVALID_FUNCTION: i32 = 1;
        const NOT_SUPPORTED: i32 = 50;
        let code = error.raw_os_error();
        if !matches!(code, Some(INVALID_FUNCTION | NOT_SUPPORTED)) {
            return Err(error);
        }
        // FAT, exFAT and some shares have no such links: a second copy has the same contents.
        let mut copy = File::create_new(&new)?;
        io::copy(&mut File::open(&from)?, &mut copy)?;
        copy.sync_all()
    }

    /// Never replaces anything. A program that looks into a new folder (a virus scanner, the
    /// search index) keeps it from moving for a moment, so that is tried again for a while.
    pub fn rename(&self, name: &OsStr, to: &Self, new: &OsStr) -> io::Result<()> {
        validate_new_name(new).map_err(invalid_name)?;
        let expected = self.native().inspect_rename(name)?;
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let result = (to.native()).rename_item_from(self.native(), name, expected, new, false);
            match result {
                Err(error) if is_busy(&error) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                result => return result,
            }
        }
    }

    /// Remove a folder this job has emptied.
    pub fn remove_empty(&self, name: &OsStr) -> io::Result<()> {
        if !self.open(name)?.names()?.is_empty() {
            return Err(io::ErrorKind::DirectoryNotEmpty.into());
        }
        self.remove_private(name)
    }

    /// Remove something only this job has written to, with all that is in it.
    pub fn remove_private(&self, name: &OsStr) -> io::Result<()> {
        (self.0.prepare_permanent_delete(name)?)
            .confirm(ReadOnlyPolicy::DeleteConfirmed, |_, _| Ok(()))
            .map(drop)
            .map_err(|failure| failure.source)
    }

    pub fn unlink(&self, name: &OsStr) -> io::Result<()> {
        self.remove_private(name)
    }

    pub fn sync(&self) -> io::Result<()> {
        self.0.flush_namespace().map(drop)
    }

    pub fn hand_over(&self) -> io::Result<()> {
        self.sync()
    }

    /// For Undo: this is made here by the job.
    pub fn held(&self) -> &super::Dir {
        &self.0
    }
}

fn is_busy(error: &io::Error) -> bool {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    matches!(
        error.raw_os_error(),
        Some(ACCESS_DENIED | SHARING_VIOLATION)
    )
}

/// The hidden folder a job writes in. It goes away when this is dropped, unless it is kept.
pub(crate) struct StageFolder {
    parent: Dir,
    name: String,
    path: PathBuf,
    kept: bool,
}

impl StageFolder {
    pub fn new(parent: &PinnedDir) -> io::Result<(Self, Dir)> {
        let dir = parent.open()?;
        let name = format!(".xxpart-archive-{}", super::undo::fresh());
        let stage = dir.stage(&name)?;
        let folder = Self {
            path: parent.path.0.join(&name),
            parent: dir,
            name,
            kept: false,
        };
        Ok((folder, stage))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn keep(mut self) -> PathBuf {
        self.kept = true;
        self.path.clone()
    }

    pub fn close(mut self) -> io::Result<()> {
        self.kept = true;
        self.parent.remove_private(OsStr::new(&self.name))
    }
}

impl Drop for StageFolder {
    fn drop(&mut self) {
        if !self.kept {
            let _ = self.parent.remove_private(OsStr::new(&self.name));
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Counts {
    pub bytes: u64,
}

/// Go through what is in `name`, and refuse what can't be archived before anything is written.
pub(crate) fn scan(
    dir: &Dir,
    name: &OsStr,
    expected: Stamp,
    _rules: Rules,
    check: &mut impl FnMut(Counts) -> io::Result<()>,
) -> io::Result<()> {
    let regular = expected.kind == Kind::Regular;
    check(Counts {
        bytes: if regular { expected.len } else { 0 },
    })?;
    if expected.kind == Kind::Directory {
        let children = dir.open(name)?;
        if children.inode()? != expected.inode {
            return Err(changed());
        }
        let names = children.items()?;
        for child in &names {
            let stamp = children.stamp(child).map_err(|error| {
                io::Error::new(error.kind(), format!("{}: {error}", child.display()))
            })?;
            scan(&children, child, stamp.ok_or_else(changed)?, _rules, check)?;
        }
        if children.items()? != names {
            return Err(changed());
        }
    }
    if dir.stamp(name)? != Some(expected) {
        return Err(changed());
    }
    Ok(())
}

fn changed() -> io::Error {
    io::Error::other("Source changed while it was read")
}
