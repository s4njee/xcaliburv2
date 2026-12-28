//! Draft mode (backlog-experimental.md LAB-1, 2026-12-16): moves, renames, trash and new folders
//! that change nothing on disk until they are applied, as one job.
//!
//! A draft is the list of [`Step`]s taken in it. Each step names its item by where the item
//! really is ([`Key::Real`], with the device and inode it had then) or as a folder the draft made
//! ([`Key::New`]), and says where it goes as a folder that is also one of those ([`Place`]).
//! Replaying the steps gives an overlay that answers two questions for every path:
//!
//! - where a real item is in the draft ([`Draft::drafted_of`]), and
//! - what a drafted path really is ([`Draft::real_of`]): a real item, a folder the draft made,
//!   or nothing.
//!
//! A drafted folder's listing ([`Draft::list`]) is its real folder's, with what left it taken
//! out and what came in added. Applying replays the steps in order, and before each one, the
//! disk is what the draft showed after the steps before it: so the paths a step works on are
//! computed by a second overlay as it goes (`xx_ops::draft`).

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::entry::Entry;
use crate::fs::ListOptions;

/// An item of the draft: one that is really on disk, by where it is now, or a folder the draft
/// made.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Key {
    Real(#[serde(with = "bytes")] PathBuf),
    New(u32),
}

/// A folder something is put in: a real one, by where it is on disk now, or one the draft made.
pub type Place = Key;

/// One thing done in the draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    /// A new folder, `New(id)`, named `name` in `parent`.
    NewFolder {
        id: u32,
        parent: Place,
        #[serde(with = "bytes")]
        name: OsString,
    },
    /// The item now in `parent`, as `name`: a move, a rename, or both.
    Put {
        item: Key,
        parent: Place,
        #[serde(with = "bytes")]
        name: OsString,
    },
    /// The item goes to the Trash.
    Trash { item: Key },
}

/// How a step reads in the list of changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    NewFolder,
    Move,
    Rename,
    MoveAndRename,
    Trash,
}

/// What a drafted path really is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Real(PathBuf),
    /// A folder the draft made.
    New(u32),
}

/// How an item in a drafted listing differs from the disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Renamed here; the name it has on disk.
    Renamed(OsString),
    /// Moved here from this folder, maybe under another name.
    MovedFrom(PathBuf),
    /// A folder the draft made.
    New,
    /// Going to the Trash: still listed, so the change can be seen.
    Trash,
}

/// Why a step can't be taken.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The name is taken in that folder (in the draft).
    Taken(OsString),
    /// It isn't there (in the draft).
    Missing(PathBuf),
    /// A folder can't go into itself.
    IntoItself,
    /// Moves that would cross to another drive aren't drafted yet.
    OtherDrive,
    /// It is already going to the Trash.
    Trashed,
    BadName,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Taken(name) => write!(f, "“{}” is already here", name.to_string_lossy()),
            Refused::Missing(path) => write!(f, "{} isn't in the draft", path.display()),
            Refused::IntoItself => write!(f, "A folder can't go into itself"),
            Refused::OtherDrive => write!(f, "The draft can't move items to another drive yet"),
            Refused::Trashed => write!(f, "It's already going to the Trash"),
            Refused::BadName => write!(f, "That name can't be used"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    steps: Vec<Step>,
    /// The device and inode of each real item when it was first drafted, to check at Apply.
    #[serde(with = "id_map")]
    ids: BTreeMap<PathBuf, (u64, u64)>,
    next_id: u32,
    #[serde(skip)]
    overlay: Overlay,
}

/// Where each item of the draft is, after its steps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Overlay {
    items: HashMap<Key, Node>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Node {
    parent: Place,
    name: OsString,
    trashed: bool,
}

impl Overlay {
    fn take(&mut self, step: &Step) {
        match step {
            Step::NewFolder { id, parent, name } => {
                self.items.insert(
                    Key::New(*id),
                    Node {
                        parent: parent.clone(),
                        name: name.clone(),
                        trashed: false,
                    },
                );
            }
            Step::Put { item, parent, name } => {
                let trashed = self.items.get(item).is_some_and(|n| n.trashed);
                self.items.insert(
                    item.clone(),
                    Node {
                        parent: parent.clone(),
                        name: name.clone(),
                        trashed,
                    },
                );
            }
            Step::Trash { item } => {
                let node = self
                    .items
                    .entry(item.clone())
                    .or_insert_with(|| match item {
                        Key::Real(path) => Node {
                            parent: Key::Real(path.parent().unwrap_or(path).to_path_buf()),
                            name: path.file_name().map(OsString::from).unwrap_or_default(),
                            trashed: false,
                        },
                        Key::New(_) => unreachable!("a new folder is in the overlay from its step"),
                    });
                node.trashed = true;
            }
        }
    }

    /// Where the real item at `real` is in the draft: None if it (or a folder it is in) is
    /// going to the Trash.
    fn drafted_of(&self, real: &Path) -> Option<PathBuf> {
        let mut at = real;
        loop {
            if let Some(node) = self.items.get(&Key::Real(at.to_path_buf())) {
                let rest = real.strip_prefix(at).unwrap_or(Path::new(""));
                let here = self.path_of_node(node)?;
                return Some(if rest.as_os_str().is_empty() {
                    here
                } else {
                    here.join(rest)
                });
            }
            match at.parent() {
                Some(parent) => at = parent,
                None => return Some(real.to_path_buf()),
            }
        }
    }

    fn path_of_node(&self, node: &Node) -> Option<PathBuf> {
        if node.trashed {
            return None;
        }
        Some(self.path_of_place(&node.parent)?.join(&node.name))
    }

    /// The drafted path of a folder something is in.
    fn path_of_place(&self, place: &Place) -> Option<PathBuf> {
        match place {
            Key::Real(path) => self.drafted_of(path),
            Key::New(_) => self.path_of_node(self.items.get(place)?),
        }
    }

    /// Where an item of the draft is now; None if it is going to the Trash.
    fn path_of(&self, key: &Key) -> Option<PathBuf> {
        match self.items.get(key) {
            Some(node) => self.path_of_node(node),
            None => match key {
                Key::Real(path) => self.drafted_of(path),
                Key::New(_) => None,
            },
        }
    }

    /// What `drafted` really is: a real item that is on disk, or a folder the draft made.
    fn real_of(&self, drafted: &Path) -> Option<Origin> {
        // The deepest item of the draft that holds it, or is it.
        let mut best: Option<(&Key, PathBuf)> = None;
        for (key, node) in &self.items {
            let Some(path) = self.path_of_node(node) else {
                continue;
            };
            if drafted.starts_with(&path)
                && best
                    .as_ref()
                    .is_none_or(|(_, b)| path.components().count() > b.components().count())
            {
                best = Some((key, path));
            }
        }
        let candidate = match best {
            Some((Key::New(id), path)) => {
                return (path == drafted).then_some(Origin::New(*id));
            }
            Some((Key::Real(origin), path)) => {
                let rest = drafted.strip_prefix(&path).unwrap_or(Path::new(""));
                if rest.as_os_str().is_empty() {
                    return std::fs::symlink_metadata(origin)
                        .is_ok()
                        .then(|| Origin::Real(origin.clone()));
                }
                origin.join(rest)
            }
            None => drafted.to_path_buf(),
        };
        // Unless what is really there went somewhere else, or nothing is there.
        (self.drafted_of(&candidate).as_deref() == Some(drafted)
            && std::fs::symlink_metadata(&candidate).is_ok())
        .then_some(Origin::Real(candidate))
    }
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// The device and inode a real item had when it was drafted.
    pub fn id_of(&self, real: &Path) -> Option<(u64, u64)> {
        self.ids.get(real).copied()
    }

    /// Where the real item at `real` is in the draft; None if it is going to the Trash.
    pub fn drafted_of(&self, real: &Path) -> Option<PathBuf> {
        self.overlay.drafted_of(real)
    }

    /// What the drafted path `drafted` really is; None if nothing is there.
    pub fn real_of(&self, drafted: &Path) -> Option<Origin> {
        self.overlay.real_of(drafted)
    }

    /// Where an item of the draft is in it now.
    pub fn path_of(&self, key: &Key) -> Option<PathBuf> {
        self.overlay.path_of(key)
    }

    /// The drafted path of a folder something goes in.
    pub fn path_of_place(&self, place: &Place) -> Option<PathBuf> {
        self.overlay.path_of_place(place)
    }

    /// The item a drafted path names: a real one or a folder the draft made.
    fn key_of(&self, drafted: &Path) -> Result<Key, Refused> {
        match self.real_of(drafted) {
            Some(Origin::Real(path)) => Ok(Key::Real(path)),
            Some(Origin::New(id)) => Ok(Key::New(id)),
            None if self.is_trashed_at(drafted) => Err(Refused::Trashed),
            None => Err(Refused::Missing(drafted.to_path_buf())),
        }
    }

    /// Whether an item going to the Trash was at `drafted`.
    fn is_trashed_at(&self, drafted: &Path) -> bool {
        self.overlay.items.values().any(|node| {
            node.trashed
                && self.overlay.path_of_place(&node.parent).as_deref() == drafted.parent()
                && Some(node.name.as_os_str()) == drafted.file_name()
        })
    }

    /// Whether `name` is taken in the drafted folder `folder`.
    fn taken(&self, folder: &Path, name: &OsStr) -> bool {
        self.real_of(&folder.join(name)).is_some()
    }

    fn remember(&mut self, key: &Key) -> Result<(), Refused> {
        if let Key::Real(path) = key
            && !self.ids.contains_key(path)
        {
            let id = identity(path).map_err(|_| Refused::Missing(path.clone()))?;
            self.ids.insert(path.clone(), id);
        }
        Ok(())
    }

    fn push(&mut self, step: Step) {
        self.overlay.take(&step);
        self.steps.push(step);
    }

    /// Move the drafted `items` into the drafted folder `folder`, keeping their names.
    pub fn move_into(&mut self, items: &[PathBuf], folder: &Path) -> Result<usize, Refused> {
        let place = self.key_of(folder)?;
        let folder_dev = self.device_of(&place);
        // Check them all first: a draft takes all of them or none.
        let mut moves = Vec::new();
        for item in items {
            if item.parent() == Some(folder) {
                continue;
            }
            if folder.starts_with(item) {
                return Err(Refused::IntoItself);
            }
            let key = self.key_of(item)?;
            if self.device_of(&key) != folder_dev {
                return Err(Refused::OtherDrive);
            }
            let name = item.file_name().ok_or(Refused::BadName)?.to_os_string();
            if self.taken(folder, &name) || moves.iter().any(|(_, n): &(Key, OsString)| *n == name)
            {
                return Err(Refused::Taken(name));
            }
            moves.push((key, name));
        }
        for (key, _) in &moves {
            self.remember(key)?;
        }
        let count = moves.len();
        for (item, name) in moves {
            self.push(Step::Put {
                item,
                parent: place.clone(),
                name,
            });
        }
        Ok(count)
    }

    /// Rename the drafted `item` to `name` where it is.
    pub fn rename(&mut self, item: &Path, name: &OsStr) -> Result<(), Refused> {
        if name.is_empty() || bad_name(name) || name == OsStr::new(".") || name == OsStr::new("..")
        {
            return Err(Refused::BadName);
        }
        let folder = item.parent().ok_or(Refused::BadName)?;
        if item.file_name() == Some(name) {
            return Ok(());
        }
        let key = self.key_of(item)?;
        // Another item has that name, unless it only differs in case and is this one.
        if self.taken(folder, name) && self.real_of(&folder.join(name)) != self.real_of(item) {
            return Err(Refused::Taken(name.to_os_string()));
        }
        let parent = self.key_of(folder)?;
        self.remember(&key)?;
        self.push(Step::Put {
            item: key,
            parent,
            name: name.to_os_string(),
        });
        Ok(())
    }

    /// Send the drafted `items` to the Trash.
    pub fn trash(&mut self, items: &[PathBuf]) -> Result<usize, Refused> {
        let keys = items
            .iter()
            .map(|item| self.key_of(item))
            .collect::<Result<Vec<_>, _>>()?;
        for key in &keys {
            self.remember(key)?;
        }
        let count = keys.len();
        for item in keys {
            self.push(Step::Trash { item });
        }
        Ok(count)
    }

    /// A new folder named `name` in the drafted folder `folder`. Returns its drafted path.
    pub fn new_folder(&mut self, folder: &Path, name: &OsStr) -> Result<PathBuf, Refused> {
        if name.is_empty() || bad_name(name) {
            return Err(Refused::BadName);
        }
        let parent = self.key_of(folder)?;
        if self.taken(folder, name) {
            return Err(Refused::Taken(name.to_os_string()));
        }
        let id = self.next_id;
        self.next_id += 1;
        self.push(Step::NewFolder {
            id,
            parent,
            name: name.to_os_string(),
        });
        Ok(folder.join(name))
    }

    /// Take back the last step. Returns it.
    pub fn undo(&mut self) -> Option<Step> {
        let step = self.steps.pop()?;
        self.rebuild();
        Some(step)
    }

    /// Forget the first `n` steps, which have been applied: what they did is now on disk, so
    /// the rest are written against the disk as it is now.
    pub fn applied(&mut self, n: usize) {
        let mut done = Overlay::default();
        for step in &self.steps[..n] {
            done.take(step);
        }
        let rest: Vec<Step> = self.steps[n..].to_vec();
        let now = |key: &Key| -> Key {
            match key {
                Key::Real(path) => Key::Real(done.drafted_of(path).unwrap_or_else(|| path.clone())),
                // A folder made by an applied step is real now.
                Key::New(id) => match done.path_of(key) {
                    Some(path) => Key::Real(path),
                    None => Key::New(*id),
                },
            }
        };
        let rest = rest
            .into_iter()
            .map(|step| match step {
                Step::NewFolder { id, parent, name } => Step::NewFolder {
                    id,
                    parent: now(&parent),
                    name,
                },
                Step::Put { item, parent, name } => Step::Put {
                    item: now(&item),
                    parent: now(&parent),
                    name,
                },
                Step::Trash { item } => Step::Trash { item: now(&item) },
            })
            .collect();
        let ids = std::mem::take(&mut self.ids)
            .into_iter()
            .filter_map(|(path, id)| Some((done.drafted_of(&path)?, id)))
            .collect();
        self.steps = rest;
        self.ids = ids;
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let mut overlay = Overlay::default();
        for step in &self.steps {
            overlay.take(step);
        }
        self.overlay = overlay;
    }

    fn device_of(&self, key: &Key) -> Option<u64> {
        match key {
            Key::Real(path) => device(path),
            Key::New(_) => {
                let node = self.overlay.items.get(key)?;
                self.device_of(&node.parent)
            }
        }
    }

    /// What a step does, and to how many it reads as, for the list of changes.
    pub fn kind_of(&self, index: usize) -> Option<StepKind> {
        let step = self.steps.get(index)?;
        Some(match step {
            Step::NewFolder { .. } => StepKind::NewFolder,
            Step::Trash { .. } => StepKind::Trash,
            Step::Put { item, parent, name } => {
                let mut before = Overlay::default();
                for step in &self.steps[..index] {
                    before.take(step);
                }
                let (old_parent, old_name) = match before.items.get(item) {
                    Some(node) => (node.parent.clone(), node.name.clone()),
                    None => match item {
                        Key::Real(path) => (
                            Key::Real(path.parent().unwrap_or(path).to_path_buf()),
                            path.file_name().map(OsString::from).unwrap_or_default(),
                        ),
                        Key::New(_) => return None,
                    },
                };
                match (old_parent != *parent, old_name != *name) {
                    (true, true) => StepKind::MoveAndRename,
                    (true, false) => StepKind::Move,
                    _ => StepKind::Rename,
                }
            }
        })
    }

    /// The step at `index` in words, for the list of changes: "Move “a.jpg” to “Trip”".
    pub fn describe(&self, index: usize) -> Option<String> {
        let step = self.steps.get(index)?;
        let mut before = Overlay::default();
        for step in &self.steps[..index] {
            before.take(step);
        }
        // An item's or a folder's name as it was then.
        let name = |key: &Key| -> String {
            let name = match (before.items.get(key), key) {
                (Some(node), _) => Some(node.name.clone()),
                (None, Key::Real(path)) => path.file_name().map(OsString::from),
                (None, Key::New(_)) => None,
            };
            name.unwrap_or_default().to_string_lossy().into_owned()
        };
        Some(match (step, self.kind_of(index)?) {
            (
                Step::NewFolder {
                    parent, name: new, ..
                },
                _,
            ) => {
                format!(
                    "New folder “{}” in “{}”",
                    new.to_string_lossy(),
                    name(parent)
                )
            }
            (Step::Trash { item }, _) => format!("Move “{}” to the Trash", name(item)),
            (Step::Put { item, parent, .. }, StepKind::Move) => {
                format!("Move “{}” to “{}”", name(item), name(parent))
            }
            (
                Step::Put {
                    item, name: new, ..
                },
                StepKind::Rename,
            ) => {
                format!("Rename “{}” to “{}”", name(item), new.to_string_lossy())
            }
            (
                Step::Put {
                    item,
                    parent,
                    name: new,
                },
                _,
            ) => format!(
                "Move “{}” to “{}” as “{}”",
                name(item),
                name(parent),
                new.to_string_lossy()
            ),
        })
    }

    /// The drafted folder `folder` as listed: the real folder's items with the draft's changes,
    /// each with how it differs. Items going to the Trash stay, marked.
    pub fn list(
        &self,
        folder: &Path,
        opts: &ListOptions,
    ) -> io::Result<Vec<(Entry, Option<Mark>)>> {
        let mut out = Vec::new();
        let real = match self.real_of(folder) {
            Some(Origin::Real(real)) => Some(real),
            Some(Origin::New(_)) => None,
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "This folder isn't in the draft",
                ));
            }
        };
        let mut seen = std::collections::HashSet::new();
        if let Some(real) = &real {
            for mut entry in crate::fs::list_dir(real, opts)? {
                let original = entry.path.clone();
                match self.drafted_of(&original) {
                    Some(drafted) if drafted.parent() == Some(folder) => {
                        let mark = (drafted != original).then(|| Mark::Renamed(entry.name.clone()));
                        seen.insert(original);
                        retarget(&mut entry, drafted);
                        out.push((entry, mark));
                    }
                    // Going to the Trash from here: listed, marked.
                    None if self.trashed_here(&original, folder) => {
                        seen.insert(original);
                        out.push((entry, Some(Mark::Trash)));
                    }
                    _ => {}
                }
            }
        }
        // What came in from elsewhere, and new folders.
        for (key, node) in &self.overlay.items {
            if node.trashed || self.overlay.path_of_place(&node.parent).as_deref() != Some(folder) {
                continue;
            }
            let drafted = folder.join(&node.name);
            match key {
                Key::Real(origin) => {
                    if seen.contains(origin) {
                        continue;
                    }
                    let Some(mut entry) = crate::fs::stat_entry(origin) else {
                        continue;
                    };
                    let from = origin.parent().unwrap_or(origin).to_path_buf();
                    retarget(&mut entry, drafted);
                    out.push((entry, Some(Mark::MovedFrom(from))));
                }
                Key::New(_) => {
                    let entry = Entry::new(drafted, true, 0, None);
                    out.push((entry, Some(Mark::New)));
                }
            }
        }
        Ok(out)
    }

    fn trashed_here(&self, real: &Path, folder: &Path) -> bool {
        self.overlay
            .items
            .get(&Key::Real(real.to_path_buf()))
            .is_some_and(|node| {
                node.trashed && self.overlay.path_of_place(&node.parent).as_deref() == Some(folder)
            })
    }

    /// How the drafted item at `drafted` differs from the disk, for the views; None if it
    /// doesn't.
    pub fn mark_of(&self, drafted: &Path) -> Option<Mark> {
        match self.real_of(drafted) {
            Some(Origin::New(_)) => Some(Mark::New),
            Some(Origin::Real(real)) => {
                let node = self.overlay.items.get(&Key::Real(real.clone()))?;
                if node.trashed {
                    return Some(Mark::Trash);
                }
                let from = real.parent()?;
                if self.drafted_of(from).as_deref() != drafted.parent() {
                    Some(Mark::MovedFrom(from.to_path_buf()))
                } else {
                    Some(Mark::Renamed(real.file_name()?.to_os_string()))
                }
            }
            // An item going to the Trash is still listed where it was.
            None => self.is_trashed_at(drafted).then_some(Mark::Trash),
        }
    }

    /// Read a draft saved by [`Self::to_json`].
    pub fn from_json(text: &str) -> io::Result<Self> {
        let mut draft: Draft = serde_json::from_str(text).map_err(io::Error::other)?;
        draft.rebuild();
        Ok(draft)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a draft is plain data")
    }
}

/// `entry`, at its drafted path and name.
fn retarget(entry: &mut Entry, drafted: PathBuf) {
    let name = drafted.file_name().map(OsString::from).unwrap_or_default();
    entry.display_name = name.to_string_lossy().into_owned();
    entry.kind = crate::entry::EntryKind::from_name(&entry.display_name, entry.is_dir);
    entry.name = name;
    entry.path = drafted;
}

/// Which item is at `path`, not following a link: its disk and its number there.
#[cfg(unix)]
pub fn identity(path: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).map(|meta| (meta.dev(), meta.ino()))
}

/// Which item is at `path`, not following a link: its disk and its number there. ReFS has
/// numbers twice as long: their halves are put together.
#[cfg(windows)]
pub fn identity(path: &Path) -> io::Result<(u64, u64)> {
    use xx_winapi::file_identity::FileId;
    let stamp = crate::windows_identity::open_entry(path)?.stamp()?;
    Ok(match stamp.file_id {
        FileId::Full { serial, id } => {
            let id = u128::from_le_bytes(id);
            // The upper half tells the folder and the lower one the file in it. Both are small
            // numbers, so different pairs would meet if they were only put over each other.
            let folder = ((id >> 64) as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            (serial, folder ^ id as u64)
        }
        FileId::Legacy { serial, id } => (serial.into(), id),
    })
}

/// Whether nothing on this system may have the name.
fn bad_name(name: &OsStr) -> bool {
    #[cfg(windows)]
    if crate::windows_path::validate_new_name(name).is_err() {
        return true;
    }
    name.as_encoded_bytes().contains(&b'/')
}

/// The disk that a folder's contents are on.
fn device(folder: &Path) -> Option<u64> {
    #[cfg(unix)]
    return std::fs::metadata(folder)
        .ok()
        .map(|meta| std::os::unix::fs::MetadataExt::dev(&meta));
    #[cfg(windows)]
    identity(folder).ok().map(|(device, _)| device)
}

#[cfg(unix)]
fn to_bytes(name: &OsStr) -> io::Result<Vec<u8>> {
    Ok(std::os::unix::ffi::OsStrExt::as_bytes(name).to_vec())
}

#[cfg(unix)]
fn from_bytes(bytes: Vec<u8>) -> io::Result<OsString> {
    Ok(std::os::unix::ffi::OsStringExt::from_vec(bytes))
}

#[cfg(windows)]
fn to_bytes(name: &OsStr) -> io::Result<Vec<u8>> {
    crate::path_codec::encode(name).map_err(io::Error::other)
}

#[cfg(windows)]
fn from_bytes(bytes: Vec<u8>) -> io::Result<OsString> {
    crate::path_codec::decode(&bytes).map_err(io::Error::other)
}

/// Paths and names as their bytes: they needn't be UTF-8.
mod bytes {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer, T: AsRef<OsStr>>(value: &T, s: S) -> Result<S::Ok, S::Error> {
        let bytes = to_bytes(value.as_ref()).map_err(serde::ser::Error::custom)?;
        s.serialize_bytes(&bytes)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: From<OsString>>(d: D) -> Result<T, D::Error> {
        let bytes: Vec<u8> = Vec::deserialize(d)?;
        from_bytes(bytes)
            .map(T::from)
            .map_err(serde::de::Error::custom)
    }
}

mod id_map {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<PathBuf, (u64, u64)>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        let list: Vec<(Vec<u8>, (u64, u64))> = map
            .iter()
            .map(|(path, id)| Ok((to_bytes(path.as_os_str())?, *id)))
            .collect::<io::Result<_>>()
            .map_err(serde::ser::Error::custom)?;
        list.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<BTreeMap<PathBuf, (u64, u64)>, D::Error> {
        let list: Vec<(Vec<u8>, (u64, u64))> = Vec::deserialize(d)?;
        list.into_iter()
            .map(|(path, id)| Ok((PathBuf::from(from_bytes(path)?), id)))
            .collect::<io::Result<_>>()
            .map_err(serde::de::Error::custom)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::ffi::OsStringExt;

    fn tree() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for dir in ["inbox", "photos", "photos/2025"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in [
            "inbox/a.jpg",
            "inbox/b.jpg",
            "inbox/notes.txt",
            "photos/2025/c.jpg",
        ] {
            fs::write(root.join(file), file).unwrap();
        }
        (temp, root)
    }

    fn names(draft: &Draft, folder: &Path) -> Vec<(String, Option<Mark>)> {
        let mut list: Vec<_> = draft
            .list(folder, &ListOptions::default())
            .unwrap()
            .into_iter()
            .map(|(e, mark)| (e.display_name, mark))
            .collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        list
    }

    #[test]
    fn a_draft_changes_the_view_and_not_the_disk() {
        let (_temp, root) = tree();
        let (inbox, photos) = (root.join("inbox"), root.join("photos"));
        let mut draft = Draft::default();
        assert_eq!(draft.move_into(&[inbox.join("a.jpg")], &photos), Ok(1));
        draft
            .rename(&inbox.join("b.jpg"), OsStr::new("beach.jpg"))
            .unwrap();
        draft.trash(&[inbox.join("notes.txt")]).unwrap();
        assert_eq!(
            names(&draft, &inbox),
            [
                ("beach.jpg".into(), Some(Mark::Renamed("b.jpg".into()))),
                ("notes.txt".into(), Some(Mark::Trash)),
            ]
        );
        assert_eq!(
            names(&draft, &photos),
            [
                ("2025".into(), None),
                ("a.jpg".into(), Some(Mark::MovedFrom(inbox.clone()))),
            ]
        );
        // Nothing on disk moved.
        for file in ["inbox/a.jpg", "inbox/b.jpg", "inbox/notes.txt"] {
            assert!(root.join(file).exists(), "{file}");
        }
        assert!(!photos.join("a.jpg").exists());
        assert_eq!(
            draft.mark_of(&photos.join("a.jpg")),
            Some(Mark::MovedFrom(inbox.clone()))
        );
        assert_eq!(draft.mark_of(&inbox.join("notes.txt")), Some(Mark::Trash));
        assert_eq!(draft.mark_of(&photos.join("2025")), None);
    }

    #[test]
    fn new_folders_take_items_and_can_be_moved_with_them() {
        let (_temp, root) = tree();
        let (inbox, photos) = (root.join("inbox"), root.join("photos"));
        let mut draft = Draft::default();
        let trip = draft.new_folder(&inbox, OsStr::new("Trip")).unwrap();
        draft
            .move_into(&[inbox.join("a.jpg"), inbox.join("b.jpg")], &trip)
            .unwrap();
        assert_eq!(names(&draft, &inbox).len(), 2, "notes.txt and Trip");
        assert_eq!(names(&draft, &trip).len(), 2);
        // The folder, with what is in it, moves into photos/2025.
        let year = photos.join("2025");
        draft.move_into(std::slice::from_ref(&trip), &year).unwrap();
        let moved = year.join("Trip");
        assert_eq!(
            draft.real_of(&moved.join("a.jpg")),
            Some(Origin::Real(inbox.join("a.jpg")))
        );
        assert_eq!(draft.real_of(&trip), None, "it left the inbox");
        assert_eq!(
            names(&draft, &moved)
                .into_iter()
                .map(|n| n.0)
                .collect::<Vec<_>>(),
            ["a.jpg", "b.jpg"]
        );
        assert!(names(&draft, &year).contains(&("Trip".into(), Some(Mark::New))));
        // A real folder moved: what is in it goes along.
        draft
            .move_into(std::slice::from_ref(&year), &inbox)
            .unwrap();
        let year_now = inbox.join("2025");
        assert_eq!(
            draft.real_of(&year_now.join("c.jpg")),
            Some(Origin::Real(photos.join("2025/c.jpg")))
        );
        assert_eq!(
            draft.drafted_of(&photos.join("2025/c.jpg")),
            Some(year_now.join("c.jpg"))
        );
        assert_eq!(
            draft.real_of(&year_now.join("Trip/b.jpg")),
            Some(Origin::Real(inbox.join("b.jpg")))
        );
    }

    #[test]
    fn the_draft_refuses_what_the_disk_would() {
        let (_temp, root) = tree();
        let (inbox, photos) = (root.join("inbox"), root.join("photos"));
        let mut draft = Draft::default();
        assert_eq!(
            draft.rename(&inbox.join("a.jpg"), OsStr::new("b.jpg")),
            Err(Refused::Taken("b.jpg".into()))
        );
        assert_eq!(
            draft.move_into(std::slice::from_ref(&photos), &photos.join("2025")),
            Err(Refused::IntoItself)
        );
        assert_eq!(
            draft.rename(&inbox.join("a.jpg"), OsStr::new("x/y")),
            Err(Refused::BadName)
        );
        draft
            .rename(&inbox.join("a.jpg"), OsStr::new("c.jpg"))
            .unwrap();
        // photos/2025 has a c.jpg.
        assert_eq!(
            draft.move_into(&[inbox.join("c.jpg")], &photos.join("2025")),
            Err(Refused::Taken("c.jpg".into()))
        );
        // The old name is free in the draft now.
        draft
            .rename(&inbox.join("b.jpg"), OsStr::new("a.jpg"))
            .unwrap();
        draft.trash(&[inbox.join("notes.txt")]).unwrap();
        assert_eq!(
            draft.trash(&[inbox.join("notes.txt")]),
            Err(Refused::Trashed)
        );
        assert_eq!(
            draft.move_into(&[inbox.join("gone.txt")], &photos),
            Err(Refused::Missing(inbox.join("gone.txt")))
        );
        assert_eq!(draft.steps().len(), 3, "refused steps leave nothing");
    }

    #[test]
    fn undo_takes_back_the_last_step() {
        let (_temp, root) = tree();
        let inbox = root.join("inbox");
        let mut draft = Draft::default();
        draft
            .rename(&inbox.join("a.jpg"), OsStr::new("x.jpg"))
            .unwrap();
        draft
            .rename(&inbox.join("x.jpg"), OsStr::new("y.jpg"))
            .unwrap();
        assert_eq!(draft.kind_of(1), Some(StepKind::Rename));
        draft.undo();
        assert_eq!(
            draft.drafted_of(&inbox.join("a.jpg")),
            Some(inbox.join("x.jpg"))
        );
        draft.undo();
        assert!(draft.is_empty());
        assert_eq!(
            draft.drafted_of(&inbox.join("a.jpg")),
            Some(inbox.join("a.jpg"))
        );
    }

    #[test]
    fn each_step_reads_in_words() {
        let (_temp, root) = tree();
        let inbox = root.join("inbox");
        let mut draft = Draft::default();
        let trip = draft.new_folder(&inbox, OsStr::new("Trip")).unwrap();
        draft.move_into(&[inbox.join("a.jpg")], &trip).unwrap();
        draft
            .rename(&trip.join("a.jpg"), OsStr::new("sunset.jpg"))
            .unwrap();
        draft.trash(&[inbox.join("notes.txt")]).unwrap();
        let words: Vec<_> = (0..4).map(|i| draft.describe(i).unwrap()).collect();
        assert_eq!(
            words,
            [
                "New folder “Trip” in “inbox”",
                "Move “a.jpg” to “Trip”",
                "Rename “a.jpg” to “sunset.jpg”",
                "Move “notes.txt” to the Trash",
            ]
        );
    }

    #[test]
    fn it_survives_a_restart_with_any_names() {
        let (_temp, root) = tree();
        let inbox = root.join("inbox");
        let odd = OsString::from_vec(b"caf\xe9.jpg".to_vec());
        let mut draft = Draft::default();
        draft.rename(&inbox.join("a.jpg"), &odd).unwrap();
        let folder = draft.new_folder(&inbox, OsStr::new("New")).unwrap();
        draft.move_into(&[inbox.join(&odd)], &folder).unwrap();
        let back = Draft::from_json(&draft.to_json()).unwrap();
        assert_eq!(back, draft);
        assert_eq!(
            back.real_of(&folder.join(&odd)),
            Some(Origin::Real(inbox.join("a.jpg")))
        );
        assert_eq!(back.kind_of(2), Some(StepKind::Move));
    }

    #[test]
    fn applied_steps_are_rewritten_against_the_disk() {
        let (_temp, root) = tree();
        let (inbox, photos) = (root.join("inbox"), root.join("photos"));
        let mut draft = Draft::default();
        let new = draft.new_folder(&inbox, OsStr::new("Keep")).unwrap();
        draft.move_into(&[inbox.join("a.jpg")], &new).unwrap();
        draft
            .move_into(std::slice::from_ref(&new), &photos)
            .unwrap();
        // Say the first two ran: the folder is real now, with a.jpg in it.
        fs::create_dir(&new).unwrap();
        fs::rename(inbox.join("a.jpg"), new.join("a.jpg")).unwrap();
        draft.applied(2);
        assert_eq!(
            draft.steps(),
            [Step::Put {
                item: Key::Real(new.clone()),
                parent: Key::Real(photos.clone()),
                name: "Keep".into(),
            }]
        );
        assert_eq!(
            draft.real_of(&photos.join("Keep/a.jpg")),
            Some(Origin::Real(new.join("a.jpg")))
        );
    }
}
