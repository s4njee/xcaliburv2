//! Named archive publication and read-back verification.
use crate::diagnostics::{self, Result};
use crate::progress::{self, Job, Kind, Mode};
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use xc_core::archive::{self, Format};
use xc_core::entry::{self, Source, WalkDecision, WalkSettings};
use xc_core::error::Context;
use xc_core::job::{Create, Request};
use xc_core::{Error, ErrorKind};

#[derive(clap::Args, Default)]
pub(crate) struct Options {
    /// Read back and verify every member before publishing the new archive.
    #[arg(long, overrides_with = "no_verify")]
    pub verify: bool,
    /// Don't verify, even when create.verify is set.
    #[arg(long, overrides_with = "verify")]
    pub no_verify: bool,
    /// Write a SHA-256 checksum to ARCHIVE.sha256.
    #[arg(long)]
    pub checksum: bool,
    /// Use desktop-compatible ZIP names and metadata.
    #[arg(long = "for", value_enum, value_name = "PLATFORM")]
    pub profile: Option<crate::zip_portable::Profile>,
    /// Include .DS_Store when creating a ZIP.
    #[arg(long)]
    pub keep_mac_metadata: bool,
    /// Print the exact encoded byte count for the receiver of a pipe.
    #[arg(long)]
    pub print_size_hint: bool,
    /// Sort entries and normalize release metadata using SOURCE_DATE_EPOCH.
    #[arg(long)]
    pub reproducible: bool,
    /// Prepend this relative path to member names.
    #[arg(long, value_name = "PATH")]
    pub prefix: Option<PathBuf>,
    /// Archive tracked working-tree files, ignoring untracked files.
    #[arg(long)]
    pub git: bool,
    /// Write independent tar shards of at most this size (for example 1G).
    #[arg(long, value_parser = crate::shards::parse, value_name = "SIZE")]
    pub split_size: Option<u64>,
    /// Encrypt a ZIP with AES or the legacy ZipCrypto method.
    #[arg(long, value_enum)]
    pub encrypt: Option<crate::passwd::Encryption>,
    #[command(flatten)]
    pub password: crate::passwd::Input,
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub fn checksum_path(path: &Path) -> PathBuf {
    suffixed(path, ".sha256")
}

pub fn expand_name(path: &Path) -> xc_core::Result<PathBuf> {
    let bytes = path.as_os_str().as_bytes();
    if !bytes.contains(&b'{') {
        return Ok(path.to_owned());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs();
    let now: libc::time_t = now.try_into().map_err(io::Error::other)?;
    let mut tm = std::mem::MaybeUninit::uninit();
    // SAFETY: the function receives a time value and writable storage.
    if unsafe { libc::gmtime_r(&now, tm.as_mut_ptr()) }.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: gmtime_r returned non-null.
    let tm = unsafe { tm.assume_init() };
    let date = format!(
        "{:04}-{:02}-{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday
    );
    let time = format!("{:02}{:02}{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec);
    let mut host = [0u8; 256];
    // SAFETY: the byte array gives gethostname room for exactly its length.
    let hostname = if unsafe { libc::gethostname(host.as_mut_ptr().cast(), host.len()) } == 0 {
        let end = host.iter().position(|&b| b == 0).unwrap_or(host.len());
        let name: String = host[..end]
            .iter()
            .map(|&b| {
                if b.is_ascii_alphanumeric() || b".-_".contains(&b) {
                    char::from(b)
                } else {
                    '-'
                }
            })
            .collect();
        if name.is_empty() {
            "localhost".into()
        } else {
            name
        }
    } else {
        "localhost".into()
    };
    let tokens = [
        (&b"{date}"[..], &date),
        (b"{time}", &time),
        (b"{host}", &hostname),
    ];
    let mut result = Vec::with_capacity(bytes.len());
    let mut remaining = bytes;
    while !remaining.is_empty() {
        if let Some((token, value)) = tokens
            .iter()
            .find(|(token, _)| remaining.starts_with(token))
        {
            result.extend(value.as_bytes());
            remaining = &remaining[token.len()..];
        } else {
            result.push(remaining[0]);
            remaining = &remaining[1..];
        }
    }
    Ok(PathBuf::from(OsString::from_vec(result)))
}

pub(crate) struct Scan<'a> {
    pub recover: bool,
    pub progress: &'a xc_core::progress::Progress,
}

pub(crate) fn collect(
    roots: impl IntoIterator<Item = (PathBuf, PathBuf)>,
    outputs: &[&Path],
    settings: WalkSettings,
    scan: Scan<'_>,
    mut visit: impl FnMut(entry::WalkMember<'_>) -> xc_core::Result<WalkDecision>,
) -> xc_core::Result<Vec<Source>> {
    let nested = std::cell::Cell::new(false);
    let warning_stage = crate::warnings::spool_path();
    let entries = entry::source_walk(
        roots,
        outputs,
        settings,
        |member| {
            nested.set(member.depth > 0);
            if warning_stage.as_ref().is_some_and(|stage| {
                stage.file_name() == member.disk.file_name()
                    && fs::canonicalize(member.disk).is_ok_and(|path| path == *stage)
            }) {
                return Ok(WalkDecision::Skip);
            }
            visit(member)
        },
        |_, _, _| true,
        |_, _| Ok(true),
    );
    let mut sources = Vec::new();
    let (mut files, mut bytes) = (0u64, 0u64);
    for entry in entries {
        let checked = entry.and_then(|source| {
            if scan.recover && matches!(source.entry.kind, entry::Kind::File) {
                rustix::fs::accessat(
                    rustix::fs::CWD,
                    &source.disk,
                    rustix::fs::Access::READ_OK,
                    rustix::fs::AtFlags::EACCESS,
                )
                .map_err(io::Error::from)
                .with_context(|| format!("opening {}", source.disk.display()))?;
            }
            Ok(source)
        });
        match checked {
            Ok(source) => {
                if matches!(source.entry.kind, entry::Kind::File) {
                    files += 1;
                    bytes = bytes.saturating_add(source.entry.size);
                    if files == 1 || files % 64 == 0 {
                        scan.progress.scanned(files, bytes);
                    }
                }
                sources.push(source);
            }
            Err(error) if scan.recover => {
                use crate::warnings::Kind;
                let kind = match error.kind() {
                    ErrorKind::PermissionDenied => Kind::Unreadable,
                    _ if nested.get()
                        && error
                            .downcast_ref::<io::Error>()
                            .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
                    {
                        Kind::Vanished
                    }
                    ErrorKind::UnsupportedFormat => Kind::Special,
                    _ => return Err(error),
                };
                crate::warnings::note(kind, error.to_string());
            }
            Err(error) => return Err(error),
        }
    }
    scan.progress.scanned(files, bytes);
    if sources.is_empty() {
        return Err(Error::invalid_request("no archive inputs"));
    }
    Ok(sources)
}

/// With -v, say how a seekable tar.zst will be written: "8 threads,
/// 32 MiB frames, 1.5 GiB budget".
pub(crate) fn explain_plan(format: Format, level: Option<u32>) {
    if format != Format::Tar(xc_core::codec::Filter::Zstd) || progress::verbose() == 0 {
        return;
    }
    let level = level.unwrap_or(3);
    let plan = xc_core::resources::zstd_plan(level);
    let limits = xc_core::resources::get();
    let why = match (limits.threads, limits.memory_limit) {
        (None, None) => {
            let machine = xc_core::resources::detect();
            match machine.memory() {
                Some(memory) if memory / 2 < xc_core::resources::DEFAULT_BUDGET => format!(
                    "; the budget is half the {} {}",
                    xc_core::resources::binary_size(memory),
                    machine.memory_source()
                ),
                _ => String::new(),
            }
        }
        _ => String::new(),
    };
    progress::warning_line(format!("xc: zstd level {level}: {plan}{why}"));
}

pub(crate) fn resolved_format(create: &Create) -> Result<Format> {
    let request = Request::Create(create.clone());
    request
        .validate()
        .map_err(|error| diagnostics::validation_error(&request, error))?;
    Ok(create
        .format
        .or_else(|| Format::from_path(&create.archive))
        .expect("validated format"))
}

pub(crate) fn check_output(path: &Path, overwrite: bool) -> xc_core::Result<()> {
    crate::warnings::protect(path)?;
    if !overwrite && fs::symlink_metadata(path).is_ok() {
        return Err(Error::new(
            ErrorKind::Conflict,
            format!("{} already exists", path.display()),
        ));
    }
    Ok(())
}

pub(crate) fn publish(
    file: tempfile::NamedTempFile,
    output: &Path,
    overwrite: bool,
) -> xc_core::Result<()> {
    xc_core::check_interrupt()?;
    crate::warnings::check()?;
    crate::warnings::protect(output)?;
    let published = if overwrite {
        file.persist(output)
    } else {
        file.persist_noclobber(output)
    };
    published
        .map_err(|error| error.error)
        .with_context(|| format!("publishing {}", output.display()))?;
    Ok(())
}

pub(crate) struct Hashing<W> {
    writer: W,
    hash: Sha256,
}
impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.writer.write(bytes)?;
        self.hash.update(&bytes[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}
impl<W> Hashing<W> {
    pub(crate) fn new(writer: W) -> Self {
        Self {
            writer,
            hash: Sha256::new(),
        }
    }
    pub(crate) fn hex(self) -> String {
        format!("{:x}", self.hash.finalize())
    }
}

fn sha256(input: &mut dyn Read) -> xc_core::Result<String> {
    let mut hashing = Hashing::new(io::sink());
    xc_core::copy(input, &mut hashing)?;
    Ok(hashing.hex())
}

pub(crate) fn inspect_build(path: &Path, expected_digest: &str) -> xc_core::Result<u64> {
    let mut input = File::open(path)?;
    if sha256(&mut input)? != expected_digest {
        return Err(Error::corrupt(
            "archive verification failed: the written bytes changed",
        ));
    }
    let mut count = 0;
    archive::visit(path, |_, data| {
        io::copy(data, &mut io::sink())?;
        count += 1;
        Ok(())
    })?;
    Ok(count)
}

pub(crate) fn checksum_file(
    archive: &Path,
    digest: &str,
) -> xc_core::Result<tempfile::NamedTempFile> {
    let mut sidecar = tempfile::NamedTempFile::new_in(xc_core::parent_of(archive))?;
    let leaf = archive
        .file_name()
        .unwrap_or_else(|| OsStr::new("archive"))
        .as_bytes();
    let escaped = leaf.iter().any(|b| b"\\\n\r".contains(b));
    if escaped {
        sidecar.write_all(b"\\")?;
    }
    write!(sidecar, "{digest}  ")?;
    for &byte in leaf {
        match byte {
            b'\\' => sidecar.write_all(b"\\\\")?,
            b'\n' => sidecar.write_all(b"\\n")?,
            b'\r' => sidecar.write_all(b"\\r")?,
            _ => sidecar.write_all(&[byte])?,
        }
    }
    sidecar.write_all(b"\n")?;
    sidecar.as_file().sync_all()?;
    Ok(sidecar)
}

pub(crate) fn create(request: Create, mut options: Options, mode: Mode) -> Result<()> {
    // create.verify applies to named archives; --verify on stdout stays an
    // error.
    let named = request.archive != Path::new("-");
    options.verify =
        !options.no_verify && (options.verify || (named && crate::config::get().create_verify()));
    if options.encrypt.is_some() {
        if request
            .format
            .or_else(|| Format::from_path(&request.archive))
            != Some(Format::Zip)
        {
            return Err(Error::invalid_request("encryption is available for ZIP creation").into());
        }
        if options.reproducible || options.profile.is_some() || options.split_size.is_some() {
            return Err(Error::invalid_request(
                "ZIP encryption cannot be combined with reproducible, portable or sharded output",
            )
            .into());
        }
    }
    let password = std::mem::take(&mut options.password);
    let destination = request.archive.clone();
    password.create(&destination, options.encrypt, || {
        create_inner(request, options, mode)
    })
}

fn create_inner(mut request: Create, options: Options, mode: Mode) -> Result<()> {
    request.archive = expand_name(&request.archive)?;
    if options.git {
        request.sources = crate::release::tracked(&request.sources)?;
    }
    if options.split_size.is_some()
        && request.format.is_none()
        && Format::from_path(&request.archive).is_none()
    {
        request.format = Some(Format::Tar(xc_core::codec::Filter::Zstd));
    }
    let settings = crate::config::get();
    if request.format.is_none() && Format::from_path(&request.archive).is_none() {
        request.format = settings.create_format();
    }
    let format = resolved_format(&request)?;
    if request.level.is_none() {
        request.level = settings.level(format);
    }
    explain_plan(format, request.level);
    let progress = progress::terminal(
        mode,
        Job {
            doing: "Creating",
            done: "Created",
            target: crate::target(&request.archive),
            context: crate::sources(&request.sources).map(|names| ("from", names)),
            kind: Kind::Compression,
        },
    );
    let splitting = options.split_size.is_some();
    let before = fs::symlink_metadata(&request.archive).ok();
    let output = run_create(&request, options, format, &progress);
    let (verified, checksummed, shard_counts) = output.map_err(|error| {
        if !error.is_cancelled() {
            return diagnostics::job_error(&Request::Create(request.clone()), error);
        }
        let path = crate::listing::safe(&request.archive.to_string_lossy());
        let message = if request.archive == Path::new("-") {
            "Interrupted. Standard output may contain an incomplete archive.".to_owned()
        } else if splitting {
            "Interrupted while creating shards. Shards already published are complete.".to_owned()
        } else {
            match (before, fs::symlink_metadata(&request.archive)) {
                (None, Err(e)) if e.kind() == io::ErrorKind::NotFound => {
                    format!("Interrupted. {path} was not created.")
                }
                (Some(before), Ok(after)) if entry::unchanged_file(&before, &after) => {
                    format!("Interrupted. {path} is unchanged; nothing was written to it.")
                }
                _ => format!("Interrupted. Check the current output at {path}."),
            }
        };
        diagnostics::Diagnostic::interrupted(error, message)
    })?;
    if let Some((count, oversized)) = shard_counts {
        let mut message = format!("Created {count} independent shards");
        if oversized != 0 {
            message.push_str(&format!(
                " ({oversized} single-member shards exceed the size target)"
            ));
        }
        progress.finish_named(&message);
    } else if verified.is_some() || checksummed {
        let mut message = format!(
            "Created {}",
            crate::listing::safe(&request.archive.to_string_lossy())
        );
        if let Some(count) = verified {
            message.push_str(&format!(", verified {count} entries"));
        }
        if checksummed {
            message.push_str(", wrote SHA-256 checksum");
        }
        progress.finish_named(&message);
    } else {
        progress.finish(None);
    }
    Ok(())
}

type Creation = (Option<u64>, bool, Option<(usize, usize)>);

fn run_create(
    request: &Create,
    options: Options,
    format: Format,
    display: &progress::Display,
) -> xc_core::Result<Creation> {
    let progress = display.progress();
    let named = request.archive != Path::new("-");
    if options.split_size.is_some() && (!named || !matches!(format, Format::Tar(_))) {
        return Err(Error::invalid_request(
            "--split-size needs a named tar archive",
        ));
    }
    let epoch = options
        .reproducible
        .then(crate::release::timestamp)
        .transpose()?;
    if epoch.is_some() && !matches!(format, Format::Tar(_) | Format::Zip) {
        return Err(Error::invalid_request(
            "--reproducible is available for tar and ZIP",
        ));
    }
    let custom_zip = format == Format::Zip && (options.profile.is_some() || epoch.is_some());
    if options.profile.is_some() && format != Format::Zip {
        return Err(Error::invalid_request("--for applies only to ZIP output"));
    }
    if !named && (options.verify || options.checksum) {
        return Err(Error::invalid_request(
            "--verify and --checksum need a named archive",
        ));
    }
    let output = xc_core::canonical_output(&request.archive)?;
    let sidecar = (options.checksum && options.split_size.is_none())
        .then(|| checksum_path(output.as_deref().expect("named output")));
    if let Some(output) = output.as_ref().filter(|_| options.split_size.is_none()) {
        check_output(output, request.overwrite)?;
    }
    if let Some(sidecar) = &sidecar {
        check_output(sidecar, request.overwrite)?;
    }
    let avoid: Vec<&Path> = output
        .as_deref()
        .filter(|_| options.split_size.is_none())
        .into_iter()
        .chain(sidecar.as_deref())
        .collect();
    let roots = crate::release::roots(&request.sources, options.prefix.as_deref())?;
    use std::os::fd::AsFd;
    let mut sources = collect(
        roots,
        &avoid,
        WalkSettings {
            depth_limit: usize::MAX,
            report_output: true,
            archive_inode: (!named)
                .then(|| xc_core::file_identity(io::stdout().as_fd()))
                .flatten(),
            ..WalkSettings::default()
        },
        Scan {
            recover: true,
            progress,
        },
        |member| {
            let own_shard = options.split_size.is_some()
                && output
                    .as_ref()
                    .is_some_and(|output| crate::shards::own_output(member.disk, output, format));
            let finder_metadata = format == Format::Zip
                && !options.keep_mac_metadata
                && member.path.file_name() == Some(OsStr::new(".DS_Store"));
            if own_shard || finder_metadata {
                display.decision(|| {
                    format!(
                        "{}: excluded as {}",
                        crate::listing::safe(&member.path.to_string_lossy()),
                        if own_shard {
                            "an output shard"
                        } else {
                            "Finder metadata"
                        }
                    )
                });
            }
            Ok(if own_shard || finder_metadata {
                WalkDecision::Skip
            } else {
                WalkDecision::Include
            })
        },
    )?;
    crate::warnings::check()?;
    if let Some(epoch) = epoch {
        crate::release::normalize(&mut sources, epoch);
    }
    progress.start(format.payload_total(&sources)?);
    if let Some(limit) = options.split_size {
        let counts = crate::shards::write(
            output.as_deref().expect("named output"),
            &sources,
            &crate::shards::Options {
                limit,
                format,
                level: request.level,
                epoch,
                verify: options.verify,
                checksum: options.checksum,
                overwrite: request.overwrite,
            },
            progress,
        )?;
        return Ok((None, options.checksum, Some(counts)));
    }
    let Some(output) = &output else {
        let mut writer = crate::stdout::stdout();
        if custom_zip || options.print_size_hint {
            let mut staged = tempfile::tempfile()?;
            if custom_zip {
                crate::zip_portable::write(
                    &mut staged,
                    request.level,
                    &sources,
                    progress,
                    options.profile,
                )?;
            } else {
                crate::release::write(
                    format,
                    &mut progress.writer(&mut staged),
                    request.level,
                    &sources,
                    progress,
                    epoch,
                )?;
            }
            crate::warnings::check()?;
            if options.print_size_hint {
                print_hint(staged.metadata()?.len());
            }
            staged.rewind()?;
            xc_core::copy(&mut staged, &mut progress.writer(&mut writer))?;
        } else {
            crate::release::write(
                format,
                &mut progress.writer(&mut writer),
                request.level,
                &sources,
                progress,
                epoch,
            )?;
        }
        writer.flush()?;
        progress.finish();
        return Ok((None, false, None));
    };
    let mut stage =
        tempfile::NamedTempFile::new_in(xc_core::parent_of(output)).with_context(|| {
            format!(
                "creating temporary output for {}",
                request.archive.display()
            )
        })?;
    let digest = if custom_zip {
        crate::zip_portable::write(
            stage.as_file_mut(),
            request.level,
            &sources,
            progress,
            options.profile,
        )?;
        if options.verify || options.checksum {
            stage.as_file_mut().rewind()?;
            Some(sha256(stage.as_file_mut())?)
        } else {
            None
        }
    } else if options.verify || options.checksum {
        let mut writer = Hashing::new(stage.as_file_mut());
        crate::release::write(
            format,
            &mut progress.writer(&mut writer),
            request.level,
            &sources,
            progress,
            epoch,
        )?;
        writer.flush()?;
        Some(writer.hex())
    } else {
        crate::release::write(
            format,
            &mut progress.writer(stage.as_file_mut()),
            request.level,
            &sources,
            progress,
            epoch,
        )?;
        stage.flush()?;
        None
    };
    let verified = if options.verify {
        let n = inspect_build(stage.path(), digest.as_deref().expect("computed digest"))?;
        let expected = sources
            .iter()
            .filter(|source| {
                matches!(format, Format::Tar(_)) || source.entry.path != Path::new(".")
            })
            .count();
        if n != expected as u64 {
            return Err(Error::corrupt(format!(
                "archive verification failed: read {n} entries, expected {}",
                expected
            )));
        }
        Some(n)
    } else {
        None
    };
    let checksum = sidecar
        .as_ref()
        .map(|_| checksum_file(output, digest.as_deref().expect("computed digest")))
        .transpose()?;
    if options.verify || options.checksum {
        stage.as_file().sync_all()?;
    }
    let hint = if options.print_size_hint {
        Some(stage.as_file().metadata()?.len())
    } else {
        None
    };
    publish(stage, output, request.overwrite)?;
    if let (Some(checksum), Some(path)) = (checksum, sidecar) {
        publish(checksum, &path, request.overwrite)?;
    }
    progress.finish();
    if let Some(hint) = hint {
        print_hint(hint);
    }
    Ok((verified, options.checksum, None))
}

fn print_hint(bytes: u64) {
    let _ = writeln!(io::stderr().lock(), "xc: --size-hint {bytes}");
}

pub fn verify(archive: &Path, progress: &xc_core::progress::Progress) -> Result<()> {
    if archive == Path::new("-") {
        return Err(Error::invalid_request("xc verify needs a named archive").into());
    }
    let sidecar = checksum_path(archive);
    let mut input =
        File::open(&sidecar).with_context(|| format!("opening checksum {}", sidecar.display()))?;
    let mut bytes = Vec::new();
    (&mut input).take(8193).read_to_end(&mut bytes)?;
    let line = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    let line = line.strip_prefix(b"\\").unwrap_or(line);
    let expected = line
        .get(..64)
        .filter(|value| value.iter().all(u8::is_ascii_hexdigit));
    let expected = expected
        .filter(|_| line.get(64).is_none_or(|byte| byte.is_ascii_whitespace()))
        .filter(|_| bytes.len() <= 8192 && !line.contains(&b'\n'))
        .ok_or_else(|| {
            Error::invalid_request(format!(
                "{} does not contain a single SHA-256 record",
                sidecar.display()
            ))
        })?;
    let archive_file =
        File::open(archive).with_context(|| format!("opening {}", archive.display()))?;
    progress.begin(
        Some(archive_file.metadata()?.len()),
        xc_core::progress::Phase::Reading,
    );
    let actual = sha256(&mut progress.reader(archive_file))?;
    if !actual.as_bytes().eq_ignore_ascii_case(expected) {
        return Err(Error::corrupt(format!(
            "{}: SHA-256 checksum did not match",
            archive.display()
        ))
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readback_detects_a_modified_payload_in_a_plain_tar() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("backup.tar");
        let mut tar = tar::Builder::new(File::create(&path).unwrap());
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o644);
        header.set_size(7);
        header.set_cksum();
        tar.append_data(&mut header, "member", &b"payload"[..])
            .unwrap();
        tar.finish().unwrap();
        let digest = sha256(&mut File::open(&path).unwrap()).unwrap();
        assert_eq!(inspect_build(&path, &digest).unwrap(), 1);
        let mut file = File::options().write(true).open(&path).unwrap();
        file.seek(io::SeekFrom::Start(512)).unwrap();
        file.write_all(b"X").unwrap();
        assert!(
            inspect_build(&path, &digest)
                .unwrap_err()
                .to_string()
                .contains("changed")
        );
    }
}
