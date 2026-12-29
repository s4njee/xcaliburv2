//! Presentation models over the engine's archive index. Keep path resolution,
//! versioning and unsafe-name decisions in xc.

use std::{
    cmp::Ordering,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use xc_core::browse::{ArchiveIndex, ArchiveInfo, EntryKind, ListOptions, NodeInfo, OpenOptions};
use xc_core::cancel;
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
        let (name, path) = if node.unsafe_name.is_some() {
            (fmt::label(&node.name), fmt::label(&node.path))
        } else {
            (node.name, node.path)
        };
        Self {
            id: node.id,
            entry: node.entry,
            name,
            path,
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
    index: Arc<ArchiveIndex>,
    trash_source: TrashSource,
    single_top_directory: bool,
    temporary: bool,
    pub info: ArchiveInfo,
    pub support: Support,
}

impl ArchiveSession {
    /// Explain why this archive cannot be rewritten.
    pub fn check_editable(&self) -> xc_core::Result<()> {
        if self.temporary {
            return Err(xc_core::Error::invalid_request(
                "Extract the nested archive before editing it.",
            ));
        }
        xc_core::job::check_editable_info(&self.info)
    }

    /// Prepare a rewrite against the revision represented by this session.
    pub fn checked_edit(&self, edit: xc_core::job::Edit) -> xc_core::Result<xc_core::job::Request> {
        self.check_editable()?;
        xc_core::job::CheckedEdit::new(&self.index, edit).map(xc_core::job::Request::CheckedEdit)
    }

    /// The engine name of a row, including folders implied by descendant names.
    pub fn edit_path(&self, id: NodeId) -> xc_core::Result<PathBuf> {
        let tree = self.index.tree();
        if id == tree.root() {
            return Ok(PathBuf::new());
        }
        let mut current = id;
        let mut below = 0;
        loop {
            let node = tree.node(current).ok_or_else(|| {
                xc_core::Error::invalid_request("The selected archive member changed.")
            })?;
            if node.unsafe_name.is_some() {
                return Err(xc_core::Error::invalid_request(
                    "This archive member has an unsafe name.",
                ));
            }
            if let Some(entry) = node.entry.and_then(|entry| self.index.entry(entry)) {
                let raw = if self.info.format == xc_core::archive::Format::Zip {
                    PathBuf::from(entry.name)
                } else {
                    self.member_path(&entry)
                };
                let mut path = xc_core::job::clean_name(&raw)?;
                for _ in 0..below {
                    path.pop();
                }
                return if path.as_os_str().is_empty() {
                    Err(xc_core::Error::invalid_request(
                        "The selected member has no usable name.",
                    ))
                } else {
                    Ok(path)
                };
            }
            current = tree.children(current).next().ok_or_else(|| {
                xc_core::Error::invalid_request("The selected archive folder has no members.")
            })?;
            below += 1;
        }
    }

    /// Reads the archive and builds the engine directory tree. Call off the UI thread.
    pub fn open(path: &Path) -> xc_core::Result<Arc<Self>> {
        Self::open_with_options(path, OpenOptions::default(), false)
    }

    pub fn open_with_password(
        path: &Path,
        password: xc_core::questions::Secret,
    ) -> xc_core::Result<Arc<Self>> {
        Self::open_with_options(path, OpenOptions::default().password(password)?, false)
    }

    /// Index the app-owned copy of a nested archive. The copy cannot be edited or recycled.
    pub fn open_temporary(
        path: &Path,
        password: Option<xc_core::questions::Secret>,
    ) -> xc_core::Result<Arc<Self>> {
        let options = OpenOptions::default();
        let options = match password {
            Some(password) => options.password(password)?,
            None => options,
        };
        Self::open_with_options(path, options, true)
    }

    pub fn is_temporary(&self) -> bool {
        self.temporary
    }

    fn open_with_options(
        path: &Path,
        options: OpenOptions,
        temporary: bool,
    ) -> xc_core::Result<Arc<Self>> {
        cancel::check()?;
        let (metadata, stamp) = crate::filesystem::path_stamp(path, true)?;
        if !metadata.is_file() {
            return Err(xc_core::Error::new(
                xc_core::ErrorKind::NotAnArchive,
                "expected a regular archive file",
            ));
        }
        let mut index = ArchiveIndex::open_with(path, &options)?;
        index.prepare_tree()?;
        let single_top_directory = {
            let tree = index.tree();
            let mut top_level = tree.children(tree.root());
            top_level.len() == 1
                && top_level
                    .next()
                    .and_then(|id| tree.node(id))
                    .is_some_and(|node| is_directory(&node) && node.unsafe_name.is_none())
        };
        let info = index.info();
        use xc_core::{archive::Format, capabilities::Build};
        let support = if info.format == Format::Rar {
            info.format.support()
        } else {
            info.format.support_with(&Build::compiled())
        };
        cancel::check()?;
        Ok(Arc::new(Self {
            index: Arc::new(index),
            trash_source: TrashSource::new(info.path.clone(), stamp),
            single_top_directory,
            temporary,
            info,
            support,
        }))
    }

    pub fn trash_source(&self) -> Option<TrashSource> {
        (!self.temporary && !self.info.is_split()).then(|| self.trash_source.clone())
    }

    pub fn root(&self) -> NodeId {
        self.index.tree().root()
    }

    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.index.tree().parent(node)
    }

    /// Whether every visible member is beneath one safe top-level directory.
    pub fn has_single_top_directory(&self) -> bool {
        self.single_top_directory
    }

    /// The on-disk member name for engine operations, never a display string.
    pub fn raw_member(&self, entry: EntryId) -> Option<PathBuf> {
        self.index
            .entry(entry)
            .map(|entry| self.member_path(&entry))
    }

    fn member_path(&self, entry: &xc_core::browse::EntryInfo) -> PathBuf {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(std::ffi::OsStr::from_bytes(&entry.raw_name))
        }
        #[cfg(windows)]
        self.index.path_on_disk(entry)
    }

    pub(crate) fn check_identity(&self) -> xc_core::Result<()> {
        self.trash_source.check_identity().map_err(|error| {
            if error.kind() == std::io::ErrorKind::Other && error.raw_os_error().is_none() {
                xc_core::Error::source_changed(error.to_string())
            } else {
                xc_core::Error::io(error, "checking", &self.info.path)
            }
        })
    }

    /// Find what dragging these rows would extract, using the engine tree
    /// for coverage and using raw names for the engine request and payload.
    pub(crate) fn drag_plan(
        &self,
        selected: &std::collections::HashSet<NodeId>,
    ) -> xc_core::Result<crate::member_run::DragPlan> {
        use crate::member_run::{DRAG_ENTRIES, DRAG_LIMIT, DragPlan};
        use std::{collections::HashMap, path::Component};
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

        let mut members = Vec::new();
        for entry in self.index.entries() {
            cancel::check()?;
            let mut node = tree.node_of(entry.id);
            while let Some(id) = node {
                if let Some((depth, path)) = roots.get_mut(&id) {
                    members.push(entry.id);
                    if members.len() > DRAG_ENTRIES as usize {
                        return Err(Error::invalid_request(DRAG_LIMIT));
                    }
                    if entry.encrypted {
                        return Err(Error::invalid_request(
                            "Dragging encrypted items requires xc ENC-1.",
                        ));
                    }
                    let name = self.member_path(&entry);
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
                    #[cfg(windows)]
                    if name.as_os_str().as_encoded_bytes().contains(&b'\\') {
                        // The archive tree splits on `/`, but Windows also splits on `\`.
                        // A shell drag must never offer a parent the user did not select.
                        return Err(Error::invalid_request(
                            "This item uses Windows path separators in the archive. Use Extract to…",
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
        Ok(DragPlan { paths, members })
    }

    pub(crate) fn stage_drag(
        &self,
        members: Vec<EntryId>,
        destination: &Path,
        byte_limit: u64,
    ) -> xc_core::Result<u64> {
        use crate::member_run::{DRAG_ENTRIES, temp_limit_message};
        xc_core::job::stage_selection(
            self.index.clone(),
            members,
            destination,
            DRAG_ENTRIES,
            byte_limit,
        )
        .map_err(|error| match error.kind() {
            xc_core::ErrorKind::LimitExceeded { limit } if limit == "extraction bytes" => {
                xc_core::Error::invalid_request(format!(
                    "{} Use Extract to…",
                    temp_limit_message("Drag-out", byte_limit),
                ))
            }
            _ => error,
        })
    }

    /// BRW-4's confined, cancellable member copy for a desktop application.
    pub fn copy_out(
        &self,
        entry: EntryId,
        area: &xc_core::browse::TempArea,
        byte_limit: u64,
        token: &xc_core::cancel::CancelToken,
    ) -> xc_core::Result<xc_core::browse::TempMember> {
        xc_core::cancel::scope(token, || {
            xc_core::cancel::check()?;
            self.check_identity()?;
            if self.index.member_size(entry)? > byte_limit {
                return Err(xc_core::Error::new(
                    xc_core::ErrorKind::LimitExceeded {
                        limit: crate::member_run::TEMP_COPY_LIMIT.into(),
                    },
                    crate::member_run::temp_limit_message("Opening this member", byte_limit),
                ));
            }
            let copy = self.index.extract_to_temp(entry, area)?;
            self.check_identity()?;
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
    pub fn extraction_members(
        &self,
        ids: &std::collections::HashSet<NodeId>,
    ) -> xc_core::Result<Vec<PathBuf>> {
        self.check_identity()?;
        let tree = self.index.tree();
        let mut seen = std::collections::HashSet::new();
        let mut members = Vec::new();
        for entry in self.index.entries() {
            xc_core::cancel::check()?;
            let mut node = tree.node_of(entry.id);
            while let Some(id) = node {
                if ids.contains(&id) {
                    let name = self.member_path(&entry);
                    if seen.insert(name.clone()) {
                        members.push(name);
                    }
                    break;
                }
                node = tree.parent(id);
            }
        }
        Ok(members)
    }

    pub fn folder_children(&self, dir: NodeId) -> xc_core::Result<Vec<Folder>> {
        Ok(self
            .index
            .tree()
            .try_list_directories(dir)?
            .iter()
            .map(Folder::from)
            .collect())
    }

    /// Produces the display snapshot for a tab. Sorting and searching can touch
    /// every entry, so compute this off the UI thread.
    pub fn initial_view(&self, limit: usize) -> xc_core::Result<Arc<View>> {
        self.build_view(self.root(), &Query::All, Sort::default(), Some(limit))
    }

    pub fn view(&self, dir: NodeId, query: &Query, sort: Sort) -> xc_core::Result<Arc<View>> {
        self.build_view(dir, query, sort, None)
    }

    fn build_view(
        &self,
        dir: NodeId,
        query: &Query,
        sort: Sort,
        limit: Option<usize>,
    ) -> xc_core::Result<Arc<View>> {
        let tree = self.index.tree();
        let mut crumbs = Vec::new();
        let mut at = Some(dir);
        while let Some(id) = at {
            if let Some(node) = tree.node(id) {
                crumbs.push(Folder::from(&node));
            }
            at = tree.parent(id);
        }
        crumbs.reverse();
        let mut rows = Vec::new();
        let (folders, within) = match query {
            Query::Archive(text) => {
                let text = text.to_lowercase();
                for (entry, name) in self.index.entry_names() {
                    if entry.0.is_multiple_of(256) {
                        cancel::check()?;
                    }
                    if contains(&name, &text)
                        && let Some(node) = tree.node_of(entry).and_then(|id| tree.node(id))
                        && node.entry == Some(entry)
                    {
                        rows.push(EntryRow::from_node(&self.index, node));
                    }
                }
                (self.folder_children(dir)?, tree.children(dir).len())
            }
            Query::All | Query::Folder(_) => {
                let mut options = ListOptions::new();
                if let Some(limit) = limit {
                    options = options.page(0, limit);
                }
                let page = tree.try_list(dir, &options)?;
                let folders = page
                    .nodes
                    .iter()
                    .filter(|node| is_directory(node))
                    .map(Folder::from)
                    .collect();
                let filter = match query {
                    Query::Folder(text) => Some(text.to_lowercase()),
                    _ => None,
                };
                if filter.is_none() {
                    rows.reserve(page.nodes.len());
                }
                for (i, node) in page.nodes.into_iter().enumerate() {
                    if i.is_multiple_of(256) {
                        cancel::check()?;
                    }
                    if filter
                        .as_deref()
                        .is_none_or(|text| contains(&node.name, text))
                    {
                        rows.push(EntryRow::from_node(&self.index, node));
                    }
                }
                (folders, page.total)
            }
        };
        cancel::check()?;
        if sort != Sort::default() || matches!(query, Query::Archive(_)) {
            // The engine has already naturally sorted a folder by name. For
            // other columns preserve that name order as the stable tie-breaker.
            let folder_listing = !matches!(query, Query::Archive(_));
            rows.sort_by(|a, b| compare_rows(a, b, sort, folder_listing));
        }
        let mut positions = HashMap::with_capacity(rows.len());
        let mut size = 0u64;
        let mut prefix = Vec::with_capacity(rows.len());
        for (i, row) in rows.iter().enumerate() {
            if i.is_multiple_of(256) {
                cancel::check()?;
            }
            positions.insert(row.id, i);
            size = size.saturating_add(row.size);
            prefix.push((row.name.to_lowercase(), i));
        }
        prefix.sort_unstable();
        cancel::check()?;
        Ok(Arc::new(View {
            prefix,
            size,
            rows,
            positions,
            crumbs,
            folders,
            within,
        }))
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
        let mut result = std::collections::HashMap::new();
        if paths.is_empty() {
            return result;
        }
        for entry in self.index.entries() {
            let key = self.member_path(&entry);
            if let Some(path) = paths.get(&key) {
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
