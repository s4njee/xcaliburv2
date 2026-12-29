//! What each format can do, in this build and on this machine (backlog
//! API-8).
//!
//! A GUI asks before it offers an option: whether a format can be created
//! here, which levels it takes, whether it can be encrypted or written to a
//! pipe, and whether the helper it needs is installed. [`Format::support`]
//! answers for a format; [`of_archive`] answers for an archive on disk.
//! Request validation ([`crate::job::Request::validate`]) checks requests
//! against the same data, and the format matrix in `docs/formats.md` is
//! generated from it, so the three cannot disagree.
//!
//! # Example
//!
//! ```
//! use xc_core::archive::Format;
//! use xc_core::codec::Filter;
//!
//! let gzip = Format::Tar(Filter::Gzip).support();
//! assert!(gzip.create.is_available());
//! let levels = gzip.levels.expect("gzip takes levels");
//! assert!(levels.contains(9) && !levels.contains(42));
//!
//! // What the RAR offer depends on: the build and an installed `rar`.
//! let rar = Format::Rar.support();
//! if !rar.create.is_available() {
//!     println!("RAR creation is off: {:?}", rar.create);
//! }
//! ```

use crate::archive::{Format, Metadata, ReadAccess, WriteAccess};
use crate::codec::Filter;
use crate::error::{Context, Result};
pub use crate::read_only::ReadOnly;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Whether something can be done, and if not, why not.
///
/// # Example
///
/// ```
/// use xc_core::capabilities::Availability;
///
/// /// Why an option is greyed out.
/// fn reason(availability: &Availability) -> Option<String> {
///     match availability {
///         Availability::Available => None,
///         Availability::HelperMissing { helper } => Some(format!("Install {helper} to use this.")),
///         Availability::NotInBuild { .. } => Some("This version leaves it out.".into()),
///         _ => Some("This format can't do it.".into()),
///     }
/// }
/// let missing = Availability::HelperMissing { helper: "rar".into() };
/// assert!(!missing.is_available());
/// assert_eq!(reason(&missing).unwrap(), "Install rar to use this.");
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Availability {
    /// It can be done.
    Available,
    /// This build was compiled without the Cargo feature that provides it.
    NotInBuild {
        /// The Cargo feature that provides it.
        feature: String,
    },
    /// It needs an external program that is not installed.
    HelperMissing {
        /// The program's name.
        helper: String,
    },
    /// The format allows it, but xc does not do it yet. `story` is the
    /// backlog story that adds it.
    NotImplemented {
        /// The backlog story, such as `ENC-1`.
        story: String,
    },
    /// The format cannot do it.
    Unsupported,
}

impl Availability {
    /// Whether it can be done now.
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }

    fn not_in_build(feature: &str) -> Self {
        Self::NotInBuild {
            feature: feature.into(),
        }
    }

    fn not_implemented(story: &str) -> Self {
        Self::NotImplemented {
            story: story.into(),
        }
    }
}

/// The compression levels a format accepts when it is created.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Levels {
    /// The lowest level.
    pub min: u32,
    /// The highest level.
    pub max: u32,
    /// The level used when a request gives none.
    pub default: u32,
    /// What a level measures.
    pub unit: LevelUnit,
}

impl Levels {
    /// Whether `level` is accepted.
    pub fn contains(self, level: u32) -> bool {
        (self.min..=self.max).contains(&level)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// What a compression level measures.
pub enum LevelUnit {
    /// Higher is smaller and slower.
    Effort,
    /// The block size in MiB (bzip3).
    BlockMib,
}

/// A choice between speed and size, for those who don't know the levels of each format.
///
/// # Example
///
/// ```
/// use xc_core::archive::Format;
/// use xc_core::capabilities::Preset;
/// use xc_core::codec::Filter;
///
/// let format = Format::Tar(Filter::Zstd);
/// let (fast, small) = (Preset::Fast.level(format), Preset::Smallest.level(format));
/// assert!(fast < small);
/// // A plain tar has no level to choose.
/// assert_eq!(Preset::Balanced.level(Format::Tar(Filter::None)), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    /// Little time, for a larger archive.
    Fast,
    /// More time than the default takes where that pays, and the default elsewhere.
    Balanced,
    /// The smallest archive that doesn't take an unreasonable time or amount of memory.
    Smallest,
}

impl Preset {
    /// All of them, the fastest first.
    pub const ALL: [Self; 3] = [Self::Fast, Self::Balanced, Self::Smallest];

    /// The level for `format`. `None` for one that has no levels, or can't be created.
    pub fn level(self, format: Format) -> Option<u32> {
        let [fast, balanced, smallest] = match format {
            Format::Tar(Filter::None | Filter::Lz4) | Format::ReadOnly => return None,
            Format::Tar(Filter::Zstd) => [3, 9, 19],
            Format::Tar(Filter::Bzip3) => [8, 16, 32],
            Format::Rar => [1, 3, 5],
            Format::Tar(Filter::Gzip | Filter::Bzip2 | Filter::Xz)
            | Format::Zip
            | Format::SevenZip => [1, 6, 9],
        };
        Some(match self {
            Self::Fast => fast,
            Self::Balanced => balanced,
            Self::Smallest => smallest,
        })
    }
}

/// Whether the archives xc writes compress members together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Solid {
    /// Each member is compressed on its own, so one can be read without
    /// decompressing the others.
    Never,
    /// Members are compressed as one stream.
    Always,
}

/// Where a job can read the format from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadFrom {
    /// Any stream, including standard input or a pipe.
    Stream,
    /// Only a named, seekable file.
    SeekableFile,
}

/// How a job writes the format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteTo {
    /// Straight to the output, which can be a pipe.
    Stream,
    /// To the output, but compressed data may be held back until the end.
    BufferedStream,
    /// A helper program writes it in a temporary directory, which is then
    /// copied to the output.
    Staged,
}

/// A piece of file metadata an archive can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Attribute {
    /// Permission bits.
    Mode,
    /// The modification time.
    ModifiedTime,
    /// The owning user and group.
    Owner,
    /// Symbolic links, as links.
    Symlinks,
    /// Hard links, as links rather than copies.
    Hardlinks,
    /// The setuid, setgid and sticky bits.
    SpecialPermissions,
    /// Extended attributes, access control lists and security labels.
    ExtendedAttributes,
}

/// An external program a format needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Helper {
    /// The program's name, such as `rar`.
    pub name: String,
    /// Where it was found; none when it is missing or was not looked for.
    pub path: Option<PathBuf>,
    /// The version it reports, when it reports one.
    pub version: Option<String>,
}

/// Everything a format can do here.
///
/// # Example
///
/// ```
/// use xc_core::archive::Format;
/// use xc_core::codec::Filter;
///
/// let tar = Format::Tar(Filter::Zstd).support();
/// println!("{}: written as {}", tar.format.name(), tar.write_to.label());
/// println!("members are compressed together: {}", tar.solid.label());
/// println!("read from {}", tar.read_from.label());
/// for attribute in &tar.write_metadata {
///     println!("keeps {}", attribute.label());
/// }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Support {
    /// The format described.
    pub format: Format,
    /// Creating an archive.
    pub create: Availability,
    /// Listing its members.
    pub list: Availability,
    /// Extracting it.
    pub extract: Availability,
    /// Testing its integrity.
    pub test: Availability,
    /// Adding, removing or renaming members in place.
    pub edit: Availability,
    /// Converting another archive into this format.
    pub convert: Availability,
    /// Reading encrypted archives or members.
    pub read_encrypted: Availability,
    /// Creating encrypted archives.
    pub write_encrypted: Availability,
    /// Reading an archive that is split into volumes, from any of them.
    pub volumes: Availability,
    /// Levels for create and convert; none when the format takes no level.
    pub levels: Option<Levels>,
    /// The compression methods xc writes.
    pub methods: Vec<String>,
    /// Whether the archives xc writes are solid.
    pub solid: Solid,
    /// What a job can read the format from.
    pub read_from: ReadFrom,
    /// How a job writes it.
    pub write_to: WriteTo,
    /// Metadata xc restores when it extracts.
    pub read_metadata: Vec<Attribute>,
    /// Metadata xc stores when it creates.
    pub write_metadata: Vec<Attribute>,
    /// The program needed to create the format, if any.
    pub helper: Option<Helper>,
}

impl Support {
    /// The level range for a creation method, including any restrictions specific to it.
    pub fn create_levels_for(&self, method: Option<&str>) -> Option<Levels> {
        let mut levels = self.levels?;
        if self.format == Format::Zip {
            if method.is_some_and(|method| method.eq_ignore_ascii_case("store")) {
                (levels.min, levels.max, levels.default) = (0, 0, 0);
            } else if method.is_some_and(|method| method.eq_ignore_ascii_case("deflate")) {
                levels.min = 1;
            }
        }
        Some(levels)
    }

    /// The range of dictionary sizes that creation can accept, in bytes.
    pub fn create_dictionary_bytes(&self) -> Option<std::ops::RangeInclusive<u32>> {
        (self.create.is_available() && self.format == Format::Tar(Filter::Xz))
            .then_some(4096..=64 << 20)
    }

    /// Whether a creation request can cap the compression threads. An explicit dictionary
    /// uses a different encoder and cannot be combined with a thread limit.
    pub fn create_thread_limit(&self) -> bool {
        self.create.is_available()
            && matches!(self.format, Format::Tar(filter) if filter != Filter::None)
    }

    /// Whether a creation job can write 7-Zip-style numbered volumes.
    pub fn create_volumes(&self) -> bool {
        self.create.is_available() && matches!(self.format, Format::Zip | Format::SevenZip)
    }
}

/// What the build contains and what is installed: the inputs to
/// [`Format::support_with`].
///
/// # Example
///
/// ```
/// use std::path::Path;
/// use xc_core::archive::Format;
/// use xc_core::capabilities::{Build, HelperState};
///
/// // What the program itself can do, without a look at the machine.
/// let build = Build::compiled();
/// assert_eq!(build.rar, HelperState::Unknown);
///
/// // What it can do with a `rar` that the user chose. This one doesn't exist.
/// let build = build.with_rar(Path::new("/no/such/rar"));
/// assert!(!Format::Rar.support_with(&build).create.is_available());
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    /// The `libarchive` feature: ZIP, 7z and RAR.
    pub libarchive: bool,
    /// The `rar-create` feature: creating RAR with RARLAB `rar`.
    pub rar_create: bool,
    /// The `experimental-bzip3` feature.
    pub bzip3: bool,
    /// Whether RARLAB `rar` is installed.
    pub rar: HelperState,
}

/// What is known about a helper program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelperState {
    /// Not looked for. Operations that need it count as available.
    Unknown,
    /// Looked for and not found.
    Missing,
    /// Found, with its path and version.
    Found(Helper),
}

impl Build {
    /// The compiled-in features, without looking for helpers. Does no I/O.
    pub const fn compiled() -> Self {
        Self {
            libarchive: cfg!(feature = "libarchive"),
            rar_create: cfg!(feature = "rar-create"),
            bzip3: cfg!(feature = "experimental-bzip3"),
            rar: HelperState::Unknown,
        }
    }

    /// The compiled-in features and the helpers on `PATH`. Runs each helper
    /// found to ask its version.
    pub fn current() -> Self {
        Self {
            rar: if cfg!(feature = "rar-create") {
                find_rar()
            } else {
                HelperState::Unknown
            },
            ..Self::compiled()
        }
    }

    /// Use this `rar` instead of the one on `PATH`, and run it to ask its version. For a program that
    /// the user has chosen, which a job then names in [`crate::job::CreateEncoding::rar`].
    pub fn with_rar(self, program: &Path) -> Self {
        Self {
            rar: if runs(program) {
                rar_version(program.to_owned())
            } else {
                HelperState::Missing
            },
            ..self
        }
    }

    /// Every feature, with every helper present: what xc can do at best.
    /// The documentation's format matrix shows this.
    pub fn full() -> Self {
        Self {
            libarchive: true,
            rar_create: true,
            bzip3: true,
            rar: HelperState::Unknown,
        }
    }
}

/// The formats xc knows, in the order the documentation lists them.
///
/// # Example
///
/// ```
/// use xc_core::capabilities;
///
/// // The choices of a "Save as" dialog.
/// let mut choices = Vec::new();
/// for format in capabilities::formats() {
///     if format.support().create.is_available() {
///         choices.push((format.name(), format.suffixes()));
///     }
/// }
/// assert!(choices.iter().any(|(_, suffixes)| suffixes.contains(&".tar.zst")));
/// ```
pub fn formats() -> Vec<Format> {
    Format::ALL.to_vec()
}

/// Every format's support in this build and on this machine.
pub fn all() -> Vec<Support> {
    let build = Build::current();
    formats()
        .into_iter()
        .map(|format| format.support_with(&build))
        .collect()
}

impl Filter {
    /// The levels the codec accepts; none for [`Filter::None`] and [`Filter::Lz4`].
    pub const fn levels(self) -> Option<Levels> {
        let (min, max, default, unit) = match self {
            Self::None | Self::Lz4 => return None,
            Self::Gzip => (0, 9, 6, LevelUnit::Effort),
            Self::Bzip2 => (1, 9, 6, LevelUnit::Effort),
            Self::Bzip3 => (
                1,
                crate::codec::BZIP3_MAX_BLOCK_MIB,
                16,
                LevelUnit::BlockMib,
            ),
            Self::Xz => (0, 9, 6, LevelUnit::Effort),
            Self::Zstd => (0, 22, 3, LevelUnit::Effort),
        };
        Some(Levels {
            min,
            max,
            default,
            unit,
        })
    }

    /// The codec's name as the documentation and methods list give it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Gzip => "gzip",
            Self::Bzip2 => "bzip2",
            Self::Bzip3 => "bzip3",
            Self::Xz => "xz",
            Self::Zstd => "zstd",
            Self::Lz4 => "lz4",
        }
    }
}

fn attributes(metadata: Metadata) -> Vec<Attribute> {
    use Attribute::*;
    match metadata {
        Metadata::TarRecords => vec![
            Mode,
            ModifiedTime,
            Owner,
            Symlinks,
            Hardlinks,
            ExtendedAttributes,
        ],
        Metadata::UnixBasics => vec![Mode, ModifiedTime, Symlinks],
        Metadata::StagedFilesAndDirectories => vec![Mode, ModifiedTime],
    }
}

impl Format {
    /// The format's display name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Tar(Filter::None) => "tar",
            Self::Tar(Filter::Gzip) => "tar.gz",
            Self::Tar(Filter::Bzip2) => "tar.bz2",
            Self::Tar(Filter::Bzip3) => "tar.bz3",
            Self::Tar(Filter::Xz) => "tar.xz",
            Self::Tar(Filter::Zstd) => "tar.zst",
            Self::Tar(Filter::Lz4) => "tar.lz4",
            Self::Zip => "ZIP",
            Self::SevenZip => "7z",
            Self::Rar => "RAR",
            Self::ReadOnly => "read-only archive",
        }
    }

    /// What the format can do in this build and on this machine. Looks for
    /// the helpers the format needs.
    pub fn support(self) -> Support {
        self.support_with(&Build::current())
    }

    /// What the format can do given `build`.
    pub fn support_with(self, build: &Build) -> Support {
        use Availability::*;
        let capabilities = self.capabilities();
        let libarchive = || {
            if build.libarchive {
                Available
            } else {
                Availability::not_in_build("libarchive")
            }
        };
        let (read, levels, methods, solid) = match self {
            Self::Tar(filter) => {
                let read = if filter == Filter::Bzip3 && !build.bzip3 {
                    Availability::not_in_build("experimental-bzip3")
                } else {
                    Available
                };
                let methods = match filter {
                    Filter::None => vec![],
                    filter => vec![filter.name().to_string()],
                };
                let solid = if filter == Filter::None {
                    Solid::Never
                } else {
                    Solid::Always
                };
                (read, filter.levels(), methods, solid)
            }
            Self::Zip => (
                libarchive(),
                Some(Levels {
                    min: 0,
                    max: 9,
                    default: 6,
                    unit: LevelUnit::Effort,
                }),
                vec!["deflate".into(), "store".into()],
                Solid::Never,
            ),
            Self::SevenZip => (
                libarchive(),
                Some(Levels {
                    min: 0,
                    max: 9,
                    default: 6,
                    unit: LevelUnit::Effort,
                }),
                vec!["lzma2".into()],
                Solid::Always,
            ),
            Self::ReadOnly => (libarchive(), None, vec![], Solid::Never),
            Self::Rar => (
                libarchive(),
                Some(Levels {
                    min: 0,
                    max: 5,
                    default: 3,
                    unit: LevelUnit::Effort,
                }),
                vec!["rar5".into()],
                Solid::Never,
            ),
        };
        let (create, helper) = match self {
            Self::ReadOnly => (Unsupported, None),
            Self::Rar if !build.rar_create => (Availability::not_in_build("rar-create"), None),
            Self::Rar => match &build.rar {
                HelperState::Unknown => (Available, None),
                HelperState::Missing => (
                    HelperMissing {
                        helper: "rar".into(),
                    },
                    Some(Helper {
                        name: "rar".into(),
                        path: None,
                        version: None,
                    }),
                ),
                HelperState::Found(helper) => (Available, Some(helper.clone())),
            },
            _ => (read.clone(), None),
        };
        let (read_encrypted, write_encrypted, volumes) = match self {
            Self::ReadOnly | Self::Tar(_) => (Unsupported, Unsupported, read.clone()),
            Self::Zip | Self::SevenZip => (read.clone(), read.clone(), read.clone()),
            Self::Rar => (
                Unsupported,
                Availability::not_implemented("ENC-2"),
                read.clone(),
            ),
        };
        let edit = match self {
            Self::ReadOnly | Self::Rar => Unsupported,
            _ => create.clone(),
        };
        Support {
            format: self,
            convert: create.clone(),
            create,
            list: read.clone(),
            extract: read.clone(),
            test: read,
            edit,
            read_encrypted,
            write_encrypted,
            volumes,
            levels,
            methods,
            solid,
            read_from: match capabilities.read {
                ReadAccess::Stream => ReadFrom::Stream,
                ReadAccess::SeekableFile => ReadFrom::SeekableFile,
            },
            write_to: match capabilities.write {
                WriteAccess::Stream => WriteTo::Stream,
                WriteAccess::BufferedStream => WriteTo::BufferedStream,
                WriteAccess::Staged { .. } => WriteTo::Staged,
            },
            read_metadata: attributes(capabilities.read_metadata),
            write_metadata: attributes(capabilities.write_metadata),
            helper,
        }
    }
}

/// An archive on disk and what can be done with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveSupport {
    /// The archive's format, from its contents.
    pub format: Format,
    /// Whether the archive is a regular file, which formats that need
    /// seeking require.
    pub seekable: bool,
    /// What can be done with it. A format that needs seeking, on a pipe, cannot
    /// be listed, extracted or tested.
    pub support: Support,
}

/// Identify the archive at `path` from its contents and say what can be
/// done with it. A format that needs a seekable file, read from a pipe,
/// cannot be listed, extracted or tested.
///
/// # Example
///
/// ```
/// use xc_core::archive::Format;
/// use xc_core::capabilities;
/// use xc_core::codec::Filter;
/// use xc_core::stream::tar::TarWriter;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let path = folder.path().join("a.tar");
/// let mut tar = TarWriter::new(std::fs::File::create(&path)?);
/// tar.append_bytes("a.txt", b"text")?;
/// tar.finish()?;
///
/// let archive = capabilities::of_archive(&path)?;
/// assert_eq!(archive.format, Format::Tar(Filter::None));
/// assert!(archive.seekable && archive.support.edit.is_available());
/// # Ok(())
/// # }
/// ```
pub fn of_archive(path: &Path) -> Result<ArchiveSupport> {
    let seekable = path != Path::new("-")
        && fs::metadata(path)
            .with_context(|| format!("opening {}", path.display()))?
            .file_type()
            .is_file();
    let (prefix, _) = crate::probe(crate::open_input(path)?)?;
    if prefix.is_empty() {
        return Err(crate::archive::empty_input());
    }
    let format = Format::detect(&prefix);
    // Only RAR needs a helper; skip running it for every other format.
    let build = if format == Format::Rar {
        Build::current()
    } else {
        Build::compiled()
    };
    let mut support = format.support_with(&build);
    if !seekable && support.read_from == ReadFrom::SeekableFile {
        for operation in [&mut support.list, &mut support.extract, &mut support.test] {
            *operation = Availability::Unsupported;
        }
    }
    Ok(ArchiveSupport {
        format,
        seekable,
        support,
    })
}

/// The version of libarchive in use, and of the libraries inside it. None in a build without it.
///
/// # Example
///
/// ```
/// // For an About window.
/// match xc_core::capabilities::libarchive_version() {
///     Some(version) => println!("{version}"),
///     None => println!("without libarchive"),
/// }
/// ```
pub fn libarchive_version() -> Option<String> {
    #[cfg(feature = "libarchive")]
    return Some(crate::native::version());
    #[cfg(not(feature = "libarchive"))]
    None
}

/// Look for RARLAB `rar` on `PATH` and ask its version.
fn find_rar() -> HelperState {
    rar_on_path().map_or(HelperState::Missing, rar_version)
}

fn runs(candidate: &Path) -> bool {
    #[cfg(windows)]
    return candidate
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        && fs::metadata(candidate).is_ok_and(|meta| meta.is_file());
    #[cfg(unix)]
    fs::metadata(candidate)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn rar_on_path() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(if cfg!(windows) { "rar.exe" } else { "rar" }))
        .find(|candidate| runs(candidate))
}

thread_local! {
    static RAR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Run `f` with `program`, if there is one, in the place of the `rar` on `PATH`.
pub(crate) fn with_rar<T>(program: Option<&Path>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) {
            RAR.set(self.0.take());
        }
    }
    let _restore = Restore(RAR.replace(program.map(Path::to_owned)));
    f()
}

/// The program that writes RAR archives: the one that the job names, or else the one on `PATH`.
#[cfg(feature = "rar-create")]
pub(crate) fn rar_program() -> crate::Result<PathBuf> {
    let missing =
        |text: String| crate::Error::new(crate::ErrorKind::HelperMissing { helper: "rar" }, text);
    let program = match RAR.with_borrow(Clone::clone) {
        Some(chosen) if runs(&chosen) => chosen,
        Some(chosen) => {
            return Err(missing(format!(
                "{} is not a program that can run",
                chosen.display()
            )));
        }
        None => rar_on_path().ok_or_else(|| {
            missing(
                "RARLAB rar not found (install rar and put it on PATH to create RAR archives)"
                    .into(),
            )
        })?,
    };
    // The archive is made in another directory, where a relative path means something else.
    fs::canonicalize(&program)
        .map_err(|error| crate::Error::io(error, "locating RARLAB rar at", &program))
}

fn rar_version(program: PathBuf) -> HelperState {
    // `rar` with no arguments prints "RAR 7.01   Copyright ..." first.
    let version = rar_command(&program)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|output| {
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let line = text
                .lines()
                .find(|line| !line.trim().is_empty())?
                .to_owned();
            let mut words = line.split_whitespace();
            (words.next()? == "RAR").then(|| words.next().map(str::to_owned))?
        });
    HelperState::Found(Helper {
        name: "rar".into(),
        path: Some(program),
        version,
    })
}

pub(crate) fn rar_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[doc(hidden)]
/// The format matrix in `docs/formats.md`, as Markdown, generated from
/// [`Build::full`].
pub fn markdown_matrix() -> String {
    let build = Build::full();
    let mut out = String::from(
        "| Format | Create | List, extract, test | Levels (default) | Methods | Solid | Reads from | Writes to | Stores |\n\
         | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n",
    );
    for format in formats() {
        let support = format.support_with(&build);
        let levels = support.levels.map_or("—".to_string(), |levels| {
            let unit = match levels.unit {
                LevelUnit::Effort => "",
                LevelUnit::BlockMib => " MiB blocks",
            };
            format!("{}–{} ({}){unit}", levels.min, levels.max, levels.default)
        });
        let create = if format == Format::Rar {
            "With RARLAB `rar`".to_string()
        } else {
            describe(&support.create)
        };
        let feature = match format {
            Format::Tar(Filter::Bzip3) => " (experimental-bzip3)",
            Format::Zip | Format::SevenZip => " (libarchive)",
            Format::Rar => " (libarchive, rar-create)",
            _ => "",
        };
        let methods = if support.methods.is_empty() {
            "—".to_string()
        } else {
            support.methods.join(", ")
        };
        let stores = support
            .write_metadata
            .iter()
            .map(|attribute| attribute.label())
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "| {}{feature} | {create} | {} | {levels} | {methods} | {} | {} | {} | {stores} |\n",
            format.name(),
            describe(&support.list),
            support.solid.label(),
            support.read_from.label(),
            support.write_to.label(),
        ));
    }
    out.push_str(
        "\nThese are only read, through libarchive, and need a seekable file:\n\n\
         | Format | File names | Needs |\n\
         | --- | --- | --- |\n",
    );
    for format in read_only() {
        let needs = match format.helper {
            Some(program) => format!("The program `{program}`, unless libarchive has it built in"),
            None => "—".into(),
        };
        let names = format.extensions.join("`, `");
        out.push_str(&format!("| {} | `{names}` | {needs} |\n", format.name));
    }
    out
}

/// The formats that xc reads but never writes. [`Format::ReadOnly`] stands for all of them.
///
/// # Example
///
/// ```
/// // The file types to offer in an "Open" dialog, besides those that xc writes.
/// let more: Vec<&str> = xc_core::capabilities::read_only()
///     .iter()
///     .flat_map(|format| format.extensions)
///     .copied()
///     .collect();
/// assert!(!more.is_empty());
/// ```
pub fn read_only() -> &'static [ReadOnly] {
    crate::read_only::ALL
}

impl Solid {
    /// A short English label, as the format matrix shows it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Never => "no",
            Self::Always => "yes",
        }
    }
}

impl ReadFrom {
    /// A short English label, as the format matrix shows it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stream => "any stream",
            Self::SeekableFile => "a seekable file",
        }
    }
}

impl WriteTo {
    /// A short English label, as the format matrix shows it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stream => "any stream",
            Self::BufferedStream => "any stream, buffered",
            Self::Staged => "any stream, staged",
        }
    }
}

impl Attribute {
    /// A short English label, as the format matrix shows it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mode => "mode",
            Self::ModifiedTime => "modified time",
            Self::Owner => "owner",
            Self::Symlinks => "symlinks",
            Self::Hardlinks => "hardlinks",
            Self::SpecialPermissions => "special permissions",
            Self::ExtendedAttributes => "extended attributes",
        }
    }
}

fn describe(availability: &Availability) -> String {
    match availability {
        Availability::Available => "Yes".into(),
        Availability::NotInBuild { feature } => format!("Not in this build ({feature})"),
        Availability::HelperMissing { helper } => format!("Needs `{helper}`"),
        Availability::NotImplemented { story } => format!("Not yet ({story})"),
        Availability::Unsupported => "No".into(),
    }
}
