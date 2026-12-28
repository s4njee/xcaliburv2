//! The folder that results go to, held open from before the first encode until the last result
//! is in place, even if it is renamed meanwhile, and the private folders for unfinished ones.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::path::Path;

use anyhow::{Context, Result};
use tempfile::TempDir;
use xx_ops::{ConversionUndo, TrashSnapshot};

#[cfg(unix)]
type Held = File;
#[cfg(windows)]
type Held = xx_ops::windows::Dir;

pub(crate) struct Folder {
    held: Held,
    #[cfg(windows)]
    path: std::path::PathBuf,
}

/// Holds one unfinished result. It is removed when this is dropped.
pub(crate) struct Stage {
    held: Held,
    temp: TempDir,
}

const PREFIX: &str = ".xxpart-";

impl Folder {
    /// Doesn't follow a link that was put there after the destination was planned.
    #[cfg(unix)]
    pub fn open(path: &Path) -> Result<Self> {
        use rustix::fs::{Mode, OFlags, StatVfsMountFlags, fstatvfs, open};
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let held = open(path, flags, Mode::empty())?;
        anyhow::ensure!(
            !fstatvfs(&held)?.f_flag.contains(StatVfsMountFlags::RDONLY),
            "Destination is read-only"
        );
        Ok(Self {
            held: File::from(held),
        })
    }

    #[cfg(windows)]
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            held: Held::open_absolute(path)?,
            path: path.to_owned(),
        })
    }

    /// Makes `path`, unless it is there.
    pub fn create(path: &Path) -> Result<()> {
        match fs::create_dir(path) {
            Ok(()) => {
                let parent = path.parent().context("Missing parent folder")?;
                #[cfg(unix)]
                File::open(parent)?.sync_all()?;
                #[cfg(windows)]
                Held::open_shown(parent)?.flush_namespace()?;
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn stage(&self) -> Result<Stage> {
        let mut builder = tempfile::Builder::new();
        builder.prefix(PREFIX);
        #[cfg(unix)]
        let (temp, held) = {
            let temp = builder.tempdir_in(descriptor_path(&self.held)?)?;
            let held = File::open(temp.path())?;
            (temp, held)
        };
        // The tools need a path, so it is made by path, and then has to be in the folder we hold.
        #[cfg(windows)]
        let (temp, held) = {
            let temp = builder.tempdir_in(&self.path)?;
            let name = temp.path().file_name().context("Missing stage name")?;
            let held = (self.held.open_dir(name)).context("Destination folder changed")?;
            // It has its own files only, so hiding it hides nothing else.
            xx_winapi::names::set_attributes(temp.path(), 0x2 | 0x10)?;
            (temp, held)
        };
        Ok(Stage { held, temp })
    }

    pub fn has(&self, name: &OsStr) -> bool {
        #[cfg(unix)]
        {
            use rustix::fs::{AtFlags, statat};
            statat(&self.held, name, AtFlags::SYMLINK_NOFOLLOW).is_ok()
        }
        // One that can't be opened is there too.
        #[cfg(windows)]
        !matches!(
            self.held.open_entry(name),
            Err(error) if error.kind() == io::ErrorKind::NotFound
        )
    }

    /// What `target` is now, if it is there: a result is to replace it.
    pub fn snapshot(&self, target: &Path) -> Result<Option<TrashSnapshot>> {
        TrashSnapshot::overwrite(target, &self.held)
    }

    /// Finish what a conversion had finished when the program died, and say how many there were.
    pub fn finish_publications(&self) -> usize {
        #[cfg(unix)]
        {
            xx_ops::finish_publications(&self.held).unwrap_or(0)
        }
        // A result takes its name in one step there.
        #[cfg(windows)]
        0
    }

    pub fn sync(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.held.sync_all()
        }
        #[cfg(windows)]
        {
            self.held.flush_namespace().map(drop)
        }
    }
}

impl Stage {
    pub fn path(&self) -> &Path {
        self.temp.path()
    }

    /// Give the finished file `encoded` its place as `name`. Never replaces anything.
    pub fn publish(&self, encoded: &str, folder: &Folder, name: &OsStr) -> io::Result<()> {
        let encoded = OsStr::new(encoded);
        #[cfg(unix)]
        {
            xx_ops::publish_complete(&self.held, encoded, &folder.held, name)
        }
        #[cfg(windows)]
        {
            let stamp = self.held.open_entry(encoded)?.stamp()?;
            folder.held.publish_from(&self.held, encoded, stamp, name)
        }
    }

    /// Give it the place of `old`, which goes to the bin.
    pub fn replace(
        &self,
        encoded: &str,
        folder: &Folder,
        old: &TrashSnapshot,
        undo: &mut ConversionUndo,
    ) -> Result<()> {
        undo.replace(&self.held, OsStr::new(encoded), &folder.held, old)
    }
}

#[cfg(target_os = "linux")]
fn descriptor_path(file: &File) -> io::Result<std::path::PathBuf> {
    use std::os::fd::AsRawFd;
    Ok(std::path::PathBuf::from(format!(
        "/proc/{}/fd/{}",
        std::process::id(),
        file.as_raw_fd()
    )))
}

#[cfg(target_os = "macos")]
fn descriptor_path(file: &File) -> io::Result<std::path::PathBuf> {
    use std::ffi::CStr;
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    let mut path = [0; libc::MAXPATHLEN as usize];
    // SAFETY: F_GETPATH writes a NUL-terminated pathname to MAXPATHLEN bytes.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let bytes = CStr::from_bytes_until_nul(&path).map_err(io::Error::other)?;
    let path = std::path::PathBuf::from(OsStr::from_bytes(bytes.to_bytes()));
    let held = file.metadata()?;
    let live = fs::symlink_metadata(&path)?;
    if (live.dev(), live.ino()) != (held.dev(), held.ino()) {
        return Err(io::Error::other("Destination folder changed"));
    }
    Ok(path)
}
