//! Release archive input selection and normalized tar metadata.
use filetime::FileTime;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use xc_core::archive::Format;
use xc_core::codec::ZstdSeekIndex;
use xc_core::entry::{self, Kind, Source};
use xc_core::progress::{Phase, Progress};
use xc_core::tarball::{
    self, Account, CreateMetadata, CreateSettings, NameKind, NameWriting, Style,
};
use xc_core::{Error, Result};

pub(crate) fn tracked(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let output = Command::new("git")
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
        match path.symlink_metadata() {
            Ok(meta) if !meta.is_dir() => files.push(path),
            Ok(_) => {} // A gitlink does not make its checkout tracked by the enclosing repo.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(files)
}

pub(crate) fn roots(paths: &[PathBuf], prefix: Option<&Path>) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut roots = tarball::source_roots(paths.iter().cloned())?;
    if let Some(prefix) = prefix {
        let prefix = entry::stripped(prefix, 0)?.expect("nothing stripped by a zero count");
        for (disk, member) in &mut roots {
            // Absolute source paths are relative to their parent in a release.
            if disk.is_absolute()
                && let Some(name) = disk.file_name()
            {
                *member = PathBuf::from(name);
            }
            *member = if member == Path::new(".") {
                prefix.clone()
            } else {
                prefix.join(&*member)
            };
            if member.as_os_str().is_empty() {
                *member = PathBuf::from(".");
            }
        }
    }
    Ok(roots)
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

pub(crate) fn write(
    format: Format,
    output: &mut dyn Write,
    level: Option<u32>,
    sources: &[Source],
    progress: &Progress,
    stamp: Option<FileTime>,
    mut manifest_member: Option<tarball::ManifestMembers<'_>>,
) -> Result<Option<ZstdSeekIndex>> {
    if stamp.is_none() && manifest_member.is_none() {
        format.encode(output, level, sources, progress)?;
        return Ok(None);
    }
    let Format::Tar(filter) = format else {
        return Err(Error::invalid_request("this writer requires tar output"));
    };
    let use_parallel_hashing = manifest_member.as_ref().is_some_and(|recorder| {
        use xc_core::manifest::{Algorithm, PARALLEL_MEMBER_THRESHOLD};
        !recorder.options.outboard
            && recorder.options.algorithms.contains(&Algorithm::Blake3)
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
    let metadata = match stamp {
        Some(stamp) => CreateMetadata {
            reproducible: true,
            owner: Some(Account::parse(OsStr::new("0"), NameKind::User, None)?),
            group: Some(Account::parse(OsStr::new("0"), NameKind::Group, None)?),
            numeric_owner: true,
            time: Some(stamp),
            ..CreateMetadata::default()
        },
        None => CreateMetadata::default(),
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
                    style: Style::Gnu,
                    record_size: None,
                    metadata: &metadata,
                    dumpdirs: None,
                    names: NameWriting::default(),
                    metadata_error: None,
                    read_failure: None,
                    completed_source: None,
                    label: None,
                    manifest_member: options.map(|options| tarball::ManifestMembers {
                        options,
                        hash_threads,
                        visit: &mut visit,
                    }),
                },
            )
        },
        || progress.phase(Phase::FinishingCompression),
    )
}
