//! Mac metadata in archives (MAC-Z2, MAC-Z3, plan §11 2026-12-16).
//!
//! A zip made on a Mac keeps each item's extended attributes, Finder info and resource fork in
//! an AppleDouble file: `__MACOSX/<folder>/._<name>` for Finder and `ditto`, or `._<name>` beside
//! the item for tar and some other tools. On a Mac, extraction folds those back into the items
//! they describe, as Archive Utility does, and copies the archive's quarantine mark onto
//! everything it extracted, so Gatekeeper checks an app from a downloaded zip just as it would
//! one Finder extracted. Compressing can write the same `__MACOSX` entries ([`MacMetadata::Keep`])
//! or leave every Mac-only file out ([`MacMetadata::Clean`]).
//!
//! The format is copyfile(3)'s: an AppleDouble header with Finder info and resource fork
//! entries, and the other attributes packed after the Finder info under an `ATTR` header. All
//! numbers are big-endian, and every offset is from the start of the file.

// Elsewhere only the tests read and write AppleDouble: Linux extracts `._` files as they are.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// What compressing does with Mac-only metadata (MAC-Z2). Linux always uses [`Self::Leave`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MacMetadata {
    /// Write the files as they are and nothing else: no attributes, but `.DS_Store` and any
    /// `._` file on disk go in like other files.
    #[default]
    Leave,
    /// Keep each item's attributes, Finder info and resource fork in `__MACOSX`, as Finder's
    /// Compress does. Only for zip.
    Keep,
    /// For other systems: leave out `.DS_Store` and AppleDouble `._` files, and write no
    /// attributes.
    Clean,
}

/// The folder Finder's zips keep AppleDouble files in.
pub(crate) const FOLDER: &str = "__MACOSX";
pub(crate) const FINDER_INFO: &[u8] = b"com.apple.FinderInfo";
pub(crate) const RESOURCE_FORK: &[u8] = b"com.apple.ResourceFork";
pub(crate) const QUARANTINE: &[u8] = b"com.apple.quarantine";

const MAGIC: [u8; 4] = [0, 5, 0x16, 7];
const VERSION: [u8; 4] = [0, 2, 0, 0];
const FINDER_INFO_ID: u32 = 9;
const RESOURCE_FORK_ID: u32 = 2;
/// The header and its two entries, where copyfile puts the Finder info.
const HEADER: usize = 26 + 2 * 12;
/// Where the `ATTR` header starts: after the 32 bytes of Finder info and two of padding.
const ATTR_AT: usize = HEADER + 32 + 2;
const ATTR_HEADER: usize = 36;

/// Where a Mac zip keeps `path`'s metadata: `a/b` is `__MACOSX/a/._b`.
pub(crate) fn sidecar_path(path: &Path) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut name = b"._".to_vec();
    name.extend_from_slice(path.file_name()?.as_bytes());
    Some(
        Path::new(FOLDER)
            .join(path.parent().unwrap_or(Path::new("")))
            .join(std::ffi::OsStr::from_bytes(&name)),
    )
}

/// Extended attributes as (name, value) pairs.
pub(crate) type Attributes = Vec<(Vec<u8>, Vec<u8>)>;

/// Whether `bytes` starts like an AppleDouble file.
pub(crate) fn is_apple_double(bytes: &[u8]) -> bool {
    bytes.starts_with(&MAGIC) && bytes.get(4..8) == Some(&VERSION[..])
}

/// Whether `name` is one of the Mac's own files that [`MacMetadata::Clean`] leaves out. An
/// AppleDouble `._` file is recognised by its content, checked by the caller.
pub(crate) fn is_finder_file(name: &[u8]) -> bool {
    name == b".DS_Store"
}

/// The `._` name AppleDouble files take: the item's name after a "._" prefix.
pub(crate) fn sidecar_name(name: &[u8]) -> Option<&[u8]> {
    name.strip_prefix(b"._").filter(|rest| !rest.is_empty())
}

/// The item a member under `__MACOSX` describes: `__MACOSX/a/._b` is `a/b`. None for anything
/// else, and for `__MACOSX`'s own folders (which describe folders only by their `._` files).
pub(crate) fn described_by(path: &Path) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let rest = path.strip_prefix(FOLDER).ok()?;
    let name = sidecar_name(rest.file_name()?.as_bytes())?;
    Some(
        rest.parent()
            .unwrap_or(Path::new(""))
            .join(std::ffi::OsStr::from_bytes(name)),
    )
}

/// The attributes in an AppleDouble file, or None when it isn't one or is damaged. Empty
/// Finder info is left out, as macOS leaves it out of an item's attributes.
pub(crate) fn parse(bytes: &[u8]) -> Option<Attributes> {
    if !is_apple_double(bytes) {
        return None;
    }
    let be32 = |at: usize| -> Option<usize> {
        let b = bytes.get(at..at.checked_add(4)?)?;
        Some(u32::from_be_bytes(b.try_into().ok()?) as usize)
    };
    let be16 = |at: usize| -> Option<usize> {
        let b = bytes.get(at..at.checked_add(2)?)?;
        Some(usize::from(u16::from_be_bytes(b.try_into().ok()?)))
    };
    let slice = |offset: usize, length: usize| bytes.get(offset..offset.checked_add(length)?);
    let mut attributes = Attributes::new();
    for i in 0..be16(24)? {
        let entry = 26 + i * 12;
        let (id, offset, length) = (be32(entry)?, be32(entry + 4)?, be32(entry + 8)?);
        let body = slice(offset, length)?;
        match id as u32 {
            FINDER_INFO_ID => {
                let info = body.get(..32).unwrap_or(body);
                if info.iter().any(|&b| b != 0) {
                    attributes.push((FINDER_INFO.to_vec(), info.to_vec()));
                }
                let attr = offset + 34;
                if slice(attr, 4) != Some(b"ATTR") {
                    continue;
                }
                let mut at = attr + ATTR_HEADER;
                for _ in 0..be16(attr + 34)? {
                    let (data, len) = (be32(at)?, be32(at + 4)?);
                    let name_len = usize::from(*bytes.get(at + 10)?);
                    let name = slice(at + 11, name_len)?;
                    let name = name.strip_suffix(&[0]).unwrap_or(name);
                    if name.is_empty() || name.contains(&0) {
                        return None;
                    }
                    attributes.push((name.to_vec(), slice(data, len)?.to_vec()));
                    at += (11 + name_len + 3) & !3;
                }
            }
            RESOURCE_FORK_ID if length > 0 => {
                attributes.push((RESOURCE_FORK.to_vec(), body.to_vec()));
            }
            _ => {}
        }
    }
    Some(attributes)
}

/// An AppleDouble file holding `attributes`, laid out as copyfile writes it, so `ditto` and
/// Archive Utility read it back. None when it would pass 4 GiB or a name is too long.
pub(crate) fn encode(attributes: &[(Vec<u8>, Vec<u8>)]) -> Option<Vec<u8>> {
    let mut finder_info = [0u8; 32];
    let mut fork: &[u8] = &[];
    let mut others = Vec::new();
    for (name, value) in attributes {
        if name == FINDER_INFO {
            let n = value.len().min(32);
            finder_info[..n].copy_from_slice(&value[..n]);
        } else if name == RESOURCE_FORK {
            fork = value;
        } else {
            if name.is_empty() || name.len() > 254 || name.contains(&0) {
                return None;
            }
            others.push((name, value));
        }
    }
    let entries: usize = others
        .iter()
        .map(|(n, _)| (11 + n.len() + 1 + 3) & !3)
        .sum();
    let data_start = ATTR_AT + ATTR_HEADER + entries;
    let data_len: usize = others.iter().map(|(_, v)| v.len()).sum();
    let total = data_start + data_len;
    let u32_of = |n: usize| u32::try_from(n).ok().map(u32::to_be_bytes);
    u32_of(total + fork.len())?;

    let mut out = Vec::with_capacity(total + fork.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION);
    out.extend_from_slice(b"Mac OS X        ");
    out.extend_from_slice(&2u16.to_be_bytes());
    for (id, offset, length) in [
        (FINDER_INFO_ID, HEADER, total - HEADER),
        (RESOURCE_FORK_ID, total, fork.len()),
    ] {
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&u32_of(offset)?);
        out.extend_from_slice(&u32_of(length)?);
    }
    out.extend_from_slice(&finder_info);
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(b"ATTR");
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&u32_of(total)?);
    out.extend_from_slice(&u32_of(data_start)?);
    out.extend_from_slice(&u32_of(data_len)?);
    out.extend_from_slice(&[0; 12]);
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&u16::try_from(others.len()).ok()?.to_be_bytes());
    let mut data = data_start;
    for (name, value) in &others {
        let start = out.len();
        out.extend_from_slice(&u32_of(data)?);
        out.extend_from_slice(&u32_of(value.len())?);
        out.extend_from_slice(&0u16.to_be_bytes());
        out.push(u8::try_from(name.len() + 1).ok()?);
        out.extend_from_slice(name);
        out.push(0);
        out.resize(start + ((11 + name.len() + 1 + 3) & !3), 0);
        data += value.len();
    }
    for (_, value) in &others {
        out.extend_from_slice(value);
    }
    out.extend_from_slice(fork);
    debug_assert_eq!(out.len(), total + fork.len());
    Some(out)
}

#[cfg(target_os = "macos")]
pub(crate) use native::{attributes_of, finish_stage, quarantine_of};

/// Elsewhere there is nothing to fold back or copy: the files stay as the archive has them.
#[cfg(not(target_os = "macos"))]
pub(crate) fn finish_stage(
    _: &Path,
    _: Option<&[u8]>,
    _: &mut dyn FnMut(super::Progress) -> std::io::Result<()>,
) -> anyhow::Result<()> {
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn quarantine_of(_: &std::fs::File) -> Option<Vec<u8>> {
    None
}

#[cfg(target_os = "macos")]
mod native {
    use std::ffi::OsStr;
    use std::fs::{self, File};
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use rustix::fs::{self as rfs, XattrFlags};
    use rustix::io::Errno;

    use super::{Attributes, FOLDER, QUARANTINE, described_by, parse, sidecar_name};
    use crate::archive::{MemberOutcome, Progress};

    /// The archive's quarantine mark, if it has one.
    pub(crate) fn quarantine_of(file: &File) -> Option<Vec<u8>> {
        let mut value = vec![0; rfs::fgetxattr_query(file, QUARANTINE).ok()?];
        let n = rfs::fgetxattr(file, QUARANTINE, value.as_mut_slice()).ok()?;
        value.truncate(n);
        Some(value)
    }

    /// The attributes of an item opened with `Dir::open_metadata` (a link itself, not its
    /// target), for writing its `._` file.
    pub(crate) fn attributes_of(item: &File) -> io::Result<Attributes> {
        let size = match rfs::flistxattr_query(item) {
            Ok(0) | Err(Errno::NOTSUP | Errno::PERM) => return Ok(Vec::new()),
            result => result?,
        };
        let mut names = vec![0; size];
        let n = rfs::flistxattr(item, names.as_mut_slice())?;
        let mut out = Vec::new();
        for name in names[..n].split(|&b| b == 0).filter(|n| !n.is_empty()) {
            // Only the system writes these, and none belongs in an archive.
            if name == b"com.apple.rootless" || name == b"com.apple.provenance" {
                continue;
            }
            let name_os = OsStr::from_bytes(name);
            let mut value = match rfs::fgetxattr_query(item, name_os) {
                Ok(size) => vec![0; size],
                Err(Errno::NOATTR) => continue,
                Err(e) => return Err(e.into()),
            };
            let n = rfs::fgetxattr(item, name_os, value.as_mut_slice())?;
            value.truncate(n);
            out.push((name.to_vec(), value));
        }
        Ok(out)
    }

    /// Set `name` on `path`, lending the owner write permission for it when the item is
    /// read-only (macOS asks for it to change attributes).
    fn set(path: &Path, name: &[u8], value: &[u8]) -> io::Result<()> {
        let name = OsStr::from_bytes(name);
        match rfs::lsetxattr(path, name, value, XattrFlags::empty()) {
            Err(Errno::ACCESS) => {}
            result => return result.map_err(Into::into),
        }
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() {
            return Err(Errno::ACCESS.into());
        }
        let mode = meta.permissions().mode() & 0o7777;
        fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o200))?;
        let result = rfs::lsetxattr(path, name, value, XattrFlags::empty());
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        result.map_err(Into::into)
    }

    /// Fold the stage's AppleDouble files into the items they describe, then mark everything
    /// with the archive's quarantine. A `._` file whose item is missing or whose attributes
    /// can't all be set is kept, with a warning, so nothing it holds is lost.
    pub(crate) fn finish_stage(
        root: &Path,
        quarantine: Option<&[u8]>,
        report: &mut dyn FnMut(Progress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        if !fs::symlink_metadata(root)?.is_dir() {
            // A single decompressed file.
            if let Some(mark) = quarantine {
                mark_downloaded(root, mark, report)?;
            }
            return Ok(());
        }
        // (the `._` file, the item it describes), relative to the root.
        let mut sidecars = Vec::new();
        let mut items = Vec::new();
        let mut stack = vec![PathBuf::new()];
        while let Some(rel) = stack.pop() {
            for entry in fs::read_dir(root.join(&rel))? {
                let entry = entry?;
                let path = rel.join(entry.file_name());
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    stack.push(path.clone());
                }
                items.push(path.clone());
                if !kind.is_file() {
                    continue;
                }
                if let Some(item) = described_by(&path) {
                    sidecars.push((path, item));
                } else if !path.starts_with(FOLDER)
                    && let Some(name) = sidecar_name(entry.file_name().as_bytes())
                {
                    let item = rel.join(OsStr::from_bytes(name));
                    if fs::symlink_metadata(root.join(&item)).is_ok() {
                        sidecars.push((path, item));
                    }
                }
            }
        }
        let mut restored = 0usize;
        for (sidecar, item) in sidecars {
            let bytes = fs::read(root.join(&sidecar))?;
            let Some(attributes) = parse(&bytes) else {
                // A file that merely starts with "._" stays what it is.
                continue;
            };
            if fs::symlink_metadata(root.join(&item)).is_err() {
                // Metadata for something not extracted (left out, or a link refused).
                if sidecar.starts_with(FOLDER) {
                    fs::remove_file(root.join(&sidecar))?;
                }
                continue;
            }
            let mut failed = None;
            for (name, value) in &attributes {
                if let Err(e) = set(&root.join(&item), name, value) {
                    failed = Some(format!(
                        "kept {}: macOS refused {} ({e})",
                        sidecar.display(),
                        String::from_utf8_lossy(name)
                    ));
                }
            }
            match failed {
                Some(message) => report(Progress::Member {
                    path: item,
                    size: 0,
                    outcome: MemberOutcome::Warning(message),
                })?,
                None => {
                    fs::remove_file(root.join(&sidecar))?;
                    restored += 1;
                }
            }
        }
        // `__MACOSX`'s folders, deepest first; one still holding a kept `._` file stays.
        let mut folders: Vec<_> = items
            .iter()
            .filter(|p| {
                p.starts_with(FOLDER)
                    && fs::symlink_metadata(root.join(p)).is_ok_and(|m| m.is_dir())
            })
            .cloned()
            .collect();
        folders.push(PathBuf::from(FOLDER));
        folders.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        for folder in &folders {
            let _ = fs::remove_dir(root.join(folder));
        }
        if restored > 0 {
            report(Progress::Note(format!(
                "restored Mac metadata for {restored} item{}",
                if restored == 1 { "" } else { "s" }
            )))?;
        }
        if let Some(mark) = quarantine {
            // Links are left alone: what they point to is marked itself.
            for item in items.iter().filter(|p| {
                fs::symlink_metadata(root.join(p)).is_ok_and(|m| !m.file_type().is_symlink())
            }) {
                if !mark_downloaded(&root.join(item), mark, report)? {
                    return Ok(());
                }
            }
            mark_downloaded(root, mark, report)?;
        }
        Ok(())
    }

    /// Give `path` the archive's quarantine mark. A disk that keeps no attributes at all gets a
    /// warning instead, and false so the rest isn't tried.
    fn mark_downloaded(
        path: &Path,
        mark: &[u8],
        report: &mut dyn FnMut(Progress) -> io::Result<()>,
    ) -> anyhow::Result<bool> {
        match set(path, QUARANTINE, mark) {
            Ok(()) => Ok(true),
            Err(e) if e.raw_os_error() == Some(Errno::NOTSUP.raw_os_error()) => {
                report(Progress::Note(
                    "warning: this disk can't keep the archive's \"downloaded\" mark, so macOS \
                     won't check the extracted apps before they open"
                        .into(),
                ))?;
                Ok(false)
            }
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attrs(pairs: &[(&[u8], &[u8])]) -> Attributes {
        pairs
            .iter()
            .map(|(n, v)| (n.to_vec(), v.to_vec()))
            .collect()
    }

    #[test]
    fn attributes_survive_a_round_trip_through_apple_double() {
        let mut info = vec![0u8; 32];
        info[..8].copy_from_slice(b"APPLMACS");
        let fork: Vec<u8> = (0..600u32).map(|i| i as u8).collect();
        let original = attrs(&[
            (FINDER_INFO, &info),
            (
                b"com.apple.metadata:_kMDItemUserTags",
                b"bplist00\xa1\x01Red\n6",
            ),
            (b"user.odd", b""),
            (RESOURCE_FORK, &fork),
            (QUARANTINE, b"0083;6760b0a5;Safari;"),
        ]);
        let encoded = encode(&original).unwrap();
        assert!(is_apple_double(&encoded));
        let mut back = parse(&encoded).unwrap();
        let mut want = original.clone();
        back.sort();
        want.sort();
        assert_eq!(back, want);
        // No attributes at all: a valid file with nothing in it.
        assert_eq!(parse(&encode(&[]).unwrap()), Some(Vec::new()));
    }

    #[test]
    fn damaged_or_foreign_files_are_not_apple_double() {
        assert_eq!(parse(b"._ just a file named like one"), None);
        let encoded = encode(&attrs(&[(b"com.example.x", b"value")])).unwrap();
        for cut in [10, 30, 60, encoded.len() - 1] {
            assert_eq!(parse(&encoded[..cut]), None, "cut at {cut}");
        }
        // An entry pointing past the end.
        let mut bad = encoded.clone();
        bad[30..34].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(parse(&bad), None);
        assert_eq!(encode(&attrs(&[(b"a\0b", b"")])), None);
    }

    #[test]
    fn members_under_macosx_describe_the_items_beside_them() {
        assert_eq!(
            described_by(Path::new("__MACOSX/App.app/Contents/._Info.plist")),
            Some(PathBuf::from("App.app/Contents/Info.plist"))
        );
        assert_eq!(
            described_by(Path::new("__MACOSX/._App.app")),
            Some(PathBuf::from("App.app"))
        );
        assert_eq!(described_by(Path::new("__MACOSX/App.app")), None);
        assert_eq!(described_by(Path::new("App.app/._x")), None);
        assert_eq!(described_by(Path::new("__MACOSX/._")), None);
        let item = Path::new("App.app/Contents/Info.plist");
        assert_eq!(
            described_by(&sidecar_path(item).unwrap()).as_deref(),
            Some(item)
        );
    }
}
