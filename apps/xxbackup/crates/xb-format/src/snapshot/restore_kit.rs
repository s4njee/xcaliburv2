use super::{Entry, EntryType, Location, SnapshotId, VerificationAlias};
use crate::sort::Sorter;
use crate::{invalid, validate_path};
use std::io::{self, BufWriter, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use tempfile::{SpooledTempFile, spooled_tempfile};

const SCRIPT: &str = include_str!("restore.sh");

fn field(out: &mut impl Write, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    let bytes = bytes.as_ref();
    if bytes.contains(&0) {
        return Err(invalid("NUL in restore list field"));
    }
    out.write_all(bytes)?;
    out.write_all(&[0])
}

pub(super) fn path(out: &mut impl Write, name: &Path) -> io::Result<()> {
    validate_path(name)?;
    field(out, name.as_os_str().as_bytes())
}

type List = BufWriter<SpooledTempFile>;

fn list() -> List {
    BufWriter::with_capacity(64 << 10, spooled_tempfile(1 << 20))
}

/// The lists of a kit for stock tools (format.md §8), filled entry by entry
/// in manifest order.
pub(super) struct Lists {
    copies: List,
    chunked: List,
    links: List,
    fixups: Sorter,
    line: Vec<u8>,
}

impl Lists {
    pub fn new() -> Self {
        Self {
            copies: list(),
            chunked: list(),
            links: list(),
            fixups: Sorter::new(),
            line: Vec::new(),
        }
    }

    pub fn add(&mut self, entry: &Entry) -> io::Result<()> {
        if entry.kind == EntryType::Hardlink {
            let primary = entry
                .target
                .as_ref()
                .ok_or_else(|| invalid("hard link has no primary"))?;
            path(&mut self.links, &primary.0)?;
            return path(&mut self.links, &entry.path.0);
        }
        match &entry.loc {
            Location::Whole { part, member } => {
                field(&mut self.copies, part)?;
                path(&mut self.copies, &member.0)?;
                path(&mut self.copies, &entry.path.0)?;
            }
            Location::Chunks { chunks } => {
                path(&mut self.chunked, &entry.path.0)?;
                for id in chunks {
                    path(&mut self.chunked, &Path::new(".xxb/c").join(id))?;
                }
                field(&mut self.chunked, [])?;
            }
        }
        self.fixup(entry)
    }

    /// Directory fixups must happen after every child has been installed.
    fn fixup(&mut self, entry: &Entry) -> io::Result<()> {
        let depth = u32::try_from(entry.path.0.components().count()).map_err(io::Error::other)?;
        let mut key = [0; 5];
        key[0] = (entry.kind == EntryType::Dir).into();
        key[1..].copy_from_slice(&(!depth).to_be_bytes());
        let out = &mut self.line;
        out.clear();
        path(out, &entry.path.0)?;
        field(out, format!("{:04o}", entry.mode))?;
        field(out, entry.uid.to_string())?;
        field(out, entry.gid.to_string())?;
        field(out, entry.mtime_ns.div_euclid(1_000_000_000).to_string())?;
        for text in [
            entry.acl.as_ref().and_then(|a| a.access.as_deref()),
            entry.acl.as_ref().and_then(|a| a.default.as_deref()),
        ] {
            field(out, text.unwrap_or(""))?;
        }
        field(out, entry.xattrs.len().to_string())?;
        for attr in &entry.xattrs {
            field(out, attr.name.0.as_os_str().as_bytes())?;
            field(out, &attr.value)?;
        }
        self.fixups.push(&key, out)
    }
}

/// The kit itself. Members come in the order of their names.
pub(super) struct Kit {
    tar: tar::Builder<SpooledTempFile>,
}

impl Kit {
    pub fn new(lists: Lists) -> io::Result<Self> {
        let mut fixups = list();
        for row in lists.fixups.finish()?.iter()? {
            fixups.write_all(&row?.1)?;
        }
        let mut kit = Self {
            tar: tar::Builder::new(spooled_tempfile(1 << 20)),
        };
        kit.list("chunked.lst0", lists.chunked)?;
        kit.list("copies.lst0", lists.copies)?;
        kit.list("fixups.lst0", fixups)?;
        kit.list("links.lst0", lists.links)?;
        Ok(kit)
    }

    fn list(&mut self, name: &str, list: List) -> io::Result<()> {
        let mut data = list.into_inner().map_err(|error| error.into_error())?;
        let size = data.stream_position()?;
        data.rewind()?;
        self.add(name, size, 0o644, data)
    }

    fn add(&mut self, name: &str, size: u64, mode: u32, data: impl Read) -> io::Result<()> {
        let mut header = tar::Header::new_ustar();
        header.set_size(size);
        header.set_mode(mode);
        self.tar.append_data(&mut header, name, data)
    }

    /// The members to take from a part. Call this in the order of the IDs.
    pub fn members(&mut self, part: &str, names: &[u8]) -> io::Result<()> {
        let name = format!("members/{part}.lst0");
        self.add(&name, names.len() as u64, 0o644, names)
    }

    pub fn finish(
        mut self,
        snapshot: &SnapshotId,
        parts: &[u8],
        aliases: &[VerificationAlias],
        part_suffix: &str,
    ) -> io::Result<SpooledTempFile> {
        self.add("parts.txt", parts.len() as u64, 0o644, parts)?;
        let age = if part_suffix.ends_with(".age") {
            ".age"
        } else {
            ""
        };
        let script = SCRIPT
            .replace("@SNAPSHOT_ID@", snapshot.as_str())
            .replace("@PART_SUFFIX@", part_suffix)
            .replace("@AGE_SUFFIX@", age);
        self.add("restore.sh", script.len() as u64, 0o755, script.as_bytes())?;
        let mut verify = list();
        for alias in aliases {
            path(&mut verify, &alias.path)?;
            path(&mut verify, &alias.alias)?;
        }
        self.list("verify.lst0", verify)?;
        let mut ready = self.tar.into_inner()?;
        ready.rewind()?;
        Ok(ready)
    }
}
