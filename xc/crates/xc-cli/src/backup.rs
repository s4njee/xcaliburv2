//! Named archive publication and read-back verification.
use crate::diagnostics::{self, Result};
use crate::progress::{self, Job, Kind, Mode};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use xc_core::archive::{self, Format};
use xc_core::browse::volumes;
use xc_core::codec;
use xc_core::entry::{self, Source, WalkDecision, WalkSettings};
use xc_core::error::Context;
use xc_core::job::{Create, Request};
use xc_core::manifest::{self, ArchiveWriter};
use xc_core::stream::tap::{Sha256, TapWriter};
use xc_core::{Error, ErrorKind, tarball};

#[derive(clap::Args, Default)]
pub(crate) struct Options {
    /// Show what would go into the archive, without writing anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Choose the level that compresses best within TIME, such as 30s or 5m.
    #[arg(
        long,
        value_name = "TIME",
        value_parser = crate::budget::parse,
        conflicts_with_all = ["level", "preset"],
        long_help = "Choose the level that compresses best within TIME, such as 30s or 5m.\nIt is for \
                     compressed tars, and measures some levels on samples of the files first. With \
                     --dry-run it shows what each format could do in that time. Other work on the \
                     computer can make it take longer."
    )]
    pub budget: Option<std::time::Duration>,
    /// Read back and verify every member before publishing the new archive.
    #[arg(long, overrides_with = "no_verify")]
    pub verify: bool,
    /// Don't verify, even when create.verify is set.
    #[arg(long, overrides_with = "verify")]
    pub no_verify: bool,
    /// Write a SHA-256 checksum to ARCHIVE.sha256.
    #[arg(long)]
    pub checksum: bool,
    /// Write archive and member digests to ARCHIVE.manifest. Defaults to BLAKE3.
    #[arg(long, overrides_with = "no_manifest")]
    pub manifest: bool,
    /// Skip manifest creation, even when create.manifest is set.
    #[arg(long, overrides_with = "manifest", conflicts_with_all = ["algorithms", "outboard"])]
    pub no_manifest: bool,
    /// Sign the manifest with a managed key name or key file prefix. Implies --manifest.
    #[arg(long, value_name = "KEY", conflicts_with_all = ["no_manifest", "split_size", "encrypt"])]
    pub sign: Option<PathBuf>,
    /// Also sign with the selected algorithm.
    #[arg(long, value_enum, requires = "sign", value_name = "ALGORITHM")]
    pub sign_also: Option<crate::signing::AdditionalSignature>,
    #[command(flatten)]
    pub hashes: crate::manifest_args::HashOptions,
    /// Use desktop-compatible ZIP names and metadata.
    #[arg(long = "for", value_enum, value_name = "PLATFORM")]
    pub profile: Option<crate::zip_portable::Profile>,
    /// Include .DS_Store when creating a ZIP.
    #[arg(long)]
    pub keep_mac_metadata: bool,
    /// Print the exact encoded byte count for the receiver of a pipe.
    #[arg(long)]
    pub print_size_hint: bool,
    /// Normalize release metadata using SOURCE_DATE_EPOCH. With --sign, also write SHA256SUMS.
    #[arg(long)]
    pub reproducible: bool,
    /// Leave extended attributes and ACLs out of a tar.
    #[arg(long)]
    pub no_xattrs: bool,
    #[command(flatten)]
    pub names: crate::release::Names,
    #[command(flatten)]
    pub leave_out: crate::leave_out::LeaveOut,
    /// Archive tracked working-tree files, ignoring untracked files.
    #[arg(long)]
    pub git: bool,
    /// Write independent tar shards of at most this size (for example 1G).
    #[arg(long, value_parser = crate::shards::parse, value_name = "SIZE")]
    pub split_size: Option<u64>,
    /// Cut the archive into files of this size, named .001, .002 and on, which 7-Zip opens too.
    /// All of them are needed to read it. The last can be smaller.
    #[arg(long, value_parser = crate::shards::parse, value_name = "SIZE",
          conflicts_with_all = ["split_size", "manifest", "checksum", "sign"])]
    pub volume_size: Option<u64>,
    /// Encrypt a ZIP or 7z with AES, or a ZIP with the legacy ZipCrypto method, or put the whole archive in an
    /// age file (age, a preview), as a name ending in .age does.
    #[arg(long, value_enum)]
    pub encrypt: Option<crate::passwd::Encryption>,
    #[command(flatten)]
    pub password: crate::passwd::Input,
    #[command(flatten)]
    pub weak: crate::strength::Weak,
    #[command(flatten)]
    pub age: crate::age_args::Seal,
    /// Who the archive is encrypted to, once the keys are read.
    #[arg(skip)]
    pub sealing: Option<crate::age_args::Sealed>,
}

pub(crate) fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub fn checksum_path(path: &Path) -> PathBuf {
    suffixed(path, ".sha256")
}

pub(crate) fn manifest_path(path: &Path) -> PathBuf {
    suffixed(path, ".manifest")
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

pub(crate) struct Hashing<W>(TapWriter<W, Sha256>);
impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
impl<W> Hashing<W> {
    pub(crate) fn new(writer: W) -> Self {
        Self(TapWriter::new(writer, Sha256::default()))
    }
    pub(crate) fn hex(self) -> String {
        format!("{:x}", self.0.finish().1)
    }
}

pub(crate) fn sha256(input: &mut dyn Read) -> xc_core::Result<String> {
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
    source: Option<&fs::Metadata>,
) -> xc_core::Result<tempfile::NamedTempFile> {
    let mut sidecar = xc_core::stage_output(&checksum_path(archive), source)?;
    write_checksum(&mut sidecar, archive, digest)?;
    sidecar.as_file().sync_all()?;
    Ok(sidecar)
}

fn write_checksum(output: &mut dyn Write, path: &Path, digest: &str) -> io::Result<()> {
    let leaf = path.file_name().unwrap_or_else(|| OsStr::new("archive"));
    manifest::write_checksum_line(output, digest, leaf.as_bytes())
}

fn stage_release_sums(
    path: &Path,
    archive: &Path,
    digest: &str,
    sidecars: [(&Path, &tempfile::NamedTempFile); 3],
) -> xc_core::Result<tempfile::NamedTempFile> {
    let mut sums = xc_core::stage_output(path, None)?;
    write_checksum(sums.as_file_mut(), archive, digest)?;
    for (path, file) in sidecars {
        write_checksum(sums.as_file_mut(), path, &sha256(&mut file.reopen()?)?)?;
    }
    sums.as_file().sync_all()?;
    Ok(sums)
}

pub(crate) fn create(mut request: Create, mut options: Options, mode: Mode) -> Result<()> {
    // PQ1.1: a name ending in .age, or --encrypt age, puts the archive in an age file.
    let inner = crate::age_args::inner_name(&request.archive);
    let sealed = inner.is_some() || matches!(options.encrypt, Some(crate::passwd::Encryption::Age));
    if !sealed {
        options
            .age
            .check_unused("Name the archive NAME.tar.zst.age, or add --encrypt age.")?;
    }
    if sealed {
        seal_request(&mut request, &mut options, inner.as_deref())?;
    }
    // Configured verification and manifests apply to named archives only.
    let named = request.archive != Path::new("-");
    let settings = crate::config::get();
    options.verify = !options.no_verify && (options.verify || (named && settings.create_verify()));
    options.manifest = !options.no_manifest
        && (options.manifest
            || options.sign.is_some()
            || options.hashes.is_explicit()
            || (named && settings.create_manifest()));
    if options.sign.is_some() {
        if !named {
            return Err(Error::invalid_request("--sign needs a named archive").into());
        }
        return create_inner(request, options, mode);
    }
    if sealed {
        return create_inner(request, options, mode);
    }
    if options.hashes.plain_hashes {
        return Err(diagnostics::Diagnostic::with_hint(
            Error::invalid_request("--plain-hashes is for archives inside age"),
            "The hashes of other archives are plain already.",
        ));
    }
    let format = request
        .format
        .or_else(|| Format::from_path(&request.archive));
    if let Some(encryption) = options.encrypt {
        match (format, encryption) {
            (Some(Format::Zip), _) | (Some(Format::SevenZip), crate::passwd::Encryption::Aes) => {}
            (Some(Format::SevenZip), _) => {
                return Err(
                    Error::invalid_request("7z archives are encrypted with --encrypt aes").into(),
                );
            }
            _ => {
                return Err(diagnostics::Diagnostic::with_hint(
                    Error::invalid_request("--encrypt aes is for ZIP and 7z archives"),
                    "Any tar can be encrypted with age: name the archive NAME.tar.zst.age.",
                ));
            }
        }
        if options.reproducible || options.profile.is_some() || options.split_size.is_some() {
            return Err(Error::invalid_request(
                "ZIP and 7z encryption cannot be combined with reproducible, portable or sharded output",
            )
            .into());
        }
    }
    if options.dry_run {
        // Nothing gets encrypted, so there is no password to ask for.
        return create_inner(request, options, mode);
    }
    let password = std::mem::take(&mut options.password);
    let destination = request.archive.clone();
    let hides_names = format == Some(Format::SevenZip);
    let weak_ok = options.weak.weak_ok;
    password.create(&destination, options.encrypt, hides_names, weak_ok, || {
        create_inner(request, options, mode)
    })
}

/// Check that an age-encrypted archive asks for nothing that would leave plaintext beside it,
/// settle its format from the name inside `.age`, and read who it is encrypted to.
fn seal_request(request: &mut Create, options: &mut Options, inner: Option<&Path>) -> Result<()> {
    options.encrypt = None;
    let refused = [
        (options.split_size.is_some(), "--split-size"),
        (options.profile.is_some(), "--for"),
        (
            options.print_size_hint && request.archive == Path::new("-"),
            "--print-size-hint to standard output",
        ),
    ];
    if let Some((_, flag)) = refused.iter().find(|(given, _)| *given) {
        return Err(diagnostics::Diagnostic::with_hint(
            Error::invalid_request(format!("{flag} is not available for an archive inside age")),
            "Leave it out, or make the archive first and encrypt it with age.",
        ));
    }
    if request.format.is_none() {
        request.format = inner
            .and_then(Format::from_path)
            .or_else(|| crate::config::get().create_format())
            .or(Some(Format::Tar(xc_core::codec::Filter::Zstd)));
    }
    let format = request.format.expect("the format was settled");
    if format == Format::Zip && options.reproducible {
        return Err(
            Error::invalid_request("--reproducible is not available for a ZIP inside age").into(),
        );
    }
    options.age.check_format(format)?;
    if !options.dry_run {
        options.sealing = Some(options.age.sealing(
            &options.password,
            options.weak.weak_ok,
            &request.archive,
            &request.sources,
        )?);
    }
    Ok(())
}

/// Write the archive through `encode` into `output`, inside age when `sealing` says so. Then the
/// result opens the archive, to check it.
pub(crate) fn sealed_write(
    sealing: Option<&crate::age_args::Sealed>,
    format: Format,
    output: &mut dyn Write,
    encode: &mut Encode<'_>,
) -> xc_core::Result<Option<xc_core::envelope::Identity>> {
    let Some(seal) = sealing else {
        return encode(output, None).map(|_| None);
    };
    if seal.armor {
        let (mut sealed, key) = seal.to.wrap_known(xc_core::envelope::armor(output)?)?;
        padded_write(seal.pad, &key.digest_key(), format, &mut sealed, encode)?;
        sealed.finish()?.finish()?;
        Ok(Some(key.identity()))
    } else {
        let (mut sealed, key) = seal.to.wrap_known(output)?;
        padded_write(seal.pad, &key.digest_key(), format, &mut sealed, encode)?;
        sealed.finish()?;
        Ok(Some(key.identity()))
    }
}

/// Writes an archive, and returns the index of a seekable tar.zst. The key is for the digests in a
/// manifest inside an encrypted archive.
type Encode<'a> = dyn FnMut(
        &mut dyn Write,
        Option<&manifest::DigestKey>,
    ) -> xc_core::Result<Option<xc_core::codec::ZstdSeekIndex>>
    + 'a;

fn padded_write(
    pad: bool,
    key: &manifest::DigestKey,
    format: Format,
    output: &mut dyn Write,
    encode: &mut Encode<'_>,
) -> xc_core::Result<()> {
    struct Counting<'a>(&'a mut dyn Write, u64);
    impl Write for Counting<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let count = self.0.write(buf)?;
            self.1 += count as u64;
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }
    let mut output = Counting(output, 0);
    let index = encode(&mut output, Some(key))?;
    if pad && xc_core::envelope::can_pad(format) {
        xc_core::envelope::pad(format, index, output.1, output.0)?;
    } else if let Some(index) = index {
        index.end(&mut output)?;
    }
    Ok(())
}

fn create_inner(mut request: Create, options: Options, mode: Mode) -> Result<()> {
    request.archive = expand_name(&request.archive)?;
    if options.git {
        request.sources =
            crate::release::tracked(&request.sources, options.names.directory.as_deref())?;
    }
    request.sources.extend(options.names.listed()?);
    let roots = crate::release::roots(&request.sources, &options.names)?;
    request.sources = roots.iter().map(|(disk, _)| disk.clone()).collect();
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
    if crate::report::on() && request.archive == Path::new("-") {
        return Err(Error::invalid_request(
            "--json and --jsonl write to standard output, so the archive needs a file",
        )
        .into());
    }
    let format = resolved_format(&request)?;
    if options.budget.is_some() {
        crate::budget::check(format)?;
    } else if request.level.is_none() {
        request.level = settings.archive_level(format)?;
    }
    if !options.manifest && options.budget.is_none() {
        explain_plan(format, request.level);
    }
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
    let output = run_create(&request, roots, options, format, &progress);
    let creation = output.map_err(|error| {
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
    if creation.dry_run {
        return Ok(());
    }
    if let Some((count, oversized)) = creation.shard_counts {
        let mut message = format!("Created {count} independent shards");
        if oversized != 0 {
            message.push_str(&format!(
                " ({oversized} single-member shards exceed the size target)"
            ));
        }
        progress.finish_named(&message);
    } else if creation.verified.is_some()
        || creation.checksummed
        || creation.signed
        || creation.volume_count.is_some()
    {
        let mut message = format!(
            "Created {}",
            crate::listing::safe(&request.archive.to_string_lossy())
        );
        match creation.volume_count {
            Some(1) => message.push_str(" in 1 volume"),
            Some(count) => message.push_str(&format!(" in {count} volumes")),
            None => {}
        }
        if let Some(count) = creation.verified {
            message.push_str(&format!(", verified {count} entries"));
        }
        if creation.checksummed {
            message.push_str(", wrote SHA-256 checksum");
        }
        if creation.signed {
            message.push_str(", signed manifest");
        }
        if creation.release_sums {
            message.push_str(", wrote SHA256SUMS");
        }
        progress.finish_named(&message);
    } else {
        progress.finish(None);
    }
    Ok(())
}

#[derive(Default)]
struct Creation {
    dry_run: bool,
    verified: Option<u64>,
    checksummed: bool,
    signed: bool,
    release_sums: bool,
    shard_counts: Option<(usize, usize)>,
    volume_count: Option<u64>,
}

/// The end of a dry run (SEL-4): what the archive would hold.
fn show_sources(
    archive: &Path,
    sources: &[Source],
    format: Format,
    level: Option<u32>,
    budget: Option<std::time::Duration>,
) -> xc_core::Result<()> {
    if crate::report::on() {
        for source in sources {
            let size = matches!(source.entry.kind, entry::Kind::File).then_some(source.entry.size);
            crate::report::planned(&source.entry.path, "add", size, None, None);
        }
        return Ok(());
    }
    let mut out = crate::stdout::stdout();
    let mut bytes = 0u64;
    for source in sources {
        let name = source.entry.path.to_string_lossy();
        let name = crate::listing::safe(&name);
        match source.entry.kind {
            entry::Kind::Directory => writeln!(out, "Would add {}/", name.trim_end_matches('/'))?,
            entry::Kind::File => {
                bytes = bytes.saturating_add(source.entry.size);
                let size = progress::amount(source.entry.size);
                writeln!(out, "Would add {name} ({size})")?;
            }
            _ => writeln!(out, "Would add {name}")?,
        }
    }
    let (count, noun) = match sources.len() {
        1 => (1, "entry"),
        count => (count, "entries"),
    };
    writeln!(
        out,
        "Dry run: {count} {noun} into {}, {} before compression. Nothing was written.",
        crate::listing::safe(&crate::target(archive)),
        progress::amount(bytes)
    )?;
    out.flush()?;
    if let Some(budget) = budget {
        crate::budget::compare(&mut out, sources, budget)?;
        out.flush()?;
    } else if let Format::Tar(filter) = format
        && filter != codec::Filter::None
        // Samples don't show what is alike far apart.
        && xc_core::resources::get().frames != xc_core::resources::Frames::Long
        && bytes >= WORTH_ESTIMATING
    {
        let guess = tarball::estimate(sources, filter, level, PATIENCE)?;
        let time = match guess.time {
            time if time.as_secs() == 0 => "less than a second".to_owned(),
            time => format!("about {}", x_term::fmt::elapsed(time)),
        };
        writeln!(
            out,
            "Estimate: about {} compressed (between {} and {}), in {time}.",
            progress::amount(guess.size),
            progress::amount(guess.at_least),
            progress::amount(guess.at_most),
        )?;
        out.flush()?;
    }
    Ok(())
}

/// Less than this is compressed at once, so that nobody needs to know beforehand.
const WORTH_ESTIMATING: u64 = 1 << 20;
/// How long an estimate may look at samples.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(2);

fn run_create(
    request: &Create,
    roots: Vec<(PathBuf, PathBuf)>,
    options: Options,
    format: Format,
    display: &progress::Display,
) -> xc_core::Result<Creation> {
    let started = std::time::Instant::now();
    let progress = display.progress();
    let named = request.archive != Path::new("-");
    let requested_hashes = options.hashes.selection();
    let member_options = options.hashes.member_options(requested_hashes.as_deref());
    member_options.validate()?;
    if member_options.outboard && (options.encrypt.is_some() || options.sealing.is_some()) {
        return Err(Error::invalid_request(
            "--outboard requires access to member bytes during manifest creation",
        ));
    }
    let algorithms = member_options.algorithms;
    if options.split_size.is_some() && (!named || !matches!(format, Format::Tar(_))) {
        return Err(Error::invalid_request(
            "--split-size needs a named tar archive",
        ));
    }
    if options.volume_size.is_some() && !named {
        return Err(Error::invalid_request(
            "--volume-size needs a named archive",
        ));
    }
    if options.manifest && !named {
        return Err(Error::invalid_request("--manifest needs a named archive"));
    }
    let epoch = options
        .reproducible
        .then(crate::release::timestamp)
        .transpose()?;
    let headers = epoch.map_or(
        crate::release::Headers::Everything {
            attributes: !options.no_xattrs,
        },
        crate::release::Headers::Reproducible,
    );
    if epoch.is_some() && !matches!(format, Format::Tar(_) | Format::Zip) {
        return Err(Error::invalid_request(
            "--reproducible is available for tar and ZIP",
        ));
    }
    if xc_core::resources::get().frames != xc_core::resources::Frames::ByLevel
        && format != Format::Tar(codec::Filter::Zstd)
    {
        return Err(Error::invalid_request(
            "--frame-size, --long and --no-seekable are for tar.zst",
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
    let manifest_path = (options.manifest && options.split_size.is_none())
        .then(|| manifest_path(output.as_deref().expect("named output")));
    let signature_paths = options.sign.as_ref().map(|_| {
        crate::signing::Sidecars::new(
            manifest_path
                .as_deref()
                .expect("signing requests a manifest"),
        )
    });
    let sums_path = (options.sign.is_some() && options.reproducible).then(|| {
        output
            .as_ref()
            .expect("named output")
            .with_file_name("SHA256SUMS")
    });
    let extra_paths = signature_paths
        .iter()
        .flat_map(|paths| [paths.hybrid.as_path(), paths.minisign.as_path()])
        .chain(sums_path.as_deref());
    let signed_bundle = if let Some(paths) = signature_paths.as_ref().filter(|_| !options.dry_run) {
        let output = output.as_deref().expect("named output");
        if sums_path.as_deref() == Some(output) {
            return Err(Error::invalid_request(
                "release archive cannot be named SHA256SUMS",
            ));
        }
        let sides = manifest_path
            .as_deref()
            .into_iter()
            .chain([paths.hybrid.as_path(), paths.minisign.as_path()])
            .chain(sidecar.as_deref())
            .chain(sums_path.as_deref());
        Some(crate::rewrite::Bundle::new(
            output,
            sides,
            request.overwrite,
        )?)
    } else {
        if let Some(output) = output.as_ref().filter(|_| options.split_size.is_none()) {
            if options.volume_size.is_some() {
                for path in volumes::pieces(output)?.values() {
                    check_output(path, request.overwrite)?;
                }
            } else {
                check_output(output, request.overwrite)?;
            }
        }
        let signatures = signature_paths
            .iter()
            .flat_map(|paths| [&paths.hybrid, &paths.minisign])
            .chain(&sums_path);
        for path in sidecar.iter().chain(&manifest_path).chain(signatures) {
            check_output(path, request.overwrite)?;
        }
        None
    };
    let avoid: Vec<&Path> = output
        .as_deref()
        .filter(|_| options.split_size.is_none())
        .into_iter()
        .chain(sidecar.as_deref())
        .chain(manifest_path.as_deref())
        .chain(extra_paths)
        .collect();
    use std::os::fd::AsFd;
    let mut leave_out = options.leave_out.filter()?;
    let sources = collect(
        roots,
        &avoid,
        WalkSettings {
            depth_limit: if options.names.no_recursion {
                0
            } else {
                usize::MAX
            },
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
                // A list says exactly what goes in.
                && (member.depth > 0 || options.names.files_from.is_none())
                && member.path.file_name() == Some(OsStr::new(".DS_Store"));
            let own_volume = options.volume_size.is_some()
                && output
                    .as_ref()
                    .is_some_and(|output| crate::shards::own_volume(member.disk, output));
            let why = if own_volume {
                Some("excluded as a volume of the output".to_owned())
            } else if own_shard {
                Some("excluded as an output shard".to_owned())
            } else if finder_metadata {
                Some("excluded as Finder metadata".to_owned())
            } else {
                leave_out
                    .reason(&member)?
                    .map(|reason| format!("left out by {reason}"))
            };
            let Some(why) = why else {
                return Ok(WalkDecision::Include);
            };
            display.decision(|| {
                format!(
                    "{}: {why}",
                    crate::listing::safe(&member.path.to_string_lossy())
                )
            });
            Ok(WalkDecision::Skip)
        },
    );
    leave_out.report();
    let mut sources = sources?;
    crate::warnings::check()?;
    crate::release::check_collisions(&mut sources)?;
    if let Some(epoch) = epoch {
        xc_core::reproducible::normalize(&mut sources, epoch);
    }
    if options.dry_run {
        display.clear_live_rows();
        crate::report::dry_run();
        show_sources(
            &request.archive,
            &sources,
            format,
            request.level,
            options.budget,
        )?;
        return Ok(Creation {
            dry_run: true,
            ..Creation::default()
        });
    }
    let chosen;
    let request = if let Some(budget) = options.budget {
        let budget = budget.saturating_sub(started.elapsed());
        chosen = Create {
            level: crate::budget::level(&sources, format, budget)?,
            ..request.clone()
        };
        &chosen
    } else {
        request
    };
    crate::report::counted(sources.len() as u64);
    progress.start(format.payload_total(&sources)?);
    if let Some(limit) = options.split_size {
        let counts = crate::shards::write(
            output.as_deref().expect("named output"),
            &sources,
            &crate::shards::Options {
                limit,
                format,
                level: request.level,
                headers,
                verify: options.verify,
                checksum: options.checksum,
                manifest: options.manifest.then_some(member_options),
                overwrite: request.overwrite,
            },
            progress,
        )?;
        return Ok(Creation {
            checksummed: options.checksum,
            shard_counts: Some(counts),
            ..Creation::default()
        });
    }
    let Some(output) = &output else {
        let mut writer = crate::stdout::stdout();
        if options.sealing.is_some() {
            sealed_write(
                options.sealing.as_ref(),
                format,
                &mut writer,
                &mut |output, _| {
                    crate::release::write(
                        format,
                        &mut progress.writer(output),
                        request.level,
                        &sources,
                        progress,
                        headers,
                        None,
                    )
                },
            )?;
            writer.flush()?;
            progress.finish();
            return Ok(Creation::default());
        }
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
                    headers,
                    None,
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
                headers,
                None,
            )?;
        }
        writer.flush()?;
        progress.finish();
        return Ok(Creation::default());
    };
    let mut stage = xc_core::stage_output(output, None).with_context(|| {
        format!(
            "creating temporary output for {}",
            request.archive.display()
        )
    })?;
    let mut manifest = None;
    let mut staged_archive_hash = None;
    let mut encode = |output: &mut dyn Write, key: Option<&manifest::DigestKey>| {
        // Only a tar.zst has room for a manifest inside. The one beside it is made below.
        if let Some(key) = key
            && manifest_path.is_some()
            && format == Format::Tar(codec::Filter::Zstd)
        {
            return write_sealed_manifest(
                output,
                request.level,
                &sources,
                progress,
                headers,
                options.hashes.inside_options(member_options, key),
            );
        }
        let Some(path) = manifest_path.as_ref().filter(|_| key.is_none()) else {
            let index = crate::release::write(
                format,
                &mut progress.writer(&mut *output),
                request.level,
                &sources,
                progress,
                headers,
                None,
            )?;
            output.flush()?;
            return Ok(index);
        };
        if matches!(format, Format::Tar(_)) {
            manifest = Some(write_tar_manifest(
                output,
                path,
                format,
                request.level,
                &sources,
                progress,
                headers,
                member_options,
            )?);
            return Ok(None);
        }
        let mut writer = BufWriter::with_capacity(
            128 * 1024,
            ArchiveWriter::with_algorithms(output, algorithms),
        );
        crate::release::write(
            format,
            &mut progress.writer(&mut writer),
            request.level,
            &sources,
            progress,
            headers,
            None,
        )?;
        let mut writer = writer.into_inner().map_err(|error| error.into_error())?;
        writer.flush()?;
        staged_archive_hash = Some(writer.finish().1);
        Ok(None)
    };
    let mut opens = None;
    let needs_digest = options.verify || options.checksum || sums_path.is_some();
    let digest = if custom_zip {
        crate::zip_portable::write(
            stage.as_file_mut(),
            request.level,
            &sources,
            progress,
            options.profile,
        )?;
        if options.manifest {
            stage.as_file_mut().rewind()?;
            let mut archive = ArchiveWriter::with_algorithms(io::sink(), algorithms);
            let digest = if needs_digest {
                let mut hashing = Hashing::new(&mut archive);
                xc_core::copy(stage.as_file_mut(), &mut hashing)?;
                Some(hashing.hex())
            } else {
                xc_core::copy(stage.as_file_mut(), &mut archive)?;
                None
            };
            staged_archive_hash = Some(archive.finish().1);
            digest
        } else if needs_digest {
            stage.as_file_mut().rewind()?;
            Some(sha256(stage.as_file_mut())?)
        } else {
            None
        }
    } else if let (Some(sealing), Some(path)) = (&options.sealing, &manifest_path) {
        let mut archive = ArchiveWriter::with_algorithms(stage.as_file_mut(), algorithms);
        let mut writer = Hashing::new(&mut archive);
        opens = sealed_write(Some(sealing), format, &mut writer, &mut encode)?;
        let digest = writer.hex();
        let outside = manifest::sealed_header(archive.finish().1);
        let mut file = xc_core::stage_output(path, None)?;
        manifest::write_header(file.as_file_mut(), &outside)?;
        file.as_file().sync_all()?;
        manifest = Some(file);
        Some(digest)
    } else if needs_digest {
        let mut writer = Hashing::new(stage.as_file_mut());
        opens = sealed_write(options.sealing.as_ref(), format, &mut writer, &mut encode)?;
        Some(writer.hex())
    } else {
        sealed_write(
            options.sealing.as_ref(),
            format,
            stage.as_file_mut(),
            &mut encode,
        )?;
        None
    };
    if let (Some(path), Some(archive)) = (&manifest_path, staged_archive_hash) {
        let mut records = BufWriter::new(tempfile::tempfile()?);
        if options.encrypt.is_none() {
            manifest::write_native_members(
                File::open(stage.path())?,
                format,
                member_options,
                &mut records,
            )?;
        }
        manifest = Some(stage_manifest(
            path,
            format,
            request.level,
            headers,
            archive,
            member_options.outboard,
            records,
        )?);
    }
    let verified = if options.verify {
        let inspect = || inspect_build(stage.path(), digest.as_deref().expect("computed digest"));
        let n = match opens {
            Some(identity) => xc_core::envelope::with_identities(vec![identity], inspect),
            None => inspect(),
        }?;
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
        .map(|_| checksum_file(output, digest.as_deref().expect("computed digest"), None))
        .transpose()?;
    if options.verify || options.checksum || options.manifest {
        stage.as_file().sync_all()?;
    }
    let hint = if options.print_size_hint {
        Some(stage.as_file().metadata()?.len())
    } else {
        None
    };
    let mut volume_count = None;
    if let Some(bundle) = signed_bundle {
        let key = options.sign.as_deref().expect("signed output has a key");
        let paths = signature_paths.as_ref().expect("signature output paths");
        let manifest_path = manifest_path.as_deref().expect("manifest output path");
        let mut manifest = manifest.expect("staged manifest");
        let no_password = crate::passwd::Input::default();
        let (hybrid, minisign) = crate::signing::stage_signatures(
            manifest.as_file_mut(),
            output,
            key,
            // The password of an archive that takes a passphrase is not the signing key's.
            match &options.sealing {
                Some(sealing) if sealing.takes_passphrase() => &no_password,
                _ => &options.password,
            },
            options.sign_also,
        )?;
        let sums = if let Some(sums_path) = &sums_path {
            Some(stage_release_sums(
                sums_path,
                output,
                digest.as_deref().expect("computed digest"),
                [
                    (manifest_path, &manifest),
                    (&paths.hybrid, &hybrid),
                    (&paths.minisign, &minisign),
                ],
            )?)
        } else {
            None
        };
        let mut sides = vec![manifest, hybrid, minisign];
        sides.extend(checksum);
        sides.extend(sums);
        bundle.publish(stage, sides, || Ok(()))?;
    } else if let Some(size) = options.volume_size {
        volume_count = Some(crate::shards::cut(stage, output, size, request.overwrite)?);
    } else {
        publish(stage, output, request.overwrite)?;
        if let (Some(checksum), Some(path)) = (checksum, sidecar) {
            publish(checksum, &path, request.overwrite)?;
        }
        if let (Some(manifest), Some(path)) = (manifest, manifest_path) {
            publish(manifest, &path, request.overwrite)?;
        }
    }
    progress.finish();
    if let Some(hint) = hint {
        print_hint(hint);
    }
    Ok(Creation {
        verified,
        checksummed: options.checksum,
        signed: options.sign.is_some(),
        release_sums: sums_path.is_some(),
        volume_count,
        ..Creation::default()
    })
}

/// Write a tar.zst with a manifest in it, but for the table at its end, which the returned index
/// writes. Nothing about the members reaches the disk in the clear.
fn write_sealed_manifest(
    output: &mut dyn Write,
    level: Option<u32>,
    sources: &[Source],
    progress: &xc_core::progress::Progress,
    headers: crate::release::Headers,
    options: manifest::MemberOptions<'_>,
) -> xc_core::Result<Option<codec::ZstdSeekIndex>> {
    let format = Format::Tar(codec::Filter::Zstd);
    let mut records = manifest::SealedRecords::new()?;
    let mut writer =
        BufWriter::with_capacity(128 * 1024, ArchiveWriter::with_options(output, options));
    let index = crate::release::write(
        format,
        &mut progress.writer(&mut writer),
        level,
        sources,
        progress,
        headers,
        Some(xc_core::tarball::ManifestMembers {
            options,
            hash_threads: 1,
            visit: &mut |member| manifest::write_member(&mut records, &member, options.algorithms),
        }),
    )?;
    let (output, archive) = writer
        .into_inner()
        .map_err(|error| error.into_error())?
        .finish();
    let Some(index) = index else {
        return Ok(None);
    };
    let header = manifest_header(format, level, headers.epoch(), archive, false);
    records.append(&header, index, output).map(Some)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn write_tar_manifest(
    output: &mut dyn Write,
    path: &Path,
    format: Format,
    level: Option<u32>,
    sources: &[Source],
    progress: &xc_core::progress::Progress,
    headers: crate::release::Headers,
    options: manifest::MemberOptions<'_>,
) -> xc_core::Result<tempfile::NamedTempFile> {
    let algorithms = options.algorithms;
    let mut records = BufWriter::new(tempfile::tempfile()?);
    let mut writer = BufWriter::with_capacity(
        128 * 1024,
        ArchiveWriter::with_algorithms(output, algorithms),
    );
    let mut record = |member| manifest::write_member(&mut records, &member, algorithms);
    let index = crate::release::write(
        format,
        &mut progress.writer(&mut writer),
        level,
        sources,
        progress,
        headers,
        Some(xc_core::tarball::ManifestMembers {
            options,
            hash_threads: 1,
            visit: &mut record,
        }),
    )?;
    let mut writer = writer.into_inner().map_err(|error| error.into_error())?;
    writer.flush()?;
    let (output, archive) = writer.finish();
    let mut sidecar = stage_manifest(
        path,
        format,
        level,
        headers,
        archive,
        options.outboard,
        records,
    )?;
    if let Some(index) = index {
        let size = sidecar.as_file().metadata()?.len();
        sidecar.as_file_mut().rewind()?;
        index.append_manifest(output, sidecar.as_file_mut(), size)?;
        output.flush()?;
    }
    Ok(sidecar)
}

fn stage_manifest(
    path: &Path,
    format: Format,
    level: Option<u32>,
    headers: crate::release::Headers,
    archive: manifest::Archive,
    outboard: bool,
    records: BufWriter<File>,
) -> xc_core::Result<tempfile::NamedTempFile> {
    let header = manifest_header(format, level, headers.epoch(), archive, outboard);
    let mut records = records.into_inner().map_err(|error| error.into_error())?;
    records.rewind()?;
    let mut manifest = xc_core::stage_output(path, None)?;
    manifest::write_header(manifest.as_file_mut(), &header)?;
    xc_core::copy(&mut records, manifest.as_file_mut())?;
    manifest.as_file().sync_all()?;
    Ok(manifest)
}

pub(crate) fn manifest_header(
    format: Format,
    level: Option<u32>,
    epoch: Option<filetime::FileTime>,
    archive: manifest::Archive,
    outboard: bool,
) -> manifest::Header {
    let mut settings = std::collections::BTreeMap::new();
    if let Some(level) = level {
        settings.insert("level".into(), level.into());
    }
    if let Some(epoch) = epoch {
        settings.insert("source_date_epoch".into(), epoch.unix_seconds().into());
    }
    let mut header = manifest::Header {
        algorithms: archive.digests.keys().copied().collect(),
        archive,
        format: format.suffixes()[0][1..].into(),
        settings,
        version: manifest::VERSION,
        extensions: Default::default(),
    };
    header.record_outboard_policy(outboard);
    header
}

fn print_hint(bytes: u64) {
    let _ = writeln!(io::stderr().lock(), "xc: --size-hint {bytes}");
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
