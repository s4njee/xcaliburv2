//! Archive creation from explicit disk-to-member mappings.

use super::check::Expected;
use super::{Asker, Ledger, Outcome, Stdout, archive_format, sink};
use crate::archive::Format;
use crate::capabilities::{Build, Solid};
use crate::codec::{ArchiveCompression, Filter};
use crate::entry::{self, Kind, WalkDecision, WalkSettings};
use crate::error::Context;
use crate::progress::{Phase, Progress};
use crate::questions::{Action, Answer, FileKind, QuestionKind, Snapshot};
use crate::{Error, ErrorKind, Result};
use filetime::FileTime;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

/// A file or directory to store under an explicit name in the archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceMapping {
    /// Source on disk.
    pub source: PathBuf,
    /// Relative, nonempty archive name. A directory's contents go below it.
    pub member: PathBuf,
}

/// Create an archive with explicit member names and traversal options.
///
/// # Example
///
/// ```
/// use xc_core::browse::ArchiveIndex;
/// use xc_core::job::{CreateEncoding, CreateMapped, Engine, OverwritePolicy, Request, SourceMapping};
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// std::fs::create_dir(folder.path().join("project"))?;
/// std::fs::write(folder.path().join("project/a.txt"), "text")?;
/// std::fs::write(folder.path().join("project/a.o"), "object")?;
/// let archive = folder.path().join("release.tar.gz");
///
/// let mut encoding = CreateEncoding::default();
/// encoding.level = Some(9);
/// encoding.reproducible = Some(0); // The same bytes each time.
/// let result = Engine::new().run(Request::CreateMapped(CreateMapped {
///     archive: archive.clone(),
///     // The folder gets another name in the archive.
///     sources: vec![SourceMapping {
///         source: folder.path().join("project"),
///         member: "release-1.0".into(),
///     }],
///     excludes: vec!["**/*.o".into()],
///     follow_symlinks: false,
///     one_file_system: false,
///     encoding,
///     overwrite: OverwritePolicy::Refuse,
/// }));
/// result.into_outcome()?;
/// let index = ArchiveIndex::open(&archive)?;
/// let names: Vec<_> = index.entries().map(|entry| entry.name).collect();
/// assert_eq!(names.last().unwrap(), "release-1.0/a.txt");
/// assert!(!names.iter().any(|name| name.ends_with(".o")));
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateMapped {
    /// Output archive, or `-` for a caller-owned stream.
    pub archive: PathBuf,
    /// Files or roots to archive, in request order.
    pub sources: Vec<SourceMapping>,
    /// Glob patterns evaluated against the mapped paths. Excluding an
    /// explicitly matched directory excludes its children too.
    #[serde(default)]
    pub excludes: Vec<String>,
    /// Dereference symbolic links when reading the sources.
    #[serde(default)]
    pub follow_symlinks: bool,
    /// Stay on the filesystem of each source root while descending into it.
    #[serde(default)]
    pub one_file_system: bool,
    /// Compression choices checked against the output format.
    #[serde(default)]
    pub encoding: CreateEncoding,
    /// When an existing archive may be replaced.
    #[serde(default)]
    pub overwrite: OverwritePolicy,
}

/// Compression options for mapped archive creation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct CreateEncoding {
    /// Output format. By default the archive suffix selects it.
    pub format: Option<Format>,
    /// Compression level, subject to the selected format's range.
    pub level: Option<u32>,
    /// One of the names reported by the format's supported methods.
    pub method: Option<String>,
    /// Require the format's fixed solid or per-member behavior.
    pub solid: Option<bool>,
    /// XZ dictionary bytes, from 4 KiB to 64 MiB.
    pub dictionary_bytes: Option<u32>,
    /// bzip3 block size, expressed in whole MiB.
    pub block_bytes: Option<u64>,
    /// Maximum number of compression threads for a compressed tar. Not with `dictionary_bytes`.
    pub threads: Option<usize>,
    /// Make archives that are identical for the same names, contents and permissions, for tar and
    /// ZIP. Every member gets this time, in seconds since 1970, and owner 0; a file is executable or
    /// not; and extended attributes are left out.
    pub reproducible: Option<i64>,
    /// The RARLAB `rar` that writes a RAR archive. By default the one on `PATH`.
    pub rar: Option<PathBuf>,
    /// A comment for a ZIP archive, which programs can show when they open it.
    pub comment: Option<String>,
    /// Read the archive back before it gets its name: the bytes on the disk have to be those that were
    /// written, and to hold every source with its size. Otherwise the job fails, and leaves what was
    /// there. Not for a stream.
    pub verify: bool,
    /// Write AES-256 encryption. A 7z also protects its headers. Supply the password
    /// separately with `Engine::start_with_password`. Publication always verifies the output.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub encrypt_with_password: bool,
    /// Write a new ZIP or 7z set as `.001`, `.002`, and so on. Each part has at
    /// most this many bytes. The destination must support recovery journals.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_size: Option<NonZeroU64>,
}

/// Publication policy for an archive whose output name is already taken.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum OverwritePolicy {
    /// Refuse to replace an existing destination.
    #[default]
    Refuse,
    /// The caller has authorized replacement of the named destination.
    Replace,
    /// Ask the job's caller before replacing a particular destination revision.
    Ask,
}

struct Validated {
    format: Format,
    level: Option<u32>,
    compression: ArchiveCompression,
    roots: Vec<(PathBuf, PathBuf)>,
    excludes: GlobSet,
}

impl CreateMapped {
    pub(super) fn validate(&self) -> Result<()> {
        self.prepare().map(drop)
    }

    pub(super) fn asks_questions(&self) -> bool {
        self.overwrite == OverwritePolicy::Ask && self.archive != Path::new("-")
    }

    fn prepare(&self) -> Result<Validated> {
        if self.sources.is_empty() {
            return Err(Error::invalid_request("no archive inputs"));
        }
        let mut roots = Vec::with_capacity(self.sources.len());
        let mut names = HashSet::new();
        for mapping in &self.sources {
            let member = entry::stripped(&mapping.member, 0)?
                .filter(|path| !path.as_os_str().is_empty())
                .ok_or_else(|| Error::invalid_request("a source needs a nonempty archive name"))?;
            if !names.insert(member.clone()) {
                return Err(duplicate(&member));
            }
            roots.push((mapping.source.clone(), member));
        }

        let mut excludes = GlobSetBuilder::new();
        for pattern in &self.excludes {
            excludes.add(
                GlobBuilder::new(pattern)
                    .literal_separator(true)
                    .build()
                    .map_err(|error| Error::invalid_request(error.to_string()))?,
            );
        }
        let excludes = excludes
            .build()
            .map_err(|error| Error::invalid_request(error.to_string()))?;
        let format = archive_format(self.encoding.format, &self.archive)?;
        if self.encoding.volume_size.is_some() {
            if self.overwrite != OverwritePolicy::Refuse {
                return Err(Error::invalid_request(
                    "choose an unused archive name for split creation",
                ));
            }
            if self
                .archive
                .file_name()
                .and_then(|name| name.to_str())
                .is_none()
                || Format::from_path(&self.archive) != Some(format)
            {
                return Err(Error::invalid_request(
                    "choose a named archive with the format's filename extension for split creation",
                ));
            }
        }
        if self.encoding.encrypt_with_password {
            if !format
                .support_with(&Build::compiled())
                .write_encrypted
                .is_available()
            {
                return Err(Error::unsupported_format(
                    "this format cannot write a password-protected archive",
                ));
            }
            if self.archive == Path::new("-") {
                return Err(Error::invalid_request(
                    "choose a file for the verified encrypted archive",
                ));
            }
            if self.encoding.reproducible.is_some() {
                return Err(Error::invalid_request(
                    "password encryption cannot produce a reproducible archive",
                ));
            }
        }
        let (level, compression) = self.encoding.prepare(format)?;
        Ok(Validated {
            format,
            level,
            compression,
            roots,
            excludes,
        })
    }

    pub(super) fn run(
        &self,
        stdout: &mut Option<&mut Stdout<'_>>,
        progress: &Progress,
        asker: Option<&Asker>,
        ledger: &mut Ledger,
    ) -> Result<Outcome> {
        if self.encoding.encrypt_with_password {
            let password = crate::archive_secret::current().ok_or_else(|| {
                Error::new(
                    ErrorKind::PasswordRequired,
                    "enter a password to create this archive",
                )
            })?;
            return crate::archive_secret::with(
                Some(password),
                Some(crate::archive_secret::ZipEncryption::Aes),
                || self.run_create(stdout, progress, asker, ledger),
            );
        }
        self.run_create(stdout, progress, asker, ledger)
    }

    fn run_create(
        &self,
        stdout: &mut Option<&mut Stdout<'_>>,
        progress: &Progress,
        asker: Option<&Asker>,
        ledger: &mut Ledger,
    ) -> Result<Outcome> {
        let request = self.prepare()?;
        let canonical = crate::canonical_output(&self.archive)?;
        if self.encoding.verify && canonical.is_none() {
            return Err(Error::invalid_request(
                "only a named archive can be read back",
            ));
        }
        let destination = sink(stdout, canonical.as_deref().unwrap_or(&self.archive))?;
        let volume_output = canonical.as_deref().zip(self.encoding.volume_size);
        if let Some((path, _)) = volume_output {
            entry::volume_output::prepare(path)?;
        }
        let outputs = canonical.as_deref().into_iter().collect::<Vec<_>>();
        let mut approval = Approval {
            policy: self.overwrite,
            asker,
            prior: None,
            inputs: request.roots.iter().map(|(path, _)| path.clone()).collect(),
        };
        if volume_output.is_none()
            && let Some(path) = &canonical
            && !approval.check(path)?
            && fs::symlink_metadata(path).is_ok()
        {
            return Err(Error::new(
                ErrorKind::Conflict,
                format!("{} already exists", path.display()),
            ));
        }
        progress.phase(Phase::Scanning);
        let mut sources = entry::walk_sources(
            request.roots,
            &outputs,
            WalkSettings {
                depth_limit: usize::MAX,
                one_file_system: self.one_file_system,
                follow_symlinks: self.follow_symlinks,
                archive_inode: destination.stream_file(),
                report_output: true,
                ..WalkSettings::default()
            },
            |item| {
                Ok(if request.excludes.is_match(item.path) {
                    WalkDecision::Skip
                } else {
                    WalkDecision::Include
                })
            },
            |_, _, _| true,
        )?;
        check_members(&sources)?;
        let stamp =
            (self.encoding.reproducible).map(|seconds| FileTime::from_unix_time(seconds, 0));
        if let Some(stamp) = stamp {
            crate::reproducible::normalize(&mut sources, stamp);
        }
        progress.start(request.format.payload_total(&sources)?);
        let expected = RefCell::new(Expected::new(
            self.encoding.verify || self.encoding.encrypt_with_password,
        ));
        for source in &sources {
            let entry = &source.entry;
            expected
                .borrow_mut()
                .member(&entry.path, &entry.kind, entry.size);
        }
        let write = |output: &mut dyn std::io::Write| {
            expected.borrow_mut().write(output, |_, output| {
                crate::capabilities::with_rar(self.encoding.rar.as_deref(), || {
                    let mut output = progress.writer(output);
                    let comment = self.encoding.comment.as_deref();
                    crate::zip_comment::write(&mut output, comment, |output| {
                        request.format.encode_with(
                            output,
                            request.level,
                            request.compression,
                            stamp,
                            &sources,
                            progress,
                        )
                    })
                })
                .map(|_| ())
            })
        };
        let check = |file: &fs::File| expected.borrow_mut().check(&self.archive, file, progress);
        if let Some((path, size)) = volume_output {
            let mut staged = crate::stage_output(path, None)
                .with_context(|| format!("creating temporary output for {}", path.display()))?;
            crate::encode_staged(staged.as_file_mut(), write, check)?;
            progress.phase(Phase::FinalizingArchive);
            let count = entry::volume_output::publish(staged.as_file_mut(), path, size)?;
            for n in 1..=count {
                ledger.wrote(&crate::browse::volumes::piece_name(&self.archive, n));
            }
        } else {
            crate::write_output_verified(
                destination,
                |path| approval.check(path),
                None,
                None,
                write,
                check,
            )?;
            ledger.wrote(&self.archive);
        }
        progress.finish();
        Ok(Outcome::Created {
            format: request.format,
        })
    }
}

impl CreateEncoding {
    /// Check the encoding for a format before a caller has selected its sources or output path.
    pub fn validate_for(&self, format: Format) -> Result<()> {
        self.prepare(format).map(drop)
    }

    fn prepare(&self, format: Format) -> Result<(Option<u32>, ArchiveCompression)> {
        let support = format.support_with(&Build::compiled());
        if self.volume_size.is_some() && !support.create_volumes() {
            return Err(unsupported_setting(format, "numbered volumes"));
        }
        let mut level = self.level;
        if let Some(method) = &self.method {
            if !support
                .methods
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(method))
            {
                return Err(Error::new(
                    ErrorKind::UnsupportedMethod {
                        method: method.clone(),
                    },
                    format!(
                        "{} cannot write the compression method {method}",
                        format.name()
                    ),
                ));
            }
            if format == Format::Zip {
                if method.eq_ignore_ascii_case("store") {
                    if level.is_some_and(|level| level != 0) {
                        return Err(Error::invalid_request(
                            "the ZIP store method requires level 0",
                        ));
                    }
                    level = Some(0);
                } else if level == Some(0) {
                    return Err(Error::invalid_request(
                        "ZIP deflate needs a compression level above 0",
                    ));
                }
            }
        }
        if let Some(solid) = self.solid
            && solid != matches!(support.solid, Solid::Always)
        {
            return Err(unsupported_setting(format, "solid mode"));
        }
        if let Some(bytes) = self.dictionary_bytes {
            let range = support
                .create_dictionary_bytes()
                .ok_or_else(|| unsupported_setting(format, "dictionary size"))?;
            if !range.contains(&bytes) {
                return Err(Error::invalid_request(
                    "the XZ dictionary must be between 4 KiB and 64 MiB",
                ));
            }
        }
        if let Some(bytes) = self.block_bytes {
            if format != Format::Tar(Filter::Bzip3) {
                return Err(unsupported_setting(format, "block size"));
            }
            const MIB: u64 = 1 << 20;
            let blocks = bytes / MIB;
            if !bytes.is_multiple_of(MIB)
                || !(1..=u64::from(crate::codec::BZIP3_MAX_BLOCK_MIB)).contains(&blocks)
            {
                return Err(Error::invalid_request(
                    "the bzip3 block size must be a whole number of MiB from 1 to 511",
                ));
            }
            if level.is_some_and(|level| u64::from(level) != blocks) {
                return Err(Error::invalid_request(
                    "the bzip3 level and block size select different block sizes",
                ));
            }
            level = Some(blocks as u32);
        }
        if let Some(comment) = &self.comment {
            if format != Format::Zip {
                return Err(unsupported_setting(format, "a comment"));
            }
            crate::zip_comment::check(comment)?;
        }
        if self.rar.is_some() && format != Format::Rar {
            return Err(unsupported_setting(format, "a rar program"));
        }
        if let Some(seconds) = self.reproducible {
            if !matches!(format, Format::Tar(_) | Format::Zip) {
                return Err(unsupported_setting(format, "reproducible output"));
            }
            if seconds < 0 {
                return Err(Error::invalid_request(
                    "the time for a reproducible archive must not be before 1970",
                ));
            }
        }
        if let Some(threads) = self.threads {
            if !support.create_thread_limit() || self.dictionary_bytes.is_some() {
                return Err(unsupported_setting(format, "compression threads"));
            }
            if threads == 0 {
                return Err(Error::invalid_request(
                    "compression threads must be positive",
                ));
            }
        }
        format.check_create(level)?;
        Ok((
            level,
            ArchiveCompression {
                dictionary_bytes: self.dictionary_bytes,
                threads: self.threads,
            },
        ))
    }
}

fn unsupported_setting(format: Format, setting: &str) -> Error {
    Error::invalid_request(format!(
        "{} does not support selecting {setting}",
        format.name()
    ))
}

fn duplicate(path: &Path) -> Error {
    Error::invalid_request(format!("more than one source maps to {}", path.display()))
        .at_member(path)
}

fn check_members(sources: &[entry::Source]) -> Result<()> {
    if sources.is_empty() {
        return Err(Error::invalid_request(
            "no archive inputs after applying exclusions",
        ));
    }
    let mut members = HashMap::with_capacity(sources.len());
    for source in sources {
        crate::check_interrupt()?;
        let entry = &source.entry;
        if members
            .insert(entry.path.as_path(), matches!(entry.kind, Kind::Directory))
            .is_some()
        {
            return Err(duplicate(&entry.path));
        }
    }
    for source in sources {
        crate::check_interrupt()?;
        let path = &source.entry.path;
        if let Some(parent) = path
            .ancestors()
            .skip(1)
            .find(|parent| members.get(parent) == Some(&false))
        {
            return Err(Error::invalid_request(format!(
                "{} cannot contain {}",
                parent.display(),
                path.display()
            ))
            .at_member(path));
        }
    }
    Ok(())
}

struct Approval<'a> {
    policy: OverwritePolicy,
    asker: Option<&'a Asker>,
    prior: Option<Snapshot>,
    inputs: Vec<PathBuf>,
}

impl Approval<'_> {
    fn check(&mut self, path: &Path) -> Result<bool> {
        if self.policy == OverwritePolicy::Refuse {
            return Ok(false);
        }
        loop {
            let Some(current) = destination_state(path)? else {
                self.prior = None;
                return Ok(false);
            };
            if !matches!(current.state.kind, FileKind::File | FileKind::Symlink) {
                return Err(Error::new(
                    ErrorKind::Conflict,
                    format!("{} is not a regular archive destination", path.display()),
                ));
            }
            for input in &self.inputs {
                if destination_state(input)?
                    .is_some_and(|source| source.identity() == current.identity())
                {
                    return Err(Error::invalid_request(
                        "Choose a different output. Creation cannot replace a selected source.",
                    )
                    .at_member(input));
                }
            }
            if self.policy == OverwritePolicy::Replace || self.prior == Some(current) {
                return Ok(true);
            }
            let answer = self
                .asker
                .ok_or_else(|| Error::invalid_request(super::NO_ANSWERS))?
                .ask(QuestionKind::Confirmation {
                    action: Action::ReplaceArchive,
                    path: path.to_owned(),
                    message: format!("Replace the existing archive {}?", path.display()),
                })?;
            if !matches!(answer, Some(Answer::Confirm { yes: true })) {
                return Err(Error::new(
                    ErrorKind::Cancelled,
                    "archive replacement was declined",
                ));
            }
            if destination_state(path)? == Some(current) {
                self.prior = Some(current);
                return Ok(true);
            }
            crate::check_interrupt()?;
        }
    }
}

fn destination_state(path: &Path) -> Result<Option<Snapshot>> {
    Snapshot::from_metadata(crate::platform::cap_metadata(path, false), path)
}
