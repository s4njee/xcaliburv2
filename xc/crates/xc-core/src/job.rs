//! Jobs: one request type per operation, run on a thread the engine owns or
//! on the caller's.
//!
//! A [`Request`] is plain data, so a GUI can persist its queue as JSON and
//! hand a request to an out-of-process worker (ADR 0001). [`Engine::start`]
//! checks the request, then runs it on its own thread and returns a
//! [`JobHandle`] to watch its events, cancel it and wait for its
//! [`Outcome`]. [`run`] runs a request on the current thread, for a caller
//! that is a job itself, such as the `xc` CLI.
//!
//! A path of `-` means standard input or standard output, as in the CLI.
//!
//! # Example
//!
//! Create an archive on the engine's thread, watching its events, then
//! extract it on the caller's.
//!
//! ```
//! use xc_core::job::{Create, Engine, Extract, Outcome, Request, Status};
//! use xc_core::progress::Event;
//! use xc_core::questions::OnConflict;
//!
//! let dir = tempfile::tempdir()?;
//! std::fs::write(dir.path().join("notes.txt"), "hello")?;
//! let archive = dir.path().join("notes.tar.zst");
//!
//! let engine = Engine::new();
//! let job = engine.start(Request::Create(Create {
//!     archive: archive.clone(),
//!     sources: vec![dir.path().join("notes.txt")],
//!     format: None, // from the extension
//!     level: None,
//!     overwrite: false,
//! }))?;
//! // The queue never blocks the job; `recv` returns None once it has ended.
//! while let Some(event) = job.events().recv() {
//!     if let Event::Finished(summary) = event {
//!         let _ = summary; // final counts, for a status line
//!     }
//! }
//! let result = job.wait();
//! assert_eq!(result.status, Status::Succeeded);
//!
//! // `run` starts a job and waits for its result.
//! let out = dir.path().join("out");
//! let result = engine.run(Request::Extract(Extract {
//!     archive,
//!     destination: out.clone(),
//!     conflicts: OnConflict::Fail,
//!     strip_components: dir.path().components().count() - 1,
//!     members: vec![],
//!     keep_going: false,
//!     limits: Default::default(),
//! }));
//! assert!(matches!(result.into_outcome()?, Outcome::Extracted { entries: 1 }));
//! assert_eq!(std::fs::read_to_string(out.join("notes.txt"))?, "hello");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::archive::{self, Format};
use crate::browse::{Encoding, with_name_encoding};
use crate::cancel::{self, CancelToken};
use crate::capabilities::Attribute;
use crate::capabilities::{self, Support};
use crate::codec::Filter;
use crate::diagnostics;
use crate::diagnostics::Warning;
use crate::downloaded::Mark;
use crate::entry::{self, Destination, EntryContent, Extractor, Kind};
use crate::error::Context;
use crate::platform;
use crate::progress::{self, Phase, Progress};
use crate::progress::{Event, Observer};
use crate::questions::{
    self, Action, Answer, Asker, Conflict, ConflictKind, FileKind, Mailbox, OnConflict, QuestionId,
    QuestionKind, Resolution, Scope, Snapshot,
};
use crate::tarball::Attributes;
use crate::{Error, ErrorKind, ErrorReport, Result, Sink, tarball};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
mod check;
pub(crate) mod conflicts;
mod create;
mod integrity;
mod limits;
pub(crate) mod names;
mod preflight;
mod rewrite;
mod salvage;
pub(crate) mod selection;
mod sync;
pub use crate::questions::OnConflict as ConflictPolicy;
#[doc(hidden)]
pub use conflicts::Comparison;
pub use create::{CreateEncoding, CreateMapped, OverwritePolicy, SourceMapping};
pub use limits::{
    DECODER_MEMORY, Limits, RATIO_FLOOR, Totals as LimitTotals, free_bytes, name as limit_name,
};
#[doc(hidden)]
pub use preflight::archive_stem;
pub use preflight::{
    DestinationChoice, ExtractPlan, ExtractPreview, ExtractPublication, MetadataOmission,
    PlannedAction, PlannedEntry,
};
#[doc(hidden)]
pub use rewrite::{
    Changes, check_editable, check_editable_info, clean_name, clean_names, conversion_losses,
    emit_member, encrypted, kept_comment,
};
pub use rewrite::{Loss, Renaming};
#[doc(hidden)]
pub use salvage::salvage_frontend;
#[doc(hidden)]
pub use selection::{Exclusions, Selected};
pub use selection::{ExtractSelected, Matching, MemberSelector, SpecialPermissions};
#[doc(hidden)]
pub use sync::{Leftover, leftovers, remove_leftovers};

/// Synchronous frontend for the same conflict questions used by a worker.
#[doc(hidden)]
pub type ConflictPrompt<'a> =
    dyn FnMut(&Conflict, &mut dyn FnMut() -> Result<Option<Comparison>>) -> Result<Answer> + 'a;

#[doc(hidden)]
pub type RestoreDecision<'a> = dyn FnMut(&Path, &str) + 'a;

/// Asks the user whether to go past a limit (EXT-4, TRUST-2): the member or file, and what passing
/// it means. Yes lifts that limit for the rest of the extraction.
#[doc(hidden)]
pub type LimitPrompt<'a> = dyn FnMut(&Path, &str) -> Result<bool> + 'a;

#[doc(hidden)]
#[derive(Default)]
pub struct ExtractOptions<'a> {
    pub prompt: Option<&'a mut ConflictPrompt<'a>>,
    pub skip_identical: bool,
    pub skip_mac_metadata: bool,
    pub size_hint: Option<u64>,
    pub verify_manifest: bool,
    pub decision: Option<&'a mut RestoreDecision<'a>>,
    /// Used instead of a question when the request's limits ask.
    pub limit_prompt: Option<&'a mut LimitPrompt<'a>>,
    /// Undo everything when the extraction fails or is cancelled, and set this when that is done.
    /// It stays unset where the destination cannot hold an undo journal.
    pub undo: Option<Arc<AtomicBool>>,
    pub before_publish: Option<BeforePublish>,
    /// Which extended attributes and ACLs of a tar to restore. By default, the attributes of the
    /// files' owner and no ACLs.
    pub attributes: Option<crate::tarball::Attributes>,
}

/// Called once, before anything is written where others can see it: with `true` when everything was
/// extracted out of sight, and with `false` when extraction has yet to begin.
#[doc(hidden)]
pub type BeforePublish = Arc<dyn Fn(bool) -> Result<()> + Send + Sync>;

#[doc(hidden)]
#[derive(Default)]
pub struct ExtractSummary {
    pub entries: u64,
    pub bytes: u64,
    pub skipped: usize,
    pub unchanged: usize,
    pub renamed: usize,
    pub backed_up: usize,
    pub left_out: LeftOut,
    /// Salvaged from an archive without checksums, so damaged contents may be among them.
    pub unchecked: bool,
}

/// Extracted entries that had metadata which was not restored.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    pub owner: u64,
    pub special_permissions: u64,
    pub attributes: u64,
}

impl LeftOut {
    fn add(&mut self, entry: &entry::Entry, extras: entry::Extras, set_id: bool) {
        #[cfg(unix)]
        {
            let user = rustix::process::geteuid().as_raw();
            self.owner += u64::from(extras.uid.is_some_and(|uid| uid != u64::from(user)));
        }
        #[cfg(windows)]
        {
            self.owner += u64::from(extras.uid.is_some());
        }
        self.attributes += u64::from(extras.attributes);
        // The mode of a link says nothing: a hard link has that of its file.
        self.special_permissions += u64::from(
            matches!(entry.kind, Kind::File | Kind::Directory)
                && entry.mode & if set_id { 0o1000 } else { 0o7000 } != 0,
        );
    }

    pub(crate) fn limitations(self) -> Vec<Limitation> {
        [
            (Attribute::Owner, self.owner),
            (Attribute::SpecialPermissions, self.special_permissions),
            (Attribute::ExtendedAttributes, self.attributes),
        ]
        .into_iter()
        .filter(|&(_, entries)| entries > 0)
        .map(|(attribute, entries)| Limitation::NotRestored { attribute, entries })
        .collect()
    }
}
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Something for the engine to do.
///
/// # Example
///
/// ```
/// use xc_core::job::{Compress, Request, Test};
///
/// let request = Request::Test(Test { archive: "a.tar.zst".into() });
/// assert!(request.validate().is_ok());
/// assert!(!request.asks_questions() && !request.writes_stdout());
/// // Keep a queue across restarts.
/// let text = serde_json::to_string(&request).unwrap();
/// assert_eq!(serde_json::from_str::<Request>(&text).unwrap(), request);
///
/// // Wrong options are found without touching a file.
/// let request = Request::Compress(Compress {
///     input: "a.log".into(),
///     output: "a.log.gz".into(),
///     format: None,
///     level: Some(77),
///     overwrite: false,
/// });
/// assert!(request.validate().is_err());
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Request {
    /// Identify an archive and what can be done with it.
    Open(Open),
    /// List an archive's members.
    List(List),
    /// Extract an archive.
    Extract(Extract),
    /// Extract an explicit archive selection.
    ExtractSelected(ExtractSelected),
    /// Extract what is left of a damaged archive: every member, or the selected ones. Damaged and
    /// lost members are the result's failed entries; a part of the archive that held unknown ones
    /// is there under the archive's path. `re_root`, `keep_going` and selection by id do not
    /// apply, and what was recovered is kept.
    Salvage(ExtractSelected),
    /// Create an archive.
    Create(Create),
    /// Create an archive from sources with explicit member names.
    CreateMapped(CreateMapped),
    /// Check an archive's integrity.
    Test(Test),
    /// Check selected members of an archive.
    TestSelected(TestSelected),
    /// Change an archive's members.
    Edit(Edit),
    /// Verify an edit and apply it only to the archive revision the caller opened.
    CheckedEdit(CheckedEdit),
    /// Rewrite an archive in another format.
    Convert(Convert),
    /// Compress one stream.
    Compress(Compress),
    /// Decompress one stream.
    Decompress(Decompress),
}

/// Identify an archive's format.
///
/// # Example
///
/// ```
/// use xc_core::archive::Format;
/// use xc_core::codec::Filter;
/// use xc_core::job::{Engine, Open, Outcome, Request};
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let archive = folder.path().join("a");
/// std::fs::write(&archive, zstd::encode_all(&[0; 1024][..], 3)?)?;
/// let result = Engine::new().run(Request::Open(Open { archive }));
/// let Outcome::Opened { format, support, .. } = result.into_outcome()? else {
///     unreachable!("opening gives the format");
/// };
/// assert_eq!(format, Format::Tar(Filter::Zstd));
/// assert!(support.extract.is_available());
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Open {
    /// The archive, or `-` for standard input.
    pub archive: PathBuf,
}

/// List an archive's members.
///
/// # Example
///
/// ```
/// use xc_core::job::{Engine, List, MemberKind, Outcome, Request};
/// use xc_core::stream::tar::TarWriter;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let archive = folder.path().join("a.tar");
/// let mut tar = TarWriter::new(std::fs::File::create(&archive)?);
/// tar.append_bytes("a.txt", b"text")?;
/// tar.finish()?;
///
/// let request = Request::List(List { archive, print_names: false });
/// let Outcome::Listed { members } = Engine::new().run(request).into_outcome()? else {
///     unreachable!("a listing gives its members");
/// };
/// assert_eq!((members[0].size, &members[0].kind), (4, &MemberKind::File));
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {
    /// The archive, or `-` for standard input.
    pub archive: PathBuf,
    /// Also write each member's name to standard output as it is read, one
    /// per line, with a `/` after directories.
    #[serde(default)]
    pub print_names: bool,
}

/// Extract an archive into a directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Extract {
    /// The archive, or `-` for standard input.
    pub archive: PathBuf,
    /// The directory to extract into; created if missing.
    pub destination: PathBuf,
    /// What to do when something already exists where a member goes.
    #[serde(default)]
    pub conflicts: OnConflict,
    /// Leading path components to remove from each member's name.
    #[serde(default)]
    pub strip_components: usize,
    /// Extract only these members, and what is below them, by their names
    /// in the archive. Empty extracts everything.
    #[serde(default)]
    pub members: Vec<PathBuf>,
    /// Go on past a member that cannot be extracted, recording it in the
    /// result's `failed` list, so that the job ends [`Status::Partial`]
    /// rather than failed. Damage to the archive itself still ends the job.
    #[serde(default)]
    pub keep_going: bool,
    /// Limits against archive bombs (EXT-4). Left out of a request, the defaults apply.
    #[serde(default)]
    pub limits: Limits,
}

/// Create an archive from files and directories.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Create {
    /// The archive to write, or `-` for standard output (only through [`run`]).
    pub archive: PathBuf,
    /// Files and directories to archive. Absolute paths are stored without
    /// their leading `/`.
    pub sources: Vec<PathBuf>,
    /// The format; by default, the one the archive's name implies.
    #[serde(default)]
    pub format: Option<Format>,
    /// The compression level; by default, the format's.
    #[serde(default)]
    pub level: Option<u32>,
    /// Replace an existing archive.
    #[serde(default)]
    pub overwrite: bool,
}

/// Verify every archive member or a named compressed stream, writing nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Test {
    /// The archive to read.
    pub archive: PathBuf,
}

/// Verify the payloads of an explicit member selection.
///
/// # Example
///
/// ```
/// use xc_core::job::{Engine, Matching, MemberSelector, Outcome, Request, TestSelected};
/// use xc_core::stream::tar::TarWriter;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let archive = folder.path().join("a.tar");
/// let mut tar = TarWriter::new(std::fs::File::create(&archive)?);
/// tar.append_bytes("docs/a.txt", b"text")?;
/// tar.append_bytes("photo.jpg", b"pixels")?;
/// tar.finish()?;
///
/// let result = Engine::new().run(Request::TestSelected(TestSelected {
///     archive,
///     selection: vec![MemberSelector::Tree("docs".into())],
///     matching: Matching::default(),
/// }));
/// assert_eq!(result.into_outcome()?, Outcome::Tested { entries: 1 });
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestSelected {
    /// The archive to read. Tar supports standard input at `-`.
    pub archive: PathBuf,
    /// Members to verify. IDs refer to positions in archive order.
    #[serde(default)]
    pub selection: Vec<MemberSelector>,
    /// How names are compared, and what to leave out.
    #[serde(default)]
    pub matching: Matching,
}

impl TestSelected {
    fn selectors(&self) -> Result<selection::Selectors> {
        selection::Selectors::new(&[], &self.selection, &self.matching)
    }
}

/// Change an archive's members: remove some, give some new names, and add files, in this order. The
/// archive is written again beside the old one, which it replaces only when everything went well.
///
/// Tar, ZIP and 7z can be changed, also inside age: whoever could open the archive can open the new
/// one, and a manifest inside is kept up to date. It takes the key
/// ([`with_identities`](crate::envelope::with_identities)) or the passphrase
/// ([`Engine::start_with_password`]). A ZIP or 7z with a password of its own is refused. So is an
/// archive with a manifest in or beside it, which `xc add`, `rm` and `mv` keep up to date.
///
/// # Example
///
/// ```
/// use xc_core::browse::ArchiveIndex;
/// use xc_core::job::{Edit, Engine, Renaming, Request};
/// use xc_core::stream::tar::TarWriter;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let archive = folder.path().join("a.tar");
/// let mut tar = TarWriter::new(std::fs::File::create(&archive)?);
/// tar.append_bytes("old.txt", b"text")?;
/// tar.append_bytes("unwanted.txt", b"text")?;
/// tar.finish()?;
///
/// let result = Engine::new().run(Request::Edit(Edit {
///     archive: archive.clone(),
///     add: vec![],
///     add_as: vec![],
///     remove: vec!["unwanted.txt".into()],
///     rename: vec![Renaming { from: "old.txt".into(), to: "new.txt".into() }],
///     comment: None,
///     verify: true,
/// }));
/// result.into_outcome()?;
/// let index = ArchiveIndex::open(&archive)?;
/// assert_eq!(index.entries().map(|entry| entry.name).collect::<Vec<_>>(), ["new.txt"]);
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    /// The archive to change.
    pub archive: PathBuf,
    /// Files and directories to add under their own names. A member with the same name is replaced.
    #[serde(default)]
    pub add: Vec<PathBuf>,
    /// Files and directories to add under other names.
    #[serde(default)]
    pub add_as: Vec<SourceMapping>,
    /// Members to remove, each with everything below it.
    #[serde(default)]
    pub remove: Vec<PathBuf>,
    /// Members to rename or move.
    #[serde(default)]
    pub rename: Vec<Renaming>,
    /// The new comment of a ZIP archive. An empty one takes it away, and by default it stays.
    #[serde(default)]
    pub comment: Option<String>,
    /// Read the new archive back before it replaces the old one. See [`CreateEncoding::verify`].
    #[serde(default)]
    pub verify: bool,
}

/// An edit bound to the original file's identity and revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedEdit {
    /// The changes to apply.
    pub edit: Edit,
    original: crate::browse::source::EditRevision,
}

/// Rewrite an archive in another format.
///
/// # Example
///
/// ```
/// use xc_core::archive::Format;
/// use xc_core::codec::Filter;
/// use xc_core::job::{Convert, Engine, Limitation, Outcome, Request};
/// use xc_core::stream::tar::TarWriter;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let archive = folder.path().join("a.tar");
/// let mut tar = TarWriter::new(std::fs::File::create(&archive)?);
/// tar.append_bytes("a.txt", b"text")?;
/// tar.finish()?;
///
/// let result = Engine::new().run(Request::Convert(Convert {
///     archive,
///     output: folder.path().join("a.tar.gz"),
///     format: None, // from the extension
///     level: Some(9),
///     overwrite: false,
///     rar: None,
/// }));
/// // What the new format has no place for.
/// for limitation in &result.limitations {
///     if let Limitation::NotCopied { loss, entries } = limitation {
///         println!("{} ({entries} entries)", loss.message());
///     }
/// }
/// let format = Format::Tar(Filter::Gzip);
/// assert_eq!(result.into_outcome()?, Outcome::Converted { format, entries: 1 });
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Convert {
    /// The archive to read.
    pub archive: PathBuf,
    /// The archive to write.
    pub output: PathBuf,
    /// The output's format; by default, the one its name implies.
    #[serde(default)]
    pub format: Option<Format>,
    #[serde(default)]
    /// The compression level; by default, the format's.
    pub level: Option<u32>,
    #[serde(default)]
    /// Replace an existing output.
    pub overwrite: bool,
    /// The RARLAB `rar` that writes a RAR archive. By default the one on `PATH`.
    #[serde(default)]
    pub rar: Option<PathBuf>,
}

/// Compress one stream without wrapping it in an archive.
///
/// # Example
///
/// ```
/// use xc_core::codec::Filter;
/// use xc_core::job::{Compress, Decompress, Engine, Outcome, Request};
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let log = folder.path().join("a.log");
/// std::fs::write(&log, "a line\n".repeat(1000))?;
/// let engine = Engine::new();
/// let compressed = folder.path().join("a.log.zst");
/// let result = engine.run(Request::Compress(Compress {
///     input: log.clone(),
///     output: compressed.clone(),
///     format: None, // from the extension
///     level: None,
///     overwrite: false,
/// }));
/// assert!(result.ratio.unwrap() < 0.1);
///
/// let result = engine.run(Request::Decompress(Decompress {
///     input: compressed,
///     output: folder.path().join("back.log"),
///     overwrite: false,
/// }));
/// assert_eq!(result.into_outcome()?, Outcome::Decompressed { format: Filter::Zstd });
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compress {
    /// The file to compress, or `-` for standard input.
    pub input: PathBuf,
    /// The compressed file, or `-` for standard output (only through [`run`]).
    pub output: PathBuf,
    /// The codec; by default, the one the output's name implies.
    #[serde(default)]
    pub format: Option<Filter>,
    #[serde(default)]
    /// The compression level; by default, the codec's.
    pub level: Option<u32>,
    #[serde(default)]
    /// Replace an existing output.
    pub overwrite: bool,
}

/// Decompress one stream, detecting the codec from its contents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decompress {
    /// The compressed file, or `-` for standard input.
    pub input: PathBuf,
    /// The decompressed file, or `-` for standard output (only through
    /// [`run`]).
    pub output: PathBuf,
    #[serde(default)]
    /// Replace an existing output.
    pub overwrite: bool,
}

/// A member, as a listing reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// The member's name in the archive.
    pub path: PathBuf,
    /// What the member is.
    pub kind: MemberKind,
    /// Its size in bytes; zero for anything but a file.
    pub size: u64,
    /// Its permission bits.
    pub mode: u32,
    /// When it was last modified, when the archive says so.
    #[serde(default)]
    pub modified: Option<questions::Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
/// What a [`Member`] is.
pub enum MemberKind {
    /// A regular file.
    File,
    /// A directory.
    Directory,
    /// A symbolic link.
    Symlink {
        /// Where the link points.
        target: PathBuf,
    },
    /// Another name for an earlier member.
    Hardlink {
        /// The earlier member's name.
        target: PathBuf,
    },
    /// A device, FIFO or other entry xc does not extract.
    Other,
}

impl From<&Kind> for MemberKind {
    fn from(kind: &Kind) -> Self {
        match kind {
            Kind::File => Self::File,
            Kind::Directory => Self::Directory,
            Kind::Symlink(target) => Self::Symlink {
                target: target.clone(),
            },
            Kind::Hardlink(target) => Self::Hardlink {
                target: target.clone(),
            },
            Kind::Unsupported => Self::Other,
        }
    }
}

/// What a successful job did. API-7 extends it into a full result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Outcome {
    /// The archive's format, and what can be done with it
    /// ([`capabilities::of_archive`]).
    Opened {
        /// The format, from the archive's contents.
        format: Format,
        /// Whether the archive is a regular file.
        seekable: bool,
        /// What can be done with it.
        support: Box<Support>,
    },
    /// The archive was listed.
    Listed {
        /// Every member, in archive order.
        members: Vec<Member>,
    },
    /// The archive was extracted.
    Extracted {
        /// Members extracted.
        entries: u64,
    },
    /// The archive was created.
    Created {
        /// The format written.
        format: Format,
    },
    /// The requested archive members were read and their checksums matched.
    Tested {
        /// Members checked.
        entries: u64,
    },
    /// The archive was rewritten.
    Converted {
        /// The format written.
        format: Format,
        /// Members read from the original.
        entries: u64,
    },
    /// The archive's members were changed.
    Edited {
        /// The archive's format.
        format: Format,
        /// Members it has now.
        entries: u64,
    },
    /// The stream was compressed.
    Compressed {
        /// The codec used.
        format: Filter,
    },
    /// The stream was decompressed.
    Decompressed {
        /// The codec detected.
        format: Filter,
    },
}

impl Request {
    /// Check the request without touching the filesystem. [`Engine::start`]
    /// does this before it starts a job.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Create(create) => {
                if create.sources.is_empty() {
                    return Err(Error::invalid_request("no archive inputs"));
                }
                archive_format(create.format, &create.archive)?.check_create(create.level)
            }
            Self::CreateMapped(create) => create.validate(),
            Self::Convert(convert) => {
                archive_format(convert.format, &convert.output)?.check_create(convert.level)
            }
            Self::Compress(compress) => {
                let filter = stream_format(compress.format, &compress.output)?;
                filter.check_available()?;
                filter.check_level(compress.level)
            }
            Self::ExtractSelected(request) => request.validate(),
            Self::TestSelected(request) => request.selectors().map(drop),
            Self::Edit(edit) => edit.validate(),
            Self::CheckedEdit(edit) => edit.validate(),
            Self::Open(_)
            | Self::List(_)
            | Self::Extract(_)
            | Self::Salvage(_)
            | Self::Test(_)
            | Self::Decompress(_) => Ok(()),
        }
    }
}

impl Request {
    /// Whether the job may ask its caller questions, which only a job
    /// started with [`Engine::start`] can answer.
    pub fn asks_questions(&self) -> bool {
        match self {
            Self::Extract(extract) => extract.conflicts == OnConflict::Ask,
            Self::ExtractSelected(request) | Self::Salvage(request) => {
                request.extract.conflicts == OnConflict::Ask
                    || request.special_permissions == SpecialPermissions::Ask
            }
            Self::CreateMapped(create) => create.asks_questions(),
            _ => false,
        }
    }

    /// The encoding that the caller chose for the archive's names.
    fn name_encoding(&self) -> Option<Encoding> {
        match self {
            Self::ExtractSelected(request) | Self::Salvage(request) => request.matching.encoding,
            Self::TestSelected(request) => request.matching.encoding,
            _ => None,
        }
    }

    /// Whether the job writes to standard output: a path of `-` for its
    /// output, or a listing printed as it reads.
    pub fn writes_stdout(&self) -> bool {
        let dash = |path: &Path| path == Path::new("-");
        match self {
            Self::List(list) => list.print_names,
            Self::Create(create) => dash(&create.archive),
            Self::CreateMapped(create) => dash(&create.archive),
            Self::Convert(convert) => dash(&convert.output),
            Self::Compress(compress) => dash(&compress.output),
            Self::Decompress(decompress) => dash(&decompress.output),
            Self::Open(_)
            | Self::Extract(_)
            | Self::ExtractSelected(_)
            | Self::Salvage(_)
            | Self::Test(_)
            | Self::TestSelected(_)
            | Self::Edit(_)
            | Self::CheckedEdit(_) => false,
        }
    }
}

fn archive_format(format: Option<Format>, path: &Path) -> Result<Format> {
    format.or_else(|| Format::from_path(path)).ok_or_else(|| {
        Error::invalid_request(
            "unknown archive suffix; specify --format or use xc compress for a raw stream",
        )
    })
}

fn stream_format(format: Option<Filter>, path: &Path) -> Result<Filter> {
    format
        .or_else(|| Filter::from_suffix(path))
        .filter(|filter| *filter != Filter::None)
        .ok_or_else(|| Error::invalid_request("unknown compression suffix; specify --format"))
}

/// Standard output as a job sees it. A job writes there for a path of `-`.
pub struct Stdout<'a> {
    /// Where the bytes go.
    pub writer: &'a mut dyn Write,
    /// The device and inode behind it, when it is a file, so that a job
    /// does not archive its own output.
    pub file: Option<(u64, u64)>,
}

pub(crate) const NO_ANSWERS: &str =
    "this request asks questions, which only a job started with Engine::start can answer";

pub(crate) const NO_STDOUT: &str =
    "this job has no standard output; give a file, or run it with job::run";

/// Where a job writes `path`: standard output for `-`, when the caller gave
/// it one.
fn sink<'s>(stdout: &'s mut Option<&mut Stdout<'_>>, path: &'s Path) -> Result<Sink<'s>> {
    if path != Path::new("-") {
        return Ok(Sink::File(path));
    }
    let stdout = stdout
        .as_deref_mut()
        .ok_or_else(|| Error::invalid_request(NO_STDOUT))?;
    Ok(Sink::Stream {
        writer: &mut *stdout.writer,
        file: stdout.file,
    })
}

/// Run `request` on the current thread, reporting to `progress`. Cancel it
/// with the token current on this thread ([`cancel::scope`]). `stdout` is
/// where the job writes for a path of `-`; without it such a request fails.
/// `run` validates the request first.
///
/// # Example
///
/// ```
/// use xc_core::job::{self, Create, Request, Stdout};
/// use xc_core::progress::Progress;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// std::fs::write(folder.path().join("a.txt"), "text")?;
/// // The archive goes to a stream of the caller's, such as a socket.
/// let mut stream = Vec::new();
/// let request = Request::Create(Create {
///     archive: "-".into(),
///     sources: vec![folder.path().join("a.txt")],
///     format: None,
///     level: None,
///     overwrite: false,
/// });
/// let mut stdout = Stdout { writer: &mut stream, file: None };
/// job::run(&request, Some(&mut stdout), &Progress::default())?;
/// assert_eq!(stream.len() % 512, 0);
/// # Ok(())
/// # }
/// ```
pub fn run(
    request: &Request,
    stdout: Option<&mut Stdout<'_>>,
    progress: &Progress,
) -> Result<Outcome> {
    if request.asks_questions() {
        return Err(Error::invalid_request(NO_ANSWERS));
    }
    let mut ledger = Ledger::default();
    let outcome = run_recording(request, stdout, progress, None, &mut ledger)?;
    if !ledger.failed.is_empty() {
        return Err(partial_error(&ledger.failed));
    }
    Ok(outcome)
}

/// The damage an integrity test found.
#[doc(hidden)]
#[derive(Default)]
pub struct Damage {
    /// One report for each damaged member, in the order they were read.
    pub members: Vec<EntryReport>,
    /// The archive could not be read to its end, so some members were not checked.
    pub incomplete: bool,
}

/// Run an integrity test and report every damaged member. The error is the first one's.
#[doc(hidden)]
pub fn run_test(
    request: &Request,
    stdout: Option<&mut Stdout<'_>>,
    progress: &Progress,
) -> (Result<Outcome>, Damage) {
    let mut ledger = Ledger::default();
    let outcome = run_recording(request, stdout, progress, None, &mut ledger);
    let damage = Damage {
        members: ledger.failed,
        incomplete: ledger.stopped,
    };
    (outcome, damage)
}

/// Extract from the same open file that a caller already inspected. The
/// file starts at the beginning of the archive, and `request.archive` is
/// its name for diagnostics. Counts restored entries, not stripped paths.
#[doc(hidden)]
pub fn extract_frontend(
    request: &Extract,
    file: Option<File>,
    progress: &Progress,
    options: ExtractOptions<'_>,
) -> Result<ExtractSummary> {
    if request.conflicts == OnConflict::Ask && options.prompt.is_none() {
        return Err(Error::invalid_request(NO_ANSWERS));
    }
    let mut ledger = Ledger::default();
    let entries = extract_into(
        (&request.archive, file),
        &request.destination,
        Selection {
            report_restored: true,
            undoable: options.undo.is_some(),
            ..request.into()
        },
        progress,
        None,
        Some(options),
        &mut ledger,
    )?;
    if ledger.failed.is_empty() {
        Ok(ledger.summary(entries))
    } else {
        Err(partial_error(&ledger.failed))
    }
}

/// Prepare an indexed selection before the CLI chooses where to extract it.
#[doc(hidden)]
pub fn prepare_selection(request: &ExtractSelected, progress: &Progress) -> Result<Selected> {
    Selected::open(request, progress)
}

/// Like [`prepare_selection`], for an archive that is already open.
#[doc(hidden)]
pub fn prepare_opened_selection(
    index: crate::browse::ArchiveIndex,
    request: &ExtractSelected,
) -> Result<Selected> {
    Selected::for_members(Arc::new(index), request)
}

/// Stage members from the supplied index, preserving their archive paths.
/// Limits count archive entries and the logical size of each regular file
/// written, including copies of targets outside the selection. The caller
/// owns the destination and cleans it up if staging fails or is cancelled.
///
/// # Example
///
/// ```
/// use std::sync::Arc;
/// use xc_core::browse::ArchiveIndex;
/// use xc_core::job::stage_selection;
/// use xc_core::stream::tar::TarWriter;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let path = folder.path().join("a.tar");
/// let mut tar = TarWriter::new(std::fs::File::create(&path)?);
/// tar.append_bytes("docs/a.txt", b"text")?;
/// tar.append_bytes("docs/b.txt", b"text")?;
/// tar.finish()?;
///
/// // The files to drag from an archive's window to another program.
/// let index = Arc::new(ArchiveIndex::open(&path)?);
/// let dragged = vec![index.entries().last().unwrap().id];
/// let staging = tempfile::tempdir()?;
/// stage_selection(index, dragged, staging.path(), 1000, 1 << 30)?;
/// assert!(staging.path().join("docs/b.txt").exists());
/// assert!(!staging.path().join("docs/a.txt").exists());
/// # Ok(())
/// # }
/// ```
pub fn stage_selection(
    index: Arc<crate::browse::ArchiveIndex>,
    members: Vec<crate::browse::EntryId>,
    destination: &Path,
    max_entries: u64,
    max_bytes: u64,
) -> Result<u64> {
    let request = ExtractSelected {
        extract: Extract {
            archive: index.path().to_owned(),
            destination: destination.to_owned(),
            members: Vec::new(),
            strip_components: 0,
            keep_going: false,
            conflicts: OnConflict::Fail,
            limits: Default::default(),
        },
        selection: members.into_iter().map(MemberSelector::Id).collect(),
        re_root: false,
        flatten: false,
        special_permissions: Default::default(),
        matching: Matching::default(),
    };
    let selected = Selected::for_members(index, &request)?;
    selected.check_limits(max_entries, max_bytes)?;
    restore_selection(
        &request.extract,
        &selected,
        &Progress::default(),
        None,
        None,
        true,
        &mut Ledger::default(),
        None,
    )
}

/// What an extraction by the CLI would do, and the first error that would stop it: a refused member
/// or a limit. `here` chooses the destination as [`Engine::plan_here`] does. `skip_mac_metadata`
/// counts for ZIPs only. Nothing is written.
#[doc(hidden)]
pub fn preview_extraction(
    request: Request,
    here: bool,
    skip_mac_metadata: bool,
) -> Result<(ExtractPreview, Option<Error>)> {
    let publication = ExtractPublication::PerFile;
    ExtractPlan::prepare(request, here, publication, skip_mac_metadata)
        .map(ExtractPlan::into_preview)
}

/// Restore an indexed selection with the CLI's synchronous conflict prompts.
#[doc(hidden)]
pub fn extract_selected_frontend(
    request: &Extract,
    selected: &Selected,
    progress: &Progress,
    options: ExtractOptions<'_>,
) -> Result<ExtractSummary> {
    if request.conflicts == OnConflict::Ask && options.prompt.is_none() {
        return Err(Error::invalid_request(NO_ANSWERS));
    }
    let mut ledger = Ledger::default();
    let entries = restore_selection(
        request,
        selected,
        progress,
        None,
        Some(options),
        false,
        &mut ledger,
        None,
    )?;
    if ledger.failed.is_empty() {
        Ok(ledger.summary(entries))
    } else {
        Err(partial_error(&ledger.failed))
    }
}

#[allow(clippy::too_many_arguments)]
fn restore_selection(
    request: &Extract,
    selected: &Selected,
    progress: &Progress,
    asker: Option<&Asker>,
    mut frontend: Option<ExtractOptions<'_>>,
    bounded: bool,
    ledger: &mut Ledger,
    publication: Option<ExtractPublication>,
) -> Result<u64> {
    let skip_mac_metadata = frontend
        .as_ref()
        .is_some_and(|options| options.skip_mac_metadata);
    let verify_manifest = frontend
        .as_ref()
        .is_some_and(|options| options.verify_manifest);
    if let Some(options) = &mut frontend {
        // The indexed visitor sees original names before they are re-rooted.
        options.skip_mac_metadata = false;
    }
    selected.authenticate(skip_mac_metadata)?;
    let selection = Selection {
        conflicts: request.conflicts,
        keep_going: request.keep_going,
        report_restored: true,
        limits: request.limits,
        publication,
        special_permissions: selected.special_permissions,
        // The caller of a bounded one cleans up its own destination.
        undoable: frontend
            .as_ref()
            .map_or(!bounded && !request.keep_going, |options| {
                options.undo.is_some()
            }),
        ..Selection::default()
    };
    restore_entries(
        &request.destination,
        selection,
        progress,
        asker,
        frontend,
        (
            archive_size(&request.archive, None),
            Mark::read(&request.archive, None)?,
            identity(platform::metadata(&request.archive)),
        ),
        ledger,
        |visit| {
            selected.read(
                progress,
                skip_mac_metadata,
                verify_manifest,
                &mut |entry, data| {
                    if bounded && matches!(entry.kind, Kind::File) {
                        visit(
                            entry,
                            &mut selection::BoundedContent {
                                input: data,
                                size: entry.size,
                            },
                        )
                    } else {
                        visit(entry, data)
                    }
                },
            )
        },
    )
}

/// Fully decode a raw compressed file before settling destination conflicts.
/// The same restore policies then apply as for a one-member archive.
#[doc(hidden)]
pub fn extract_raw_frontend(
    request: &Extract,
    output: &Path,
    file: File,
    progress: &Progress,
    mut options: ExtractOptions<'_>,
) -> Result<ExtractSummary> {
    if request.conflicts == OnConflict::Ask && options.prompt.is_none() {
        return Err(Error::invalid_request(NO_ANSWERS));
    }
    let mut stage = tempfile::tempfile().context("staging a compressed file for extraction")?;
    // EXT-4: the decoded size is known only once it is staged, so cap the staging itself.
    let compressed = file.metadata().ok().map(|m| m.len());
    let mark = Mark::read(&request.archive, Some(&file))?;
    let identity = identity(platform::file_metadata(&file));
    let allowance = limits::Budget::stream_allowance(request.limits, compressed);
    let decode = Decompress {
        input: request.archive.clone(),
        output: "-".into(),
        overwrite: false,
    };
    {
        let mut prompt = options
            .limit_prompt
            .as_deref_mut()
            .filter(|_| request.limits.ask);
        let mut ask = |message: &str| match prompt.as_deref_mut() {
            Some(prompt) => prompt(&request.archive, message),
            None => Ok(false),
        };
        let mut capped = limits::Capped::new(&mut stage, allowance, Some(&mut ask));
        let mut stdout = Stdout {
            writer: &mut capped,
            file: None,
        };
        decompress_stream(
            &decode,
            Some(file),
            &mut Some(&mut stdout),
            progress,
            (None, None),
        )
        .map_err(|error| limits::capped_error(error, request.limits, compressed))?;
    }
    let entry = entry::Entry {
        path: PathBuf::from(
            output
                .file_name()
                .ok_or_else(|| Error::invalid_request("missing output file name"))?,
        ),
        kind: Kind::File,
        size: stage.metadata()?.len(),
        mode: 0o600,
        mtime: None,
    };
    stage.rewind()?;
    let mut selection = Selection::from(request);
    if allowance.is_some_and(|allowance| entry.size > allowance) {
        // The user let the decode go past the stream's limits: don't ask about them again.
        let limits = &mut selection.limits;
        (limits.ratio, limits.total_bytes, limits.member_bytes) = (None, None, None);
    }
    let mut ledger = Ledger::default();
    let entries = restore_entries(
        crate::parent_of(output),
        selection,
        progress,
        None,
        Some(options),
        (compressed, mark, identity),
        &mut ledger,
        |visit| {
            let mut reader: &mut dyn Read = &mut stage;
            visit(&entry, &mut reader)
        },
    )?;
    Ok(ledger.summary(entries))
}

/// Decompress an open stream file into a named output, using the same
/// atomic publication rules as the decompress job.
#[doc(hidden)]
pub fn decompress_opened(request: &Decompress, file: File, progress: &Progress) -> Result<Filter> {
    decompress_stream(request, Some(file), &mut None, progress, (None, None))
}

/// As [`decompress_opened`], for `xc extract` of a raw compressed file: the output may not pass
/// `limits` (EXT-4), counting the ratio against the compressed file's size.
#[doc(hidden)]
pub fn decompress_opened_within(
    request: &Decompress,
    file: File,
    progress: &Progress,
    limits: Limits,
    prompt: Option<&mut LimitPrompt<'_>>,
) -> Result<Filter> {
    let compressed = file.metadata().ok().map(|m| m.len());
    let allowance = limits::Budget::stream_allowance(limits, compressed);
    let mut prompt = prompt.filter(|_| limits.ask);
    let mut ask = |message: &str| match prompt.as_deref_mut() {
        Some(prompt) => prompt(&request.input, message),
        None => Ok(false),
    };
    decompress_stream(
        request,
        Some(file),
        &mut None,
        progress,
        (allowance, Some(&mut ask)),
    )
    .map_err(|error| limits::capped_error(error, limits, compressed))
}

/// EXT-4, TRUST-2: whether the user lets the extraction go past the limit `error` names. Only asks
/// when the limits say to; a question nobody answers keeps the limit.
fn allow_past_limit(
    error: &Error,
    member: &Path,
    frontend: Option<&mut ExtractOptions<'_>>,
    asker: Option<&Asker>,
    ask: bool,
) -> Result<bool> {
    if !ask {
        return Ok(false);
    }
    let message = error.to_string();
    if let Some(prompt) = frontend.and_then(|options| options.limit_prompt.as_deref_mut()) {
        return prompt(member, &message);
    }
    let Some(asker) = asker else {
        return Ok(false);
    };
    let question = questions::QuestionKind::Confirmation {
        action: questions::Action::ExceedLimit,
        path: member.to_owned(),
        message,
    };
    Ok(matches!(
        asker.ask(question)?,
        Some(Answer::Confirm { yes: true })
    ))
}

/// What a job records about its entries and outputs as it runs.
#[derive(Default)]
struct Ledger {
    written: Vec<PathBuf>,
    skipped: Vec<EntryReport>,
    failed: Vec<EntryReport>,
    /// A test ended before it reached every member.
    stopped: bool,
    unchanged: usize,
    renamed: usize,
    backed_up: usize,
    restored_bytes: u64,
    left_out: LeftOut,
    unchecked: bool,
    /// What writing an archive again did not carry over.
    losses: Vec<Limitation>,
}

impl Ledger {
    fn summary(&self, entries: u64) -> ExtractSummary {
        ExtractSummary {
            entries,
            bytes: self.restored_bytes,
            skipped: self.skipped.len(),
            unchanged: self.unchanged,
            renamed: self.renamed,
            backed_up: self.backed_up,
            left_out: self.left_out,
            unchecked: self.unchecked,
        }
    }

    fn wrote(&mut self, path: &Path) {
        if path != Path::new("-") {
            self.written.push(path.to_owned());
        }
    }
}

fn run_recording(
    request: &Request,
    stdout: Option<&mut Stdout<'_>>,
    progress: &Progress,
    asker: Option<&Asker>,
    ledger: &mut Ledger,
) -> Result<Outcome> {
    with_name_encoding(request.name_encoding(), || {
        run_request(request, stdout, progress, asker, ledger)
    })
}

fn run_request(
    request: &Request,
    mut stdout: Option<&mut Stdout<'_>>,
    progress: &Progress,
    asker: Option<&Asker>,
    ledger: &mut Ledger,
) -> Result<Outcome> {
    request.validate()?;
    match request {
        Request::Open(open) => {
            let opened = capabilities::of_archive(&open.archive)?;
            Ok(Outcome::Opened {
                format: opened.format,
                seekable: opened.seekable,
                support: Box::new(opened.support),
            })
        }
        Request::List(list) => {
            let mut members = Vec::new();
            let mut names = match (list.print_names, stdout) {
                (false, _) => None,
                (true, Some(stdout)) => Some(stdout),
                (true, None) => return Err(Error::invalid_request(NO_STDOUT)),
            };
            read_headers(&list.archive, progress, |entry| {
                if let Some(stdout) = names.as_deref_mut() {
                    entry::write_name(
                        &mut *stdout.writer,
                        &entry.path,
                        matches!(entry.kind, Kind::Directory),
                    )?;
                }
                members.push(Member {
                    path: entry.path.clone(),
                    kind: MemberKind::from(&entry.kind),
                    size: entry.size,
                    mode: entry.mode,
                    modified: entry.mtime.map(Into::into),
                });
                Ok(())
            })?;
            if let Some(stdout) = names {
                stdout.writer.flush()?;
            }
            Ok(Outcome::Listed { members })
        }
        Request::Extract(extract) => {
            let entries = extract_into(
                (&extract.archive, None),
                &extract.destination,
                extract.into(),
                progress,
                asker,
                None,
                ledger,
            )?;
            Ok(Outcome::Extracted { entries })
        }
        Request::Salvage(request) => {
            let entries = salvage::run(request, progress, asker, None, ledger)?;
            Ok(Outcome::Extracted { entries })
        }
        Request::ExtractSelected(request) => {
            let selected = Selected::open(request, progress)?;
            let entries = restore_selection(
                &request.extract,
                &selected,
                progress,
                asker,
                None,
                false,
                ledger,
                None,
            )?;
            Ok(Outcome::Extracted { entries })
        }
        Request::Test(test) => {
            let entries =
                if archive::test_named_stream(&test.archive, progress).map_err(|error| {
                    ledger.stopped = true;
                    error.in_archive(&test.archive)
                })? {
                    1
                } else {
                    test_members(&test.archive, &selection::Selectors::ALL, progress, ledger)?
                };
            Ok(Outcome::Tested { entries })
        }
        Request::TestSelected(test) => {
            let selectors = test.selectors()?;
            let entries = test_members(&test.archive, &selectors, progress, ledger)?;
            Ok(Outcome::Tested { entries })
        }
        Request::Create(create) => {
            let format = archive_format(create.format, &create.archive)?;
            let roots = tarball::source_roots(create.sources.iter().cloned())?;
            format.create(
                sink(&mut stdout, &create.archive)?,
                create.level,
                roots,
                create.overwrite,
                progress,
            )?;
            ledger.wrote(&create.archive);
            Ok(Outcome::Created { format })
        }
        Request::CreateMapped(create) => create.run(&mut stdout, progress, asker, ledger),
        Request::Convert(convert) => convert.run(&mut stdout, progress, ledger),
        Request::Compress(compress) => {
            let format = stream_format(compress.format, &compress.output)?;
            compress_stream(compress, format, &mut stdout, progress)?;
            ledger.wrote(&compress.output);
            Ok(Outcome::Compressed { format })
        }
        Request::Decompress(decompress) => {
            let format = decompress_stream(decompress, None, &mut stdout, progress, (None, None))?;
            ledger.wrote(&decompress.output);
            Ok(Outcome::Decompressed { format })
        }
        Request::Edit(edit) => edit.run(None, progress, ledger),
        Request::CheckedEdit(edit) => edit.edit.run(Some(edit.original), progress, ledger),
    }
}

/// Check that every member, or the selected ones, decodes in full. A damaged member goes into
/// `ledger.failed` and the check goes on; the error is the first one's.
fn test_members(
    archive: &Path,
    selectors: &selection::Selectors,
    progress: &Progress,
    ledger: &mut Ledger,
) -> Result<u64> {
    let input = if selectors.is_all()
        && crate::archive_secret::can_ask()
        && archive != Path::new("-")
        && fs::metadata(archive).is_ok_and(|meta| meta.is_file())
    {
        let file =
            crate::browse::volumes::open(archive).map_err(|error| error.in_archive(archive))?;
        authenticate_test_archive(archive, &file)?;
        Some(file)
    } else {
        None
    };
    let mut position = 0;
    let mut checked = 0;
    let mut first_error = None;
    let mut matched = selectors.unmatched();
    // The members the reader reached, in case it stops at a damaged one. Paths can repeat.
    let mut reached = std::collections::HashMap::<PathBuf, u32>::new();
    let indexed_zip =
        selectors.by_id() && zip_file(archive).map_err(|error| error.in_archive(archive))?;
    let resumable = !indexed_zip && zip_file(archive).unwrap_or(false);
    let mut include = |entry: &entry::Entry| {
        if selectors.is_all() {
            return true;
        }
        let id = crate::browse::EntryId(position);
        position += 1;
        let normalized = entry::stripped(&entry.path, 0).ok().flatten();
        let path = normalized.as_deref().unwrap_or(&entry.path);
        selectors.matches(id, path, &mut matched)
    };
    let failed = &mut ledger.failed;
    let mut check = |entry: &entry::Entry, data: &mut dyn Read| {
        progress.file(&entry.path, Some(entry.size));
        let read = (|| -> Result<()> {
            let count = crate::copy(data, &mut io::sink())?;
            if matches!(entry.kind, Kind::File) && count != entry.size {
                return Err(Error::corrupt("member did not decode to its declared size"));
            }
            Ok(())
        })();
        let Err(error) = read else {
            checked += 1;
            progress.file_done();
            return Ok(());
        };
        let error = error
            .context(format!("archive member {}", entry.path.display()))
            .in_archive(archive)
            .at_member(&entry.path);
        if error.is_cancelled() {
            progress.file_skipped();
            return Err(error);
        }
        progress.file_failed();
        failed.push(EntryReport {
            path: entry.path.clone(),
            reason: ErrorReport::from(&error),
        });
        // Only damage is particular to a member. A wrong password or a failing disk is not.
        if !matches!(
            error.kind(),
            crate::ErrorKind::Corrupt { .. } | crate::ErrorKind::Truncated
        ) {
            return Err(error);
        }
        first_error.get_or_insert(error);
        Ok(())
    };
    let mut result = visit_test_source(
        archive,
        input,
        progress,
        indexed_zip,
        |entry| {
            if resumable {
                *reached.entry(entry.path.clone()).or_default() += 1;
            }
            include(entry)
        },
        |entry, mut data| check(entry, &mut data),
    );
    // libarchive gives up on the whole ZIP when a member's compressed data is damaged. Each of
    // the others can still be read on its own.
    if resumable
        && !reached.is_empty()
        && result.as_ref().is_err_and(|error| {
            matches!(
                error.kind(),
                crate::ErrorKind::Corrupt { .. } | crate::ErrorKind::Truncated
            )
        })
        && let Ok(index) = crate::browse::ArchiveIndex::open(archive)
    {
        result = visit_index(
            &index,
            |entry| match reached.get_mut(&entry.path) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => include(entry),
            },
            |entry, mut data| check(entry, &mut data),
        );
    }
    if let Err(error) = result {
        // A stream that breaks inside a member fails again when the visit goes on.
        let error = first_error
            .filter(|_| {
                matches!(
                    error.kind(),
                    crate::ErrorKind::Corrupt { .. } | crate::ErrorKind::Truncated
                )
            })
            .unwrap_or_else(|| error.in_archive(archive));
        if let Some(member) = error.member()
            && !error.is_cancelled()
            && ledger.failed.is_empty()
        {
            progress.file(member, None);
            progress.file_failed();
            ledger.failed.push(EntryReport {
                path: member.to_owned(),
                reason: ErrorReport::from(&error),
            });
        }
        ledger.stopped = true;
        return Err(error);
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    selectors
        .check(&matched)
        .map_err(|error| error.in_archive(archive))?;
    progress.finish();
    Ok(checked)
}

fn zip_file(path: &Path) -> Result<bool> {
    use crate::platform::FileReadAt;
    if path == Path::new("-") || !fs::metadata(path)?.is_file() {
        return Ok(false);
    }
    let mut signature = [0; 8];
    let file = File::open(path)?;
    let count = file.read_at(&mut signature, 0)?;
    Ok(Format::detect(&signature[..count]) == Format::Zip)
}

fn visit_test_source(
    path: &Path,
    file: Option<File>,
    progress: &Progress,
    indexed_zip: bool,
    include: impl FnMut(&entry::Entry) -> bool,
    visit: impl FnMut(&entry::Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    if !indexed_zip {
        return archive::visit_integrity(path, file, progress, true, include, visit);
    }

    // ZIP entry IDs identify central-directory positions. Local headers
    // need not occur in that same order.
    progress.phase(Phase::Scanning);
    let index = crate::browse::ArchiveIndex::open(path)?;
    progress.begin(None, Phase::Reading);
    visit_index(&index, include, visit)
}

/// Visit members one at a time through an index, each read on its own.
pub(crate) fn visit_index(
    index: &crate::browse::ArchiveIndex,
    mut include: impl FnMut(&entry::Entry) -> bool,
    mut visit: impl FnMut(&entry::Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    for info in index.entries() {
        crate::check_interrupt()?;
        let entry = index.extraction_entry(&info);
        if !include(&entry) {
            continue;
        }
        if !matches!(entry.kind, Kind::File) {
            let mut data: &mut dyn Read = &mut io::empty();
            visit(&entry, &mut data)?;
            continue;
        }
        match index.read(info.id) {
            Ok(mut reader) => {
                let mut data: &mut dyn Read = &mut reader;
                visit(&entry, &mut data)?;
            }
            Err(error) => {
                let mut failed = archive::FailedRead(Some(error));
                let mut data: &mut dyn Read = &mut failed;
                visit(&entry, &mut data)?;
            }
        }
    }
    Ok(())
}

/// Visit every member's header, reporting one entry per member. Contents are skipped: the names
/// in a ZIP are readable without its password.
fn read_headers(
    archive: &Path,
    progress: &Progress,
    mut visitor: impl FnMut(&entry::Entry) -> Result<()>,
) -> Result<()> {
    let failed = std::cell::RefCell::new(None);
    let header = |entry: &entry::Entry| {
        if failed.borrow().is_none() {
            // The byte counter here tracks archive input, not individual payloads.
            progress.file(&entry.path, None);
            match visitor(entry) {
                Ok(()) => progress.file_done(),
                Err(error) => *failed.borrow_mut() = Some(error),
            }
        }
        // Asking for a member after a failure is what stops the visit.
        failed.borrow().is_some()
    };
    let result = archive::visit_selected(archive, progress, header, |_, _| {
        Err(Error::invalid_request("the listing stopped"))
    });
    if let Some(error) = failed.take() {
        return Err(error);
    }
    result?;
    progress.finish();
    Ok(())
}

/// Which members to extract, and how.
#[derive(Default)]
struct Selection<'a> {
    conflicts: OnConflict,
    strip: usize,
    members: &'a [PathBuf],
    keep_going: bool,
    /// With `keep_going`: past damaged members too.
    salvage: bool,
    report_restored: bool,
    limits: Limits,
    skip_root_marker: bool,
    publication: Option<ExtractPublication>,
    special_permissions: SpecialPermissions,
    /// Without a publication mode: undo everything on failure, where the destination allows it.
    undoable: bool,
}

impl<'a> From<&'a Extract> for Selection<'a> {
    fn from(request: &'a Extract) -> Self {
        Self {
            conflicts: request.conflicts,
            strip: request.strip_components,
            members: &request.members,
            keep_going: request.keep_going,
            salvage: false,
            report_restored: false,
            limits: request.limits,
            skip_root_marker: false,
            publication: None,
            special_permissions: SpecialPermissions::default(),
            undoable: !request.keep_going,
        }
    }
}

impl Selection<'_> {
    fn includes(&self, member: &Path) -> bool {
        self.members.is_empty()
            || self.members.iter().any(|name| {
                member
                    .strip_prefix(".")
                    .unwrap_or(member)
                    .starts_with(name.strip_prefix(".").unwrap_or(name))
            })
    }
}

/// Whether a failure extracting one member must end the job even when it
/// was asked to keep going: the archive itself is damaged, the job was
/// cancelled, or every later member would fail the same way.
fn ends_the_job(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Cancelled
            | ErrorKind::Corrupt { .. }
            | ErrorKind::Truncated
            | ErrorKind::NotAnArchive
            | ErrorKind::NoSpace
            | ErrorKind::Other
    )
}

/// The archive's size for the expansion ratio (EXT-4): the open file's, or the named file's.
/// Unknown for standard input.
fn archive_size(archive: &Path, file: Option<&File>) -> Option<u64> {
    match file {
        Some(file) => file.metadata().ok().map(|m| m.len()),
        None if archive == Path::new("-") => None,
        None => match crate::browse::volumes::Volumes::find(archive) {
            Ok(Some(volumes)) => volumes
                .paths()
                .iter()
                .map(|path| fs::metadata(path).ok().map(|m| m.len()))
                .sum(),
            _ => fs::metadata(archive).ok().map(|m| m.len()),
        },
    }
}

/// Extract the selected members of `archive` into `destination`. Returns the
/// number extracted.
fn extract_into(
    (archive, file): (&Path, Option<File>),
    destination: &Path,
    selection: Selection<'_>,
    progress: &Progress,
    asker: Option<&Asker>,
    frontend: Option<ExtractOptions<'_>>,
    ledger: &mut Ledger,
) -> Result<u64> {
    let size_hint = frontend.as_ref().and_then(|options| options.size_hint);
    let named = match &file {
        Some(file) => file.metadata()?.is_file(),
        None => archive != Path::new("-") && fs::metadata(archive).is_ok_and(|m| m.is_file()),
    };
    let opened = archive::Input::open(archive, file, Some((progress, size_hint)))?;
    let (file, stream) = match opened {
        archive::Input::File(file) => (Some(file), None),
        archive::Input::Stream(stream) => (None, Some(stream)),
    };
    if let Some(file) = &file {
        authenticate_archive(archive, file, &selection)?;
    }
    let mut frontend = frontend;
    if !named && let Some(options) = &mut frontend {
        // The caller could not look at the format of a pipe.
        options.skip_mac_metadata &= match &file {
            Some(file) => is_zip(file)?,
            None => false,
        };
    }
    let verify_manifest = frontend
        .as_ref()
        .is_some_and(|options| options.verify_manifest);
    let archive_bytes = match &file {
        Some(file) => Some(file.metadata()?.len()),
        None => size_hint,
    };
    let mark = Mark::read(archive, file.as_ref())?;
    restore_entries(
        destination,
        selection,
        progress,
        asker,
        frontend,
        (
            archive_bytes,
            mark,
            file.as_ref()
                .and_then(|file| identity(platform::file_metadata(file))),
        ),
        ledger,
        |visit| {
            if verify_manifest {
                let input = match stream {
                    Some(stream) => archive::Input::Stream(stream),
                    None => archive::Input::open(archive, file, None)?,
                };
                return integrity::read_archive(archive, input, progress, size_hint, visit);
            }
            if let Some(stream) = stream {
                return stream.visit(Some((progress, Phase::Extracting, size_hint)), visit);
            }
            archive::visit_with_progress_hint(
                archive,
                file,
                progress,
                Phase::Extracting,
                size_hint,
                visit,
            )
        },
    )
}

/// The device and inode of an archive that is a file.
fn identity(archive: io::Result<platform::Metadata>) -> Option<(u64, u64)> {
    use platform::MetadataExt;
    let metadata = archive.ok().filter(platform::Metadata::is_file)?;
    Some((metadata.dev(), metadata.ino()))
}

fn is_zip(file: &File) -> Result<bool> {
    use crate::platform::FileReadAt;
    let mut prefix = [0; 8];
    let len = file.read_at(&mut prefix, 0)?;
    Ok(Format::detect(&prefix[..len]) == Format::Zip)
}

fn authentication_index(
    archive: &Path,
    file: &File,
) -> Result<Option<crate::browse::ArchiveIndex>> {
    use crate::browse::{ArchiveIndex, OpenOptions};
    use crate::platform::FileReadAt;

    let mut prefix = [0u8; 8];
    let len = file.read_at(&mut prefix, 0)?;
    let prefix = &prefix[..len];
    if !matches!(
        Format::detect(prefix),
        Format::Zip | Format::SevenZip | Format::Rar
    ) && !prefix.starts_with(b"MZ")
        && !prefix.starts_with(b"\x7fELF")
    {
        return Ok(None);
    }
    ArchiveIndex::open_file(archive, file.try_clone()?, &OpenOptions::new()).map(Some)
}

fn authenticate_archive(archive: &Path, file: &File, selection: &Selection<'_>) -> Result<()> {
    if let Some(index) = authentication_index(archive, file)? {
        authenticate_members(&index, |entry| selection.includes(&entry.path))?;
    }
    Ok(())
}

fn authenticate_test_archive(archive: &Path, file: &File) -> Result<()> {
    match authentication_index(archive, file) {
        Ok(Some(index)) => authenticate_members(&index, |_| true),
        Err(error)
            if error.is_cancelled()
                || matches!(
                    error.kind(),
                    ErrorKind::PasswordRequired | ErrorKind::WrongPassword
                ) =>
        {
            Err(error)
        }
        // Let the integrity reader report structural failures, including the member it reached.
        _ => Ok(()),
    }
}

fn authenticate_members(
    index: &crate::browse::ArchiveIndex,
    include: impl Fn(&entry::Entry) -> bool,
) -> Result<()> {
    let ids = index
        .entries()
        .filter(|info| info.encrypted)
        .filter(|info| {
            let entry = index.extraction_entry(info);
            matches!(entry.kind, Kind::File) && include(&entry)
        })
        .map(|info| info.id)
        .collect();
    index.authenticate_all(ids)
}

type RestoreVisitor<'a> = dyn FnMut(&entry::Entry, &mut dyn EntryContent) -> Result<()> + 'a;

#[allow(clippy::too_many_arguments)]
fn restore_entries(
    destination: &Path,
    selection: Selection<'_>,
    progress: &Progress,
    asker: Option<&Asker>,
    frontend: Option<ExtractOptions<'_>>,
    (archive_bytes, mark, identity): (Option<u64>, Option<Mark>, Option<(u64, u64)>),
    ledger: &mut Ledger,
    read: impl FnOnce(&mut RestoreVisitor<'_>) -> Result<()>,
) -> Result<u64> {
    let mut frontend = frontend;
    // `Fail` lets the extractor refuse existing files with its own message.
    // Every other policy replaces at the extractor, after the resolver has
    // decided which entries to write and where.
    let fail = selection.conflicts == OnConflict::Fail;
    let mut extractor = if selection.publication.is_some() {
        Extractor::transactional(destination, !fail, selection.strip)?
    } else if selection.undoable {
        Extractor::undoable(destination, !fail, selection.strip)?
    } else {
        fs::create_dir_all(destination)?;
        Extractor::new(destination, !fail, false, selection.strip)?
    };
    // After the destination exists, so that its free space can be read.
    let mut budget = limits::Budget::new(selection.limits, archive_bytes, destination);
    if selection.conflicts == OnConflict::Backup {
        extractor.keep_backups(true);
    }
    extractor.mark_downloaded(mark);
    if selection.publication != Some(ExtractPublication::PerFile) {
        // A planned job reports each entry that fails, so it can't learn of one later.
        extractor.publish_at_once(selection.undoable.then_some(destination))?;
    }
    let before_publish = frontend
        .as_mut()
        .and_then(|options| options.before_publish.take());
    if !extractor.is_out_of_sight()
        && let Some(check) = &before_publish
        && let Err(error) = check(false)
    {
        if extractor.rollback()?
            && let Some(undone) = frontend.as_ref().and_then(|options| options.undo.as_ref())
        {
            undone.store(true, Ordering::Relaxed);
        }
        return Err(error);
    }
    extractor.protect_archive(identity);
    let attributes = frontend
        .as_mut()
        .and_then(|options| options.attributes.take())
        .unwrap_or_else(|| Attributes::everyday(true, false));
    let compare = frontend
        .as_ref()
        .is_some_and(|options| options.skip_identical);
    let mut resolver = (compare
        || !matches!(
            selection.conflicts,
            OnConflict::Fail | OnConflict::Replace | OnConflict::Backup
        ))
    .then(|| {
        Resolver::new(
            selection.conflicts,
            asker,
            names::NameRules::for_directory(destination),
            if frontend.is_some() || selection.publication.is_some() {
                2
            } else {
                1
            },
        )
    });
    let per_file = selection.publication == Some(ExtractPublication::PerFile);
    let mut entries = 0;
    let result = read(&mut |entry, data| {
        if selection.skip_root_marker
            && matches!(entry.kind, Kind::Directory)
            && matches!(entry::stripped(&entry.path, 0), Ok(Some(path)) if path.as_os_str().is_empty())
        {
            return Ok(());
        }
        let skip = if !selection.includes(&entry.path) {
            Some("excluded by member selection")
        } else if frontend
            .as_ref()
            .is_some_and(|options| options.skip_mac_metadata && entry::is_mac_metadata(&entry.path))
        {
            Some("excluded as Finder metadata")
        } else {
            None
        };
        if let Some(reason) = skip {
            if let Some(note) = frontend
                .as_mut()
                .and_then(|options| options.decision.as_mut())
            {
                note(&entry.path, reason);
            }
            return Ok(());
        }
        // These are not restored by the extractor. Do not count them in
        // the receipt, even though the archive reader still drains them.
        if selection.report_restored
            && selection.strip > 0
            && matches!(entry::stripped(&entry.path, selection.strip), Ok(None))
        {
            if let Some(note) = frontend
                .as_mut()
                .and_then(|options| options.decision.as_mut())
            {
                note(&entry.path, "excluded by --strip-components");
            }
            return Ok(());
        }
        // EXT-4: before anything of it is written, and for every member, whatever happens to it
        // below; a limit ends the job even when asked to keep going.
        while let Err(error) = budget.admit(entry) {
            let ask = budget.limits().ask;
            if !allow_past_limit(&error, &entry.path, frontend.as_mut(), asker, ask)? {
                return Err(error.at_member(&entry.path));
            }
            budget.lift(&error);
        }
        progress.file(&entry.path, None);
        let mut data = conflicts::Replay::new(data);
        let placed;
        let (entry, renamed) = match resolver.as_mut() {
            None => (entry, false),
            Some(resolver) => match resolver.place(
                &mut extractor,
                selection.strip,
                entry,
                &mut data,
                frontend.as_mut(),
            )? {
                Placement::Write => (entry, false),
                Placement::Rewrite { entry, renamed } => {
                    if renamed
                        && let Some(note) = frontend
                            .as_mut()
                            .and_then(|options| options.decision.as_mut())
                    {
                        note(
                            &entry.path,
                            "renamed to this path to keep an existing entry",
                        );
                    }
                    placed = entry;
                    (&placed, renamed)
                }
                Placement::Skip(reason) => {
                    if let Some(note) = frontend
                        .as_mut()
                        .and_then(|options| options.decision.as_mut())
                    {
                        note(&entry.path, &format!("skipped because {reason}"));
                    }
                    ledger.skipped.push(EntryReport {
                        path: entry.path.clone(),
                        reason: ErrorReport::from(&reason.at_member(&entry.path)),
                    });
                    progress.file_skipped();
                    return Ok(());
                }
                Placement::Unchanged => {
                    if let Some(note) = frontend
                        .as_mut()
                        .and_then(|options| options.decision.as_mut())
                    {
                        note(&entry.path, "skipped because its contents are unchanged");
                    }
                    ledger.unchanged += 1;
                    progress.file_skipped();
                    return Ok(());
                }
            },
        };
        let mut extras = data.extras();
        let stored = data.take_attributes();
        let known = stored.records().next().is_some();
        let (restore, missed) = attributes
            .restore_stored(&entry.kind, stored)
            .map_err(|error| error.at_member(&entry.path))?;
        if known {
            extras.attributes = missed;
        }
        // Otherwise it could be linked to an older file with that name.
        if selection.salvage
            && let Kind::Hardlink(target) = &entry.kind
            && let Some(failed) = ledger.failed.iter().find(|failed| failed.path == *target)
        {
            let message = format!(
                "the file that it links to, {}, was not recovered",
                failed.path.display()
            );
            let error = Error::new(failed.reason.kind.clone(), message);
            ledger.failed.push(EntryReport {
                path: entry.path.clone(),
                reason: ErrorReport::from(&error),
            });
            progress.file_failed();
            return Ok(());
        }
        let set_id = selection.special_permissions == SpecialPermissions::Ask
            && matches!(entry.kind, Kind::File)
            && entry.mode & 0o6000 != 0
            && allow_set_id(entry, asker)?;
        extractor.keep_set_id(set_id);
        if selection.conflicts == OnConflict::Ask {
            extractor.keep_backups(resolver.as_ref().is_some_and(|resolver| resolver.back_up));
        }
        match extractor.restore_entry(entry, &mut data, restore) {
            Ok(outcome) => {
                if let Some(resolver) = &mut resolver
                    && matches!(entry.kind, Kind::Directory)
                {
                    resolver.record_directory(&entry.path, selection.strip);
                }
                if per_file {
                    extractor.commit_member()?;
                }
                if compare
                    && resolver
                        .as_ref()
                        .is_some_and(|resolver| resolver.folder_matches)
                {
                    ledger.unchanged += 1;
                } else {
                    entries += 1;
                }
                ledger.left_out.add(entry, extras, set_id);
                if matches!(entry.kind, Kind::File) {
                    ledger.restored_bytes = ledger.restored_bytes.saturating_add(entry.size);
                }
                ledger.renamed += usize::from(renamed);
                ledger.backed_up += usize::from(outcome.backed_up.is_some());
                progress.file_done();
            }
            Err(error)
                if selection.keep_going
                    && (!ends_the_job(&error) || selection.salvage && salvage::goes_on(&error)) =>
            {
                if per_file {
                    extractor.rollback_member()?;
                }
                let error = error.at_member(&entry.path);
                ledger.failed.push(EntryReport {
                    path: entry.path.clone(),
                    reason: ErrorReport::from(&error),
                });
                progress.file_failed();
            }
            Err(error) => return Err(error.at_member(&entry.path)),
        }
        Ok(())
    });
    let undone = frontend.as_ref().and_then(|options| options.undo.clone());
    let undo =
        |extractor: &mut Extractor, error: Error, ledger: &mut Ledger| match extractor.rollback() {
            Ok(false) => error,
            Ok(true) => {
                ledger.restored_bytes = 0;
                ledger.left_out = LeftOut::default();
                if let Some(undone) = &undone {
                    undone.store(true, Ordering::Relaxed);
                }
                error
            }
            Err(failed) => failed.context(format!("rolling back extraction after {error}")),
        };
    if let Err(error) = result {
        return Err(undo(&mut extractor, error, ledger));
    }
    if selection.publication == Some(ExtractPublication::Transactional) && !ledger.failed.is_empty()
    {
        extractor.rollback()?;
        ledger.restored_bytes = 0;
        ledger.left_out = LeftOut::default();
        return Ok(0);
    }
    if extractor.has_deferred_work() {
        progress.phase(Phase::FinishingExtraction);
    }
    let checked = match before_publish {
        Some(check) if extractor.is_out_of_sight() => check(true),
        _ => Ok(()),
    };
    if let Err(error) = checked.and_then(|()| extractor.complete()) {
        return Err(undo(&mut extractor, error, ledger));
    }
    ledger.left_out.attributes += extractor.without_attributes();
    if entries > 0 {
        ledger.wrote(destination);
    }
    progress.finish();
    Ok(entries)
}

/// Ask whether `entry` keeps its setuid and setgid bits. No answer in time means no.
fn allow_set_id(entry: &entry::Entry, asker: Option<&Asker>) -> Result<bool> {
    let bits = match entry.mode & 0o6000 {
        0o4000 => "setuid bit",
        0o2000 => "setgid bit",
        _ => "setuid and setgid bits",
    };
    let answer = asker
        .ok_or_else(|| Error::invalid_request(NO_ANSWERS))?
        .ask(QuestionKind::Confirmation {
            action: Action::KeepSpecialPermissions,
            path: entry.path.clone(),
            message: format!(
                "Keep the {bits} of {}? Whoever runs it then does so with your rights.",
                entry.path.display()
            ),
        })?;
    Ok(matches!(answer, Some(Answer::Confirm { yes: true })))
}

/// Whether two paths in `root` are one regular file.
fn same_file(root: &entry::Destination, one: &Path, other: &Path) -> bool {
    #[cfg(unix)]
    use cap_std::fs::MetadataExt;
    #[cfg(windows)]
    use platform::MetadataExt;
    let file = |path| root.symlink_metadata(path).ok().filter(|m| m.is_file());
    file(one)
        .zip(file(other))
        .is_some_and(|(one, other)| (one.dev(), one.ino()) == (other.dev(), other.ino()))
}

/// Whether a folder has the time and permissions of `entry`, but for those the umask takes away.
fn same_folder(there: &cap_std::fs::Metadata, entry: &entry::Entry) -> bool {
    #[cfg(unix)]
    use cap_std::fs::MetadataExt;
    #[cfg(windows)]
    use platform::MetadataExt;
    let mode = there.mode();
    entry
        .mtime
        .is_none_or(|time| time.unix_seconds() == there.mtime())
        && (mode ^ entry.mode) & 0o700 == 0
        && mode & !entry.mode & 0o777 == 0
}

/// Where an entry goes, after conflicts are settled.
pub(crate) enum Placement {
    Write,
    /// Change the entry path or its hardlink target. Count only explicit renames.
    Rewrite {
        entry: entry::Entry,
        renamed: bool,
    },
    /// Leave it out, for this reason.
    Skip(Error),
    Unchanged,
}

/// A resolution that settles later conflicts of the same kind.
struct Remembered {
    kind: ConflictKind,
    /// The directory it applies to, or none for the whole job.
    directory: Option<PathBuf>,
    resolution: Resolution,
}

/// Settles conflicts during one extraction: by policy, by a remembered
/// answer, or by asking.
pub(crate) struct Resolver<'a> {
    policy: OnConflict,
    asker: Option<&'a Asker>,
    remembered: Vec<Remembered>,
    /// Destination paths written under another name, so that what is below
    /// a renamed directory follows it.
    renames: Vec<(PathBuf, PathBuf)>,
    skipped_dirs: Vec<PathBuf>,
    rules: names::NameRules,
    directory_spellings: std::collections::HashMap<PathBuf, PathBuf>,
    keep_both_first: u64,
    /// Whether the last entry is a folder that is there already, as the archive has it. It is still
    /// restored, because files that go into it change its time.
    folder_matches: bool,
    /// Whether what the last entry replaces gets a backup name.
    pub(crate) back_up: bool,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(
        policy: OnConflict,
        asker: Option<&'a Asker>,
        rules: names::NameRules,
        keep_both_first: u64,
    ) -> Self {
        Self {
            policy,
            asker,
            remembered: Vec::new(),
            renames: Vec::new(),
            skipped_dirs: Vec::new(),
            rules,
            directory_spellings: std::collections::HashMap::new(),
            keep_both_first,
            folder_matches: false,
            back_up: false,
        }
    }

    pub(crate) fn record_directory(&mut self, path: &Path, strip: usize) {
        if (self.rules.fold_case || self.rules.normalize)
            && let Ok(Some(path)) = entry::stripped(path, strip)
        {
            self.directory_spellings
                .entry(self.rules.key(&path).into_owned())
                .or_insert(path);
        }
    }

    pub(crate) fn renamed(&self, path: PathBuf) -> PathBuf {
        for (from, to) in self.renames.iter().rev() {
            if let Some(rest) = self.rules.remainder(&path, from) {
                return if rest.as_os_str().is_empty() {
                    to.clone()
                } else {
                    to.join(rest)
                };
            }
        }
        path
    }

    /// Decide where `entry` goes in `root`.
    pub(crate) fn place(
        &mut self,
        extractor: &mut Extractor,
        strip: usize,
        entry: &entry::Entry,
        data: &mut conflicts::Replay<'_>,
        mut frontend: Option<&mut ExtractOptions<'_>>,
    ) -> Result<Placement> {
        self.folder_matches = false;
        self.back_up = false;
        // A name the extractor will refuse or ignore needs no decision.
        let Ok(Some(original)) = entry::stripped(&entry.path, strip) else {
            return Ok(Placement::Write);
        };
        if original.as_os_str().is_empty() {
            return Ok(Placement::Write);
        }
        let mut path = self.renamed(original.clone());
        let inherited_path = path.clone();
        if self
            .skipped_dirs
            .iter()
            .any(|directory| self.rules.remainder(&path, directory).is_some())
        {
            return Ok(Placement::Skip(kept(&path)));
        }
        let incoming = conflicts::file_state(entry);
        loop {
            crate::check_interrupt()?;
            let Some(existing) = Snapshot::from_metadata(extractor.look(&path)?, &path)? else {
                break;
            };
            if existing.state.kind == FileKind::Directory
                && incoming.kind == FileKind::Directory
                && self
                    .directory_spellings
                    .get(self.rules.key(&path).as_ref())
                    .is_none_or(|prior| *prior == path)
            {
                self.folder_matches = extractor
                    .look(&path)?
                    .is_ok_and(|there| same_folder(&there, entry));
                break;
            }
            let conflict = Conflict {
                path: path.clone(),
                existing: existing.state,
                incoming,
                keep_both_name: if matches!(self.policy, OnConflict::KeepBoth | OnConflict::Ask) {
                    questions::keep_both_name(&path, self.keep_both_first, |candidate| {
                        Snapshot::from_metadata(extractor.look(candidate)?, candidate)
                            .map(|snap| snap.is_some())
                    })?
                } else {
                    path.clone()
                },
            };
            if frontend
                .as_ref()
                .is_some_and(|options| options.skip_identical)
            {
                let root = extractor.destination().0;
                let identical = match &entry.kind {
                    Kind::File => data.identical(root, &conflict)?,
                    Kind::Symlink(target) => {
                        existing.state.kind == FileKind::Symlink
                            && root.read_link(&path).is_ok_and(|there| there == *target)
                    }
                    Kind::Hardlink(target) => entry::stripped(target, strip)
                        .ok()
                        .flatten()
                        .is_some_and(|target| same_file(root, &path, &self.renamed(target))),
                    _ => false,
                };
                if Snapshot::from_metadata(extractor.look(&path)?, &path)? != Some(existing) {
                    continue;
                }
                if identical {
                    return Ok(Placement::Unchanged);
                }
            }
            let root = extractor.destination().0;
            let directory = path.parent().map(Path::to_owned).unwrap_or_default();
            let mut preview = || {
                if matches!(entry.kind, Kind::File) {
                    data.preview(root, &conflict)
                } else {
                    Ok(None)
                }
            };
            let prompt = frontend
                .as_mut()
                .and_then(|options| options.prompt.as_deref_mut());
            let Some(resolution) =
                self.resolve(root, &conflict, &directory, existing, prompt, &mut preview)?
            else {
                // What was there changed while the question waited: ask
                // again about what is there now.
                continue;
            };
            match resolution {
                Resolution::Replace => break,
                Resolution::Backup => {
                    self.back_up = true;
                    break;
                }
                Resolution::Skip => {
                    if incoming.kind == FileKind::Directory {
                        self.skipped_dirs.push(path.clone());
                    }
                    return Ok(Placement::Skip(kept(&path)));
                }
                Resolution::ReplaceIfNewer => match (incoming.modified, existing.state.modified) {
                    (Some(new), Some(old)) if new > old => break,
                    _ => {
                        if incoming.kind == FileKind::Directory {
                            self.skipped_dirs.push(path.clone());
                        }
                        return Ok(Placement::Skip(Error::new(
                            ErrorKind::Conflict,
                            format!(
                                "{} is at least as new as the entry; kept it",
                                path.display()
                            ),
                        )));
                    }
                },
                Resolution::KeepBoth => {
                    self.renames.push((path, conflict.keep_both_name.clone()));
                    path = conflict.keep_both_name;
                    break;
                }
                Resolution::Rename { name } => {
                    let renamed = directory.join(name);
                    self.renames.push((path, renamed.clone()));
                    // The new name may be taken too: check it again.
                    path = renamed;
                }
                Resolution::Cancel => {
                    return Err(Error::new(
                        ErrorKind::Cancelled,
                        "cancelled in answer to a conflict",
                    ));
                }
            }
        }
        let hardlink = match &entry.kind {
            Kind::Hardlink(target) => {
                entry::stripped(target, strip)
                    .ok()
                    .flatten()
                    .and_then(|target| {
                        let renamed = self.renamed(target.clone());
                        (renamed != target).then_some(renamed)
                    })
            }
            _ => None,
        };
        if path == original && hardlink.is_none() {
            return Ok(Placement::Write);
        }
        // Keep the components the extractor strips, so that it arrives at
        // the new name.
        let prefix: PathBuf = entry
            .path
            .components()
            .filter(|component| matches!(component, std::path::Component::Normal(_)))
            .take(strip)
            .collect();
        let mut moved = entry.clone();
        moved.path = prefix.join(&path);
        if let Some(target) = hardlink {
            moved.kind = Kind::Hardlink(prefix.join(target));
        }
        Ok(Placement::Rewrite {
            entry: moved,
            renamed: path != inherited_path,
        })
    }

    /// The resolution for `conflict`: the policy's, a remembered one, or
    /// the caller's answer. None when what exists changed while the
    /// question waited.
    fn resolve(
        &mut self,
        root: &Destination,
        conflict: &Conflict,
        directory: &Path,
        existing: Snapshot,
        prompt: Option<&mut ConflictPrompt<'_>>,
        preview: &mut dyn FnMut() -> Result<Option<Comparison>>,
    ) -> Result<Option<Resolution>> {
        let resolution = match self.policy {
            OnConflict::Fail | OnConflict::Replace | OnConflict::Backup => Resolution::Replace,
            OnConflict::Skip => Resolution::Skip,
            OnConflict::KeepBoth => Resolution::KeepBoth,
            OnConflict::ReplaceIfNewer => Resolution::ReplaceIfNewer,
            OnConflict::Ask => {
                let kind = conflict.kind();
                if let Some(remembered) = self.remembered.iter().rev().find(|remembered| {
                    remembered.kind == kind
                        && remembered.directory.as_deref().is_none_or(|remembered| {
                            self.rules.key(remembered) == self.rules.key(directory)
                        })
                }) {
                    return Ok(Some(remembered.resolution.clone()));
                }
                let question = QuestionKind::Conflict(conflict.clone());
                let answer = if let Some(prompt) = prompt {
                    let answer = prompt(conflict, preview)?;
                    questions::fits(&question, &answer)?;
                    Some(answer)
                } else {
                    self.asker
                        .ok_or_else(|| Error::invalid_request(NO_ANSWERS))?
                        .ask(question)?
                };
                let Some(answer) = answer else {
                    // Timed out: keep what exists.
                    return Ok(Some(Resolution::Skip));
                };
                let Answer::Conflict { resolution, scope } = answer else {
                    unreachable!("the mailbox only accepts answers that fit");
                };
                // The answer is about what the question described.
                if Snapshot::from_metadata(root.symlink_metadata(&conflict.path), &conflict.path)?
                    != Some(existing)
                {
                    return Ok(None);
                }
                if scope != Scope::Item && resolution != Resolution::Cancel {
                    self.remembered.push(Remembered {
                        kind,
                        directory: (scope == Scope::Directory).then(|| directory.to_owned()),
                        resolution: resolution.clone(),
                    });
                }
                resolution
            }
        };
        Ok(Some(resolution))
    }
}

fn kept(path: &Path) -> Error {
    Error::new(
        ErrorKind::Conflict,
        format!("{} already exists; kept it", path.display()),
    )
}

fn compress_stream(
    request: &Compress,
    filter: Filter,
    stdout: &mut Option<&mut Stdout<'_>>,
    progress: &Progress,
) -> Result<()> {
    let stdin = request.input == Path::new("-");
    let mut file = if stdin {
        None
    } else {
        Some(
            File::open(&request.input)
                .with_context(|| format!("opening {}", request.input.display()))?,
        )
    };
    let original = file
        .as_ref()
        .map(platform::file_metadata)
        .transpose()?
        .filter(platform::Metadata::is_file);
    let total = original.as_ref().map(platform::Metadata::len);
    progress.start(total);
    progress.file(
        if stdin {
            Path::new("stdin")
        } else {
            &request.input
        },
        total,
    );
    crate::write_output(
        sink(stdout, &request.output)?,
        request.overwrite,
        original.as_ref(),
        |writer| {
            filter.encode(
                progress.writer(writer),
                request.level,
                |writer| {
                    match (file.as_mut(), original.as_ref()) {
                        (Some(file), Some(meta)) => {
                            let size = meta.len();
                            let copied =
                                crate::copy(&mut progress.reader((&mut *file).take(size)), writer)?;
                            if copied != size
                                || !entry::unchanged_file(meta, &platform::file_metadata(file)?)
                            {
                                return Err(Error::source_changed(
                                    "input changed while compressing",
                                ));
                            }
                        }
                        (Some(file), None) => {
                            crate::copy(&mut progress.reader(file), writer)?;
                        }
                        (None, _) => {
                            crate::copy(&mut progress.reader(crate::cancel::stdin()?), writer)?;
                        }
                    }
                    progress.file_done();
                    Ok(())
                },
                || progress.phase(Phase::FinishingCompression),
            )
        },
    )?;
    progress.finish();
    Ok(())
}

fn decompress_stream(
    request: &Decompress,
    file: Option<File>,
    stdout: &mut Option<&mut Stdout<'_>>,
    progress: &Progress,
    (allowance, ask): (Option<u64>, Option<&mut limits::StreamPrompt<'_>>),
) -> Result<Filter> {
    let metadata = match &file {
        Some(file) => platform::file_metadata(file).ok(),
        None if request.input != Path::new("-") => platform::metadata(&request.input).ok(),
        None => None,
    };
    let metadata = metadata.filter(platform::Metadata::is_file);
    let mark = Mark::read(&request.input, file.as_ref())?;
    let total = metadata.as_ref().map(platform::Metadata::len);
    progress.begin(total, Phase::Decompressing);
    progress.file(
        if request.input == Path::new("-") {
            Path::new("stdin")
        } else {
            &request.input
        },
        total,
    );
    let input = match file {
        Some(file) => io::BufReader::new(Box::new(file) as Box<dyn Read>),
        None => crate::open_input(&request.input)?,
    };
    let input = progress.reader(input);
    let (prefix, reader) = crate::probe(input)?;
    let filter = Filter::detect(&prefix);
    if filter == Filter::None {
        return Err(Error::new(
            ErrorKind::NotAnArchive,
            "unrecognized compression stream",
        ));
    }
    let mut reader = filter.reader(reader)?;
    crate::write_output_checked(
        sink(stdout, &request.output)?,
        |_| Ok(request.overwrite),
        metadata.as_ref(),
        mark.as_ref(),
        |writer| {
            let mut writer = limits::Capped::new(progress.writer(writer), allowance, ask);
            crate::copy(&mut reader, &mut writer)?;
            Ok(())
        },
    )?;
    progress.file_done();
    progress.finish();
    Ok(filter)
}

/// Identifies a job within its engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JobId(pub u64);

/// Starts jobs, each on its own thread.
///
/// # Example
///
/// ```
/// use std::time::Duration;
/// use xc_core::browse::TempArea;
/// use xc_core::job::{Engine, Extract, Request, Status};
/// use xc_core::questions::{OnConflict, Options, Secret};
/// use xc_core::stream::tar::TarWriter;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let archive = folder.path().join("a.tar");
/// let mut tar = TarWriter::new(std::fs::File::create(&archive)?);
/// tar.append_bytes("a.txt", b"text")?;
/// tar.finish()?;
///
/// let engine = Engine::with_temp_area(TempArea::new(folder.path().join("temp")));
/// let request = |name: &str| Request::Extract(Extract {
///     archive: archive.clone(),
///     destination: folder.path().join(name),
///     conflicts: OnConflict::Ask,
///     strip_components: 0,
///     members: vec![],
///     keep_going: false,
///     limits: Default::default(),
/// });
/// // Give up on questions that nobody answers within a minute.
/// let options = Options { timeout: Some(Duration::from_secs(60)) };
/// let job = engine.start_with(request("one"), options)?;
/// assert_eq!(job.wait().status, Status::Succeeded);
///
/// // The password is not part of the request, so it is in no log or history. An archive that
/// // needs none ignores it.
/// let password = Secret::new("correct horse");
/// let job = engine.start_with_password(request("two"), password.clone(), options)?;
/// assert_eq!(job.wait().status, Status::Succeeded);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Default)]
pub struct Engine {
    next_id: AtomicU64,
    temp: crate::browse::TempArea,
    appledouble: bool,
}

impl Engine {
    /// An engine with no jobs, whose temporary copies go to
    /// [`TempArea::default_location`](crate::browse::TempArea::default_location).
    pub fn new() -> Self {
        Self::default()
    }

    /// An engine whose temporary copies of members go to `temp`.
    pub fn with_temp_area(temp: crate::browse::TempArea) -> Self {
        Self {
            next_id: AtomicU64::new(0),
            temp,
            appledouble: false,
        }
    }

    /// On macOS, store and restore extended metadata and ACLs as AppleDouble
    /// in whole ZIP archive jobs. This setting requires the libarchive backend.
    ///
    /// # Example
    ///
    /// ```
    /// use xc_core::job::Engine;
    ///
    /// let engine = Engine::new().with_appledouble_metadata(cfg!(target_os = "macos"));
    /// ```
    pub fn with_appledouble_metadata(mut self, enabled: bool) -> Self {
        self.appledouble = enabled;
        self
    }

    fn appledouble_for(&self, request: &Request) -> Result<bool> {
        if !self.appledouble {
            return Ok(false);
        }
        let enabled = matches!(request, Request::Create(_) | Request::CreateMapped(_))
            || matches!(request, Request::Extract(extract) if extract.members.is_empty());
        if enabled && !cfg!(all(target_os = "macos", feature = "libarchive")) {
            return Err(Error::unsupported_format(
                "AppleDouble metadata needs macOS and libarchive",
            ));
        }
        Ok(enabled)
    }

    /// Where this engine's temporary copies of members go, for
    /// [`ArchiveIndex::extract_to_temp`](crate::browse::ArchiveIndex::extract_to_temp).
    pub fn temp_area(&self) -> &crate::browse::TempArea {
        &self.temp
    }

    /// Check `request` and start it on a new thread. An invalid request
    /// fails here, before any I/O, and starts nothing. The engine does not
    /// write to the process's standard output, so a request that would
    /// fails too; [`run`] such a request with the output it should use.
    pub fn start(&self, request: Request) -> Result<JobHandle> {
        self.start_with(request, questions::Options::default())
    }

    /// [`start`](Self::start), with `options` for the questions the job
    /// asks.
    pub fn start_with(&self, request: Request, options: questions::Options) -> Result<JobHandle> {
        self.start_checked(request, options, None, true)
    }

    /// Start a job with a password that stays in memory and is excluded from
    /// the request, its events, and the result. The caller can still answer
    /// conflict questions through the returned handle.
    pub fn start_with_password(
        &self,
        request: Request,
        password: questions::Secret,
        options: questions::Options,
    ) -> Result<JobHandle> {
        let password = password.into_archive_password()?;
        self.start_checked(request, options, Some(password), false)
    }

    pub(crate) fn start_checked(
        &self,
        request: Request,
        options: questions::Options,
        password: Option<Arc<crate::archive_secret::Secret>>,
        ask_password: bool,
    ) -> Result<JobHandle> {
        request.validate()?;
        if request.writes_stdout() {
            return Err(Error::invalid_request(NO_STDOUT));
        }
        self.start_job(request, options, None, password, ask_password)
    }

    /// Inspect an extraction request without creating or modifying its destination.
    /// The archive must be a local, regular file.
    ///
    /// # Example
    ///
    /// ```
    /// use xc_core::job::{DestinationChoice, Engine, Extract, ExtractPublication, PlannedAction, Request};
    /// use xc_core::questions::OnConflict;
    /// use xc_core::stream::tar::TarWriter;
    ///
    /// # fn main() -> xc_core::Result<()> {
    /// let folder = tempfile::tempdir()?;
    /// let archive = folder.path().join("a.tar");
    /// let mut tar = TarWriter::new(std::fs::File::create(&archive)?);
    /// tar.append_bytes("one.txt", b"text")?;
    /// tar.append_bytes("two.txt", b"text")?;
    /// tar.finish()?;
    /// std::fs::write(folder.path().join("one.txt"), "older")?;
    ///
    /// let engine = Engine::new();
    /// let request = Request::Extract(Extract {
    ///     archive,
    ///     destination: folder.path().into(),
    ///     conflicts: OnConflict::Skip,
    ///     strip_components: 0,
    ///     members: vec![],
    ///     keep_going: false,
    ///     limits: Default::default(),
    /// });
    /// // What would happen, before anything does.
    /// let plan = engine.plan(request.clone())?;
    /// let preview = plan.preview();
    /// assert_eq!((preview.conflicts.len(), preview.write_entries), (1, 1));
    /// assert!(matches!(preview.entries[0].action, PlannedAction::Skip(_)));
    /// assert!(preview.required_bytes <= preview.available_bytes);
    /// // The user agrees. If the archive or the folder changed since, the job fails.
    /// assert!(engine.start_planned(plan)?.wait().succeeded());
    ///
    /// // "Extract here" makes a folder for an archive that has several things at its top.
    /// let plan = engine.plan_here(request.clone())?;
    /// assert_eq!(plan.preview().choice, DestinationChoice::Wrapper);
    /// assert!(plan.preview().destination.ends_with("a"));
    /// // Each file can appear as soon as it is done, rather than all at the end.
    /// let plan = engine.plan_with(request, true, ExtractPublication::PerFile)?;
    /// assert!(engine.start_planned_with(plan, Default::default())?.wait().succeeded());
    /// assert!(folder.path().join("a/two.txt").exists());
    /// # Ok(())
    /// # }
    /// ```
    pub fn plan(&self, request: Request) -> Result<ExtractPlan> {
        self.plan_with(request, false, ExtractPublication::Transactional)
    }

    /// Prepare an extraction from an encrypted archive with a password held
    /// by the plan until it is started or dropped.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # fn example(request: xc_core::job::Request) -> xc_core::Result<()> {
    /// use xc_core::job::Engine;
    /// use xc_core::questions::Secret;
    ///
    /// let engine = Engine::new();
    /// let plan = engine.plan_with_password(request, Secret::new("correct horse"))?;
    /// println!("{} entries", plan.preview().entries.len());
    /// // The plan has the password, so this asks for none.
    /// let job = engine.start_planned(plan)?;
    /// # job.wait();
    /// # Ok(())
    /// # }
    /// ```
    pub fn plan_with_password(
        &self,
        request: Request,
        password: questions::Secret,
    ) -> Result<ExtractPlan> {
        let password = password.into_archive_password()?;
        let keys = crate::envelope::Inherited::new(Some(&password));
        crate::archive_secret::with(Some(password), None, || keys.scope(|| self.plan(request)))
    }

    /// Plan "Extract here" using the request's destination as the containing
    /// directory. A single archive directory is kept as-is. Otherwise,
    /// the plan names an unused wrapper directory after the archive.
    pub fn plan_here(&self, request: Request) -> Result<ExtractPlan> {
        self.plan_with(request, true, ExtractPublication::Transactional)
    }

    /// Plan extraction with an explicit publication mode. When `here` is
    /// true, select the destination using [`Self::plan_here`].
    pub fn plan_with(
        &self,
        request: Request,
        here: bool,
        publication: ExtractPublication,
    ) -> Result<ExtractPlan> {
        let appledouble = self.appledouble_for(&request)?;
        crate::macos_metadata::scope(appledouble, || {
            ExtractPlan::prepare(request, here, publication, false)
        })
    }

    /// Start the exact archive and destination inspected by `plan`.
    ///
    /// If a relevant destination path changed, the job returns
    /// [`ErrorKind::Conflict`] before extracting. Make a fresh plan and ask
    /// the user to review it again. With [`OnConflict::Ask`], the usual
    /// per-entry questions are still delivered while restoring.
    pub fn start_planned(&self, plan: ExtractPlan) -> Result<JobHandle> {
        self.start_planned_with(plan, questions::Options::default())
    }

    /// [`start_planned`](Self::start_planned) with options for its questions.
    pub fn start_planned_with(
        &self,
        plan: ExtractPlan,
        options: questions::Options,
    ) -> Result<JobHandle> {
        let password = plan.password();
        self.start_job(plan.request().clone(), options, Some(plan), password, false)
    }

    fn start_job(
        &self,
        request: Request,
        options: questions::Options,
        plan: Option<ExtractPlan>,
        password: Option<Arc<crate::archive_secret::Secret>>,
        ask_password: bool,
    ) -> Result<JobHandle> {
        let id = JobId(self.next_id.fetch_add(1, Ordering::Relaxed) + 1);
        let token = CancelToken::new();
        let (sender, events) = progress::channel();
        let job_token = token.clone();
        let mailbox = Arc::new(Mailbox::default());
        let job_mailbox = mailbox.clone();
        let appledouble = if let Some(plan) = &plan {
            plan.appledouble()
        } else {
            self.appledouble_for(&request)?
        };
        let keys = crate::envelope::Inherited::new(password.as_deref());
        let thread = thread::Builder::new()
            .name(format!("xc-job-{}", id.0))
            .spawn(move || {
                let started = Instant::now();
                let recorder = Arc::new(Recorder::new(Arc::new(sender)));
                let progress = Progress::new(recorder.clone());
                let warnings = progress.clone();
                let asker = Arc::new(Asker::new(job_mailbox, recorder.clone(), options));
                let mut ledger = Ledger::default();
                let outcome = diagnostics::scope(
                    move |warning: &diagnostics::Warning| warnings.warn(warning.clone()),
                    || {
                        let run = || {
                            cancel::scope(&job_token, || {
                                crate::archive_secret::with(password, None, || {
                                    let password_asker = ask_password.then(|| Arc::clone(&asker));
                                    crate::archive_secret::with_questions(password_asker, || {
                                        crate::macos_metadata::scope(appledouble, || match plan {
                                            Some(plan) => {
                                                with_name_encoding(request.name_encoding(), || {
                                                    plan.execute(&progress, &asker, &mut ledger)
                                                })
                                            }
                                            None => run_recording(
                                                &request,
                                                None,
                                                &progress,
                                                Some(&asker),
                                                &mut ledger,
                                            ),
                                        })
                                    })
                                })
                            })
                        };
                        keys.scope(run)
                    },
                );
                JobResult::new(&request, outcome, ledger, &recorder, started.elapsed())
            })
            .context("starting a job thread")?;
        Ok(JobHandle::new(
            id,
            events,
            JobControl::new(Local { token, mailbox }),
            thread,
        ))
    }

    /// Run a job with an in-memory password and no interactive questions.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use xc_core::job::{Engine, Request, Test};
    /// use xc_core::questions::Secret;
    ///
    /// let request = Request::Test(Test { archive: "secret.zip".into() });
    /// let result = Engine::new().run_with_password(request, Secret::new("correct horse"));
    /// println!("{}", if result.succeeded() { "the archive is fine" } else { "something is wrong" });
    /// ```
    pub fn run_with_password(&self, request: Request, password: questions::Secret) -> JobResult {
        if request.asks_questions() {
            return JobResult::failure(&Error::invalid_request(NO_ANSWERS));
        }
        match self.start_with_password(request, password, questions::Options::default()) {
            Ok(job) => job.wait(),
            Err(error) => JobResult::failure(&error),
        }
    }

    /// Start `request` and wait for its result: the blocking form of
    /// [`start`](Self::start). A request that cannot start is a failed
    /// result, and so is one that asks questions, which nobody could
    /// answer.
    pub fn run(&self, request: Request) -> JobResult {
        let started = if request.asks_questions() {
            Err(Error::invalid_request(NO_ANSWERS))
        } else {
            self.start_checked(request.clone(), questions::Options::default(), None, false)
        };
        match started {
            Ok(job) => job.wait(),
            Err(error) => JobResult::failure(&error),
        }
    }
}

/// What a caller can do to a running job, however it runs: in this
/// process or in a worker (`crate::worker`).
pub(crate) trait Control: Send + Sync {
    fn cancel(&self);
    fn pause(&self, paused: bool);
    fn answer(&self, id: QuestionId, answer: Answer) -> Result<()>;
    /// Nobody holds the job's handle or a [`JobControl`] any more, so
    /// nobody can answer its questions, or resume it.
    fn close(&self);
}

/// A job on a thread of this process.
struct Local {
    token: CancelToken,
    mailbox: Arc<Mailbox>,
}

impl Control for Local {
    fn cancel(&self) {
        self.token.cancel();
    }

    fn pause(&self, paused: bool) {
        if paused {
            self.token.pause();
        } else {
            self.token.resume();
        }
    }

    fn answer(&self, id: QuestionId, answer: Answer) -> Result<()> {
        self.mailbox.answer(id, answer)
    }

    fn close(&self) {
        self.token.resume();
        self.mailbox.close();
    }
}

struct Closer(Box<dyn Control>);

impl Drop for Closer {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Cancels a job and answers its questions from any thread, for a caller
/// whose thread that waits for the job is not the one that shows its
/// questions. Clones control the same job.
#[derive(Clone)]
pub struct JobControl(Arc<Closer>);

impl JobControl {
    pub(crate) fn new(control: impl Control + 'static) -> Self {
        Self(Arc::new(Closer(Box::new(control))))
    }

    /// Ask the job to stop. It stops within 250 ms and its result's status
    /// is [`Status::Cancelled`].
    pub fn cancel(&self) {
        self.0.0.cancel();
    }

    /// Ask the job to wait where it is. It does so within 250 ms, keeps its files open and its
    /// destination as it is, and can still be cancelled. A program that it started, such as `rar`,
    /// runs on. When nobody can resume the job any more, it goes on by itself.
    pub fn pause(&self) {
        self.0.0.pause(true);
    }

    /// Let a paused job go on.
    pub fn resume(&self) {
        self.0.0.pause(false);
    }

    /// Answer the question `id`, which the job asked in an
    /// [`Event::Question`]. Fails with `InvalidRequest` when that question
    /// is not waiting, or the answer does not fit it; the question then
    /// stays open.
    pub fn answer(&self, id: QuestionId, answer: Answer) -> Result<()> {
        self.0.0.answer(id, answer)
    }
}

/// A running job.
///
/// # Example
///
/// ```
/// use xc_core::job::{Compress, Engine, Request, Status};
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let log = folder.path().join("a.log");
/// std::fs::write(&log, vec![b'x'; 1 << 20])?;
/// let job = Engine::new().start(Request::Compress(Compress {
///     input: log.clone(),
///     output: folder.path().join("a.log.xz"),
///     format: None,
///     level: None,
///     overwrite: false,
/// }))?;
/// println!("job {} has begun", job.id().0);
///
/// // Another thread can hold the buttons of a window.
/// let control = job.control();
/// control.pause();
/// control.resume();
/// // The handle has the same ones.
/// job.pause();
/// job.resume();
/// while !job.is_finished() {
///     std::thread::yield_now();
/// }
/// assert_eq!(job.wait().status, Status::Succeeded);
/// # Ok(())
/// # }
/// ```
pub struct JobHandle {
    id: JobId,
    events: progress::Receiver,
    control: JobControl,
    thread: thread::JoinHandle<JobResult>,
}

impl JobHandle {
    pub(crate) fn new(
        id: JobId,
        events: progress::Receiver,
        control: JobControl,
        thread: thread::JoinHandle<JobResult>,
    ) -> Self {
        Self {
            id,
            events,
            control,
            thread,
        }
    }

    /// The job's ID within its engine.
    pub fn id(&self) -> JobId {
        self.id
    }

    /// The job's progress events (see `docs/events.md`). Reading them is
    /// optional; a job never waits for its reader.
    pub fn events(&self) -> &progress::Receiver {
        &self.events
    }

    /// Ask the job to stop. It stops within 250 ms and its result's status
    /// is [`Status::Cancelled`].
    pub fn cancel(&self) {
        self.control.cancel();
    }

    /// Ask the job to wait; see [`JobControl::pause`]. [`wait`](Self::wait) resumes it, unless there is
    /// another [`JobControl`].
    pub fn pause(&self) {
        self.control.pause();
    }

    /// Let a paused job go on.
    pub fn resume(&self) {
        self.control.resume();
    }

    /// Answer the question `id`; see [`JobControl::answer`].
    pub fn answer(&self, id: QuestionId, answer: Answer) -> Result<()> {
        self.control.answer(id, answer)
    }

    /// A control for the job that another thread can keep.
    pub fn control(&self) -> JobControl {
        self.control.clone()
    }

    /// Whether the job has finished.
    pub fn is_finished(&self) -> bool {
        self.thread.is_finished()
    }

    /// Wait for the job to end and take its result. Once the handle and
    /// every [`JobControl`] are gone, nobody can answer questions: a
    /// question still waiting, or asked later, ends the job as cancelled.
    /// The same holds for a dropped handle; otherwise a dropped job runs
    /// on.
    pub fn wait(self) -> JobResult {
        let Self {
            thread, control, ..
        } = self;
        drop(control);
        thread.join().unwrap_or_else(|_| {
            JobResult::failure(&Error::new(ErrorKind::Other, "the job panicked"))
        })
    }
}

/// How a job ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Everything asked for was done.
    Succeeded,
    /// The job ran to the end but some entries failed; see
    /// [`JobResult::failed`]. Never a success.
    Partial,
    /// The job was cancelled.
    Cancelled,
    /// The job stopped on an error; see [`JobResult::error`].
    Failed,
}

/// An entry the job left out or could not process, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryReport {
    /// The member's name in the archive, or the source path.
    pub path: PathBuf,
    /// Why.
    pub reason: ErrorReport,
}

/// Something the format could not keep, so the result differs from its
/// source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "limitation", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Limitation {
    /// The archive format does not store this kind of metadata.
    NotStored {
        /// The metadata not kept.
        attribute: Attribute,
        /// The format that cannot keep it.
        format: Format,
    },
    /// The archive holds this kind of metadata and the extraction left it out, for safety. An
    /// owner is counted when it is not the user who extracts.
    NotRestored {
        /// The metadata left out.
        attribute: Attribute,
        /// How many extracted entries had it.
        entries: u64,
    },
    /// The new archive does not have something that the old one had.
    NotCopied {
        /// What was lost.
        loss: Loss,
        /// How many members had it.
        entries: u64,
    },
    /// The entries were salvaged from an archive that has no checksum for each of its parts or
    /// members, so damage inside some of them can have gone unseen.
    NotChecked,
}

/// Everything a job did, for a summary, a history list, "show in folder" or
/// "retry failed". Serializable, so a worker can send it and a GUI can keep
/// it.
///
/// # Example
///
/// ```
/// use xc_core::ErrorKind;
/// use xc_core::job::{Engine, Request, Status, Test};
///
/// let request = Request::Test(Test { archive: "/no/such/archive.tar".into() });
/// let result = Engine::new().run(request.clone());
/// assert!(!result.succeeded());
/// assert_eq!(result.status, Status::Failed);
/// for entry in result.failed.iter().chain(&result.skipped) {
///     println!("{}: {}", entry.path.display(), entry.reason.message);
/// }
/// // What a "Try again" button starts.
/// assert_eq!(result.retry(&request), Some(request));
/// assert!(matches!(result.into_outcome().unwrap_err().kind(), ErrorKind::Io { .. }));
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobResult {
    /// How the job ended.
    pub status: Status,
    /// What the job did; present unless it failed or was cancelled.
    pub outcome: Option<Outcome>,
    /// Why it failed or stopped; present when it failed or was cancelled.
    pub error: Option<ErrorReport>,
    /// Entries done: files archived, members read or extracted. Failed
    /// entries are not counted.
    pub entries: u64,
    /// Payload bytes read: source files when creating or compressing, the
    /// compressed stream when decompressing. Zero for jobs that read an
    /// archive's members, which do not count bytes yet.
    pub bytes_in: u64,
    /// Archive or stream bytes written.
    pub bytes_out: u64,
    /// `bytes_out / bytes_in`, when both are known.
    pub ratio: Option<f64>,
    /// How long the job ran.
    pub duration: Duration,
    /// Files and directories the job published: the archive or stream it
    /// wrote, or the destination it extracted into. Standard output is not
    /// listed.
    pub written: Vec<PathBuf>,
    /// Entries the job left out by choice, such as an existing file kept
    /// in answer to a question.
    pub skipped: Vec<EntryReport>,
    /// Member failures reported by a test or by extraction with `keep_going`.
    pub failed: Vec<EntryReport>,
    /// Every warning the job reported, in order.
    pub warnings: Vec<Warning>,
    /// What the output format could not keep.
    pub limitations: Vec<Limitation>,
}

impl JobResult {
    /// The result of a job that ended with `error` before doing anything.
    pub(crate) fn failure(error: &Error) -> Self {
        let status = if error.is_cancelled() {
            Status::Cancelled
        } else {
            Status::Failed
        };
        Self {
            error: Some(ErrorReport::from(error)),
            ..Self::empty(status)
        }
    }

    fn empty(status: Status) -> Self {
        Self {
            status,
            outcome: None,
            error: None,
            entries: 0,
            bytes_in: 0,
            bytes_out: 0,
            ratio: None,
            duration: Duration::ZERO,
            written: Vec::new(),
            skipped: Vec::new(),
            failed: Vec::new(),
            warnings: Vec::new(),
            limitations: Vec::new(),
        }
    }

    fn new(
        request: &Request,
        outcome: Result<Outcome>,
        ledger: Ledger,
        recorder: &Recorder,
        duration: Duration,
    ) -> Self {
        let tally = recorder.tally();
        let (status, outcome, error) = match outcome {
            Ok(outcome) if ledger.failed.is_empty() => (Status::Succeeded, Some(outcome), None),
            Ok(outcome) => (Status::Partial, Some(outcome), None),
            Err(error) if error.is_cancelled() => {
                (Status::Cancelled, None, Some(ErrorReport::from(&error)))
            }
            Err(error) => (Status::Failed, None, Some(ErrorReport::from(&error))),
        };
        let limitations = match (&outcome, request) {
            (Some(Outcome::Created { format } | Outcome::Converted { format, .. }), _) => {
                let kept = format
                    .support_with(&capabilities::Build::compiled())
                    .write_metadata;
                [
                    Attribute::Mode,
                    Attribute::ModifiedTime,
                    Attribute::Owner,
                    Attribute::Symlinks,
                    Attribute::Hardlinks,
                ]
                .into_iter()
                .filter(|attribute| !kept.contains(attribute))
                .map(|attribute| Limitation::NotStored {
                    attribute,
                    format: *format,
                })
                .chain(ledger.losses)
                .collect()
            }
            (Some(Outcome::Edited { .. }), _) => ledger.losses,
            (Some(Outcome::Extracted { .. }), _) => {
                let mut limitations = ledger.left_out.limitations();
                limitations.extend(ledger.unchecked.then_some(Limitation::NotChecked));
                limitations
            }
            _ => Vec::new(),
        };
        Self {
            status,
            outcome,
            error,
            entries: tally.entries,
            bytes_in: tally.input,
            bytes_out: tally.output,
            ratio: (tally.input != 0 && tally.output != 0)
                .then(|| tally.output as f64 / tally.input as f64),
            duration,
            written: ledger.written,
            skipped: ledger.skipped,
            failed: ledger.failed,
            warnings: tally.warnings,
            limitations,
        }
    }

    /// Whether everything asked for was done.
    pub fn succeeded(&self) -> bool {
        self.status == Status::Succeeded
    }

    /// The outcome of a job that succeeded, or an error: the job's own,
    /// or for a partial result one of the kind of its first failed entry.
    pub fn into_outcome(self) -> Result<Outcome> {
        match (self.status, self.outcome, self.error) {
            (Status::Succeeded, Some(outcome), _) => Ok(outcome),
            (Status::Partial, _, _) => Err(partial_error(&self.failed)),
            (_, _, Some(error)) => Err(error.to_error()),
            (status, ..) => Err(Error::new(
                ErrorKind::Other,
                format!("a {status:?} job result without its details"),
            )),
        }
    }

    /// A request that does what `request`, the request that produced this
    /// result, left undone: the failed members again for a partial
    /// extraction, or the whole request again after a failure or
    /// cancellation. None when the job succeeded.
    pub fn retry(&self, request: &Request) -> Option<Request> {
        match (self.status, request) {
            (Status::Succeeded, _) => None,
            (Status::Partial, Request::Extract(extract)) => Some(Request::Extract(Extract {
                members: self.failed.iter().map(|entry| entry.path.clone()).collect(),
                ..extract.clone()
            })),
            _ => Some(request.clone()),
        }
    }
}

/// The error a partial job amounts to.
fn partial_error(failed: &[EntryReport]) -> Error {
    let first = &failed[0];
    Error::new(
        first.reason.kind.clone(),
        format!(
            "{} {} could not be processed; the first, {}: {}",
            failed.len(),
            if failed.len() == 1 {
                "entry"
            } else {
                "entries"
            },
            first.path.display(),
            first.reason.message
        ),
    )
}

/// Counters a job's result needs, taken from its events on the way to the
/// caller's observer.
#[derive(Default)]
struct Tally {
    entries: u64,
    input: u64,
    output: u64,
    warnings: Vec<Warning>,
}

struct Recorder {
    forward: Arc<dyn Observer>,
    tally: Mutex<Tally>,
}

impl Recorder {
    fn new(forward: Arc<dyn Observer>) -> Self {
        Self {
            forward,
            tally: Mutex::default(),
        }
    }

    fn tally(&self) -> Tally {
        std::mem::take(&mut *self.tally.lock().unwrap_or_else(|p| p.into_inner()))
    }
}

impl Observer for Recorder {
    fn event(&self, event: Event) {
        {
            let mut tally = self.tally.lock().unwrap_or_else(|p| p.into_inner());
            match &event {
                Event::EntryFinished {
                    outcome: progress::EntryOutcome::Done,
                    ..
                } => tally.entries += 1,
                Event::Bytes { input, output } => {
                    tally.input = *input;
                    tally.output = *output;
                }
                Event::Warning(warning) => tally.warnings.push(warning.clone()),
                Event::Finished(summary) => {
                    tally.input = summary.input;
                    tally.output = summary.output;
                }
                _ => {}
            }
        }
        self.forward.event(event);
    }
}
