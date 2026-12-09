//! Presentation models over the engine's archive index. Keep path resolution,
//! versioning and unsafe-name decisions in xc.

use std::{
    cmp::Ordering,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use xc_core::browse::{ArchiveIndex, ArchiveInfo, EntryKind, ListOptions, NodeInfo, OpenOptions};
use xc_core::capabilities::Support;
use xc_core::questions::Timestamp;

pub use xc_core::browse::{EntryId, NodeId, UnsafeName};

use crate::{fmt, trash::TrashSource};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum Column {
    Encrypted,
    #[default]
    Name,
    Size,
    Packed,
    Ratio,
    Modified,
    Attr,
    Crc,
    Method,
}

impl Column {
    pub const ALL: [Self; 9] = [
        Self::Encrypted,
        Self::Name,
        Self::Size,
        Self::Packed,
        Self::Ratio,
        Self::Modified,
        Self::Attr,
        Self::Crc,
        Self::Method,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Encrypted => "Encrypted",
            Self::Name => "Name",
            Self::Size => "Size",
            Self::Packed => "Packed",
            Self::Ratio => "Ratio",
            Self::Modified => "Modified",
            Self::Attr => "Attr",
            Self::Crc => "CRC32",
            Self::Method => "Method",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Sort {
    pub column: Column,
    pub descending: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Query {
    #[default]
    All,
    Folder(String),
    Archive(String),
}

#[derive(Debug)]
pub struct EntryRow {
    pub id: NodeId,
    pub entry: Option<EntryId>,
    pub name: String,
    pub path: String,
    pub kind: EntryKind,
    pub folder: bool,
    pub size: u64,
    pub packed: Option<u64>,
    pub modified: Option<Timestamp>,
    pub mode: Option<u32>,
    pub crc: Option<u32>,
    pub method: Option<String>,
    pub encrypted: Option<bool>,
    pub implicit: bool,
    pub version_count: usize,
    pub unsafe_name: Option<UnsafeName>,
}

impl EntryRow {
    fn from_node(index: &ArchiveIndex, node: NodeInfo) -> Self {
        let entry = node.entry.and_then(|id| index.entry(id));
        let folder = node.kind == EntryKind::Directory || node.children > 0;
        Self {
            id: node.id,
            entry: node.entry,
            name: fmt::label(&node.name),
            path: fmt::label(&node.path),
            kind: node.kind,
            folder,
            size: if folder {
                node.size
            } else {
                entry.as_ref().map_or(node.size, |entry| entry.size)
            },
            packed: if folder {
                node.packed_size
            } else {
                entry.as_ref().and_then(|entry| entry.packed_size)
            },
            modified: node.modified,
            mode: entry.as_ref().and_then(|m| m.mode),
            crc: entry.as_ref().and_then(|m| m.crc32),
            method: entry.as_ref().and_then(|m| m.method).map(|m| m.label()),
            encrypted: entry.as_ref().map(|m| m.encrypted),
            implicit: node.implicit,
            version_count: node.versions.len(),
            unsafe_name: node.unsafe_name,
        }
    }

    pub fn fraction(&self) -> Option<f64> {
        fmt::packed_fraction(self.size, self.packed)
    }

    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            EntryKind::File => "File",
            EntryKind::Directory => "Folder",
            EntryKind::Symlink => "Symbolic link",
            EntryKind::Hardlink => "Hard link",
            _ => "Special file",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Folder {
    pub id: NodeId,
    pub label: String,
    pub entries: u64,
    pub has_children: bool,
}

impl From<&NodeInfo> for Folder {
    fn from(node: &NodeInfo) -> Self {
        Self {
            id: node.id,
            label: fmt::label(&node.name),
            entries: node.entries,
            has_children: node.children > 0,
        }
    }
}

#[derive(Default)]
pub struct View {
    pub rows: Vec<EntryRow>,
    pub positions: HashMap<NodeId, usize>,
    pub crumbs: Vec<Folder>,
    pub folders: Vec<Folder>,
    pub within: usize,
    pub size: u64,
    prefix: Vec<(String, usize)>,
}

impl View {
    pub fn find_prefix(&self, lower: &str) -> Option<usize> {
        let index = self
            .prefix
            .partition_point(|(name, _)| name.as_str() < lower);
        self.prefix
            .get(index)
            .filter(|(name, _)| name.starts_with(lower))
            .map(|(_, row)| *row)
    }
}

pub struct ArchiveSession {
    index: ArchiveIndex,
    trash_source: TrashSource,
    pub info: ArchiveInfo,
    pub support: Support,
}

impl ArchiveSession {
    /// Reads the archive and builds the engine directory tree. Call off the UI thread.
    pub fn open(path: &Path) -> xc_core::Result<Arc<Self>> {
        let metadata = std::fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(xc_core::Error::new(
                xc_core::ErrorKind::NotAnArchive,
                "expected a regular archive file",
            ));
        }
        let index = ArchiveIndex::open_with(path, &OpenOptions::default())?;
        let info = index.info();
        use xc_core::{archive::Format, capabilities::Build};
        let support = if info.format == Format::Rar {
            info.format.support()
        } else {
            info.format.support_with(&Build::compiled())
        };
        let _ = index.tree();
        Ok(Arc::new(Self {
            index,
            trash_source: TrashSource::new(info.path.clone(), &metadata),
            info,
            support,
        }))
    }

    pub fn trash_source(&self) -> Option<TrashSource> {
        (!self.info.multi_volume).then(|| self.trash_source.clone())
    }

    pub fn root(&self) -> NodeId {
        self.index.tree().root()
    }

    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.index.tree().parent(node)
    }

    /// Whether every visible member is beneath one safe top-level directory.
    pub fn has_single_top_directory(&self) -> bool {
        let tree = self.index.tree();
        let page = tree.list(tree.root(), &ListOptions::new().page(0, 2));
        matches!(&page.nodes[..], [node] if is_directory(node) && node.unsafe_name.is_none())
    }

    /// The on-disk member name for engine operations, never a display string.
    pub fn raw_member(&self, entry: EntryId) -> Option<PathBuf> {
        use std::os::unix::ffi::OsStringExt;
        self.index
            .entry(entry)
            .map(|entry| std::ffi::OsString::from_vec(entry.raw_name).into())
    }

    pub(crate) fn check_identity(&self) -> std::io::Result<()> {
        self.trash_source.check_identity()
    }

    /// Find what dragging these rows would extract, using the engine tree
    /// for coverage and using raw names for the engine request and payload.
    pub(crate) fn drag_plan(
        &self,
        selected: &std::collections::HashSet<NodeId>,
    ) -> xc_core::Result<crate::member_run::DragPlan> {
        use crate::member_run::{DRAG_BYTES, DRAG_ENTRIES, DRAG_LIMIT, DragPlan};
        use std::{collections::HashMap, ffi::OsStr, os::unix::ffi::OsStrExt, path::Component};
        use xc_core::{Error, cancel};

        let tree = self.index.tree();
        if selected.is_empty() || selected.contains(&tree.root()) {
            return Err(Error::invalid_request("Select archive items to drag."));
        }
        if selected.len() > DRAG_ENTRIES as usize {
            return Err(Error::invalid_request(DRAG_LIMIT));
        }
        let mut roots = HashMap::<NodeId, (usize, Option<PathBuf>)>::new();
        for &id in selected {
            let node = tree
                .node(id)
                .ok_or_else(|| Error::invalid_request("The selected archive item changed."))?;
            let mut parent = tree.parent(id);
            let mut covered = false;
            while let Some(ancestor) = parent {
                if selected.contains(&ancestor) {
                    covered = true;
                    break;
                }
                parent = tree.parent(ancestor);
            }
            if !covered {
                if node.unsafe_name.is_some() {
                    return Err(Error::invalid_request(
                        "This item cannot be dragged out. Use Extract to…",
                    ));
                }
                roots.insert(id, (node.path.split('/').count(), None));
            }
        }

        let mut entries = 0u64;
        let mut size = 0u64;
        for entry in self.index.entries() {
            cancel::check()?;
            let mut node = tree.node_of(entry.id);
            while let Some(id) = node {
                if let Some((depth, path)) = roots.get_mut(&id) {
                    entries += 1;
                    size = size.saturating_add(entry.size);
                    if entries > DRAG_ENTRIES || size > DRAG_BYTES {
                        return Err(Error::invalid_request(DRAG_LIMIT));
                    }
                    if entry.encrypted {
                        return Err(Error::invalid_request(
                            "Dragging encrypted items requires xc ENC-1.",
                        ));
                    }
                    let name = Path::new(OsStr::from_bytes(&entry.raw_name));
                    let mut raw_root = PathBuf::new();
                    let mut components = 0;
                    for part in name.components() {
                        match part {
                            Component::Normal(bytes) => {
                                if components < *depth {
                                    raw_root.push(bytes);
                                }
                                components += 1;
                            }
                            Component::CurDir => {}
                            _ => {
                                return Err(Error::invalid_request(
                                    "This selection contains an unsafe path. Use Extract to…",
                                ));
                            }
                        }
                    }
                    if components < *depth
                        || raw_root.as_os_str().is_empty()
                        || path.as_ref().is_some_and(|old| old != &raw_root)
                    {
                        return Err(Error::invalid_request(
                            "The archive has ambiguous item names. Use Extract to…",
                        ));
                    }
                    *path = Some(raw_root);
                    break;
                }
                node = tree.parent(id);
            }
        }
        let mut paths = roots
            .into_values()
            .map(|(_, path)| {
                path.ok_or_else(|| {
                    Error::invalid_request("The archive item could not be found. Use Extract to…")
                })
            })
            .collect::<xc_core::Result<Vec<_>>>()?;
        paths.sort_unstable();
        Ok(DragPlan { paths, entries })
    }

    /// BRW-4's confined, cancellable member copy for a desktop application.
    pub fn copy_out(
        &self,
        entry: EntryId,
        area: &xc_core::browse::TempArea,
        token: &xc_core::cancel::CancelToken,
    ) -> xc_core::Result<xc_core::browse::TempMember> {
        xc_core::cancel::scope(token, || {
            xc_core::cancel::check()?;
            let copy = self.index.extract_to_temp(entry, area)?;
            xc_core::cancel::check()?;
            Ok(copy)
        })
    }

    /// Read a small regular member through BRW-4. Check the indexed size
    /// before starting solid decoding, and cap what can reach the caller.
    /// Reading through EOF lets xc validate the full length and checksum.
    pub fn read_small_member(
        &self,
        id: EntryId,
        limit: usize,
        token: &xc_core::cancel::CancelToken,
    ) -> xc_core::Result<Option<Vec<u8>>> {
        use std::io::Read;
        xc_core::cancel::scope(token, || {
            xc_core::cancel::check()?;
            let Some(entry) = self.index.entry(id) else {
                return Ok(None);
            };
            if entry.kind != EntryKind::File || entry.size > limit as u64 || entry.encrypted {
                return Ok(None);
            }
            let mut bytes = Vec::with_capacity(entry.size as usize);
            self.index
                .read(id)?
                .take((limit as u64).saturating_add(1))
                .read_to_end(&mut bytes)?;
            xc_core::cancel::check()?;
            Ok((bytes.len() <= limit).then_some(bytes))
        })
    }

    /// Resolve selected tree nodes to byte-preserving names for job requests.
    /// Walking engine IDs also covers implicit directories and normalized
    /// display names that cannot round-trip through UTF-8.
    pub fn extraction_members(&self, ids: &std::collections::HashSet<NodeId>) -> Vec<PathBuf> {
        use std::os::unix::ffi::OsStringExt;
        let tree = self.index.tree();
        let mut seen = std::collections::HashSet::new();
        self.index
            .entries()
            .filter_map(|entry| {
                let mut node = tree.node_of(entry.id);
                while let Some(id) = node {
                    if ids.contains(&id) {
                        let name = PathBuf::from(std::ffi::OsString::from_vec(entry.raw_name));
                        return seen.insert(name.clone()).then_some(name);
                    }
                    node = tree.parent(id);
                }
                None
            })
            .collect()
    }

    pub fn folder_children(&self, dir: NodeId) -> Vec<Folder> {
        self.index
            .tree()
            .list(dir, &ListOptions::new())
            .nodes
            .iter()
            .filter(|node| is_directory(node))
            .map(Folder::from)
            .collect()
    }

    /// Produces the display snapshot for a tab. Sorting and searching can touch
    /// every entry, so compute this off the UI thread.
    pub fn initial_view(&self, limit: usize) -> Arc<View> {
        self.build_view(self.root(), &Query::All, Sort::default(), Some(limit))
    }

    pub fn view(&self, dir: NodeId, query: &Query, sort: Sort) -> Arc<View> {
        self.build_view(dir, query, sort, None)
    }

    fn build_view(
        &self,
        dir: NodeId,
        query: &Query,
        sort: Sort,
        limit: Option<usize>,
    ) -> Arc<View> {
        let tree = self.index.tree();
        let mut options = ListOptions::new();
        if let Some(limit) = limit {
            options = options.page(0, limit);
        }
        let page = tree.list(dir, &options);
        let folders = page
            .nodes
            .iter()
            .filter(|node| is_directory(node))
            .map(Folder::from)
            .collect();
        let mut crumbs = Vec::new();
        let mut at = Some(dir);
        while let Some(id) = at {
            if let Some(node) = tree.node(id) {
                crumbs.push(Folder::from(&node));
            }
            at = tree.parent(id);
        }
        crumbs.reverse();
        let within = page.total;
        let mut rows: Vec<_> = match query {
            Query::All => page
                .nodes
                .into_iter()
                .map(|node| EntryRow::from_node(&self.index, node))
                .collect(),
            Query::Folder(text) => {
                let text = text.to_lowercase();
                page.nodes
                    .into_iter()
                    .filter(|node| contains(&node.name, &text))
                    .map(|node| EntryRow::from_node(&self.index, node))
                    .collect()
            }
            Query::Archive(text) => {
                let text = text.to_lowercase();
                self.index
                    .entries()
                    .filter(|entry| contains(&entry.name, &text))
                    .filter_map(|entry| {
                        tree.node_of(entry.id)
                            .and_then(|node| tree.node(node))
                            .filter(|node| node.entry == Some(entry.id))
                    })
                    .map(|node| EntryRow::from_node(&self.index, node))
                    .collect()
            }
        };
        if sort != Sort::default() || matches!(query, Query::Archive(_)) {
            // The engine has already naturally sorted a folder by name. For
            // other columns preserve that name order as the stable tie-breaker.
            let folder_listing = !matches!(query, Query::Archive(_));
            rows.sort_by(|a, b| compare_rows(a, b, sort, folder_listing));
        }
        let positions = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id, i))
            .collect();
        let size = rows
            .iter()
            .fold(0u64, |sum, row| sum.saturating_add(row.size));
        let mut prefix: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.name.to_lowercase(), i))
            .collect();
        prefix.sort_unstable();
        Arc::new(View {
            prefix,
            size,
            rows,
            positions,
            crumbs,
            folders,
            within,
        })
    }

    pub fn node(&self, id: NodeId) -> Option<NodeInfo> {
        self.index.tree().node(id)
    }

    pub fn lookup(&self, path: &str) -> Option<NodeId> {
        self.index.tree().lookup(path)
    }

    /// Resolve only unambiguous, raw archive names to their indexed entry.
    /// This walks the full index and belongs on a worker.
    pub(crate) fn test_members(
        &self,
        paths: &std::collections::HashSet<PathBuf>,
    ) -> std::collections::HashMap<PathBuf, Option<(EntryId, u64)>> {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let mut result = std::collections::HashMap::new();
        if paths.is_empty() {
            return result;
        }
        for entry in self.index.entries() {
            let key = Path::new(OsStr::from_bytes(&entry.raw_name));
            if let Some(path) = paths.get(key) {
                result
                    .entry(path.clone())
                    .and_modify(|hit| *hit = None)
                    .or_insert(Some((entry.id, entry.size)));
            }
        }
        result
    }
}

fn is_directory(node: &NodeInfo) -> bool {
    node.kind == EntryKind::Directory || node.children > 0
}

fn contains(name: &str, lower: &str) -> bool {
    if name.is_ascii() && lower.is_ascii() {
        lower.is_empty()
            || name
                .as_bytes()
                .windows(lower.len())
                .any(|candidate| candidate.eq_ignore_ascii_case(lower.as_bytes()))
    } else {
        name.to_lowercase().contains(lower)
    }
}

fn compare_rows(a: &EntryRow, b: &EntryRow, sort: Sort, folder_listing: bool) -> Ordering {
    fn direction(order: Ordering, descending: bool) -> Ordering {
        if descending { order.reverse() } else { order }
    }

    fn known<T>(
        a: Option<T>,
        b: Option<T>,
        cmp: impl FnOnce(T, T) -> Ordering,
        descending: bool,
    ) -> Ordering {
        match (a, b) {
            (Some(a), Some(b)) => direction(cmp(a, b), descending),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => Ordering::Equal,
        }
    }
    let Sort { column, descending } = sort;
    b.folder
        .cmp(&a.folder)
        .then_with(|| match column {
            Column::Encrypted => known(a.encrypted, b.encrypted, |a, b| a.cmp(&b), descending),
            Column::Name => direction(natural(&a.name, &b.name), descending),
            Column::Size => direction(a.size.cmp(&b.size), descending),
            Column::Packed => known(a.packed, b.packed, |a, b| a.cmp(&b), descending),
            Column::Ratio => known(
                a.fraction(),
                b.fraction(),
                |a, b| a.total_cmp(&b),
                descending,
            ),
            Column::Modified => known(
                a.modified,
                b.modified,
                |a, b| (a.seconds, a.nanoseconds).cmp(&(b.seconds, b.nanoseconds)),
                descending,
            ),
            Column::Attr => direction(
                fmt::attributes(a.kind, a.mode).cmp(fmt::attributes(b.kind, b.mode)),
                descending,
            ),
            Column::Crc => known(a.crc, b.crc, |a, b| a.cmp(&b), descending),
            Column::Method => known(
                a.method.as_deref(),
                b.method.as_deref(),
                natural,
                descending,
            ),
        })
        .then_with(|| {
            if folder_listing {
                Ordering::Equal
            } else {
                natural(&a.path, &b.path).then(a.id.cmp(&b.id))
            }
        })
}

pub(crate) fn natural(a: &str, b: &str) -> Ordering {
    if !a.is_ascii() || !b.is_ascii() {
        return natural_bytes(a.to_lowercase().as_bytes(), b.to_lowercase().as_bytes());
    }
    natural_bytes(a.as_bytes(), b.as_bytes())
}

fn natural_bytes(mut a: &[u8], mut b: &[u8]) -> Ordering {
    while let ([x, ..], [y, ..]) = (a, b) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let a_end = a
                .iter()
                .position(|v| !v.is_ascii_digit())
                .unwrap_or(a.len());
            let b_end = b
                .iter()
                .position(|v| !v.is_ascii_digit())
                .unwrap_or(b.len());
            let (digits_a, rest_a) = a.split_at(a_end);
            let (digits_b, rest_b) = b.split_at(b_end);
            let significant = |v: &[u8]| v.iter().position(|&d| d != b'0').unwrap_or(v.len());
            let digits_a = &digits_a[significant(digits_a)..];
            let digits_b = &digits_b[significant(digits_b)..];
            let diff = digits_a
                .len()
                .cmp(&digits_b.len())
                .then_with(|| digits_a.cmp(digits_b));
            if diff != Ordering::Equal {
                return diff;
            }
            (a, b) = (rest_a, rest_b);
        } else {
            let diff = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
            if diff != Ordering::Equal {
                return diff;
            }
            (a, b) = (&a[1..], &b[1..]);
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order_is_case_insensitive_and_handles_long_digits() {
        assert_eq!(natural("file2", "File10"), Ordering::Less);
        assert_eq!(natural("É2", "é10"), Ordering::Less);
        assert_eq!(natural("a0002z", "A2Z"), Ordering::Equal);
        assert_eq!(
            natural("x1000000000000000000", "x999999999999999999"),
            Ordering::Greater
        );
    }
}
