//! One member of a PAX tar, from and to its [description](MemberMeta).

use super::metadata::{Fields, NameKind, local_name, pax_time};
use super::sparse::SparseMap;
use super::{Attributes, Pax, PaxOptions, SparseOptions, Style, append_pax, reader, set_name};
use crate::entry::{Entry, Kind, Source};
use crate::error::{Error, Result, require};
use crate::stream::meta::{MemberKind, MemberMeta, Timestamp, file_time, own_record, stamp};
use std::fs::{File, Metadata};
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use tar::{Builder, EntryType, Header};

/// `ensure!` for what the caller described.
macro_rules! valid {
    ($cond:expr, $why:literal) => {
        require!($cond, crate::ErrorKind::InvalidRequest, $why)
    };
}

/// The largest number of a user or group, or device, that a header has room for.
const ID_MAX: u64 = 0o7_777_777;
const TIME_MAX: i64 = 0o77_777_777_777;

/// The names of a user and a group.
pub(crate) fn names(uid: u32, gid: u32) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    (
        local_name(uid, NameKind::User),
        local_name(gid, NameKind::Group),
    )
}

/// The attributes of a file on disk, as PAX records.
pub(crate) fn attributes(
    source: &Source,
    file: Option<&File>,
    attributes: &Attributes,
) -> Result<Fields> {
    let mut fields = Fields::new();
    attributes.gather(source, file, false, &mut fields)?;
    Ok(fields)
}

/// Where `file` has data, if it has holes.
pub(crate) fn data_ranges(
    file: &mut File,
    opened: &Metadata,
    size: u64,
) -> Result<Option<Vec<Range<u64>>>> {
    let options = SparseOptions {
        enabled: true,
        ..SparseOptions::default()
    };
    Ok(options
        .discover(file, opened, size)?
        .map(|map| map.ranges()))
}

/// What comes before a member's data.
pub(crate) struct Head {
    /// Its headers, and the map of its holes.
    pub bytes: Vec<u8>,
    /// Where the data comes from, if there are holes.
    pub data: Option<Vec<Range<u64>>>,
    /// The size of what follows, without padding.
    pub stored: u64,
}

/// The headers of `meta`. They are the same as those of `xc create`.
pub(crate) fn encode(meta: &MemberMeta) -> Result<Head> {
    let mut header = Header::new_ustar();
    let mut pax = Fields::new();
    let is_file = meta.kind == MemberKind::File;
    valid!(
        is_file || meta.size == 0 && meta.data.is_none(),
        "only a file has contents"
    );
    valid!(meta.mode <= 0o7777, "the mode has more than permissions");
    // `xc create` stores the type of the file too, as stat gives it.
    let bits = match meta.kind {
        MemberKind::File | MemberKind::Hardlink(_) => libc::S_IFREG,
        MemberKind::Directory => libc::S_IFDIR,
        MemberKind::Symlink(_) => libc::S_IFLNK,
        MemberKind::Fifo => libc::S_IFIFO,
        MemberKind::CharacterDevice { .. } => libc::S_IFCHR,
        MemberKind::BlockDevice { .. } => libc::S_IFBLK,
    };
    #[allow(clippy::useless_conversion, reason = "macOS has 16 bits for them")]
    header.set_mode(meta.mode | u32::from(bits));
    for (id, key) in [(meta.uid, &b"uid"[..]), (meta.gid, b"gid")] {
        if id > ID_MAX {
            pax.push((key.to_vec(), id.to_string().into_bytes()));
        }
    }
    header.set_uid(if meta.uid > ID_MAX { 0 } else { meta.uid });
    header.set_gid(if meta.gid > ID_MAX { 0 } else { meta.gid });
    let ustar = header.as_ustar_mut().expect("made as one");
    for (name, field, key) in [
        (&meta.user, &mut ustar.uname, &b"uname"[..]),
        (&meta.group, &mut ustar.gname, b"gname"),
    ] {
        let Some(name) = name else { continue };
        let len = (field.len() - 1).min(name.len());
        field[..len].copy_from_slice(&name[..len]);
        if name.len() > field.len() || !name.is_ascii() {
            pax.push((key.to_vec(), name.clone()));
        }
    }
    let modified = meta.modified.unwrap_or(Timestamp {
        seconds: 0,
        nanos: 0,
    });
    let fits = (0..=TIME_MAX).contains(&modified.seconds);
    header.set_mtime(if fits { modified.seconds as u64 } else { 0 });
    for (time, key, needed) in [
        (meta.modified, &b"mtime"[..], !fits || modified.nanos != 0),
        (meta.accessed, b"atime", true),
        (meta.changed, b"ctime", true),
        (meta.created, b"LIBARCHIVE.creationtime", true),
    ] {
        if let Some(time) = time.filter(|_| needed) {
            pax.push((key.to_vec(), pax_time(file_time(time))));
        }
    }

    let mut path = meta.path.as_os_str().as_bytes().to_vec();
    valid!(
        !path.is_empty() && !path.contains(&0),
        "a member needs a name"
    );
    let (kind, link) = match &meta.kind {
        MemberKind::File => (EntryType::Regular, None),
        MemberKind::Directory => (EntryType::Directory, None),
        MemberKind::Symlink(target) => (EntryType::Symlink, Some(target)),
        MemberKind::Hardlink(target) => (EntryType::Link, Some(target)),
        MemberKind::Fifo => (EntryType::Fifo, None),
        MemberKind::CharacterDevice { .. } => (EntryType::Char, None),
        MemberKind::BlockDevice { .. } => (EntryType::Block, None),
    };
    header.set_entry_type(kind);
    header.set_device_major(0)?;
    header.set_device_minor(0)?;
    if let MemberKind::CharacterDevice { major, minor } | MemberKind::BlockDevice { major, minor } =
        meta.kind
    {
        for (number, key) in [(major, "SCHILY.devmajor"), (minor, "SCHILY.devminor")] {
            if u64::from(number) > ID_MAX {
                pax.push((key.into(), number.to_string().into_bytes()));
            }
        }
        header.set_device_major(major.min(ID_MAX as u32))?;
        header.set_device_minor(minor.min(ID_MAX as u32))?;
    }
    if kind.is_dir() && !path.ends_with(b"/") {
        path.push(b'/');
    }
    let plain = |name: &[u8]| name.len() <= 100 && name.is_ascii();
    if !plain(&path)
        || set_name(
            &mut header,
            Path::new(std::ffi::OsStr::from_bytes(&path)),
            Style::Pax,
        )
        .is_err()
    {
        pax.push((b"path".to_vec(), path.clone()));
        let len = path.len().min(100);
        header.as_old_mut().name[..len].copy_from_slice(&path[..len]);
    }
    if let Some(link) = link {
        let link = link.as_os_str().as_bytes();
        valid!(
            !link.is_empty() && !link.contains(&0),
            "a link needs a target"
        );
        if !plain(link) {
            pax.push((b"linkpath".to_vec(), link.to_vec()));
        }
        let len = link.len().min(100);
        header.as_old_mut().linkname[..len].copy_from_slice(&link[..len]);
    }
    pax.extend(meta.attributes());
    for (key, value) in &meta.records {
        valid!(
            own_record(key),
            "a record of the caller has a reserved name"
        );
        pax.push((key.clone(), value.clone()));
    }

    header.set_size(meta.size);
    let mut map = Vec::new();
    let mut data = None;
    if let Some(ranges) = &meta.data {
        let sparse = SparseMap::of(meta.size, ranges)?;
        map = sparse.prepare(
            &mut header,
            Style::Pax,
            &SparseOptions::default(),
            &path,
            &mut pax,
        )?;
        data = Some(sparse.ranges());
    }
    let stored = header.entry_size()? - map.len() as u64;
    header.set_cksum();

    let mut head = Builder::new(Vec::new());
    append_pax(
        &mut head,
        &Pax::from_fields(pax),
        &PaxOptions::default(),
        &meta.path,
        modified.seconds,
    )?;
    let mut bytes = std::mem::take(head.get_mut());
    bytes.extend_from_slice(header.as_bytes());
    bytes.extend_from_slice(&map);
    Ok(Head {
        bytes,
        data,
        stored,
    })
}

/// The description of a member as it was read, with where its data is if it has holes.
pub(crate) fn decode(
    entry: &Entry,
    header: &Header,
    pax: &Pax,
    data: Option<Vec<Range<u64>>>,
) -> Result<MemberMeta> {
    let corrupt = reader::corrupt_field;
    let device = |key: &str, field: std::io::Result<Option<u32>>| -> Result<u32> {
        match pax.get(key.as_bytes()) {
            Some(number) => Ok(reader::decimal(number)?.try_into()?),
            None => Ok(field.map_err(corrupt)?.unwrap_or(0)),
        }
    };
    // Some headers that no file is behind leave them blank, which means 0.
    let id = |field: &[u8], number: std::io::Result<u64>| {
        if field.iter().all(|byte| matches!(byte, 0 | b' ')) {
            return Ok(0);
        }
        number.map_err(corrupt)
    };
    let numbers = || -> Result<(u32, u32)> {
        Ok((
            device("SCHILY.devmajor", header.device_major())?,
            device("SCHILY.devminor", header.device_minor())?,
        ))
    };
    let kind = match (&entry.kind, header.entry_type()) {
        (Kind::File, _) => MemberKind::File,
        (Kind::Directory, _) => MemberKind::Directory,
        (Kind::Symlink(target), _) => MemberKind::Symlink(target.clone()),
        (Kind::Hardlink(target), _) => MemberKind::Hardlink(target.clone()),
        (_, EntryType::Fifo) => MemberKind::Fifo,
        (_, EntryType::Char) => {
            let (major, minor) = numbers()?;
            MemberKind::CharacterDevice { major, minor }
        }
        (_, EntryType::Block) => {
            let (major, minor) = numbers()?;
            MemberKind::BlockDevice { major, minor }
        }
        (_, other) => {
            return Err(Error::new(
                crate::ErrorKind::UnsupportedFormat,
                format!("unsupported tar member type {:?}", other.as_byte() as char),
            ));
        }
    };
    let name = |key: &[u8], field: Option<&[u8]>| {
        let name = pax.get(key).or(field)?;
        (!name.is_empty()).then(|| name.to_vec())
    };
    let time = |key: &[u8]| pax.get(key).map(reader::parse_time).transpose();
    let path = entry.path.as_os_str().as_bytes();
    let trimmed = match path.iter().rposition(|&byte| byte != b'/') {
        Some(last) if kind == MemberKind::Directory => &path[..=last],
        _ => path,
    };
    let mut meta = MemberMeta {
        size: if kind == MemberKind::File {
            entry.size
        } else {
            0
        },
        mode: entry.mode & 0o7777,
        uid: id(&header.as_old().uid, header.uid())?,
        gid: id(&header.as_old().gid, header.gid())?,
        user: name(b"uname", header.username_bytes()),
        group: name(b"gname", header.groupname_bytes()),
        modified: entry.mtime.map(stamp),
        accessed: time(b"atime")?.map(stamp),
        changed: time(b"ctime")?.map(stamp),
        created: time(b"LIBARCHIVE.creationtime")?.map(stamp),
        data,
        ..MemberMeta::new(Path::new(std::ffi::OsStr::from_bytes(trimmed)), kind)
    };
    for (key, value) in pax.records() {
        if !meta.set_attribute(key.to_vec(), value.to_vec()) && own_record(key) {
            meta.records.insert(key.to_vec(), value.to_vec());
        }
    }
    Ok(meta)
}
