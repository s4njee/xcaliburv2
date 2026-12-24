//! Verified rewriting of archives. Tar, ZIP and 7z transfer members directly
//! between readers and writers; the RARLAB backend stages a filesystem tree.
use crate::diagnostics::{self, Result};
use crate::progress::{self, Job, Kind as ProgressKind, Mode};
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};
use xc_core::archive::{self, Format, MemberSink};
use xc_core::browse::{ArchiveIndex, EntryId, EntryKind};
use xc_core::entry::{self, Entry, Kind};
use xc_core::error::Context;
use xc_core::manifest::{self, Member, Reader};
use xc_core::progress::Progress;
use xc_core::{Error, Result as CoreResult};

mod publication;
pub(crate) use publication::{Bundle, Targets, lock_parent, publish_new_bundle};

type ConversionMembers<'a> = Reader<BufReader<&'a mut File>>;

struct SourceManifest {
    file: File,
    header: manifest::Header,
}

pub(crate) fn output_name(input: &Path, old: Format, new: Format) -> PathBuf {
    let leaf = input
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("archive"));
    let mut basename = crate::extract::without_suffix(leaf, old.suffixes().iter().copied())
        .unwrap_or(leaf)
        .to_owned();
    if old == new {
        basename.push(".recompressed");
    }
    basename.push(new.suffixes()[0]);
    input.with_file_name(basename)
}

/// Which command writes the new archive.
pub(crate) enum How<'a> {
    /// `convert`, which may put it inside age.
    Convert(Option<&'a crate::age_args::Sealed>),
    Recompress,
}

pub(crate) fn run(
    input: PathBuf,
    output: Option<PathBuf>,
    format: Option<Format>,
    level: Option<u32>,
    overwrite: bool,
    how: How<'_>,
    mode: Mode,
) -> Result<()> {
    let (recompress, sealing) = match how {
        How::Convert(sealing) => (false, sealing),
        How::Recompress => (true, None),
    };
    let source_before = fs::metadata(&input)?;
    let index =
        ArchiveIndex::open(&input).map_err(|error| diagnostics::archive_error(&input, error))?;
    let target = format
        .or_else(|| output.as_deref().and_then(Format::from_path))
        .or_else(|| recompress.then(|| index.format()))
        .ok_or_else(|| Error::invalid_request("unknown output archive suffix; use --format"))?;
    let path = output.unwrap_or_else(|| output_name(&input, index.format(), target));
    let level = match level {
        Some(level) => Some(level),
        None => crate::config::get().archive_level(target)?,
    };
    target.check_create(level)?;
    crate::backup::explain_plan(target, level);
    let dest = xc_core::canonical_output(&path)?
        .ok_or_else(|| Error::invalid_request("conversion needs a named output"))?;
    protect_input(&input, &dest)?;
    if sealing.is_none() && crate::age_args::inner_name(&dest).is_some() {
        return Err(diagnostics::Diagnostic::with_hint(
            Error::invalid_request("the output would not be encrypted, but its name ends in .age"),
            "Use xc convert to put an archive inside age.",
        ));
    }
    // A manifest beside an encrypted archive would give its names away.
    let mut source_manifest = if sealing.is_some() {
        let beside = crate::backup::manifest_path(&dest);
        if fs::symlink_metadata(&beside).is_ok() {
            return Err(Error::new(
                xc_core::ErrorKind::Conflict,
                format!(
                    "{} belongs to another archive",
                    crate::listing::safe(&beside.to_string_lossy())
                ),
            )
            .into());
        }
        None
    } else {
        original_manifest(&input, index.format())?
    };
    let preserve_manifest = source_manifest.is_some();
    let output_targets = Targets::new(&dest, overwrite, preserve_manifest)?;
    let header = match &source_manifest {
        Some(manifest) => Some(manifest.header.clone()),
        None => output_targets.existing_manifest_header()?,
    };
    let display = progress::terminal(
        mode,
        Job {
            doing: if recompress {
                "Recompressing"
            } else {
                "Converting"
            },
            done: "Wrote",
            target: crate::listing::safe(&path.to_string_lossy()),
            context: Some(("from", crate::input_name(&input))),
            kind: ProgressKind::Compression,
        },
    );
    let info = index.info();
    let tar_recode = match (preserve_manifest, index.format(), target) {
        (true, Format::Tar(source), Format::Tar(destination)) => Some((source, destination)),
        _ => None,
    };
    if tar_recode.is_none() {
        for warning in losses(&index, target) {
            crate::warnings::note(crate::warnings::Kind::MetadataLoss, warning);
        }
    }
    crate::warnings::check()?;
    display.progress().start(Some(info.unpacked_size));
    let mut stage = StagedRewrite::build(
        &dest,
        &source_before,
        target,
        level,
        header.as_ref().map(manifest::Header::member_options),
        sealing,
        |writer| {
            let progress = display.progress();
            if let Some((source, destination)) = tar_recode {
                let mut decoded = source.reader(File::open(&input)?)?;
                return destination.encode_archive_with_index(
                    &mut progress.writer(writer),
                    level,
                    |encoded| {
                        xc_core::copy(&mut decoded, encoded)?;
                        Ok(())
                    },
                    || progress.phase(xc_core::progress::Phase::FinishingCompression),
                );
            }
            let mut declared = source_manifest
                .as_mut()
                .map(|manifest| Reader::new(BufReader::new(&mut manifest.file)))
                .transpose()?;
            archive::encode_members_with_index(
                target,
                &mut progress.writer(writer),
                level,
                progress,
                |emit| {
                    visit_index(&input, &index, target, declared.as_mut(), emit, |entry| {
                        Ok(Some(entry.clone()))
                    })
                },
            )
        },
    )
    .map_err(|error| diagnostics::archive_error(&input, error))?;
    if let Some(mut source) = source_manifest {
        source.file.rewind()?;
        let output = stage.manifest.as_mut().expect("conversion manifest staged");
        output.as_file_mut().rewind()?;
        compare_members(
            &mut Reader::new(BufReader::new(source.file))?,
            &mut Reader::new(BufReader::new(output.as_file_mut()))?,
            "the output format changes a manifest member",
            |original, observed| {
                if !matches!(target, Format::Tar(_)) {
                    accept_coarser_time(original, observed);
                }
            },
        )?;
        if !entry::unchanged_file(&source_before, &fs::metadata(&input)?) {
            return Err(Error::source_changed("input archive changed while converting it").into());
        }
    }
    let count = stage.count;
    let size = stage.archive.as_file().metadata()?.len();
    output_targets.publish(stage)?;
    display.progress().finish();
    crate::report::counted(count);
    let percent = (size as f64 / info.archive_size.max(1) as f64 - 1.0) * 100.0;
    let message = format!(
        "Wrote {} and verified {count} entries. {} → {} ({percent:+.1}%)",
        crate::listing::safe(&path.to_string_lossy()),
        progress::amount(info.archive_size),
        progress::amount(size)
    );
    display.finish_named(&message);
    Ok(())
}

fn protect_input(input: &Path, dest: &Path) -> CoreResult<()> {
    use crate::backup::{checksum_path, manifest_path};

    let mut protected = vec![fs::canonicalize(input)?];
    for path in [manifest_path(input), checksum_path(input)] {
        match fs::canonicalize(path) {
            Ok(path) => protected.push(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    if [dest, &manifest_path(dest), &checksum_path(dest)]
        .into_iter()
        .any(|path| protected.iter().any(|source| source.as_path() == path))
    {
        return Err(Error::invalid_request(
            "choose a different output path to keep the original archive and its sidecars",
        ));
    }
    Ok(())
}

pub(crate) struct StagedRewrite {
    pub archive: tempfile::NamedTempFile,
    manifest: Option<tempfile::NamedTempFile>,
    sha256: String,
    count: u64,
    source: Metadata,
}

impl StagedRewrite {
    pub(crate) fn build(
        dest: &Path,
        source: &Metadata,
        format: Format,
        level: Option<u32>,
        options: Option<manifest::MemberOptions<'_>>,
        sealing: Option<&crate::age_args::Sealed>,
        encode: impl FnOnce(&mut dyn Write) -> CoreResult<Option<xc_core::codec::ZstdSeekIndex>>,
    ) -> CoreResult<Self> {
        let archive = xc_core::stage_output(dest, Some(source))
            .with_context(|| format!("staging {}", dest.display()))?;
        let mut writer = crate::backup::Hashing::new(archive.reopen()?);
        let mut opens = None;
        let manifest = if let Some(options) = options {
            options.validate()?;
            let mut digested =
                manifest::ArchiveWriter::with_algorithms(&mut writer, options.algorithms);
            let index = encode(&mut digested)?;
            digested.flush()?;
            let header = crate::backup::manifest_header(
                format,
                level,
                None,
                digested.finish().1,
                options.outboard,
            );
            let mut sidecar =
                xc_core::stage_output(&crate::backup::manifest_path(dest), Some(source))?;
            let mut records = std::io::BufWriter::new(sidecar.as_file_mut());
            manifest::write_header(&mut records, &header)?;
            manifest::write_staged_members(archive.reopen()?, format, options, &mut records)?;
            records.flush()?;
            drop(records);
            if let Some(index) = index {
                let size = sidecar.as_file().metadata()?.len();
                sidecar.as_file_mut().rewind()?;
                index.append_manifest(&mut writer, sidecar.as_file_mut(), size)?;
            }
            sidecar.as_file().sync_all()?;
            Some(sidecar)
        } else {
            let mut encode = Some(encode);
            opens = crate::backup::sealed_write(sealing, format, &mut writer, &mut |output, _| {
                encode.take().expect("written once")(output)
            })?;
            None
        };
        writer.flush()?;
        let sha256 = writer.hex();
        let inspect = || crate::backup::inspect_build(archive.path(), &sha256);
        let count = match opens {
            Some(identity) => xc_core::envelope::with_identities(vec![identity], inspect),
            None => inspect(),
        }?;
        Ok(Self {
            archive,
            manifest,
            sha256,
            count,
            source: source.clone(),
        })
    }
}

pub(crate) fn embedded_header(path: &Path, format: Format) -> CoreResult<Option<manifest::Header>> {
    if format == Format::Tar(xc_core::codec::Filter::Zstd) {
        return Ok(manifest::embedded_tar_zstd(&mut File::open(path)?)?
            .map(|reader| reader.header().clone()));
    }
    Ok(None)
}

fn original_manifest(path: &Path, format: Format) -> CoreResult<Option<SourceManifest>> {
    // The one beside an encrypted archive doesn't describe its members, and what is inside goes
    // with the archive that it describes.
    if crate::age_args::header(path)?.is_some() {
        return Ok(None);
    }
    let path_to_manifest = crate::backup::manifest_path(path);
    let sidecar = publication::open_sidecar(&path_to_manifest)?;
    let mut source = File::open(path)?;
    let mut embedded = if format == Format::Tar(xc_core::codec::Filter::Zstd) {
        manifest::embedded_tar_zstd(&mut source)?
    } else {
        None
    };
    if sidecar.is_none() && embedded.is_none() {
        return Ok(None);
    }
    // Keep the sidecar that was checked available through publication.
    let mut original = sidecar
        .map(|mut sidecar| -> CoreResult<File> {
            let mut original = tempfile::tempfile()?;
            xc_core::copy(&mut sidecar, &mut original)?;
            original.rewind()?;
            Ok(original)
        })
        .transpose()?;
    let mut declared = original
        .as_mut()
        .map(|file| Reader::new(BufReader::new(file)))
        .transpose()?;
    let embedded_header = embedded.as_ref().map(Reader::header);
    let header = declared
        .as_ref()
        .map(Reader::header)
        .or(embedded_header)
        .expect("input has a manifest")
        .clone();
    let mut all_algorithms = header.algorithms.clone();
    let mut outboard = header.member_options().outboard;
    if let Some(extra) = embedded_header {
        all_algorithms.extend_from_slice(&extra.algorithms);
        all_algorithms.sort_unstable();
        all_algorithms.dedup();
        outboard |= extra.member_options().outboard;
    }
    let mut actual = tempfile::tempfile()?;
    manifest::generate_with_options(
        path,
        &mut actual,
        &Progress::default(),
        Some(manifest::MemberOptions {
            algorithms: &all_algorithms,
            outboard,
            key: None,
        }),
    )?;
    if let Some(embedded) = &mut embedded {
        validate_declared(&mut actual, embedded)?;
    }
    if let Some(declared) = &mut declared {
        validate_declared(&mut actual, declared)?;
    }
    drop(declared);
    let file = if let Some(mut original) = original {
        original.rewind()?;
        original
    } else {
        actual.rewind()?;
        actual
    };
    Ok(Some(SourceManifest { file, header }))
}

fn validate_declared(actual: &mut File, declared: &mut Reader<impl BufRead>) -> CoreResult<()> {
    actual.rewind()?;
    let mut observed = Reader::new(BufReader::new(actual))?;
    let expected = declared.header();
    let actual = observed.header();
    if expected.format != actual.format
        || expected.archive.bytes != actual.archive.bytes
        || !expected
            .archive
            .digests
            .iter()
            .all(|(hash, value)| actual.archive.digests.get(hash) == Some(value))
    {
        return Err(Error::corrupt(
            "the input manifest disagrees with the archive digest or format",
        ));
    }
    let legacy_zip_owners = expected.format == "zip";
    let algorithms = expected.algorithms.clone();
    let outboard = expected.member_options().outboard;
    compare_members(
        declared,
        &mut observed,
        "the input manifest disagrees with the archive members",
        |original, observed| {
            observed
                .digests
                .retain(|algorithm, _| algorithms.contains(algorithm));
            if !outboard {
                observed.extensions.remove(manifest::OUTBOARD_EXTENSION);
            }
            if legacy_zip_owners {
                // Earlier ZIP manifests could leave ownership unspecified.
                if original.uid.is_none() {
                    observed.uid = None;
                }
                if original.gid.is_none() {
                    observed.gid = None;
                }
            }
        },
    )
}

/// ZIP keeps whole seconds and 7z tenths of a microsecond: take the time that is left for the one
/// that was there.
fn accept_coarser_time(original: &Member, observed: &mut Member) {
    if let (Some(from), Some(to)) = (original.mtime, observed.mtime)
        && from.seconds == to.seconds
        && (to.nanos == 0 || to.nanos == from.nanos / 100 * 100)
    {
        observed.mtime = original.mtime;
    }
}

fn compare_members(
    source: &mut Reader<impl BufRead>,
    output: &mut Reader<impl BufRead>,
    message: &'static str,
    normalize: impl Fn(&Member, &mut Member),
) -> CoreResult<()> {
    loop {
        let member = source.next_member()?;
        let mut next = output.next_member()?;
        if let (Some(original), Some(observed)) = (&member, &mut next) {
            normalize(original, observed);
        }
        if member != next {
            let error = Error::invalid_request(message);
            return Err(match member.as_ref().or(next.as_ref()) {
                Some(member) => error.at_member(&member.decoded_path()?),
                None => error,
            });
        }
        if member.is_none() {
            return Ok(());
        }
    }
}

pub(crate) fn losses(index: &ArchiveIndex, target: Format) -> Vec<&'static str> {
    let mut ownership = false;
    let mut owner_names = false;
    let mut symlinks = false;
    let mut hardlinks = false;
    let mut comments = index.info().comment.is_some();
    let mut unsupported = false;
    let mut attributes = false;
    let mut exact_times = false;
    for entry in index.entries() {
        ownership |= entry.uid.is_some_and(|uid| uid != 0) || entry.gid.is_some_and(|gid| gid != 0);
        owner_names |= entry.user.as_deref().is_some_and(|name| !name.is_empty())
            || entry.group.as_deref().is_some_and(|name| !name.is_empty());
        symlinks |= entry.kind == EntryKind::Symlink;
        hardlinks |= entry.kind == EntryKind::Hardlink;
        unsupported |= entry.kind == EntryKind::Other;
        comments |= entry.comment.is_some();
        attributes |= index.has_attributes(entry.id);
        exact_times |= entry.modified.is_some_and(|time| time.nanoseconds != 0);
    }
    let mut result = Vec::new();
    if ownership && matches!(target, Format::SevenZip | Format::Rar) {
        result.push("numeric Unix ownership was not stored in the output");
    }
    if owner_names {
        result.push("user and group names were not copied");
    }
    if symlinks && target == Format::Rar {
        result.push("symbolic link targets were stored as text files");
    }
    if hardlinks && !matches!(target, Format::Tar(_)) {
        result.push("hard-linked members were written as independent files");
    }
    if attributes && !matches!(target, Format::Tar(_)) {
        result.push("extended attributes and ACLs were not copied");
    }
    if exact_times && target == Format::Zip {
        result.push("times were shortened to whole seconds");
    }
    if comments {
        result.push("archive and member comments were not copied");
    }
    if unsupported {
        result.push("special filesystem entries were skipped");
    }
    result
}

pub(crate) fn visit_index(
    input: &Path,
    index: &ArchiveIndex,
    target: Format,
    mut declared: Option<&mut ConversionMembers<'_>>,
    emit: &mut MemberSink<'_>,
    mut transform: impl FnMut(&Entry) -> CoreResult<Option<Entry>>,
) -> CoreResult<()> {
    let mut seen = 0;
    let preserve_manifest = declared.is_some();
    let mut visit = |original: &Entry, data: &mut dyn entry::EntryContent| {
        let id = EntryId(seen);
        seen += 1;
        let Some(mut entry) = transform(original)? else {
            return Ok(());
        };
        let info = index.entry(id);
        let owner = if let Some(declared) = declared.as_deref_mut() {
            let member = declared
                .next_member()?
                .ok_or_else(|| Error::corrupt("the input manifest is missing a member"))?;
            member
                .uid
                .zip(member.gid)
                .map(|(uid, gid)| -> CoreResult<_> {
                    let invalid = |_| {
                        Error::invalid_request(
                            "the target writer cannot preserve the declared owner ID",
                        )
                        .at_member(&entry.path)
                    };
                    Ok((
                        u32::try_from(uid).map_err(invalid)?,
                        u32::try_from(gid).map_err(invalid)?,
                    ))
                })
                .transpose()?
        } else {
            info.as_ref()
                .and_then(|entry| Some((entry.uid?, entry.gid?)))
        };
        if matches!(entry.kind, Kind::Unsupported) {
            return Ok(());
        }
        let _ = entry::stripped(&entry.path, 0)?;
        if matches!(original.kind, Kind::Hardlink(_))
            && (matches!(entry.kind, Kind::File) || !matches!(target, Format::Tar(_)))
        {
            let mut reader = index.read(id)?;
            let size = reader.size();
            entry.kind = Kind::File;
            entry.size = size;
            return emit(&entry, owner, &mut (&mut reader as &mut dyn Read));
        }
        if let Kind::Symlink(target_path) = &entry.kind
            && target == Format::Rar
        {
            let payload = target_path.as_os_str().as_encoded_bytes().to_vec();
            entry.kind = Kind::File;
            entry.size = payload.len() as u64;
            return emit(&entry, owner, &mut (&mut &payload[..] as &mut dyn Read));
        }
        emit(&entry, owner, data)
    };
    if preserve_manifest {
        archive::visit_stored(input, &mut visit)
    } else {
        archive::visit(input, &mut visit)
    }
}
