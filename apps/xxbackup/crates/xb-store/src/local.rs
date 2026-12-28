use crate::key::{PENDING_PREFIX, invalid_key, valid_prefix, valid_segment};
use crate::{Backend, Capabilities, Object, ObjectStat, Store};
use cap_std::{
    ambient_authority,
    fs::{Dir, Metadata, OpenOptions},
};
use std::io::{self, ErrorKind, Read};
use std::path::Path;
use std::time::SystemTime;

fn object_metadata(dir: &Dir, name: &str) -> io::Result<Metadata> {
    let metadata = dir.symlink_metadata(name)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "repository object is not a regular file",
        ));
    }
    Ok(metadata)
}

fn publish_no_replace(from: &Dir, temp: &str, dir: &Dir, name: &str) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{RenameFlags, renameat_with};
        use rustix::io::Errno;

        match renameat_with(from, temp, dir, name, RenameFlags::NOREPLACE) {
            Ok(()) => return Ok(()),
            Err(Errno::NOSYS | Errno::INVAL | Errno::OPNOTSUPP) => {}
            Err(error) => return Err(error.into()),
        }
    }
    from.hard_link(temp, dir, name)
}

/// `None` for a file that is gone. Computers that wait for the repository write lock records, whose
/// temporary files get their names while others look.
fn if_there<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        result => result.map(Some),
    }
}

/// Returns how many files went and whether something is left.
fn clean(dir: &Dir, parent: &str, before: SystemTime) -> io::Result<(u64, bool)> {
    let mut removed = 0;
    let mut left = false;
    for entry in dir.entries()? {
        let entry = entry?;
        let (name, kind) = (entry.file_name(), entry.file_type()?);
        if kind.is_dir() {
            let (count, used) = clean(&entry.open_dir()?, &name.to_string_lossy(), before)?;
            removed += count;
            if !used && parent == "snapshots" {
                dir.remove_dir(&name)?;
                continue;
            }
        } else if kind.is_file()
            && name
                .as_encoded_bytes()
                .starts_with(PENDING_PREFIX.as_bytes())
            && let Some(metadata) = if_there(entry.metadata())?
            && metadata.modified()?.into_std() < before
        {
            removed += u64::from(if_there(dir.remove_file(&name))?.is_some());
            continue;
        }
        // Also when it has just gone, because it is an object now.
        left = true;
    }
    Ok((removed, left))
}

/// Local write-once storage within an existing repository root.
pub struct LocalStore {
    root: Dir,
}

impl LocalStore {
    pub fn open(root: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self {
            root: Dir::open_ambient_dir(root, ambient_authority())?,
        })
    }

    fn parent<'a>(&self, key: &'a str, create: bool) -> io::Result<(Dir, &'a str)> {
        let mut segments: Vec<_> = key.split('/').collect();
        let name = segments.pop().expect("split yields at least one segment");
        if !valid_segment(name) {
            return Err(invalid_key());
        }
        Ok((self.directory(&segments, create)?, name))
    }

    fn directory(&self, segments: &[&str], create: bool) -> io::Result<Dir> {
        if segments.iter().any(|segment| !valid_segment(segment)) {
            return Err(invalid_key());
        }
        let mut dir = self.root.try_clone()?;
        for segment in segments {
            if create {
                match dir.create_dir(segment) {
                    Ok(()) => {}
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e),
                }
                // Also sync an existing directory entry when another writer
                // could have created it concurrently without doing so yet.
                dir.open(".")?.sync_all()?;
            }
            dir = dir.open_dir(segment)?;
        }
        Ok(dir)
    }
}

/// For the server, whose clients can lose their connection in the middle of
/// an object. The names start with [`PENDING_PREFIX`] and are unique.
impl LocalStore {
    /// Write a piece of a pending file, which may have been written before.
    pub(crate) fn write_pending(&self, name: &str, offset: u64, data: &[u8]) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        let mut flags = OpenOptions::new();
        flags.write(true);
        let mut create = OpenOptions::new();
        create.create_new(true).write(true);
        cap_std::fs::OpenOptionsExt::mode(&mut create, 0o600);
        // Several pieces come at the same time. When they all create the file
        // without `create_new`, macOS tells some that it does not exist.
        let file = match self.root.open_with(name, &flags) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                match self.root.open_with(name, &create) {
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                        self.root.open_with(name, &flags)?
                    }
                    file => file?,
                }
            }
            file => file?,
        };
        file.into_std().write_all_at(data, offset)
    }

    /// Make an object of a pending file if `check` has nothing against it.
    pub(crate) fn publish_pending(
        &self,
        pending: &str,
        key: &str,
        check: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut file = self.root.open(pending)?.into_std();
        check(&mut file)?;
        file.sync_all()?;
        let (dir, name) = self.parent(key, true)?;
        publish_no_replace(&self.root, pending, &dir, name)?;
        dir.open(".")?.sync_all()?;
        self.remove_pending(pending)
    }

    pub(crate) fn remove_pending(&self, name: &str) -> io::Result<()> {
        match self.root.remove_file(name) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    /// The size of all pending files of clients.
    pub(crate) fn pending_bytes(&self) -> io::Result<u64> {
        let mut sum = 0;
        for entry in self.root.entries()? {
            let entry = entry?;
            let name = entry.file_name();
            if name
                .as_encoded_bytes()
                .starts_with(PENDING_PREFIX.as_bytes())
            {
                sum += entry.metadata()?.len();
            }
        }
        Ok(sum)
    }
}

impl Store for LocalStore {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        let (dir, name) = self.parent(key, false)?;
        object_metadata(&dir, name)?;
        Ok(Box::new(dir.open(name)?))
    }

    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()> {
        let (dir, name) = self.parent(key, true)?;
        // Stage in the destination directory for atomic no-replace publication.
        let temp = crate::random_name(PENDING_PREFIX)?;
        let mut flags = OpenOptions::new();
        flags.create_new(true).write(true);
        cap_std::fs::OpenOptionsExt::mode(&mut flags, 0o600);
        let mut file = dir.open_with(&temp, &flags)?;
        let publish = (|| {
            io::copy(data, &mut file)?;
            file.sync_all()?;
            let result = publish_no_replace(&dir, &temp, &dir, name);
            if result.is_ok()
                || result
                    .as_ref()
                    .is_err_and(|error| error.kind() == ErrorKind::AlreadyExists)
            {
                // A racing writer may have published the object but may still be
                // waiting to sync the directory. Make reuse durable as well.
                dir.open(".")?.sync_all()?;
            }
            result
        })();
        let cleanup = match dir.remove_file(temp) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        };
        publish.and(cleanup)
    }

    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        self.in_snapshots(|kind| kind.is_dir())
    }

    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        self.in_snapshots(|kind| kind.is_file())
    }
}

impl LocalStore {
    fn in_snapshots(
        &self,
        wanted: impl Fn(cap_std::fs::FileType) -> bool,
    ) -> io::Result<Vec<String>> {
        let dir = match self.root.open_dir("snapshots") {
            Ok(dir) => dir,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(vec![]),
            Err(error) => return Err(error),
        };
        let mut names = Vec::new();
        for entry in dir.entries()? {
            let entry = entry?;
            if wanted(entry.file_type()?)
                && let Ok(name) = entry.file_name().into_string()
                && valid_segment(&name)
            {
                names.push(name);
            }
        }
        Ok(names)
    }
}

impl Backend for LocalStore {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            atomic_create: true,
            range_read: true,
            object_lock: false,
            storage_classes: false,
        }
    }

    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        let mut segments: Vec<_> = prefix.split('/').collect();
        let start = segments.pop().expect("split yields at least one segment");
        if !valid_prefix(start) {
            return Err(invalid_key());
        }
        let dir = match self.directory(&segments, false) {
            Ok(dir) => dir,
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                return Ok(vec![]);
            }
            Err(error) => return Err(error),
        };
        let mut keys = Vec::new();
        let base_len = prefix.len() - start.len();
        let mut pending = vec![(prefix[..base_len].to_owned(), dir.entries()?)];
        // Keep only one open iterator per directory on the current path.
        while let Some((parent, entries)) = pending.last_mut() {
            let Some(entry) = entries.next() else {
                pending.pop();
                continue;
            };
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !valid_segment(&name) || (parent.len() == base_len && !name.starts_with(start)) {
                continue;
            }
            let key = format!("{parent}{name}");
            let kind = entry.file_type()?;
            if kind.is_file() {
                keys.push(key);
            } else if kind.is_dir() {
                pending.push((format!("{key}/"), entry.open_dir()?.entries()?));
            }
        }
        keys.sort_unstable();
        Ok(keys)
    }

    fn delete(&self, key: &str) -> io::Result<()> {
        let (dir, name) = self.parent(key, false)?;
        object_metadata(&dir, name)?;
        dir.remove_file(name)?;
        dir.open(".")?.sync_all()
    }

    fn stat(&self, key: &str) -> io::Result<ObjectStat> {
        let (dir, name) = self.parent(key, false)?;
        let metadata = object_metadata(&dir, name)?;
        Ok(ObjectStat {
            size: metadata.len(),
            modified: metadata.modified()?.into_std(),
        })
    }

    fn clean(&self, before: SystemTime) -> io::Result<u64> {
        clean(&self.root, "", before).map(|(removed, _)| removed)
    }
}
