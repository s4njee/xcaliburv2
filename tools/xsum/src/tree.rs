use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use cap_std::ambient_authority;
use cap_std::fs::{Dir, File as CapFile, Metadata, MetadataExt as _};
use rayon::prelude::*;
use rustix::fs::{Mode, OFlags, openat};

use crate::hash::{self, Algorithm, Sum};

pub use xs_wire::xsum::Stamp;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identity {
    pub device: u64,
    pub inode: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Entry {
    pub stamp: Stamp,
    pub id: Identity,
    pub ctime: (i64, i64),
}

fn entry(meta: &Metadata) -> Entry {
    Entry {
        stamp: Stamp {
            len: meta.len(),
            mtime: meta.mtime(),
            nanos: meta.mtime_nsec(),
        },
        id: Identity {
            device: meta.dev(),
            inode: meta.ino(),
        },
        ctime: (meta.ctime(), meta.ctime_nsec()),
    }
}

pub struct Tree {
    root: Dir,
    display: PathBuf,
}

impl Tree {
    pub fn open(path: &Path) -> Result<Self> {
        let root = Dir::open_ambient_dir(path, ambient_authority())
            .with_context(|| format!("open directory {path:?}"))?;
        Ok(Self {
            root,
            display: path.to_owned(),
        })
    }

    pub fn scan(&self) -> Result<BTreeMap<PathBuf, Entry>> {
        self.scan_inner()
            .with_context(|| format!("scan {:?}", self.display))
    }

    fn scan_inner(&self) -> Result<BTreeMap<PathBuf, Entry>> {
        let mut result = BTreeMap::new();
        let mut directories = vec![PathBuf::new()];
        while let Some(path) = directories.pop() {
            let dir = self
                .open_directory(&path)
                .with_context(|| format!("open {path:?}"))?;
            for item in dir.entries()? {
                let item = item?;
                let relative = path.join(item.file_name());
                let kind = item
                    .file_type()
                    .with_context(|| format!("inspect {relative:?}"))?;
                if kind.is_dir() {
                    directories.push(relative);
                } else if kind.is_file() {
                    let meta = item
                        .metadata()
                        .with_context(|| format!("stat {relative:?}"))?;
                    ensure!(meta.is_file(), "{relative:?} changed during scan");
                    result.insert(relative, entry(&meta));
                }
            }
        }
        Ok(result)
    }

    fn open_directory(&self, path: &Path) -> io::Result<Dir> {
        let mut dir = self.root.try_clone()?;
        for component in path {
            let fd = openat(
                &dir,
                component,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            dir = Dir::from_std_file(File::from(fd));
        }
        Ok(dir)
    }

    fn parent<'a>(&self, path: &'a Path) -> io::Result<(Dir, &'a OsStr)> {
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        Ok((self.open_directory(parent)?, name))
    }

    pub fn lookup(&self, path: &Path) -> io::Result<Option<Entry>> {
        let result = (|| {
            let (parent, name) = self.parent(path)?;
            let info = parent.symlink_metadata(name)?;
            Ok(info.is_file().then(|| entry(&info)))
        })();
        match result {
            Err(error) if is_missing(&error) => Ok(None),
            result => result,
        }
    }

    fn hash(
        &self,
        path: &Path,
        expected: Entry,
        algorithm: Algorithm,
        buffer: &mut Vec<u8>,
    ) -> Result<Sum> {
        (|| {
            let (parent, name) = self.parent(path)?;
            let fd = openat(
                &parent,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            let mut file = CapFile::from_std(File::from(fd));
            let before = file.metadata()?;
            ensure!(
                before.is_file() && entry(&before) == expected,
                "file changed since scan"
            );
            let digest = hash::reader(algorithm, &mut file, buffer)?;
            ensure!(
                entry(&file.metadata()?) == expected && self.lookup(path)? == Some(expected),
                "file changed while hashing"
            );
            Ok(digest)
        })()
        .with_context(|| format!("hash {:?}", self.display.join(path)))
    }

    pub fn hashes(&self, entries: &[(&Path, Entry)], algorithm: Algorithm) -> Result<Vec<Sum>> {
        entries
            .par_iter()
            .map_init(Vec::new, |buffer, &(path, info)| {
                self.hash(path, info, algorithm, buffer)
            })
            .collect()
    }
}

fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) || error.raw_os_error() == Some(libc::ELOOP)
}

/// Names in manifests are relative to their tree. A leading ./ can come from b3sum.
pub fn relative(path: &Path) -> Result<PathBuf> {
    ensure!(!path.as_os_str().as_bytes().contains(&0), "NUL in path");
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => result.push(name),
            Component::CurDir => {}
            _ => anyhow::bail!("path must stay within the tree: {path:?}"),
        }
    }
    ensure!(!result.as_os_str().is_empty(), "empty manifest path");
    Ok(result)
}

pub fn sort_paths<T>(items: &mut [(&Path, T)]) {
    items.sort_unstable_by(|(a, _), (b, _)| a.as_os_str().as_bytes().cmp(b.as_os_str().as_bytes()));
}
