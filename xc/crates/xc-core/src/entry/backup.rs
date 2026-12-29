//! GNU-style backup names, with all renames relative to an opened directory.
use crate::error::{Context, Result, ensure};
use cap_std::fs::Dir;
#[cfg(target_os = "linux")]
use std::ffi::CString;
use std::ffi::{OsStr, OsString};
use std::io;
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Existing,
    Numbered,
    Simple,
    KeepPrevious,
}

#[derive(Clone)]
pub struct Policy {
    mode: Mode,
    suffix: OsString,
}

impl Policy {
    pub(crate) fn keep_previous() -> Self {
        Self {
            mode: Mode::KeepPrevious,
            suffix: "~".into(),
        }
    }

    pub(crate) fn saves_directories(&self) -> bool {
        self.mode == Mode::KeepPrevious
    }

    pub fn parse(value: Option<&OsStr>, suffix: Option<OsString>) -> Result<Option<Self>> {
        let fallback = std::env::var_os("VERSION_CONTROL");
        let setting = value.or(fallback.as_deref()).filter(|s| !s.is_empty());
        let options = [
            ("none", None),
            ("off", None),
            ("existing", Some(Mode::Existing)),
            ("nil", Some(Mode::Existing)),
            ("numbered", Some(Mode::Numbered)),
            ("t", Some(Mode::Numbered)),
            ("simple", Some(Mode::Simple)),
            ("never", Some(Mode::Simple)),
        ];
        let mode = if let Some(setting) = setting {
            let text = setting.to_str().context("invalid backup method")?;
            let exact = options.iter().find(|(name, _)| *name == text);
            if let Some((_, mode)) = exact {
                *mode
            } else {
                let mut matching = options.iter().filter(|(name, _)| name.starts_with(text));
                let (_, mode) = matching
                    .next()
                    .with_context(|| format!("invalid backup method '{text}'"))?;
                ensure!(
                    matching.all(|(_, other)| other == mode),
                    "ambiguous backup method '{text}'"
                );
                *mode
            }
        } else {
            Some(Mode::Existing)
        };
        let Some(mode) = mode else {
            return Ok(None);
        };
        let suffix = suffix
            .or_else(|| std::env::var_os("SIMPLE_BACKUP_SUFFIX"))
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "~".into());
        ensure!(
            !suffix.as_encoded_bytes().contains(&b'/'),
            "backup suffix must not contain /"
        );
        Ok(Some(Self { mode, suffix }))
    }

    pub fn make(&self, root: &Dir, path: &Path, archive: bool) -> Result<Option<Saved>> {
        self.make_checked(root, path, archive, |_, _| Ok(()))
    }

    pub fn make_checked(
        &self,
        root: &Dir,
        path: &Path,
        archive: bool,
        mut approve: impl FnMut(&Path, bool) -> Result<()>,
    ) -> Result<Option<Saved>> {
        self.make_checked_identity(root, path, archive, |candidate, replaces, _| {
            approve(candidate, replaces)
        })
    }

    pub(super) fn make_checked_identity(
        &self,
        root: &Dir,
        path: &Path,
        archive: bool,
        mut approve: impl FnMut(&Path, bool, &cap_std::fs::Metadata) -> Result<()>,
    ) -> Result<Option<Saved>> {
        #[cfg(unix)]
        let candidate = root.symlink_metadata(path);
        #[cfg(windows)]
        let candidate = crate::platform::relative_metadata(root, path);
        let metadata = match candidate {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let kind = metadata.file_type();
        #[cfg(unix)]
        {
            use cap_std::fs::FileTypeExt;
            if archive && (kind.is_block_device() || kind.is_char_device()) {
                return Ok(None);
            }
        }
        #[cfg(windows)]
        let _ = archive;
        if kind.is_dir() && !self.saves_directories() {
            return Ok(None);
        }
        let parent_path = crate::parent_of(path);
        #[cfg(unix)]
        let parent = root.open_dir(parent_path)?;
        #[cfg(windows)]
        let parent = Dir::from_std_file(super::open_directory(root, parent_path)?);
        let leaf = path.file_name().context("backup target has no file name")?;
        let rename_new = |name: &OsStr| {
            #[cfg(unix)]
            {
                rename_numbered(&parent, leaf, name)
            }
            #[cfg(windows)]
            {
                use crate::platform::MetadataExt;
                crate::platform::rename_checked(
                    &parent,
                    Path::new(leaf),
                    &parent,
                    Path::new(name),
                    Some((metadata.dev(), metadata.ino())),
                )
            }
        };
        let mut version = if self.mode == Mode::Simple {
            None
        } else {
            highest_version(&parent, leaf)?
        };
        if self.mode == Mode::Numbered && version.is_none() {
            version = Some(0);
        }
        let saved = loop {
            if let Some(last) = version {
                let number = last
                    .checked_add(1)
                    .context("backup version exceeds supported range")?;
                let mut name = leaf.to_owned();
                name.push(format!(".~{number}~"));
                approve(&parent_path.join(&name), false, &metadata)?;
                match rename_new(&name) {
                    Ok(()) => break name,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        version = Some(number)
                    }
                    Err(error) => return Err(error.into()),
                }
            } else {
                let mut name = leaf.to_owned();
                name.push(&self.suffix);
                approve(&parent_path.join(&name), true, &metadata)?;
                if self.mode == Mode::KeepPrevious {
                    match rename_new(&name) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                            version = Some(0);
                            continue;
                        }
                        Err(error) => return Err(error.into()),
                    }
                } else {
                    parent.rename(leaf, &parent, &name)?;
                }
                break name;
            }
        };
        Ok(Some(Saved {
            parent,
            original_path: path.to_owned(),
            backup_path: if parent_path == Path::new(".") {
                PathBuf::from(&saved)
            } else {
                parent_path.join(&saved)
            },
            original: leaf.to_owned(),
            backup: saved,
        }))
    }
}

fn highest_version(directory: &Dir, name: &OsStr) -> io::Result<Option<u64>> {
    let mut largest = None;
    for entry in directory.entries()? {
        let entry = entry?;
        let entry_name = entry.file_name();
        let bytes = entry_name.as_encoded_bytes();
        let Some(digits) = bytes
            .strip_prefix(name.as_encoded_bytes())
            .and_then(|tail| tail.strip_prefix(b".~"))
            .and_then(|tail| tail.strip_suffix(b"~"))
        else {
            continue;
        };
        if !digits.is_empty()
            && digits[0] != b'0'
            && digits.iter().all(u8::is_ascii_digit)
            && let Ok(version) = std::str::from_utf8(digits).unwrap().parse::<u64>()
        {
            largest = Some(largest.map_or(version, |n: u64| n.max(version)));
        }
    }
    Ok(largest)
}

#[cfg(target_os = "linux")]
fn rename_numbered(directory: &Dir, source: &OsStr, target: &OsStr) -> io::Result<()> {
    let source = CString::new(source.as_encoded_bytes())?;
    let target = CString::new(target.as_encoded_bytes())?;
    // SAFETY: both single-component paths are NUL terminated. The same
    // confined parent descriptor anchors both paths for the whole rename.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            directory.as_raw_fd(),
            source.as_ptr(),
            directory.as_raw_fd(),
            target.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn rename_numbered(directory: &Dir, source: &OsStr, target: &OsStr) -> io::Result<()> {
    crate::platform::rename_checked(
        directory,
        Path::new(source),
        directory,
        Path::new(target),
        None,
    )
}

#[cfg(not(any(target_os = "linux", windows)))]
fn rename_numbered(directory: &Dir, source: &OsStr, target: &OsStr) -> io::Result<()> {
    match directory.symlink_metadata(target) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            directory.rename(source, directory, target)
        }
        Err(error) => Err(error),
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
    }
}

pub struct Saved {
    parent: Dir,
    pub original_path: PathBuf,
    pub backup_path: PathBuf,
    original: OsString,
    backup: OsString,
}

impl Saved {
    pub fn restore(self) -> Result<()> {
        // Do not overwrite a different object that appeared after the failure.
        rename_numbered(&self.parent, &self.backup, &self.original)
            .with_context(|| format!("restoring backup {}", self.backup_path.display()))
    }
}
