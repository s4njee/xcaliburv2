use super::{Entry, EntryType, IndexedPart, Location, SnapshotId, VerificationAlias};
use crate::{invalid, validate_path};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use tempfile::{SpooledTempFile, spooled_tempfile};

const SCRIPT: &str = include_str!("restore.sh");

fn field(out: &mut Vec<u8>, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    let bytes = bytes.as_ref();
    if bytes.contains(&0) {
        return Err(invalid("NUL in restore list field"));
    }
    out.extend_from_slice(bytes);
    out.push(0);
    Ok(())
}

fn path(out: &mut Vec<u8>, name: &Path) -> io::Result<()> {
    validate_path(name)?;
    field(out, name.as_os_str().as_bytes())
}

/// Generate the stock-tool kit for a prepared v1 snapshot.
///
/// Call from the kit callback on SnapshotWriter::commit to share the exact
/// manifest order and file-verification aliases. The result is rewound.
pub fn build_restore_kit(
    snapshot: &SnapshotId,
    entries: &[Entry],
    indexes: &[IndexedPart<'_>],
    aliases: &[VerificationAlias],
) -> io::Result<SpooledTempFile> {
    build_kit(snapshot, entries, indexes, aliases, "")
}

pub(super) fn build_kit(
    snapshot: &SnapshotId,
    entries: &[Entry],
    indexes: &[IndexedPart<'_>],
    aliases: &[VerificationAlias],
    part_suffix: &str,
) -> io::Result<SpooledTempFile> {
    let mut chunks = HashMap::new();
    let mut selected = HashMap::<&str, HashSet<&Path>>::new();
    let mut parts = Vec::new();
    let extension = format!("tar{part_suffix}");
    for index in indexes {
        writeln!(parts, "{}", index.part.key(&extension)?)?;
        for row in index.records {
            if row.member.starts_with(".xxb/c") {
                chunks
                    .entry(row.id.as_str())
                    .or_insert((index.part.id.as_str(), row.member.as_path()));
            }
        }
    }
    let mut copies = Vec::new();
    let mut chunked = Vec::new();
    let mut links = Vec::new();
    let mut fixups = Vec::new();
    let mut verify = Vec::new();
    for entry in entries {
        if entry.kind == EntryType::Hardlink {
            let primary = entry
                .target
                .as_ref()
                .ok_or_else(|| invalid("hard link has no primary"))?;
            path(&mut links, &primary.0)?;
            path(&mut links, &entry.path.0)?;
            continue;
        }
        match &entry.loc {
            Location::Whole { part, member } => {
                selected.entry(part.as_str()).or_default().insert(&member.0);
                field(&mut copies, part)?;
                path(&mut copies, &member.0)?;
                path(&mut copies, &entry.path.0)?;
            }
            Location::Chunks { chunks: ids } => {
                path(&mut chunked, &entry.path.0)?;
                for id in ids {
                    let &(part, name) = chunks
                        .get(id.as_str())
                        .ok_or_else(|| invalid("kit cannot locate chunk"))?;
                    selected.entry(part).or_default().insert(name);
                    path(&mut chunked, name)?;
                }
                field(&mut chunked, [])?;
            }
        }
    }
    // Directory fixups must happen after every child has been installed.
    let mut metadata: Vec<_> = entries
        .iter()
        .filter(|entry| entry.kind != EntryType::Hardlink)
        .collect();
    metadata.sort_by_key(|e| {
        (
            e.kind == EntryType::Dir,
            std::cmp::Reverse(e.path.0.components().count()),
        )
    });
    for entry in metadata {
        path(&mut fixups, &entry.path.0)?;
        field(&mut fixups, format!("{:04o}", entry.mode))?;
        field(&mut fixups, entry.uid.to_string())?;
        field(&mut fixups, entry.gid.to_string())?;
        field(
            &mut fixups,
            entry.mtime_ns.div_euclid(1_000_000_000).to_string(),
        )?;
        for text in [
            entry.acl.as_ref().and_then(|a| a.access.as_deref()),
            entry.acl.as_ref().and_then(|a| a.default.as_deref()),
        ] {
            field(&mut fixups, text.unwrap_or(""))?;
        }
        field(&mut fixups, entry.xattrs.len().to_string())?;
        for attr in &entry.xattrs {
            field(&mut fixups, attr.name.0.as_os_str().as_bytes())?;
            field(&mut fixups, &attr.value)?;
        }
    }
    for alias in aliases {
        path(&mut verify, &alias.path)?;
        path(&mut verify, &alias.alias)?;
    }

    let mut files = BTreeMap::from([
        (
            "restore.sh".into(),
            SCRIPT
                .replace("@SNAPSHOT_ID@", snapshot.as_str())
                .replace("@PART_SUFFIX@", part_suffix)
                .replace(
                    "@AGE_SUFFIX@",
                    if part_suffix.ends_with(".age") {
                        ".age"
                    } else {
                        ""
                    },
                )
                .into_bytes(),
        ),
        ("parts.txt".into(), parts),
        ("copies.lst0".into(), copies),
        ("chunked.lst0".into(), chunked),
        ("links.lst0".into(), links),
        ("fixups.lst0".into(), fixups),
        ("verify.lst0".into(), verify),
    ]);
    for index in indexes {
        let mut names = Vec::new();
        if let Some(mut pending) = selected.remove(index.part.id.as_str()) {
            for row in index.records {
                if pending.remove(row.member.as_path()) {
                    path(&mut names, &row.member)?;
                }
            }
            if !pending.is_empty() {
                return Err(invalid("kit cannot locate whole member"));
            }
        }
        files.insert(format!("members/{}.lst0", index.part.id), names);
    }
    if !selected.is_empty() {
        return Err(invalid("kit references an absent part"));
    }
    let mut tar = tar::Builder::new(spooled_tempfile(1 << 20));
    for (name, data) in files {
        let mut header = tar::Header::new_ustar();
        header.set_size(data.len() as u64);
        header.set_mode(if name == "restore.sh" { 0o755 } else { 0o644 });
        tar.append_data(&mut header, name, data.as_slice())?;
    }
    let mut ready = tar.into_inner()?;
    ready.rewind()?;
    Ok(ready)
}
