use crate::{Backend, Capabilities, Object, ObjectStat, Store};
use cap_std::{
    ambient_authority,
    fs::{Dir, Metadata, OpenOptions},
};
use std::io::{self, ErrorKind, Read};
use std::path::Path;

const PENDING_PREFIX: &str = ".pending-";

fn valid_segment(segment: &str) -> bool {
    !matches!(segment, "" | "." | "..")
        && !segment.starts_with(PENDING_PREFIX)
        && valid_prefix(segment)
}

fn valid_prefix(prefix: &str) -> bool {
    prefix
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn invalid_key() -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, "invalid repository object key")
}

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

fn publish_no_replace(dir: &Dir, temp: &str, name: &str) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{RenameFlags, renameat_with};
        use rustix::io::Errno;

        match renameat_with(dir, temp, dir, name, RenameFlags::NOREPLACE) {
            Ok(()) => return Ok(()),
            Err(Errno::NOSYS | Errno::INVAL | Errno::OPNOTSUPP) => {}
            Err(error) => return Err(error.into()),
        }
    }
    dir.hard_link(temp, dir, name)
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

impl Store for LocalStore {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        let (dir, name) = self.parent(key, false)?;
        object_metadata(&dir, name)?;
        Ok(Box::new(dir.open(name)?))
    }

    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()> {
        let (dir, name) = self.parent(key, true)?;
        // Stage in the destination directory for atomic no-replace publication.
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|err| io::Error::other(err.to_string()))?;
        let temp = format!("{PENDING_PREFIX}{:032x}", u128::from_ne_bytes(random));
        let mut flags = OpenOptions::new();
        flags.create_new(true).write(true);
        cap_std::fs::OpenOptionsExt::mode(&mut flags, 0o600);
        let mut file = dir.open_with(&temp, &flags)?;
        let publish = (|| {
            io::copy(data, &mut file)?;
            file.sync_all()?;
            let result = publish_no_replace(&dir, &temp, name);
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
        let dir = match self.root.open_dir("snapshots") {
            Ok(dir) => dir,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(vec![]),
            Err(error) => return Err(error),
        };
        let mut names = Vec::new();
        for entry in dir.entries()? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && let Ok(name) = entry.file_name().into_string()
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
}
