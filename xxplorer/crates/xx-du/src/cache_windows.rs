//! WIN-C01 private local Windows Disk Usage snapshots. This is not ncdu.
//! Cache identity belongs to the scanned root. Nothing decoded authorizes a filesystem action.

use crate::{
    Class, Kind, NodeData, NodeId, ROOT, Tree, flags, native_name,
    tree::{DeviceId, EPOCH_2000, FileId, Link},
};
use std::{
    collections::{HashMap, HashSet, VecDeque, hash_map::Entry},
    fs::{self, File},
    io::{self, BufReader, Read, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use xx_core::{path_codec, windows_path::resolve_folder_argument};
use xx_winapi::{
    directory::disk_usage::{Shape, stat_root},
    file_identity::valid_component,
};

const MAGIC: &[u8; 8] = b"XXDUW1\r\n";
const MAX_PACKED: u64 = 384 << 20;
const MAX_EXPANDED: u64 = 512 << 20;
const MAX_NODES: usize = 8_000_000;
const MAX_UNITS: usize = 32_767;
const MAX_TOKEN: usize = 65_536 + 9;
const SAVED_FLAGS: u16 = flags::HIDDEN
    | flags::HARDLINK
    | flags::EXCLUDED
    | flags::SPARSE
    | flags::ONLINE_ONLY
    | flags::SYSTEM_AREA
    | flags::OTHER_FS
    | flags::WINDOWS_INSTALLATION;

struct Root {
    path: PathBuf,
    token: Vec<u8>,
    device: DeviceId,
    file: FileId,
}

impl Root {
    fn observe(path: &Path) -> io::Result<Self> {
        let path = resolve_folder_argument(path)?;
        let data = stat_root(&path)?;
        if data.shape != Shape::Directory {
            return Err(invalid(
                "Disk Usage cache requires a local, traversable directory",
            ));
        }
        Ok(Self {
            token: encode(path.as_os_str())?,
            path,
            device: data.volume,
            file: data.identity,
        })
    }

    fn current(&self) -> bool {
        stat_root(&self.path).is_ok_and(|data| {
            data.shape == Shape::Directory
                && data.volume == self.device
                && data.identity == self.file
        })
    }

    fn cache_path(&self, dir: &Path) -> PathBuf {
        // The hash only finds a possible cache. Compare the exact token and
        // both native identities before accepting it.
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for byte in self
            .token
            .iter()
            .copied()
            .chain(self.device.guid)
            .chain(self.device.serial.to_le_bytes())
        {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        dir.join(format!("{hash:016x}.du.windows-v1.zst"))
    }
}

/// The private cache file for the root, or no key if the root cannot be safely identified.
pub fn file_for(dir: &Path, root: &Path) -> Option<PathBuf> {
    Some(Root::observe(root).ok()?.cache_path(dir))
}

/// Write a complete scan to a sibling temporary file and replace the old cache only
/// after the entire frame is flushed and the root identity is checked again.
pub fn save(dir: &Path, tree: &Tree) -> io::Result<()> {
    if tree.is_empty()
        || !tree.is_dir(ROOT)
        || !tree.info.complete
        || tree.info.cancelled
        || tree.info.imported
        || tree.info.errors != 0
    {
        return Ok(());
    }
    let Some(identity) = tree.root_id else {
        return Ok(());
    };
    let Ok(root) = Root::observe(&tree.info.root) else {
        return Ok(());
    };
    if tree.dev(ROOT) != Some(root.device)
        || identity != root.file
        || tree.name_os(ROOT) != root.path.as_os_str()
    {
        return Ok(());
    }

    fs::create_dir_all(dir)?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged.write_all(MAGIC)?;
    let mut packed = zstd::stream::write::Encoder::new(staged.as_file_mut(), 3)?;
    packed.include_checksum(true)?;
    write_tree(
        &mut Bounded {
            inner: &mut packed,
            left: MAX_EXPANDED,
        },
        tree,
        &root,
    )?;
    packed.finish()?;
    if staged.as_file().metadata()?.len() > MAX_PACKED {
        return Err(invalid(
            "Windows Disk Usage cache exceeds the compressed size limit",
        ));
    }
    staged.as_file().sync_all()?;
    if root.current() {
        staged
            .persist(root.cache_path(dir))
            .map_err(|error| error.error)?;
    }
    Ok(())
}

/// Load an all-or-nothing, read-only snapshot. Invalid or foreign files remain untouched.
pub fn load(dir: &Path, root: &Path) -> Option<(Tree, SystemTime)> {
    let root = Root::observe(root).ok()?;
    let (tree, saved) = read_cache(File::open(root.cache_path(dir)).ok()?, &root).ok()?;
    root.current().then_some((tree, saved))
}

/// Shares have no address here yet, so nothing is kept for them.
pub fn save_for_share(_: &Path, _: &Tree, _: &str) -> io::Result<()> {
    Ok(())
}

pub fn load_for_share(_: &Path, _: &str, _: &Path) -> Option<(Tree, SystemTime)> {
    None
}

fn read_cache(file: File, root: &Root) -> io::Result<(Tree, SystemTime)> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_PACKED {
        return Err(invalid("Invalid Windows Disk Usage cache file"));
    }
    let mut packed = BufReader::new(file.take(MAX_PACKED + 1));
    if &read::<8>(&mut packed)? != MAGIC {
        return Err(invalid("Unrecognized Windows Disk Usage format"));
    }
    let mut frame = zstd::stream::read::Decoder::with_buffer(packed)?.single_frame();
    frame.window_log_max(23)?;
    let mut stream = (&mut frame).take(MAX_EXPANDED + 1);
    let tree = read_tree(&mut stream, root)?;
    let mut extra = [0];
    if stream.read(&mut extra)? != 0 || stream.limit() == 0 {
        return Err(invalid("Trailing or oversized Windows Disk Usage data"));
    }
    let mut packed = frame.finish();
    if packed.read(&mut extra)? != 0 || packed.get_ref().limit() == 0 {
        return Err(invalid("Trailing or oversized Windows Disk Usage frame"));
    }
    Ok((tree, meta.modified()?))
}

fn write_tree(out: &mut impl Write, tree: &Tree, root: &Root) -> io::Result<()> {
    write_bytes(out, &root.token)?;
    out.write_all(&root.device.guid)?;
    out.write_all(&root.device.serial.to_le_bytes())?;
    write_id(out, root.file)?;
    let started = tree
        .info
        .started
        .map(|when| when.duration_since(SystemTime::UNIX_EPOCH))
        .transpose()
        .map_err(io::Error::other)?;
    if let Some(started) = started {
        write_duration(out, started)?;
    } else {
        out.write_all(&0u64.to_le_bytes())?;
        out.write_all(&u32::MAX.to_le_bytes())?;
    }
    write_duration(out, tree.info.duration)?;

    let mut check = SnapshotCheck::default();
    let mut pending = VecDeque::from([(ROOT, root_prefix_units(&root.path))]);
    write_node(out, tree, ROOT, root, &mut check)?;
    while let Some((parent, units)) = pending.pop_front() {
        for node in tree.children(parent) {
            let name = tree.name_os(node);
            let length = child_units(units, &name)?;
            write_bytes(out, &encode(&name)?)?;
            write_node(out, tree, node, root, &mut check)?;
            if tree.is_dir(node) {
                pending.push_back((node, length));
            }
        }
    }
    check.finish()
}

fn write_node(
    out: &mut impl Write,
    tree: &Tree,
    node: NodeId,
    root: &Root,
    check: &mut SnapshotCheck,
) -> io::Result<()> {
    let data = tree.nodes.get(node);
    let children = tree.children(node).count() as u32;
    let link = tree.links.get(&node).map(|link| link.ino);
    if tree.dev(node).is_some_and(|dev| dev != root.device)
        || tree
            .links
            .get(&node)
            .is_some_and(|link| link.dev != root.device || link.nlink != 0)
    {
        return Err(invalid(
            "Windows Disk Usage cache contains an unsupported volume or link",
        ));
    }
    Record {
        data: NodeData {
            kind: tree.kind(node),
            flags: data.flags,
            class: tree.class(node),
            mtime: EPOCH_2000 + i64::from(data.mtime),
            apparent: data.apparent,
            allocated: data.allocated,
        },
        children,
        link,
    }
    .write(out, check)
}

fn read_tree(input: &mut impl Read, root: &Root) -> io::Result<Tree> {
    let token = read_bytes(input)?;
    if token != root.token
        || read::<16>(input)? != root.device.guid
        || u64::from_le_bytes(read(input)?) != root.device.serial
        || read_id(input)? != root.file
    {
        return Err(invalid(
            "Windows Disk Usage cache belongs to a different root",
        ));
    }

    let start_seconds = u64::from_le_bytes(read(input)?);
    let start_nanos = u32::from_le_bytes(read(input)?);
    let started = if (start_seconds, start_nanos) == (0, u32::MAX) {
        None
    } else {
        let duration = checked_duration(start_seconds, start_nanos)?;
        Some(
            SystemTime::UNIX_EPOCH
                .checked_add(duration)
                .ok_or_else(|| invalid("Invalid Windows Disk Usage timestamp"))?,
        )
    };
    let duration = checked_duration(
        u64::from_le_bytes(read(input)?),
        u32::from_le_bytes(read(input)?),
    )?;

    let mut check = SnapshotCheck::default();
    let record = Record::read(input, &mut check)?;
    if record.data.kind != Kind::Dir {
        return Err(invalid("Invalid Windows Disk Usage root"));
    }
    let mut tree = Tree::new(
        &native_name::encode(root.path.as_os_str()),
        record.data,
        root.device,
    );
    tree.root_id = Some(root.file);
    tree.info.started = started;
    tree.info.duration = duration;
    tree.info.complete = true;
    tree.info.imported = true;

    let mut pending = VecDeque::from([(ROOT, record.children, root_prefix_units(&root.path))]);
    while let Some((parent, children, units)) = pending.pop_front() {
        let first = tree.len() as u32;
        let mut names = HashSet::new();
        for _ in 0..children {
            let token = read_bytes(input)?;
            let name = path_codec::decode(&token).map_err(io::Error::other)?;
            let length = child_units(units, &name)?;
            if !names.insert(name.clone()) {
                return Err(invalid("Duplicate Windows Disk Usage name"));
            }
            let record = Record::read(input, &mut check)?;
            let id = tree.alloc();
            tree.write(id, parent, &native_name::encode(&name), record.data);
            if let Some(ino) = record.link {
                tree.links.insert(
                    id,
                    Link {
                        dev: root.device,
                        ino,
                        nlink: 0,
                    },
                );
            }
            if record.children != 0 {
                pending.push_back((id, record.children, length));
            }
        }
        tree.set_children(parent, first..tree.len() as u32);
    }
    check.finish()?;
    tree.recompute();
    Ok(tree)
}

fn root_prefix_units(path: &Path) -> usize {
    let root = native_name::encode(path.as_os_str());
    root.len() / 2 - usize::from(root.ends_with(&[b'\\', 0]))
}

fn child_units(parent: usize, name: &std::ffi::OsStr) -> io::Result<usize> {
    let length = parent + 1 + name.encode_wide().count();
    if length > MAX_UNITS || !valid_component(name) {
        return Err(invalid("Invalid Windows Disk Usage name"));
    }
    Ok(length)
}

struct Record {
    data: NodeData,
    children: u32,
    link: Option<FileId>,
}

impl Record {
    fn write(&self, out: &mut impl Write, check: &mut SnapshotCheck) -> io::Result<()> {
        check.record(self)?;
        out.write_all(&[self.data.kind as u8, self.data.class as u8])?;
        out.write_all(&self.data.flags.to_le_bytes())?;
        out.write_all(&self.data.apparent.to_le_bytes())?;
        out.write_all(&self.data.allocated.to_le_bytes())?;
        let mtime = u32::try_from(self.data.mtime - EPOCH_2000)
            .map_err(|_| invalid("Invalid Windows Disk Usage modification time"))?;
        out.write_all(&mtime.to_le_bytes())?;
        out.write_all(&self.children.to_le_bytes())?;
        if let Some(id) = self.link {
            write_id(out, id)?;
        }
        Ok(())
    }

    fn read(input: &mut impl Read, check: &mut SnapshotCheck) -> io::Result<Self> {
        let [kind, class] = read(input)?;
        let kind = match kind {
            0 => Kind::File,
            1 => Kind::Dir,
            2 => Kind::Symlink,
            3 => Kind::Other,
            _ => return Err(invalid("Invalid Windows Disk Usage node kind")),
        };
        let class = Class::ALL
            .into_iter()
            .find(|value| *value as u8 == class)
            .ok_or_else(|| invalid("Invalid Windows Disk Usage node class"))?;
        let flags = u16::from_le_bytes(read(input)?);
        let apparent = u64::from_le_bytes(read(input)?);
        let allocated = u64::from_le_bytes(read(input)?);
        let mtime = EPOCH_2000 + i64::from(u32::from_le_bytes(read(input)?));
        let children = u32::from_le_bytes(read(input)?);
        let link = if flags & flags::HARDLINK != 0 {
            Some(read_id(input)?)
        } else {
            None
        };
        let record = Self {
            data: NodeData {
                kind,
                class,
                flags,
                apparent,
                allocated,
                mtime,
            },
            children,
            link,
        };
        check.record(&record)?;
        Ok(record)
    }
}

#[derive(Default)]
struct SnapshotCheck {
    promised: usize,
    records: usize,
    total: (u64, u64),
    links: HashMap<FileId, (u64, u64, bool)>,
}

impl SnapshotCheck {
    fn record(&mut self, node: &Record) -> io::Result<()> {
        let NodeData {
            kind,
            flags: f,
            class,
            apparent,
            allocated,
            ..
        } = node.data;
        self.records += 1;
        self.promised = self
            .promised
            .checked_add(node.children as usize)
            .ok_or_else(|| invalid("Windows Disk Usage child count exceeds the supported range"))?;
        if self.records > MAX_NODES
            || self.promised >= MAX_NODES
            || f & !SAVED_FLAGS != 0
            || node.children != 0 && (kind != Kind::Dir || f & flags::SKIPPED != 0)
            || (f & flags::ONLINE_ONLY != 0) != (class == Class::OnlineOnly)
            || class == Class::OnlineOnly && !matches!(kind, Kind::File | Kind::Other)
            || (f & flags::HARDLINK != 0) != node.link.is_some()
        {
            return Err(invalid("Invalid Windows Disk Usage tree structure"));
        }
        if let Some(id) = node.link {
            if kind != Kind::File || id.id == [0; 16] || id.created == 0 || f & flags::EXCLUDED != 0
            {
                return Err(invalid("Invalid Windows Disk Usage hard link"));
            }
            match self.links.entry(id) {
                Entry::Occupied(mut entry) => {
                    let (a, b, multiple) = entry.get_mut();
                    if (*a, *b) != (apparent, allocated) {
                        return Err(invalid("Hard-link sizes changed during scan"));
                    }
                    *multiple = true;
                    return Ok(());
                }
                Entry::Vacant(entry) => {
                    entry.insert((apparent, allocated, false));
                }
            }
        }
        let overflow = || invalid("Windows Disk Usage totals exceed the supported range");
        self.total.0 = self.total.0.checked_add(apparent).ok_or_else(overflow)?;
        self.total.1 = self.total.1.checked_add(allocated).ok_or_else(overflow)?;
        Ok(())
    }

    fn finish(&self) -> io::Result<()> {
        if self.records != self.promised + 1
            || self.links.values().any(|&(_, _, multiple)| !multiple)
        {
            return Err(invalid("Incomplete Windows Disk Usage tree"));
        }
        Ok(())
    }
}

fn read<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn encode(value: &std::ffi::OsStr) -> io::Result<Vec<u8>> {
    path_codec::encode(value).map_err(io::Error::other)
}

fn read_bytes(input: &mut impl Read) -> io::Result<Vec<u8>> {
    let len = u32::from_le_bytes(read(input)?) as usize;
    if len > MAX_TOKEN {
        return Err(invalid(
            "Windows Disk Usage path token exceeds its size limit",
        ));
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn write_bytes(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    out.write_all(&(bytes.len() as u32).to_le_bytes())?;
    out.write_all(bytes)
}

fn read_id(input: &mut impl Read) -> io::Result<FileId> {
    Ok(FileId {
        id: read(input)?,
        created: i64::from_le_bytes(read(input)?),
    })
}

fn write_id(out: &mut impl Write, id: FileId) -> io::Result<()> {
    out.write_all(&id.id)?;
    out.write_all(&id.created.to_le_bytes())
}

fn checked_duration(seconds: u64, nanos: u32) -> io::Result<Duration> {
    if nanos >= 1_000_000_000 {
        return Err(invalid("Invalid Windows Disk Usage time"));
    }
    Ok(Duration::new(seconds, nanos))
}

fn write_duration(out: &mut impl Write, value: Duration) -> io::Result<()> {
    out.write_all(&value.as_secs().to_le_bytes())?;
    out.write_all(&value.subsec_nanos().to_le_bytes())
}

struct Bounded<W> {
    inner: W,
    left: u64,
}

impl<W: Write> Write for Bounded<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.left {
            return Err(invalid(
                "Windows Disk Usage cache exceeds the decoded size limit",
            ));
        }
        let written = self.inner.write(bytes)?;
        self.left -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn invalid(detail: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail)
}
