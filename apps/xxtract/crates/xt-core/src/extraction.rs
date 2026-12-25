//! Extraction request mapping for the browse UI. The engine owns member paths,
//! conflict handling and the safety of writing into the chosen directory.

use std::{
    ffi::{OsStr, OsString},
    fmt, fs, io,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::MetadataExt,
    },
    path::{Path, PathBuf},
};

use crate::{
    browse::ArchiveSession,
    engine::{
        cancel,
        job::{Extract, ExtractSelected, Request},
        questions::OnConflict,
    },
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Members {
    #[default]
    All,
    Selected(Vec<PathBuf>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtractOptions {
    pub destination: PathBuf,
    pub members: Members,
    pub conflicts: OnConflict,
    pub archive_folder: bool,
    pub strip_top_directory: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidOptions {
    NoDestination,
    NoMembers,
    NoSingleTopDirectory,
}

impl fmt::Display for InvalidOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NoDestination => "Choose a destination folder.",
            Self::NoMembers => "Select at least one archive member.",
            Self::NoSingleTopDirectory => "The archive does not have a single top-level folder.",
        })
    }
}

impl std::error::Error for InvalidOptions {}

impl ExtractOptions {
    pub fn here(session: &ArchiveSession) -> Self {
        let path = &session.info.path;
        let destination = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_owned();
        Self {
            destination,
            members: Members::All,
            conflicts: OnConflict::Ask,
            archive_folder: !session.has_single_top_directory(),
            strip_top_directory: false,
        }
    }

    pub fn plan(self, session: &ArchiveSession) -> Result<ExtractPlan, InvalidOptions> {
        if self.destination.as_os_str().is_empty() {
            return Err(InvalidOptions::NoDestination);
        }
        let members = match self.members {
            Members::All => Vec::new(),
            Members::Selected(members) if members.is_empty() => {
                // An empty engine list means "all", not "nothing".
                return Err(InvalidOptions::NoMembers);
            }
            Members::Selected(members) => members,
        };
        if self.strip_top_directory && !session.has_single_top_directory() {
            return Err(InvalidOptions::NoSingleTopDirectory);
        }
        let archive = session.info.path.clone();
        let child = self.archive_folder.then(|| archive_folder_name(&archive));
        Ok(ExtractPlan {
            options: Extract {
                archive,
                destination: self.destination,
                conflicts: self.conflicts,
                strip_components: usize::from(self.strip_top_directory),
                members,
                keep_going: false,
                limits: xc_core::job::Limits {
                    ask: true,
                    ..Default::default()
                },
            },
            child,
        })
    }
}

#[derive(Debug)]
pub struct ExtractPlan {
    options: Extract,
    child: Option<OsString>,
}

/// An empty wrapper created by extraction preparation. Jobs keep it once
/// started. A cancelled preparation may release it on a worker.
#[derive(Debug)]
pub struct DestinationReservation {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl DestinationReservation {
    pub fn release(self) -> io::Result<()> {
        let metadata = match fs::symlink_metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if metadata.is_dir() && metadata.dev() == self.device && metadata.ino() == self.inode {
            match fs::remove_dir(self.path) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotFound
                    ) => {}
                result => return result,
            }
        }
        Ok(())
    }
}

impl ExtractPlan {
    /// Read-only destination shown in the dialog. Never create a folder just
    /// because the dialog is open. Resolve again when starting the job.
    pub fn preview_destination(&self) -> io::Result<PathBuf> {
        self.choose_destination(false).map(|(path, _)| path)
    }

    /// Prepare the actual job. Reserve a unique wrapper directory atomically
    /// so parallel jobs don't accidentally use the same destination.
    pub fn prepare(self) -> io::Result<Request> {
        self.prepare_reserved().map(|(request, _)| request)
    }

    pub fn prepare_reserved(mut self) -> io::Result<(Request, Option<DestinationReservation>)> {
        let (path, reservation) = self.choose_destination(true)?;
        self.options.destination = path;
        let request = if self.options.members.is_empty() {
            Request::Extract(self.options)
        } else {
            Request::ExtractSelected(ExtractSelected {
                extract: self.options,
                selection: Vec::new(),
                re_root: false,
                flatten: false,
                special_permissions: Default::default(),
                matching: Default::default(),
            })
        };
        Ok((request, reservation))
    }

    fn choose_destination(
        &self,
        reserve: bool,
    ) -> io::Result<(PathBuf, Option<DestinationReservation>)> {
        cancel::check()?;
        let base = &self.options.destination;
        let Some(child) = &self.child else {
            return Ok((base.clone(), None));
        };
        if reserve {
            fs::create_dir_all(base)?;
        }
        for ordinal in 1.. {
            cancel::check()?;
            let mut name = child.clone();
            if ordinal > 1 {
                name.push(format!(" ({ordinal})"));
            }
            let candidate = base.join(name);
            if reserve {
                match fs::create_dir(&candidate) {
                    Ok(()) => {
                        let reservation = fs::symlink_metadata(&candidate)
                            .ok()
                            .filter(|metadata| metadata.is_dir())
                            .map(|metadata| DestinationReservation {
                                path: candidate.clone(),
                                device: metadata.dev(),
                                inode: metadata.ino(),
                            });
                        return Ok((candidate, reservation));
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                }
            } else {
                match fs::symlink_metadata(&candidate) {
                    Ok(_) => continue,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        return Ok((candidate, None));
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        unreachable!()
    }
}

fn archive_folder_name(path: &Path) -> OsString {
    let name = path.file_name().unwrap_or(OsStr::new("Archive"));
    let name_bytes = name.as_bytes();
    let tar_suffix = [
        b".tar.gz".as_slice(),
        b".tar.xz",
        b".tar.bz2",
        b".tar.bz3",
        b".tar.zst",
        b".tar.zstd",
        b".tar.lzma",
    ]
    .into_iter()
    .find(|suffix| {
        name_bytes.len() > suffix.len()
            && name_bytes[name_bytes.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
    });
    let stem = if let Some(suffix) = tar_suffix {
        OsString::from_vec(name_bytes[..name_bytes.len() - suffix.len()].to_vec())
    } else {
        Path::new(name).file_stem().unwrap_or(name).to_owned()
    };
    // Names like "..zip" and "...zip" have "." and ".." as their
    // stems. The wrapper must be a new child, not the base or its parent.
    if !matches!(
        Path::new(&stem).components().next(),
        Some(std::path::Component::Normal(_))
    ) {
        "Archive".into()
    } else {
        stem
    }
}
