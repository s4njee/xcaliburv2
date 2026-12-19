use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::io::{self, ErrorKind, Read};
use std::path::Path;
use xb_format::snapshot::{Object, Store};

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
        let segments: Vec<_> = key.split('/').collect();
        for part in &segments {
            if matches!(*part, "" | "." | "..")
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "invalid repository object key",
                ));
            }
        }
        let (name, parents) = segments
            .split_last()
            .expect("split yields at least one segment");
        let mut dir = self.root.try_clone()?;
        for segment in parents {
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
        Ok((dir, name))
    }
}

impl Store for LocalStore {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        let (dir, name) = self.parent(key, false)?;
        Ok(Box::new(dir.open(name)?))
    }

    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()> {
        let (dir, name) = self.parent(key, true)?;
        // Build the new object in the same directory for atomic link creation.
        // Readers only recognize final names.
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|err| io::Error::other(err.to_string()))?;
        let temp = format!(".pending-{:032x}", u128::from_ne_bytes(random));
        let mut flags = OpenOptions::new();
        flags.create_new(true).write(true);
        cap_std::fs::OpenOptionsExt::mode(&mut flags, 0o600);
        let mut file = dir.open_with(&temp, &flags)?;
        let publish = (|| {
            io::copy(data, &mut file)?;
            file.sync_all()?;
            let link = dir.hard_link(&temp, &dir, name);
            if link.is_ok()
                || link
                    .as_ref()
                    .is_err_and(|error| error.kind() == ErrorKind::AlreadyExists)
            {
                // A racing writer may have linked the object but may still be
                // waiting to sync the directory. Make reuse durable as well.
                dir.open(".")?.sync_all()?;
            }
            link
        })();
        let cleanup = dir.remove_file(temp);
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
