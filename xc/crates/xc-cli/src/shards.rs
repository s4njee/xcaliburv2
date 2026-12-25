//! An archive in several files: complete, independently readable tar shards, never split inside a
//! member (`--split-size`), or one archive cut into volumes (`--volume-size`).
use crate::backup::{
    Hashing, check_output, checksum_file, checksum_path, inspect_build, manifest_path, publish,
    write_tar_manifest,
};
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use xc_core::archive::Format;
use xc_core::browse::volumes;
use xc_core::entry::{self, Kind, Source};
use xc_core::progress::Progress;
use xc_core::{Error, Result};

/// More files than this are surely a mistake in the size.
const MOST_VOLUMES: u64 = 9_999;

/// Whether `path` is a volume that an earlier run may have written for `output`.
pub(crate) fn own_volume(path: &Path, output: &Path) -> bool {
    let numbered = (output.file_name().zip(path.file_name()))
        .is_some_and(|(whole, other)| volumes::piece_number(whole, other).is_some());
    numbered
        && std::fs::canonicalize(xc_core::parent_of(path))
            .is_ok_and(|parent| parent == xc_core::parent_of(output))
}

/// Publish `archive` as `output`.001 and on, of `size` bytes each. Returns how many there are.
pub(crate) fn cut(
    mut archive: tempfile::NamedTempFile,
    output: &Path,
    size: u64,
    overwrite: bool,
) -> Result<u64> {
    let len = archive.as_file().metadata()?.len();
    let count = len.div_ceil(size).max(1);
    if count > MOST_VOLUMES {
        return Err(Error::invalid_request(format!(
            "the archive would need {count} volumes, more than {MOST_VOLUMES}; use a larger \
             --volume-size"
        )));
    }
    // From the end, so that it takes room for one volume more than the archive. What is left of
    // the archive becomes the first volume.
    let mut later = Vec::new();
    for n in (2..=count).rev() {
        let start = (n - 1) * size;
        let mut volume = xc_core::stage_output(&volumes::piece_name(output, n), None)?;
        let file = archive.as_file_mut();
        file.seek(SeekFrom::Start(start))?;
        let copied = xc_core::copy(&mut file.take(size), volume.as_file_mut())?;
        if copied != size.min(len - start) {
            return Err(Error::source_changed("the new archive changed"));
        }
        file.set_len(start)?;
        volume.as_file().sync_all()?;
        later.push((n, volume));
    }
    archive.as_file().sync_all()?;
    let old = volumes::pieces(output)?;
    for path in old.values() {
        check_output(path, overwrite)?;
    }
    // The first comes last: until then, whoever opens the set is told that a volume is missing.
    if let Some(first) = old.get(&1).filter(|_| count > 1) {
        std::fs::remove_file(first)?;
    }
    for (n, volume) in later {
        publish(volume, &volumes::piece_name(output, n), overwrite)?;
    }
    publish(archive, &volumes::piece_name(output, 1), overwrite)?;
    // Those of a longer set before would be read as a part of this one.
    for (_, path) in old.range(count + 1..) {
        std::fs::remove_file(path)?;
    }
    Ok(count)
}

pub fn parse(input: &str) -> std::result::Result<u64, String> {
    let split = input
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(input.len());
    let (digits, unit) = input.split_at(split);
    let scale = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        "t" | "tb" | "tib" => 1 << 40,
        _ => 0,
    };
    digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("invalid shard size {input:?}; use bytes or a value like 1G"))
}

fn name(output: &Path, format: Format, ordinal: usize) -> PathBuf {
    let leaf = output.file_name().unwrap_or_default();
    let mut stem = crate::extract::without_suffix(leaf, format.suffixes().iter().copied())
        .unwrap_or(leaf)
        .to_owned();
    stem.push(format!("-{ordinal:03}{}", format.suffixes()[0]));
    output.with_file_name(stem)
}

pub(crate) fn own_output(path: &Path, output: &Path, format: Format) -> bool {
    let example = name(output, format, 0);
    let Some(candidate) = path.file_name().and_then(|leaf| leaf.to_str()) else {
        return false;
    };
    let Some(example) = example.file_name().and_then(|leaf| leaf.to_str()) else {
        return false;
    };
    let suffix = format.suffixes()[0];
    let prefix = &example[..example.len() - suffix.len() - 3];
    let candidate = candidate
        .strip_suffix(".sha256")
        .or_else(|| candidate.strip_suffix(".manifest"))
        .unwrap_or(candidate);
    candidate
        .strip_prefix(prefix)
        .and_then(|name| name.strip_suffix(suffix))
        .is_some_and(|digits| digits.len() >= 3 && digits.bytes().all(|b| b.is_ascii_digit()))
        && std::fs::canonicalize(xc_core::parent_of(path))
            .is_ok_and(|parent| parent == xc_core::parent_of(output))
}

pub(crate) struct Options<'a> {
    pub limit: u64,
    pub format: Format,
    pub level: Option<u32>,
    pub headers: crate::release::Headers,
    pub verify: bool,
    pub checksum: bool,
    pub manifest: Option<xc_core::manifest::MemberOptions<'a>>,
    pub overwrite: bool,
}

struct Pending {
    archive: tempfile::NamedTempFile,
    manifest: Option<tempfile::NamedTempFile>,
    digest: Option<String>,
    oversized: bool,
}

pub fn write(
    output: &Path,
    sources: &[Source],
    options: &Options<'_>,
    progress: &Progress,
) -> Result<(usize, usize)> {
    if !matches!(options.format, Format::Tar(_)) {
        return Err(Error::invalid_request("--split-size needs a tar format"));
    }
    let mut names = HashSet::with_capacity(sources.len());
    for source in sources {
        let path = entry::stripped(&source.entry.path, 0)?.expect("no paths stripped");
        if !names.insert(path) {
            return Err(Error::invalid_request(format!(
                "duplicate shard member {}",
                source.entry.path.display()
            )));
        }
    }
    drop(names);
    struct Range {
        start: usize,
        end: usize,
    }
    let mut ranges = Vec::new();
    let mut first = 0;
    let mut estimated = 1024u64;
    for (index, source) in sources.iter().enumerate() {
        let entry = &source.entry;
        let extension = |name: &Path| {
            if name.as_os_str().len() > 100 {
                512 + (name.as_os_str().len() as u64 + 1).div_ceil(512) * 512
            } else {
                0
            }
        };
        let link = match &entry.kind {
            Kind::Symlink(target) => extension(target),
            _ => 0,
        };
        let cost = 512u64
            .saturating_add(entry.size.div_ceil(512).saturating_mul(512))
            .saturating_add(extension(&entry.path))
            .saturating_add(link);
        if index > first && estimated.saturating_add(cost) > options.limit {
            ranges.push(Range {
                start: first,
                end: index,
            });
            first = index;
            estimated = 1024;
        }
        estimated = estimated.saturating_add(cost);
    }
    ranges.push(Range {
        start: first,
        end: sources.len(),
    });
    ranges.reverse();
    let mut staged = Vec::new();
    while let Some(range) = ranges.pop() {
        xc_core::check_interrupt()?;
        let mut archive = xc_core::stage_output(&name(output, options.format, staged.len()), None)?;
        let members = &sources[range.start..range.end];
        let encode = |writer: &mut dyn Write| -> Result<Option<tempfile::NamedTempFile>> {
            if let Some(member_options) = options.manifest {
                let path = manifest_path(&name(output, options.format, staged.len()));
                return write_tar_manifest(
                    writer,
                    &path,
                    options.format,
                    options.level,
                    members,
                    progress,
                    options.headers,
                    member_options,
                )
                .map(Some);
            }
            crate::release::write(
                options.format,
                &mut progress.writer(writer),
                options.level,
                members,
                progress,
                options.headers,
                None,
            )?;
            Ok(None)
        };
        let (digest, manifest) = if options.verify || options.checksum {
            let mut hashing = Hashing::new(archive.as_file_mut());
            let manifest = encode(&mut hashing)?;
            (Some(hashing.hex()), manifest)
        } else {
            (None, encode(archive.as_file_mut())?)
        };
        let oversized = archive.as_file().metadata()?.len() > options.limit;
        if oversized && range.end - range.start > 1 {
            let middle = range.start + (range.end - range.start) / 2;
            ranges.push(Range {
                start: middle,
                end: range.end,
            });
            ranges.push(Range {
                start: range.start,
                end: middle,
            });
            continue;
        }
        if options.verify {
            let read = inspect_build(
                archive.path(),
                digest.as_deref().expect("computed checksum"),
            )?;
            if read != (range.end - range.start) as u64 {
                return Err(Error::corrupt(
                    "shard verification did not find all its members",
                ));
            }
        }
        if options.verify || options.checksum || options.manifest.is_some() {
            archive.as_file().sync_all()?;
        }
        staged.push(Pending {
            archive,
            manifest,
            digest,
            oversized,
        });
    }
    let count = staged.len();
    let oversized = staged.iter().filter(|stage| stage.oversized).count();
    for i in 0..count {
        let path = name(output, options.format, i);
        check_output(&path, options.overwrite)?;
        if options.checksum {
            check_output(&checksum_path(&path), options.overwrite)?;
        }
        if options.manifest.is_some() {
            check_output(&manifest_path(&path), options.overwrite)?;
        }
    }
    for (i, pending) in staged.into_iter().enumerate() {
        let path = name(output, options.format, i);
        let side = options
            .checksum
            .then(|| {
                checksum_file(
                    &path,
                    pending.digest.as_deref().expect("computed checksum"),
                    None,
                )
            })
            .transpose()?;
        publish(pending.archive, &path, options.overwrite)?;
        if let Some(side) = side {
            publish(side, &checksum_path(&path), options.overwrite)?;
        }
        if let Some(side) = pending.manifest {
            publish(side, &manifest_path(&path), options.overwrite)?;
        }
    }
    progress.finish();
    Ok((count, oversized))
}
