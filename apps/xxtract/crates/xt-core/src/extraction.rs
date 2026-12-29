//! Extraction request mapping for the browse UI. The engine owns member paths,
//! conflict handling and the safety of writing into the chosen directory.

use std::{
    ffi::{OsStr, OsString},
    fmt, fs, io,
    path::{Path, PathBuf},
};

use crate::{
    browse::ArchiveSession,
    engine::{
        cancel,
        job::{Extract, ExtractSelected, Request},
        questions::OnConflict,
    },
    filesystem::{self, Identity},
    messages::destination_error,
    native_path,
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

    /// Place all members inside a fresh sibling folder, even for a single-root archive.
    pub fn beside_in_archive_folder(session: &ArchiveSession) -> Self {
        Self {
            archive_folder: true,
            ..Self::here(session)
        }
    }

    pub fn plan(self, session: &ArchiveSession) -> Result<ExtractPlan, InvalidOptions> {
        self.plan_for(&session.info.path, session.has_single_top_directory())
    }

    /// Plan an archive whose headers require a password. Keep member paths
    /// intact until the engine authenticates and reads the index.
    pub fn plan_locked(self, archive: &Path) -> Result<ExtractPlan, InvalidOptions> {
        self.plan_for(archive, false)
    }

    fn plan_for(self, archive: &Path, single_top: bool) -> Result<ExtractPlan, InvalidOptions> {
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
        if self.strip_top_directory && !single_top {
            return Err(InvalidOptions::NoSingleTopDirectory);
        }
        let child = self.archive_folder.then(|| archive_folder_name(archive));
        Ok(ExtractPlan {
            options: Extract {
                archive: archive.to_owned(),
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
    identity: Identity,
}

impl DestinationReservation {
    pub fn release(self) -> io::Result<()> {
        let (metadata, stamp) = match filesystem::path_stamp(&self.path, false) {
            Ok(current) => current,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if metadata.is_dir()
            && !filesystem::is_reparse_point(&metadata)
            && stamp.identity == self.identity
        {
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
        let base = &self.options.destination;
        let Some(child) = &self.child else {
            cancel::check()?;
            return Ok((base.clone(), None));
        };
        choose_archive_folder(base, child, reserve)
    }
}

/// Preview the next available folder for a bare stream without creating it.
pub fn preview_archive_folder(base: &Path, source: &Path) -> io::Result<PathBuf> {
    choose_archive_folder(base, &archive_folder_name(source), false).map(|(path, _)| path)
}

/// Reserve a named folder for a bare stream using the same rule as archives.
pub fn reserve_archive_folder(
    base: &Path,
    source: &Path,
) -> io::Result<(PathBuf, Option<DestinationReservation>)> {
    choose_archive_folder(base, &archive_folder_name(source), true)
}

fn choose_archive_folder(
    base: &Path,
    child: &OsStr,
    reserve: bool,
) -> io::Result<(PathBuf, Option<DestinationReservation>)> {
    cancel::check()?;
    if reserve {
        fs::create_dir_all(base).map_err(|error| destination_error(base, error))?;
    }
    for ordinal in 1.. {
        cancel::check()?;
        let mut name = child.to_owned();
        if ordinal > 1 {
            name.push(format!(" ({ordinal})"));
        }
        let candidate = base.join(name);
        if reserve {
            match fs::create_dir(&candidate) {
                Ok(()) => {
                    let reservation = filesystem::path_stamp(&candidate, false)
                        .ok()
                        .filter(|(metadata, _)| {
                            metadata.is_dir() && !filesystem::is_reparse_point(metadata)
                        })
                        .map(|(_, stamp)| DestinationReservation {
                            path: candidate.clone(),
                            identity: stamp.identity,
                        });
                    return Ok((candidate, reservation));
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(destination_error(&candidate, error)),
            }
        } else {
            match fs::symlink_metadata(&candidate) {
                Ok(_) => continue,
                Err(error) if filesystem::path_missing(&error) => {
                    return Ok((candidate, None));
                }
                Err(error) => return Err(destination_error(&candidate, error)),
            }
        }
    }
    unreachable!()
}

fn archive_folder_name(path: &Path) -> OsString {
    use xc_core::{archive::Format, browse::volumes, codec::Filter};

    let stem = match volumes::whole_name(path) {
        Some(whole)
            if path
                .extension()
                .is_some_and(|ext| ext.as_encoded_bytes().iter().all(u8::is_ascii_digit))
                && (Format::from_path(Path::new(whole)).is_some()
                    || Filter::from_suffix(Path::new(whole)).is_some()) =>
        {
            archive_stem(whole)
        }
        Some(whole) => whole.to_owned(),
        None => archive_stem(path.file_name().unwrap_or(OsStr::new("Archive"))),
    };
    // Names like "..zip" and "...zip" have "." and ".." as their
    // stems. The wrapper must be a new child, not the base or its parent.
    let mut components = Path::new(&stem).components();
    if !matches!(components.next(), Some(std::path::Component::Normal(name)) if name == stem)
        || components.next().is_some()
        || !native_path::valid_filename(&stem)
    {
        "Archive".into()
    } else {
        stem
    }
}

fn archive_stem(name: &OsStr) -> OsString {
    use xc_core::{archive::Format, codec::Filter};
    let name_bytes = name.as_encoded_bytes();
    let tar_suffix = Filter::STREAMS
        .into_iter()
        .flat_map(|filter| Format::Tar(filter).suffixes())
        .copied()
        .chain([".tar.lzma"])
        .filter(|suffix| suffix.starts_with(".tar."))
        .find(|suffix| {
            name_bytes.len() > suffix.len()
                && name_bytes[name_bytes.len() - suffix.len()..]
                    .eq_ignore_ascii_case(suffix.as_bytes())
        });
    if let Some(suffix) = tar_suffix {
        native_path::prefix(name, name_bytes.len() - suffix.len()).to_owned()
    } else {
        Path::new(name).file_stem().unwrap_or(name).to_owned()
    }
}
