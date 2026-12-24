//! Release archive input selection and normalized tar metadata.
use clap::builder::TypedValueParser as _;
use filetime::FileTime;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use xc_core::archive::Format;
use xc_core::codec::ZstdSeekIndex;
use xc_core::entry::{self, Kind, Source};
use xc_core::progress::{Phase, Progress};
use xc_core::tarball::{self, Account, CreateMetadata, CreateSettings, NameKind, Style};
use xc_core::{Error, Result};

pub(crate) fn tracked(paths: &[PathBuf], directory: Option<&Path>) -> Result<Vec<PathBuf>> {
    let directory = directory.unwrap_or(Path::new("."));
    let output = Command::new("git")
        .current_dir(directory)
        .args([
            "--literal-pathspecs",
            "ls-files",
            "--cached",
            "--deduplicate",
            "-z",
            "--",
        ])
        .args(paths)
        .output()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Error::new(
                    xc_core::ErrorKind::HelperMissing { helper: "git" },
                    "--git needs git on PATH",
                )
            } else {
                error.into()
            }
        })?;
    if !output.status.success() {
        return Err(Error::invalid_request(format!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let mut files = Vec::new();
    for raw in output
        .stdout
        .split(|&byte| byte == 0)
        .filter(|name| !name.is_empty())
    {
        let path = PathBuf::from(OsString::from_vec(raw.to_vec()));
        match directory.join(&path).symlink_metadata() {
            Ok(meta) if !meta.is_dir() => files.push(path),
            Ok(_) => {} // A gitlink does not make its checkout tracked by the enclosing repo.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(files)
}

/// How `xc create` finds its inputs and names them in the archive (SEL-3).
#[derive(clap::Args, Default)]
pub(crate) struct Names {
    /// Resolve the inputs from this directory. The archive's own path is not affected.
    #[arg(short = 'C', long, value_name = "DIR")]
    pub directory: Option<PathBuf>,
    /// Add SRC under the name DST. Repeat for more inputs. The last = separates the two.
    #[arg(long = "as", value_name = "SRC=DST", value_parser = clap::builder::OsStringValueParser::new().try_map(renamed), conflicts_with = "git")]
    pub stored_as: Vec<Renamed>,
    /// Also add the names in this file, one on each line. Use - to read them from standard input.
    #[arg(long, value_name = "FILE", conflicts_with = "git")]
    pub files_from: Option<PathBuf>,
    /// The names in --files-from end with a NUL byte instead of a line break.
    #[arg(short = '0', long, requires = "files_from")]
    pub null: bool,
    /// Add folders without what is in them.
    #[arg(long, conflicts_with = "git")]
    pub no_recursion: bool,
    /// Store absolute inputs under their whole path, without the leading /.
    #[arg(long)]
    pub absolute_names: bool,
    /// Prepend this relative path to member names.
    #[arg(long, value_name = "PATH")]
    pub prefix: Option<PathBuf>,
}

impl Names {
    /// The inputs that `--files-from` lists.
    pub(crate) fn listed(&self) -> Result<Vec<PathBuf>> {
        let Some(file) = &self.files_from else {
            return Ok(Vec::new());
        };
        let mut text = Vec::new();
        if file == Path::new("-") {
            std::io::stdin()
                .lock()
                .read_to_end(&mut text)
                .map_err(|error| Error::from(error).context("reading names from standard input"))?;
        } else {
            text = std::fs::read(file)
                .map_err(|error| Error::io(error, "reading names from", file))?;
        }
        let end = if self.null { 0 } else { b'\n' };
        if !self.null && text.contains(&0) {
            return Err(Error::invalid_request(
                "the names in --files-from end with NUL bytes; add --null",
            ));
        }
        let names: Vec<_> = text
            .split(|&byte| byte == end)
            .filter(|name| !name.is_empty())
            .map(|name| PathBuf::from(OsStr::from_bytes(name)))
            .collect();
        if names.is_empty() {
            crate::warnings::tip("--files-from lists no names");
        }
        Ok(names)
    }
}

/// One `--as SRC=DST`.
#[derive(Clone)]
pub(crate) struct Renamed {
    source: PathBuf,
    member: PathBuf,
    /// DST is the archive's root or ends in /, so SRC has to be a directory.
    directory: bool,
}

fn renamed(text: OsString) -> std::result::Result<Renamed, String> {
    let bytes = text.as_bytes();
    let split = bytes
        .iter()
        .rposition(|&byte| byte == b'=')
        .ok_or("use SRC=DST, such as build/out=project-1.2")?;
    let (source, member) = (&bytes[..split], &bytes[split + 1..]);
    if source.is_empty() || member.is_empty() {
        return Err("SRC and DST cannot be empty".into());
    }
    let clean = entry::stripped(Path::new(OsStr::from_bytes(member)), 0)
        .map_err(|_| "DST must be a relative path without ..")?
        .expect("nothing stripped by a zero count");
    Ok(Renamed {
        source: PathBuf::from(OsStr::from_bytes(source)),
        directory: member.ends_with(b"/") || clean.as_os_str().is_empty(),
        member: or_dot(clean),
    })
}

fn or_dot(member: PathBuf) -> PathBuf {
    if member.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        member
    }
}

/// The name an input is stored under. An absolute one is named by its last component, as if its
/// parent were the current directory; a relative one keeps its path.
fn member_name(path: &Path, absolute_names: bool) -> Result<PathBuf> {
    if path.is_absolute()
        && !absolute_names
        && let Some(name) = path.file_name()
    {
        return Ok(name.into());
    }
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(Error::invalid_request(format!(
            "cannot store {} under a name with ..; name it with --as SRC=DST, or use -C DIR",
            path.display()
        )));
    }
    entry::member_name(path)
}

/// Pair each input's path on disk with its name in the archive.
pub(crate) fn roots(paths: &[PathBuf], names: &Names) -> Result<Vec<(PathBuf, PathBuf)>> {
    let on_disk = |path: &Path| match &names.directory {
        Some(directory) => directory.join(path),
        None => path.to_owned(),
    };
    let mut roots = Vec::with_capacity(paths.len() + names.stored_as.len());
    for path in paths {
        // An input that --as also names is renamed, not stored twice.
        if !names
            .stored_as
            .iter()
            .any(|renamed| renamed.source == *path)
        {
            roots.push((on_disk(path), member_name(path, names.absolute_names)?));
        }
    }
    for renamed in &names.stored_as {
        let disk = on_disk(&renamed.source);
        if renamed.directory && std::fs::symlink_metadata(&disk).is_ok_and(|meta| !meta.is_dir()) {
            return Err(Error::invalid_request(format!(
                "--as names a directory for {}, which is not one; give the file's whole new name",
                disk.display()
            )));
        }
        roots.push((disk, renamed.member.clone()));
    }
    if let Some(prefix) = &names.prefix {
        let prefix = entry::stripped(prefix, 0)?.expect("nothing stripped by a zero count");
        for (_, member) in &mut roots {
            *member = or_dot(if member == Path::new(".") {
                prefix.clone()
            } else {
                prefix.join(&*member)
            });
        }
    }
    let mut seen = HashMap::with_capacity(roots.len());
    for (disk, member) in &roots {
        if let Some(first) = seen.insert(clean(member), disk)
            && !same_input(first, disk)
        {
            return Err(collision(first, disk, member));
        }
    }
    Ok(roots)
}

/// Refuse inputs whose files would take each other's place when the archive is extracted, and take
/// out what is there twice, such as a file that is named beside its folder.
pub(crate) fn check_collisions(sources: &mut Vec<Source>) -> Result<()> {
    let mut seen = HashMap::with_capacity(sources.len());
    let mut again = HashSet::new();
    for (at, source) in sources.iter().enumerate() {
        let first = match seen.entry(clean(&source.entry.path)) {
            Entry::Vacant(place) => {
                place.insert(source);
                continue;
            }
            Entry::Occupied(first) => *first.get(),
        };
        let same = |a: &Source, b: &Source| {
            (a.metadata.dev(), a.metadata.ino()) == (b.metadata.dev(), b.metadata.ino())
        };
        let directories = first.metadata.is_dir() && source.metadata.is_dir();
        if !directories && !same(first, source) {
            return Err(collision(&first.disk, &source.disk, &source.entry.path));
        }
        again.insert(at);
    }
    drop(seen);
    if !again.is_empty() {
        let mut at = 0..;
        sources.retain(|_| !again.contains(&at.next().expect("endless")));
    }
    Ok(())
}

/// `member` without `.` components, so that `./a` and `a` are one name.
fn clean(member: &Path) -> PathBuf {
    member
        .components()
        .filter(|part| *part != Component::CurDir)
        .collect()
}

fn same_input(a: &Path, b: &Path) -> bool {
    a == b
        || std::fs::canonicalize(a)
            .and_then(|a| Ok(a == std::fs::canonicalize(b)?))
            .unwrap_or(false)
}

fn collision(first: &Path, second: &Path, member: &Path) -> Error {
    Error::invalid_request(format!(
        "{} and {} would both be stored as {}; rename one with --as SRC=DST",
        first.display(),
        second.display(),
        member.display()
    ))
}

pub(crate) fn timestamp() -> Result<FileTime> {
    match std::env::var("SOURCE_DATE_EPOCH") {
        Ok(value) => value
            .parse::<i64>()
            .ok()
            .filter(|&epoch| epoch >= 0)
            .map(|epoch| FileTime::from_unix_time(epoch, 0))
            .ok_or_else(|| {
                Error::invalid_request("SOURCE_DATE_EPOCH must be a nonnegative integer in seconds")
            }),
        Err(std::env::VarError::NotPresent) => Ok(FileTime::from_unix_time(0, 0)),
        Err(_) => Err(Error::invalid_request(
            "SOURCE_DATE_EPOCH must be a nonnegative integer in seconds",
        )),
    }
}

pub(crate) fn normalize(sources: &mut [Source], stamp: FileTime) {
    sources.sort_by(|a, b| a.entry.path.cmp(&b.entry.path));
    for source in sources {
        let executable = source.entry.mode & 0o111 != 0;
        source.entry.mtime = Some(stamp);
        source.entry.mode = match source.entry.kind {
            Kind::Directory => 0o755,
            Kind::Symlink(_) => 0o777,
            Kind::File if executable => 0o755,
            _ => 0o644,
        };
    }
}

/// What the headers of a tar say about each file.
#[derive(Clone, Copy)]
pub(crate) enum Headers {
    /// All that `xc extract` restores: exact times, holes, and with `attributes` extended attributes
    /// and ACLs.
    Everything { attributes: bool },
    /// The same for the same files on any machine, with this time for all of them.
    Reproducible(FileTime),
}

impl Headers {
    pub(crate) fn epoch(self) -> Option<FileTime> {
        match self {
            Self::Everything { .. } => None,
            Self::Reproducible(epoch) => Some(epoch),
        }
    }
}

pub(crate) fn write(
    format: Format,
    output: &mut dyn Write,
    level: Option<u32>,
    sources: &[Source],
    progress: &Progress,
    headers: Headers,
    mut manifest_member: Option<tarball::ManifestMembers<'_>>,
) -> Result<Option<ZstdSeekIndex>> {
    let Format::Tar(filter) = format else {
        if headers.epoch().is_none() && manifest_member.is_none() {
            return format.encode_with_index(output, level, sources, progress);
        }
        return Err(Error::invalid_request("this writer requires tar output"));
    };
    let use_parallel_hashing = manifest_member.as_ref().is_some_and(|recorder| {
        use xc_core::manifest::{Algorithm, PARALLEL_MEMBER_THRESHOLD};
        !recorder.options.outboard
            && [Algorithm::Blake3, Algorithm::Blake3Keyed]
                .iter()
                .any(|algorithm| recorder.options.algorithms.contains(algorithm))
            && sources.iter().any(|source| {
                matches!(source.entry.kind, Kind::File)
                    && source.entry.size > PARALLEL_MEMBER_THRESHOLD
            })
    });
    let (plan, hash_threads) = if !use_parallel_hashing {
        (None, 1)
    } else if filter == xc_core::codec::Filter::Zstd {
        let (plan, threads) = xc_core::resources::zstd_manifest_plan(level.unwrap_or(3));
        (Some(plan), threads)
    } else {
        (None, xc_core::resources::manifest_hash_threads())
    };
    if manifest_member.is_some() && crate::progress::verbose() > 0 {
        if let Some(plan) = plan
            && hash_threads > 1
        {
            let level = level.unwrap_or(3);
            crate::progress::warning_line(format!(
                "xc: zstd level {level}: {plan} with {hash_threads} BLAKE3 workers"
            ));
        } else {
            crate::backup::explain_plan(format, level);
            if hash_threads > 1 {
                crate::progress::warning_line(format!("xc: {hash_threads} BLAKE3 workers"));
            }
        }
    }
    let (style, metadata) = match headers {
        Headers::Reproducible(stamp) => (
            Style::Gnu,
            CreateMetadata {
                reproducible: true,
                owner: Some(Account::parse(OsStr::new("0"), NameKind::User, None)?),
                group: Some(Account::parse(OsStr::new("0"), NameKind::Group, None)?),
                numeric_owner: true,
                time: Some(stamp),
                ..CreateMetadata::default()
            },
        ),
        Headers::Everything { attributes } => (Style::Pax, CreateMetadata::everyday(attributes)),
    };
    let options = manifest_member.as_ref().map(|recorder| recorder.options);
    let mut visit = |member| (manifest_member.as_mut().expect("manifest recorder").visit)(member);
    filter.encode_archive_with_plan(
        output,
        level,
        plan,
        |writer| {
            tarball::create_with(
                writer,
                sources,
                progress,
                None,
                CreateSettings {
                    manifest_member: options.map(|options| tarball::ManifestMembers {
                        options,
                        hash_threads,
                        visit: &mut visit,
                    }),
                    ..CreateSettings::new(style, &metadata)
                },
            )
        },
        || progress.phase(Phase::FinishingCompression),
    )
}
