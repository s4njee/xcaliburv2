//! The scanned tree (plan-ncdu.md §4): compact nodes in chunked arenas, names as bytes, children
//! through a shared index list, and per-folder totals kept up to date as batches arrive, so a
//! scan in progress can be shown.

use std::collections::{BinaryHeap, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::chunk::{ChunkVec, NameArena};
use crate::classes::Class;
use crate::native_name;

#[cfg(unix)]
pub type DeviceId = u64;
#[cfg(unix)]
pub type FileId = u64;
#[cfg(windows)]
pub use xx_winapi::directory::disk_usage::{Identity as FileId, Volume as DeviceId};

pub type NodeId = u32;
pub const ROOT: NodeId = 0;
const NO_DIR: u32 = u32::MAX;
const NO_PARENT: u32 = u32::MAX;

/// Seconds since 2000-01-01, so a `u32` reaches 2136. Zero: unknown or earlier.
pub(crate) const EPOCH_2000: i64 = 946_684_800;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    #[default]
    File,
    Dir,
    Symlink,
    /// FIFOs, sockets, devices.
    Other,
}

/// Which size the tree is measured in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SizeMode {
    /// Disk usage: allocated blocks, what deleting frees.
    #[default]
    Allocated,
    /// File lengths.
    Apparent,
}

/// Per-node flags.
pub mod flags {
    /// Hidden under the S1 rules (dot-name, pattern, or listed in `.hidden`).
    pub const HIDDEN: u16 = 1;
    /// A file with more than one link; its inode is in [`super::Tree::hardlink`]. As ncdu
    /// does, each folder counts an inode once however many of its links it holds, so the
    /// links share their size rather than adding it up.
    pub const HARDLINK: u16 = 1 << 1;
    /// A folder that couldn't be read (or a file that couldn't be stat'ed).
    pub const READ_ERROR: u16 = 1 << 3;
    /// Skipped: matched an exclude pattern.
    pub const EXCLUDED: u16 = 1 << 4;
    /// Skipped: another filesystem (one-filesystem mode).
    pub const OTHER_FS: u16 = 1 << 5;
    /// Skipped: a kernel pseudo-filesystem (`/proc`, `/sys`, ...).
    pub const KERNEL_FS: u16 = 1 << 6;
    /// Skipped after its device stopped responding (a hung FUSE or network mount).
    pub const STALLED: u16 = 1 << 7;
    /// Deleted through the view (or replaced by a rescan): not listed, not counted.
    pub const REMOVED: u16 = 1 << 8;
    /// Allocated noticeably less than its length (a sparse file).
    pub const SPARSE: u16 = 1 << 9;
    /// A folder the scan didn't get to (it was cancelled first).
    pub const INCOMPLETE: u16 = 1 << 10;
    /// A folder replaced by another between being listed and being opened.
    pub const CHANGED: u16 = 1 << 11;
    /// Skipped: the same folder is counted where macOS firmlinks it (`/Users` for
    /// `/System/Volumes/Data/Users`; MAC-D8).
    pub const FIRMLINKED: u16 = 1 << 2;
    /// An APFS clone: only the blocks it doesn't share are counted (or, for whole copies, the
    /// first one found counts them all; MAC-D8).
    pub const CLONE: u16 = 1 << 12;
    /// A file whose data is only in the cloud: evicted from iCloud Drive, or on Windows offline or
    /// recalled when read. A Windows folder can be one too. Never read or entered.
    pub const DATALESS: u16 = 1 << 13;
    /// [`DATALESS`], as Windows calls it.
    pub const ONLINE_ONLY: u16 = DATALESS;
    /// A Windows boot or volume metadata area: shown but not entered.
    pub const SYSTEM_AREA: u16 = 1 << 14;
    /// The installed Windows folder, or a scan root already inside it. Read only.
    pub const WINDOWS_INSTALLATION: u16 = 1 << 15;

    /// Not entered on purpose (the UI shows these as boxes that can be scanned on request).
    pub const SKIPPED: u16 = EXCLUDED | OTHER_FS | KERNEL_FS | STALLED | FIRMLINKED | SYSTEM_AREA;
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Node {
    pub name_off: u32,
    pub parent: u32,
    /// The node's own sizes (a folder's own entry, not its contents).
    pub apparent: u64,
    pub allocated: u64,
    pub mtime: u32,
    /// Index into `Tree::dirs` for folders.
    pub dir: u32,
    pub name_len: u16,
    pub class: u8,
    pub kind: u8,
    pub flags: u16,
    _pad: u16,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DirInfo {
    /// Range in `Tree::children`.
    pub first: u32,
    pub count: u32,
    /// Everything below the folder (not its own entry): counted sizes, items, newest mtime.
    pub apparent: u64,
    pub allocated: u64,
    pub items: u32,
    pub newest: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Link {
    pub dev: DeviceId,
    pub ino: FileId,
    pub nlink: u32,
}

/// One hard-linked inode. Every folder with a link below it counts the inode's size once.
#[derive(Clone, Debug, Default)]
pub(crate) struct Group {
    apparent: u64,
    allocated: u64,
    members: Vec<NodeId>,
    covered: HashSet<NodeId>,
}

/// What a node is, as a scanner or importer reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NodeData {
    pub kind: Kind,
    pub apparent: u64,
    pub allocated: u64,
    /// Seconds since the Unix epoch.
    pub mtime: i64,
    pub flags: u16,
    pub class: Class,
}

/// A problem met while scanning, for the UI's error list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanError {
    pub path: PathBuf,
    pub message: String,
}

/// How and when the tree was made.
#[derive(Clone, Debug, Default)]
pub struct ScanInfo {
    pub root: PathBuf,
    pub started: Option<SystemTime>,
    pub duration: Duration,
    /// Every folder that could be read was read.
    pub complete: bool,
    pub cancelled: bool,
    pub errors: u64,
    /// Restored from a cache or an ncdu export rather than scanned live.
    pub imported: bool,
}

/// The errors kept in full; later ones are only counted.
pub const MAX_ERRORS: usize = 1000;

#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub(crate) nodes: ChunkVec<Node>,
    pub(crate) dirs: ChunkVec<DirInfo>,
    pub(crate) children: ChunkVec<u32>,
    pub(crate) names: NameArena,
    /// Files with more than one link.
    pub(crate) links: HashMap<NodeId, Link>,
    /// Each hard-linked inode: its size, its links, and the folders that count it.
    pub(crate) groups: HashMap<(DeviceId, FileId), Group>,
    /// The root's device, and each folder whose device differs from its parent's.
    pub(crate) devs: HashMap<NodeId, DeviceId>,
    /// Identity observed before scanning, never inferred from the name when saving a cache.
    #[cfg(windows)]
    pub(crate) root_id: Option<FileId>,
    pub errors: Vec<ScanError>,
    pub info: ScanInfo,
}

pub(crate) fn mtime_u32(secs: i64) -> u32 {
    secs.saturating_sub(EPOCH_2000)
        .clamp(0, i64::from(u32::MAX)) as u32
}

impl Tree {
    /// A tree whose root is `path` (bytes, as given).
    pub fn new(path: &[u8], data: NodeData, dev: DeviceId) -> Self {
        let mut t = Tree::default();
        let id = t.alloc();
        t.write(id, NO_PARENT, path, data);
        t.devs.insert(id, dev);
        t.info.root = PathBuf::from(&*native_name::decode(path));
        t
    }

    /// The same scan at another path: a share mounted somewhere new (N19). Only the root's
    /// name changes; the names below it are the tree's own.
    pub fn reroot(&mut self, path: &Path) {
        let bytes = &*native_name::encode(path.as_os_str());
        let name_off = self.names.push(bytes);
        let root = self.nodes.get_mut(ROOT);
        root.name_off = name_off;
        root.name_len = bytes.len().min(u16::MAX as usize) as u16;
        self.info.root = path.to_path_buf();
    }

    /// Reserve the next node index.
    pub(crate) fn alloc(&mut self) -> NodeId {
        self.nodes.push(Node::default())
    }

    /// Write node `id` (reserved earlier) as a child of `parent`. Folders get their totals
    /// record; the parent's totals are not touched (see [`Tree::add_totals`]).
    pub(crate) fn write(&mut self, id: NodeId, parent: NodeId, name: &[u8], d: NodeData) {
        let dir = if d.kind == Kind::Dir {
            self.dirs.push(DirInfo::default())
        } else {
            NO_DIR
        };
        let name_off = self.names.push(name);
        self.nodes.set(
            id,
            Node {
                name_off,
                parent,
                apparent: d.apparent,
                allocated: d.allocated,
                mtime: mtime_u32(d.mtime),
                dir,
                name_len: name.len().min(u16::MAX as usize) as u16,
                class: d.class as u8,
                kind: d.kind as u8,
                flags: d.flags,
                _pad: 0,
            },
        );
    }

    /// Give folder `id` its children (already written).
    pub(crate) fn set_children(&mut self, id: NodeId, kids: impl IntoIterator<Item = NodeId>) {
        let first = self.children.len() as u32;
        let mut count = 0;
        for k in kids {
            self.children.push(k);
            count += 1;
        }
        let d = self.nodes.get(id).dir;
        if d != NO_DIR {
            let info = self.dirs.get_mut(d);
            info.first = first;
            info.count = count;
        }
    }

    /// Add sizes, items and a newest mtime to folder `id` and every folder above it.
    pub(crate) fn add_totals(
        &mut self,
        mut id: NodeId,
        apparent: i128,
        allocated: i128,
        items: i64,
        newest: u32,
    ) {
        loop {
            let n = self.nodes.get(id);
            if n.dir != NO_DIR {
                let d = self.dirs.get_mut(n.dir);
                d.apparent = (i128::from(d.apparent) + apparent).max(0) as u64;
                d.allocated = (i128::from(d.allocated) + allocated).max(0) as u64;
                d.items = (i64::from(d.items) + items).max(0) as u32;
                d.newest = d.newest.max(newest);
            }
            if n.parent == NO_PARENT {
                return;
            }
            id = n.parent;
        }
    }

    /// What `id` adds to its folder's totals through the ordinary sums: (apparent, allocated).
    /// Removed nodes add nothing, and hard links are counted through their group instead.
    pub(crate) fn counted_own(&self, id: NodeId) -> (u64, u64) {
        let n = self.nodes.get(id);
        if n.flags & (flags::HARDLINK | flags::REMOVED) != 0 {
            (0, 0)
        } else {
            (n.apparent, n.allocated)
        }
    }

    pub(crate) fn set_flags(&mut self, id: NodeId, f: u16) {
        self.nodes.get_mut(id).flags |= f;
    }

    /// Record link `id` (written, with [`flags::HARDLINK`]) of inode (`dev`, `ino`), and
    /// count the inode in every folder above it that doesn't count it yet.
    pub(crate) fn add_link(&mut self, id: NodeId, dev: DeviceId, ino: FileId, nlink: u32) {
        self.links.insert(id, Link { dev, ino, nlink });
        let n = self.nodes.get(id);
        let group = self.groups.entry((dev, ino)).or_default();
        if group.members.is_empty() {
            group.apparent = n.apparent;
            group.allocated = n.allocated;
        }
        group.members.push(id);
        let (a, b) = (group.apparent, group.allocated);
        let mut cur = n.parent;
        let mut newly = Vec::new();
        while cur != NO_PARENT {
            // Covering always runs to the root, so a covered folder's ancestors are too.
            if !group.covered.insert(cur) {
                break;
            }
            newly.push(cur);
            cur = self.nodes.get(cur).parent;
        }
        for d in newly {
            self.bump(d, i128::from(a), i128::from(b));
        }
    }

    #[cfg(windows)]
    pub(crate) fn promote_observed_link(&mut self, id: NodeId, (dev, ino): (DeviceId, FileId)) {
        let node = self.nodes.get(id);
        self.set_flags(id, flags::HARDLINK);
        self.add_totals(
            node.parent,
            -i128::from(node.apparent),
            -i128::from(node.allocated),
            0,
            0,
        );
        self.add_link(id, dev, ino, 0);
    }

    /// Change one folder's totals (not its ancestors').
    fn bump(&mut self, id: NodeId, apparent: i128, allocated: i128) {
        let n = self.nodes.get(id);
        if n.dir != NO_DIR {
            let d = self.dirs.get_mut(n.dir);
            d.apparent = (i128::from(d.apparent) + apparent).max(0) as u64;
            d.allocated = (i128::from(d.allocated) + allocated).max(0) as u64;
        }
    }

    pub(crate) fn set_dev(&mut self, id: NodeId, dev: DeviceId) {
        self.devs.insert(id, dev);
    }

    pub(crate) fn push_error(&mut self, path: PathBuf, message: String) {
        self.info.errors += 1;
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(ScanError { path, message });
        }
    }

    // --- queries -------------------------------------------------------------------------

    /// Nodes ever written, including removed ones.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn name(&self, id: NodeId) -> &[u8] {
        let n = self.nodes.get(id);
        self.names.get(n.name_off, n.name_len)
    }

    /// The exact native name, including any unpaired Windows UTF-16 units.
    pub fn name_os(&self, id: NodeId) -> OsString {
        native_name::decode(self.name(id)).into_owned()
    }

    pub fn kind(&self, id: NodeId) -> Kind {
        match self.nodes.get(id).kind {
            1 => Kind::Dir,
            2 => Kind::Symlink,
            3 => Kind::Other,
            _ => Kind::File,
        }
    }

    pub fn is_dir(&self, id: NodeId) -> bool {
        self.nodes.get(id).dir != NO_DIR
    }

    pub fn flags(&self, id: NodeId) -> u16 {
        self.nodes.get(id).flags
    }

    pub fn class(&self, id: NodeId) -> Class {
        Class::from_u8(self.nodes.get(id).class)
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        let p = self.nodes.get(id).parent;
        (p != NO_PARENT).then_some(p)
    }

    /// The device a node's folder is on, if it was recorded (the root, and mount points).
    pub fn dev(&self, id: NodeId) -> Option<DeviceId> {
        self.devs.get(&id).copied()
    }

    /// The identity and link count (the number observed in this scan on Windows).
    pub fn hardlink(&self, id: NodeId) -> Option<(FileId, u32)> {
        let l = self.links.get(&id)?;
        #[cfg(unix)]
        let count = l.nlink;
        #[cfg(windows)]
        let count = if l.nlink != 0 {
            l.nlink
        } else {
            self.groups.get(&(l.dev, l.ino))?.members.len() as u32
        };
        Some((l.ino, count))
    }

    pub fn mtime(&self, id: NodeId) -> Option<SystemTime> {
        to_time(self.nodes.get(id).mtime)
    }

    /// The newest modification time in a folder's subtree (its own for files).
    pub fn newest(&self, id: NodeId) -> Option<SystemTime> {
        let n = self.nodes.get(id);
        let own = n.mtime;
        let below = if n.dir != NO_DIR {
            self.dirs.get(n.dir).newest
        } else {
            0
        };
        to_time(own.max(below))
    }

    /// A node's own size: a file's length or blocks, a folder's own entry.
    pub fn own_size(&self, id: NodeId, mode: SizeMode) -> u64 {
        let n = self.nodes.get(id);
        match mode {
            SizeMode::Apparent => n.apparent,
            SizeMode::Allocated => n.allocated,
        }
    }

    /// A node's size: a file's own; a folder's own entry plus everything below it, each
    /// hard-linked inode once. Removed nodes are 0.
    pub fn size(&self, id: NodeId, mode: SizeMode) -> u64 {
        let n = self.nodes.get(id);
        if n.flags & flags::REMOVED != 0 {
            return 0;
        }
        let own = self.own_size(id, mode);
        if n.dir == NO_DIR {
            return own;
        }
        let d = self.dirs.get(n.dir);
        own + match mode {
            SizeMode::Apparent => d.apparent,
            SizeMode::Allocated => d.allocated,
        }
    }

    /// Items below a folder (not counting itself); 0 for files.
    pub fn items(&self, id: NodeId) -> u64 {
        let n = self.nodes.get(id);
        if n.dir == NO_DIR {
            0
        } else {
            u64::from(self.dirs.get(n.dir).items)
        }
    }

    /// A folder's children, removed ones left out, in scan order.
    pub fn children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let n = self.nodes.get(id);
        let (first, count) = if n.dir == NO_DIR {
            (0, 0)
        } else {
            let d = self.dirs.get(n.dir);
            (d.first, d.count)
        };
        (first..first + count)
            .map(|i| self.children.get(i))
            .filter(|&c| self.nodes.get(c).flags & flags::REMOVED == 0)
    }

    /// Children by size, largest first; equal sizes by name.
    pub fn sorted_children(&self, id: NodeId, mode: SizeMode) -> Vec<NodeId> {
        let mut v: Vec<NodeId> = self.children(id).collect();
        v.sort_by(|&a, &b| {
            self.size(b, mode)
                .cmp(&self.size(a, mode))
                .then_with(|| self.name(a).cmp(self.name(b)))
        });
        v
    }

    /// Full path of a node, as bytes joined onto the root's path.
    pub fn path(&self, id: NodeId) -> PathBuf {
        let mut parts = Vec::new();
        let mut cur = Some(id);
        while let Some(c) = cur {
            parts.push(c);
            cur = self.parent(c);
        }
        let mut p = PathBuf::new();
        for &c in parts.iter().rev() {
            p.push(&*native_name::decode(self.name(c)));
        }
        p
    }

    /// [`Self::path`] as the app spells it: on Windows without `\\?\` where that names the same
    /// item.
    pub fn plain_path(&self, id: NodeId) -> PathBuf {
        let path = self.path(id);
        #[cfg(windows)]
        let path = xx_core::windows_path::ordinary(path);
        path
    }

    /// The node's name, for reading.
    pub fn name_text(&self, id: NodeId) -> std::borrow::Cow<'_, str> {
        native_name::textual(self.name(id))
    }

    /// The node at `path`, which must be the root or below it. On Windows with or without
    /// `\\?\`.
    pub fn find(&self, path: &Path) -> Option<NodeId> {
        let (root, path) = (unprefixed(&self.info.root), unprefixed(path));
        let rest = path.strip_prefix(&root).ok()?;
        let mut cur = ROOT;
        for comp in rest.components() {
            let Component::Normal(name) = comp else {
                return None;
            };
            let name = native_name::encode(name);
            cur = self
                .children(cur)
                .find(|&c| self.name(c) == name.as_ref())?;
        }
        Some(cur)
    }

    /// The `n` largest files below `id` (duplicate links left out), largest first.
    pub fn largest_files(&self, id: NodeId, n: usize, mode: SizeMode) -> Vec<NodeId> {
        if n == 0 {
            return Vec::new();
        }
        // A min-heap of the best n so far.
        let mut heap: BinaryHeap<std::cmp::Reverse<(u64, NodeId)>> = BinaryHeap::new();
        let mut stack = vec![id];
        while let Some(c) = stack.pop() {
            if self.is_dir(c) {
                stack.extend(self.children(c));
                continue;
            }
            let s = self.size(c, mode);
            if heap.len() < n {
                heap.push(std::cmp::Reverse((s, c)));
            } else if heap.peek().is_some_and(|m| s > m.0.0) {
                heap.pop();
                heap.push(std::cmp::Reverse((s, c)));
            }
        }
        let mut v: Vec<(u64, NodeId)> = heap.into_iter().map(|r| r.0).collect();
        v.sort_by(|a, b| b.cmp(a));
        v.into_iter().map(|(_, c)| c).collect()
    }

    /// Size and file count per file-type class below `id`.
    pub fn class_totals(&self, id: NodeId, mode: SizeMode) -> [(u64, u64); Class::COUNT] {
        let mut out = [(0u64, 0u64); Class::COUNT];
        let mut inodes = HashSet::new();
        let mut stack = vec![id];
        while let Some(c) = stack.pop() {
            if self.is_dir(c) {
                stack.extend(self.children(c));
                continue;
            }
            // A hard-linked inode once, however many links are below `id`.
            if let Some(l) = self.links.get(&c)
                && !inodes.insert((l.dev, l.ino))
            {
                continue;
            }
            let slot = &mut out[self.class(c) as usize];
            slot.0 += self.size(c, mode);
            slot.1 += 1;
        }
        out
    }

    /// Take `id` (and everything below it) out of the tree after it was deleted: it's no
    /// longer listed, and every folder above it loses its sizes and items. A hard-linked inode
    /// stays counted in folders that still hold another of its links. False for the root or a
    /// node already removed.
    pub fn remove(&mut self, id: NodeId) -> bool {
        let n = self.nodes.get(id);
        if n.parent == NO_PARENT || n.flags & flags::REMOVED != 0 {
            return false;
        }
        // Links inside what's going, by inode.
        let mut inside: HashMap<(DeviceId, FileId), Vec<NodeId>> = HashMap::new();
        let mut stack = vec![id];
        while let Some(c) = stack.pop() {
            if let Some(l) = self.links.get(&c) {
                inside.entry((l.dev, l.ino)).or_default().push(c);
            }
            if self.is_dir(c) {
                stack.extend(self.children(c));
            }
        }
        let is_dir = self.is_dir(id);
        // A folder's totals carry its covered inodes; a file link's ordinary sum is 0.
        let (a, b) = if is_dir {
            (
                self.size(id, SizeMode::Apparent),
                self.size(id, SizeMode::Allocated),
            )
        } else {
            self.counted_own(id)
        };
        let items = 1 + self.items(id) as i64;
        self.set_flags(id, flags::REMOVED);
        self.add_totals(n.parent, -(a as i128), -(b as i128), -items, 0);
        let ancestors: Vec<NodeId> = {
            let mut v = Vec::new();
            let mut cur = n.parent;
            while cur != NO_PARENT {
                v.push(cur);
                cur = self.nodes.get(cur).parent;
            }
            v
        };
        for (key, gone) in inside {
            let Some(mut group) = self.groups.remove(&key) else {
                continue;
            };
            group.members.retain(|m| !gone.contains(m));
            let mut covered = HashSet::new();
            for &m in &group.members {
                let mut cur = self.nodes.get(m).parent;
                while cur != NO_PARENT && covered.insert(cur) {
                    cur = self.nodes.get(cur).parent;
                }
            }
            let (ga, gb) = (i128::from(group.apparent), i128::from(group.allocated));
            for &anc in &ancestors {
                let was = group.covered.contains(&anc);
                let still = covered.contains(&anc);
                if is_dir && was && still {
                    // Taken away with the folder's totals, but still held elsewhere below.
                    self.bump(anc, ga, gb);
                } else if !is_dir && was && !still {
                    // Its last link below this folder went.
                    self.bump(anc, -ga, -gb);
                }
            }
            group.covered = covered;
            if !group.members.is_empty() {
                self.groups.insert(key, group);
            }
        }
        true
    }

    /// Set a node's own modified time (seconds since the Unix epoch), after changing a folder
    /// ourselves: [`crate::verify`] would otherwise take that for someone else's change.
    pub fn set_mtime(&mut self, id: NodeId, mtime: i64) {
        self.nodes.get_mut(id).mtime = mtime_u32(mtime);
    }

    /// Replace folder `id`'s contents with a fresh scan of it (`sub`, whose root is the same
    /// folder). The old nodes stay in the arena, unreachable. Totals are recomputed for the
    /// whole tree (O(nodes)), so hard links across the boundary come out right. The folder's
    /// own size and modified time, whether it was read, and the errors below it are the new scan's.
    #[cfg(unix)]
    pub fn graft(&mut self, id: NodeId, sub: &Tree) {
        if !self.is_dir(id) || sub.is_empty() || !sub.is_dir(ROOT) {
            return;
        }
        let read = flags::SKIPPED | flags::READ_ERROR | flags::INCOMPLETE | flags::CHANGED;
        let new = sub.nodes.get(ROOT);
        let node = self.nodes.get_mut(id);
        node.flags = (node.flags & !read) | (new.flags & read);
        node.apparent = new.apparent;
        node.allocated = new.allocated;
        node.mtime = new.mtime;
        let path = self.path(id);
        let before = self.errors.len();
        self.errors.retain(|e| !e.path.starts_with(&path));
        self.info.errors -= (before - self.errors.len()) as u64;
        for c in self.children(id).collect::<Vec<_>>() {
            self.set_flags(c, flags::REMOVED);
        }
        let mut map: HashMap<NodeId, NodeId> = HashMap::new();
        map.insert(ROOT, id);
        let mut order = vec![ROOT];
        let mut i = 0;
        while i < order.len() {
            let s = order[i];
            i += 1;
            let kids: Vec<NodeId> = sub.children(s).collect();
            let mut new_kids = Vec::with_capacity(kids.len());
            for k in kids {
                let nid = self.alloc();
                let sn = sub.nodes.get(k);
                self.write(
                    nid,
                    map[&s],
                    sub.name(k),
                    NodeData {
                        kind: sub.kind(k),
                        apparent: sn.apparent,
                        allocated: sn.allocated,
                        mtime: i64::from(sn.mtime) + EPOCH_2000,
                        flags: sn.flags,
                        class: sub.class(k),
                    },
                );
                if let Some(l) = sub.links.get(&k) {
                    self.links.insert(nid, *l);
                }
                if let Some(dev) = sub.devs.get(&k) {
                    self.set_dev(nid, *dev);
                }
                map.insert(k, nid);
                new_kids.push(nid);
                if sub.is_dir(k) {
                    order.push(k);
                }
            }
            let target = map[&s];
            self.set_children(target, new_kids);
        }
        self.recompute();
        self.errors.extend(sub.errors.iter().cloned());
        self.info.errors += sub.info.errors;
    }

    /// Recompute every folder's totals and every hard-link group from the nodes reachable from
    /// the root.
    pub(crate) fn recompute(&mut self) {
        // Folders, parents before children.
        let mut order = Vec::new();
        let mut stack = vec![ROOT];
        while let Some(c) = stack.pop() {
            if self.is_dir(c) {
                order.push(c);
                stack.extend(self.children(c));
            }
        }
        for &d in &order {
            let di = self.nodes.get(d).dir;
            let info = self.dirs.get_mut(di);
            *info = DirInfo {
                first: info.first,
                count: info.count,
                ..DirInfo::default()
            };
        }
        for &d in order.iter().rev() {
            let (mut a, mut b, mut items, mut newest) = (0u64, 0u64, 0u32, 0u32);
            for c in self.children(d).collect::<Vec<_>>() {
                let (x, y) = self.counted_own(c);
                a += x;
                b += y;
                items += 1;
                let cn = self.nodes.get(c);
                newest = newest.max(cn.mtime);
                if cn.dir != NO_DIR {
                    let cd = self.dirs.get(cn.dir);
                    a += cd.apparent;
                    b += cd.allocated;
                    items += cd.items;
                    newest = newest.max(cd.newest);
                }
            }
            let di = self.nodes.get(d).dir;
            let info = self.dirs.get_mut(di);
            info.apparent = a;
            info.allocated = b;
            info.items = items;
            info.newest = newest;
        }
        let links: Vec<(NodeId, Link)> = order
            .iter()
            .flat_map(|&d| self.children(d).collect::<Vec<_>>())
            .filter_map(|c| self.links.get(&c).map(|l| (c, *l)))
            .collect();
        self.groups.clear();
        for (c, l) in links {
            self.add_link(c, l.dev, l.ino, l.nlink);
        }
    }

    /// Bytes held by the tree's arenas (names included).
    pub fn memory(&self) -> usize {
        self.nodes.bytes() + self.dirs.bytes() + self.children.bytes() + self.names.bytes()
    }
}

fn to_time(t: u32) -> Option<SystemTime> {
    (t != 0)
        .then(|| SystemTime::UNIX_EPOCH + Duration::from_secs((i64::from(t) + EPOCH_2000) as u64))
}

#[cfg(unix)]
fn unprefixed(path: &Path) -> &Path {
    path
}

/// `path` without `\\?\`, only to compare it.
#[cfg(windows)]
fn unprefixed(path: &Path) -> PathBuf {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Prefix;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return path.to_path_buf();
    };
    let units = |from: usize| path.as_os_str().encode_wide().skip(from);
    let plain: Vec<u16> = match prefix.kind() {
        Prefix::VerbatimDisk(_) => units(4).collect(),
        Prefix::VerbatimUNC(..) => [92, 92].into_iter().chain(units(8)).collect(),
        _ => return path.to_path_buf(),
    };
    PathBuf::from(std::ffi::OsString::from_wide(&plain))
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn file(size: u64) -> NodeData {
        NodeData {
            kind: Kind::File,
            apparent: size,
            allocated: size.div_ceil(4096) * 4096,
            mtime: 1_700_000_000,
            ..NodeData::default()
        }
    }

    pub(crate) fn dir() -> NodeData {
        NodeData {
            kind: Kind::Dir,
            apparent: 4096,
            allocated: 4096,
            mtime: 1_600_000_000,
            ..NodeData::default()
        }
    }

    /// Build a tree from a list of (parent, name, data); totals added as the scanner does.
    pub(crate) fn build(items: &[(NodeId, &str, NodeData)]) -> Tree {
        let mut t = Tree::new(b"/r", dir(), 1);
        let mut kids: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
        for (p, name, d) in items {
            let id = t.alloc();
            t.write(id, *p, name.as_bytes(), *d);
            kids.entry(*p).or_default().push(id);
        }
        let mut parents: Vec<_> = kids.keys().copied().collect();
        parents.sort();
        for p in parents {
            let ks = kids[&p].clone();
            let (mut a, mut b, mut newest) = (0i128, 0i128, 0u32);
            for &k in &ks {
                let (x, y) = t.counted_own(k);
                a += i128::from(x);
                b += i128::from(y);
                newest = newest.max(t.nodes.get(k).mtime);
            }
            t.set_children(p, ks.iter().copied());
            t.add_totals(p, a, b, ks.len() as i64, newest);
        }
        t
    }

    #[test]
    fn totals_paths_queries() {
        // /r: a.mkv (10 MB), docs/ (n.txt 100 B, deep/ (z.bin 5000 B))
        let t = build(&[
            (0, "a.mkv", file(10_000_000)),
            (0, "docs", dir()),
            (2, "n.txt", file(100)),
            (2, "deep", dir()),
            (4, "z.bin", file(5000)),
        ]);
        assert_eq!(t.size(4, SizeMode::Apparent), 4096 + 5000);
        assert_eq!(t.size(2, SizeMode::Apparent), 4096 + 100 + 4096 + 5000);
        assert_eq!(t.items(ROOT), 5);
        assert_eq!(t.items(2), 3);
        assert_eq!(t.path(5), Path::new("/r/docs/deep/z.bin"));
        assert_eq!(t.find(Path::new("/r/docs/deep/z.bin")), Some(5));
        assert_eq!(t.find(Path::new("/r/nope")), None);
        assert_eq!(t.find(Path::new("/elsewhere")), None);
        assert_eq!(t.sorted_children(ROOT, SizeMode::Apparent), [1, 2]);
        assert_eq!(t.largest_files(ROOT, 2, SizeMode::Apparent), [1, 5]);
        assert!(t.newest(ROOT).unwrap() >= t.mtime(1).unwrap());
    }

    /// A tree with inode 77 linked as /r/x/l1, /r/x/l2 and /r/y/l3 (8192 bytes allocated).
    fn linked() -> Tree {
        let mut t = build(&[
            (0, "x", dir()),
            (0, "y", dir()),
            (1, "l1", file(8192)),
            (1, "l2", file(8192)),
            (2, "l3", file(8192)),
            (2, "plain", file(1000)),
        ]);
        for id in [3, 4, 5] {
            t.set_flags(id, flags::HARDLINK);
            t.add_link(id, 1, 77, 3);
        }
        t.recompute();
        t
    }

    #[test]
    fn hard_links_count_once_per_folder_as_ncdu_does() {
        let t = linked();
        let mode = SizeMode::Allocated;
        assert_eq!(t.size(1, mode), 4096 + 8192, "x holds two links: once");
        assert_eq!(
            t.size(2, mode),
            4096 + 8192 + 4096,
            "y holds one link: once"
        );
        assert_eq!(
            t.size(ROOT, mode),
            4096 + 4096 + 4096 + 8192 + 4096,
            "the root counts the inode once"
        );
        assert_eq!(t.size(3, mode), 8192, "a link shows its size");
        assert_eq!(t.items(ROOT), 6);
        let classes = t.class_totals(ROOT, mode);
        assert_eq!(
            classes[Class::Other as usize].1,
            2,
            "the inode once, plus plain"
        );
    }

    #[test]
    fn removing_links_keeps_the_inode_where_another_link_remains() {
        let mut t = linked();
        let mode = SizeMode::Allocated;
        let root_before = t.size(ROOT, mode);
        assert!(t.remove(3), "l1");
        assert_eq!(t.size(1, mode), 4096 + 8192, "x still holds l2");
        assert_eq!(t.size(ROOT, mode), root_before);
        assert!(t.remove(2), "y and l3 with it");
        assert_eq!(
            t.size(ROOT, mode),
            root_before - (4096 + 4096),
            "y's entry and plain; the inode is still in x"
        );
        assert!(t.remove(4), "l2, the last link");
        assert_eq!(t.size(1, mode), 4096);
        assert_eq!(t.size(ROOT, mode), 4096 + 4096);
        assert!(!t.remove(4), "only once");
        assert!(!t.remove(ROOT));
        // Recomputing from scratch agrees with the incremental updates.
        let (a, b) = (t.size(ROOT, mode), t.items(ROOT));
        t.recompute();
        assert_eq!((t.size(ROOT, mode), t.items(ROOT)), (a, b));
    }

    #[test]
    fn graft_replaces_a_folder_and_fixes_ancestors() {
        let mut t = build(&[
            (0, "sub", dir()),
            (1, "old", file(100_000)),
            (0, "keep", file(10)),
        ]);
        let mut sub = Tree::new(b"/r/sub", dir(), 1);
        let a = sub.alloc();
        sub.write(a, ROOT, b"new", file(7));
        let b = sub.alloc();
        sub.write(b, ROOT, b"inner", dir());
        let c = sub.alloc();
        sub.write(c, b, b"leaf", file(3));
        sub.set_children(ROOT, [a, b]);
        sub.set_children(b, [c]);
        sub.add_totals(b, 3, 4096, 1, 0);
        sub.add_totals(ROOT, 7 + 4096, 4096 + 4096, 2, 0);
        t.graft(1, &sub);
        let names: Vec<&[u8]> = t.children(1).map(|c| t.name(c)).collect();
        assert_eq!(names, [&b"new"[..], b"inner"]);
        assert_eq!(t.items(1), 3);
        assert_eq!(
            t.size(ROOT, SizeMode::Apparent),
            4096 + (4096 + 7 + 4096 + 3) + 10
        );
        assert_eq!(t.items(ROOT), 5);
        assert!(t.find(Path::new("/r/sub/inner/leaf")).is_some());
        assert!(t.find(Path::new("/r/sub/old")).is_none());
    }

    #[test]
    fn graft_takes_the_folders_new_state() {
        let mut t = build(&[(0, "sub", dir()), (0, "other", dir())]);
        t.set_flags(1, flags::OTHER_FS | flags::HIDDEN);
        t.push_error("/r/sub/x".into(), "denied".into());
        t.push_error("/r/subway".into(), "denied".into());
        let mut sub = Tree::new(
            b"/r/sub",
            NodeData {
                mtime: 1_700_000_000,
                ..dir()
            },
            1,
        );
        sub.push_error("/r/sub/y".into(), "denied".into());
        t.graft(1, &sub);
        assert_eq!(t.flags(1), flags::HIDDEN, "read now, and still hidden");
        assert_eq!(
            t.mtime(1),
            Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000))
        );
        let paths: Vec<_> = t.errors.iter().map(|e| e.path.to_str().unwrap()).collect();
        assert_eq!(paths, ["/r/subway", "/r/sub/y"]);
        assert_eq!(t.info.errors, 2);
    }
}
