//! A remote folder as Windows' file system calls see it (WIN-N06): paths with `\`, handles, and
//! what may be deleted. `drive.rs` puts it behind WinFsp. Nothing here needs Windows, so the
//! tests run everywhere.
//!
//! Links are followed here and not by Windows, which by default refuses the links of a network
//! drive: a program that opens one gets what it points at, as with SMB, but only inside the
//! folder. A listing shows them as links, and deleting, renaming or opening a link as itself
//! never touches what it points at.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use super::far::{Attr, Change, Fault, Ids, Kind, Remote, child, local_link, parent, within};
use super::windows_names::{shown, stored};

/// How long a folder's real path, with every link followed, is remembered.
const FRESH: Duration = Duration::from_secs(1);
/// How many links of a listing are followed at once.
const AT_ONCE: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trouble {
    Far(Fault),
    /// The folder it should be in doesn't exist.
    NoFolder,
    BadName,
    CannotDelete,
    EndOfFile,
    NotALink,
    IsFolder,
    NotAFolder,
}

impl From<Fault> for Trouble {
    fn from(fault: Fault) -> Self {
        Self::Far(fault)
    }
}

type Answer<T> = Result<T, Trouble>;
/// A folder's path with every link followed, and when it was asked for.
type Real = (Instant, Vec<u8>);
/// The entries of a folder, by their names on Windows.
pub(crate) type Listing = Arc<Vec<(Vec<u16>, Item)>>;

/// What Windows is told about a file or folder. Times are seconds since 1970.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub id: u64,
    pub folder: bool,
    pub link: bool,
    pub hidden: bool,
    pub read_only: bool,
    pub size: u64,
    pub accessed: u32,
    pub modified: u32,
}

/// One file or folder that is open, shared by all its handles: a rename moves them all, and
/// they agree on its size.
struct Node {
    path: Mutex<Vec<u8>>,
    attr: Mutex<Known>,
}

struct Known {
    attr: Attr,
    /// Counts the changes made here, so that an answer from before one isn't taken for newer.
    changes: u64,
}

impl Node {
    fn path(&self) -> Vec<u8> {
        self.path.lock().unwrap().clone()
    }

    fn changes(&self) -> u64 {
        self.attr.lock().unwrap().changes
    }

    /// `attr` was asked for when there had been `changes`.
    fn learn(&self, attr: Attr, changes: u64) -> Attr {
        let mut known = self.attr.lock().unwrap();
        if known.changes == changes {
            known.attr = attr;
        }
        known.attr
    }

    fn change(&self, change: impl FnOnce(&mut Attr)) -> Attr {
        let mut known = self.attr.lock().unwrap();
        known.changes += 1;
        change(&mut known.attr);
        known.attr
    }
}

/// A handle.
pub(crate) struct Open {
    /// The name it was opened by.
    entry: Arc<Node>,
    /// What that name leads to; the same unless it is a link.
    target: Arc<Node>,
    /// The link itself was asked for.
    itself: Option<Item>,
    /// To make read-only once it is closed: until then it is written.
    read_only_later: Mutex<bool>,
    listing: Mutex<Listing>,
}

pub(crate) struct Folder<R> {
    remote: Arc<R>,
    root: Vec<u8>,
    /// The account's own number on the server, if known.
    me: Option<u32>,
    ids: Mutex<Ids>,
    nodes: Mutex<HashMap<Vec<u8>, Weak<Node>>>,
    real: Mutex<HashMap<Vec<u8>, Real>>,
}

impl<R: Remote> Folder<R> {
    /// `root` is the folder's path on the server, with every link followed.
    pub(crate) fn new(remote: R, root: Vec<u8>, me: Option<u32>) -> Self {
        Self {
            remote: Arc::new(remote),
            ids: Mutex::new(Ids::new(root.clone())),
            root,
            me,
            nodes: Mutex::default(),
            real: Mutex::default(),
        }
    }

    /// The server's path for `name`, a path from the folder with `\` between its parts. Links on
    /// the way are followed, one at the end isn't.
    async fn place(&self, name: &[u16]) -> Answer<Vec<u8>> {
        let mut parts = name
            .split(|&c| c == u16::from(b'\\'))
            .filter(|part| !part.is_empty())
            .map(|part| stored(part).ok_or(Trouble::BadName))
            .collect::<Answer<Vec<_>>>()?;
        let Some(last) = parts.pop() else {
            return Ok(self.root.clone());
        };
        let folder = parts
            .iter()
            .fold(self.root.clone(), |folder, part| child(&folder, part));
        Ok(child(&self.real_folder(folder).await?, &last))
    }

    async fn real_folder(&self, folder: Vec<u8>) -> Answer<Vec<u8>> {
        if folder == self.root {
            return Ok(folder);
        }
        if let Some((since, real)) = self.real.lock().unwrap().get(&folder)
            && since.elapsed() < FRESH
        {
            return Ok(real.clone());
        }
        let real = match self.remote.resolve(&folder).await {
            Err(Fault::NoEntry) => return Err(Trouble::NoFolder),
            real => real?,
        };
        if !within(&real, &self.root) {
            return Err(Fault::Access.into());
        }
        let mut known = self.real.lock().unwrap();
        known.retain(|_, (since, _)| since.elapsed() < FRESH);
        known.insert(folder, (Instant::now(), real.clone()));
        Ok(real)
    }

    /// Whether nothing is at `path`, or its folder is missing too: Windows tells them apart.
    async fn missing(&self, path: &[u8]) -> Trouble {
        let folder = parent(path);
        if folder == self.root || !within(folder, &self.root) {
            return Fault::NoEntry.into();
        }
        match self.remote.lstat(folder).await {
            Ok(attr) if attr.kind == Kind::Dir => Fault::NoEntry.into(),
            Ok(_) | Err(Fault::NoEntry) => Trouble::NoFolder,
            Err(fault) => fault.into(),
        }
    }

    async fn stat(&self, path: &[u8]) -> Answer<Attr> {
        match self.remote.lstat(path).await {
            Err(Fault::NoEntry) => Err(self.missing(path).await),
            attr => Ok(attr?),
        }
    }

    /// Where the link at `path` leads, what is there, and how often that was changed before.
    async fn follow(&self, path: &[u8]) -> Answer<(Vec<u8>, Attr, u64)> {
        let real = self.remote.resolve(path).await?;
        if !within(&real, &self.root) {
            return Err(Fault::Access.into());
        }
        let changes = self.changes(&real);
        let attr = self.remote.lstat(&real).await?;
        Ok((real, attr, changes))
    }

    fn item(&self, path: &[u8], attr: &Attr) -> Item {
        let folder = attr.kind == Kind::Dir;
        Item {
            id: self.ids.lock().unwrap().id(path.to_vec()),
            folder,
            link: false,
            hidden: path != self.root && dotted(path),
            read_only: !folder && attr.mode & 0o222 == 0,
            size: if folder { 0 } else { attr.size },
            accessed: attr.atime,
            modified: attr.mtime,
        }
    }

    /// The link itself; `folder` if it leads to one.
    fn link(&self, path: &[u8], attr: &Attr, folder: bool) -> Item {
        Item {
            folder,
            link: true,
            read_only: false,
            size: 0,
            ..self.item(path, attr)
        }
    }

    /// What is at `name`. A link that leads nowhere is described as itself.
    pub(crate) async fn look(&self, name: &[u16]) -> Answer<Item> {
        let path = self.place(name).await?;
        let attr = self.stat(&path).await?;
        if attr.kind != Kind::Link {
            return Ok(self.item(&path, &attr));
        }
        Ok(match self.follow(&path).await {
            Ok((real, attr, _)) => self.item(&real, &attr),
            Err(Trouble::Far(Fault::Lost)) => return Err(Fault::Lost.into()),
            Err(_) => self.link(&path, &attr, false),
        })
    }

    /// How often the item at `path` was changed, if it is open.
    fn changes(&self, path: &[u8]) -> u64 {
        let nodes = self.nodes.lock().unwrap();
        (nodes.get(path).and_then(Weak::upgrade)).map_or(0, |node| node.changes())
    }

    /// The open item at `path`. `attr` was asked for when there had been `changes`: later ones
    /// made through its handles count for more.
    fn node(&self, path: &[u8], attr: Attr, changes: u64) -> Arc<Node> {
        let mut nodes = self.nodes.lock().unwrap();
        if let Some(node) = nodes.get(path).and_then(Weak::upgrade) {
            node.learn(attr, changes);
            return node;
        }
        let node = Arc::new(Node {
            path: Mutex::new(path.to_vec()),
            attr: Mutex::new(Known { attr, changes: 0 }),
        });
        nodes.retain(|_, node| node.strong_count() > 0);
        nodes.insert(path.to_vec(), Arc::downgrade(&node));
        node
    }

    fn handle(&self, entry: Arc<Node>, target: Arc<Node>, itself: Option<Item>) -> Open {
        Open {
            entry,
            target,
            itself,
            read_only_later: Mutex::default(),
            listing: Mutex::default(),
        }
    }

    /// Open what is at `name`, or with `itself` a link there and not what it points at.
    pub(crate) async fn open(&self, name: &[u16], itself: bool) -> Answer<(Open, Item)> {
        let path = self.place(name).await?;
        let changes = self.changes(&path);
        let attr = self.stat(&path).await?;
        let entry = self.node(&path, attr, changes);
        if attr.kind != Kind::Link {
            let item = self.item(&path, &entry.attr.lock().unwrap().attr);
            return Ok((self.handle(entry.clone(), entry, None), item));
        }
        if itself {
            let folder = (self.remote.follow(&path).await).is_ok_and(|to| to.kind == Kind::Dir);
            let item = self.link(&path, &attr, folder);
            return Ok((self.handle(entry.clone(), entry, Some(item)), item));
        }
        let (real, attr, changes) = self.follow(&path).await?;
        let target = self.node(&real, attr, changes);
        let item = self.item(&real, &target.attr.lock().unwrap().attr);
        Ok((self.handle(entry, target, None), item))
    }

    /// Make a file or folder where there is nothing.
    pub(crate) async fn create(
        &self,
        name: &[u16],
        folder: bool,
        read_only: bool,
    ) -> Answer<(Open, Item)> {
        let path = self.place(name).await?;
        let made = if folder {
            self.remote.mkdir(&path).await
        } else {
            self.remote.create(&path, true, None, false).await
        };
        match made {
            Err(Fault::NoEntry) => return Err(Trouble::NoFolder),
            made => made?,
        }
        let attr = self.remote.lstat(&path).await?;
        let node = self.node(&path, attr, 0);
        node.change(|known| *known = attr);
        let open = self.handle(node.clone(), node, None);
        *open.read_only_later.lock().unwrap() = read_only && !folder;
        Ok((open, self.item(&path, &attr)))
    }

    fn now(&self, open: &Open) -> Item {
        if let Some(item) = open.itself {
            return item;
        }
        let attr = open.target.attr.lock().unwrap().attr;
        self.item(&open.target.path(), &attr)
    }

    pub(crate) async fn info(&self, open: &Open) -> Answer<Item> {
        if open.itself.is_none() {
            let changes = open.target.changes();
            let attr = self.remote.lstat(&open.target.path()).await?;
            open.target.learn(attr, changes);
        }
        Ok(self.now(open))
    }

    fn file(&self, open: &Open) -> Answer<Vec<u8>> {
        if open.itself.is_some() {
            return Err(Fault::Access.into());
        }
        if open.target.attr.lock().unwrap().attr.kind == Kind::Dir {
            return Err(Trouble::IsFolder);
        }
        Ok(open.target.path())
    }

    /// Fill `buffer` from `offset`, as far as the file goes.
    pub(crate) async fn read(&self, open: &Open, offset: u64, buffer: &mut [u8]) -> Answer<usize> {
        let path = self.file(open)?;
        let mut done = 0;
        while done < buffer.len() {
            let left = (buffer.len() - done).min(1 << 20) as u32;
            let data = (self.remote.read(&path, offset + done as u64, left)).await?;
            if data.is_empty() {
                break;
            }
            buffer[done..done + data.len()].copy_from_slice(&data);
            done += data.len();
        }
        if done == 0 && !buffer.is_empty() {
            return Err(Trouble::EndOfFile);
        }
        Ok(done)
    }

    /// Write `data` at `offset`, or at the end of the file. `within_size` leaves out what would
    /// make the file longer.
    pub(crate) async fn write(
        &self,
        open: &Open,
        offset: Option<u64>,
        within_size: bool,
        mut data: &[u8],
    ) -> Answer<(usize, Item)> {
        let path = self.file(open)?;
        let offset = match offset {
            Some(offset) => offset,
            None => self.info(open).await?.size,
        };
        if within_size {
            let size = open.target.attr.lock().unwrap().attr.size;
            let room = size.saturating_sub(offset).min(data.len() as u64);
            data = &data[..room as usize];
        }
        if !data.is_empty() {
            self.remote.write(&path, offset, data).await?;
            open.target.change(|attr| {
                attr.size = attr.size.max(offset + data.len() as u64);
                attr.mtime = seconds_now();
            });
        }
        Ok((data.len(), self.now(open)))
    }

    /// Cut the file off or make it longer. Space set aside (`reserve`) only ever cuts it off.
    pub(crate) async fn set_size(&self, open: &Open, size: u64, reserve: bool) -> Answer<Item> {
        let path = self.file(open)?;
        if !(reserve && size >= open.target.attr.lock().unwrap().attr.size) {
            let change = Change {
                size: Some(size),
                ..Change::default()
            };
            self.remote.set(&path, &change).await?;
            open.target.change(|attr| {
                attr.size = size;
                attr.mtime = seconds_now();
            });
        }
        Ok(self.now(open))
    }

    /// Set what is given. A link's own attributes stay as they are.
    pub(crate) async fn set_basic(
        &self,
        open: &Open,
        read_only: Option<bool>,
        accessed: Option<u32>,
        modified: Option<u32>,
    ) -> Answer<Item> {
        if open.itself.is_some() {
            return Ok(self.now(open));
        }
        let path = open.target.path();
        let changes = open.target.changes();
        let attr = open.target.learn(self.remote.lstat(&path).await?, changes);
        let mode = read_only
            .filter(|&wanted| attr.kind == Kind::File && wanted != (attr.mode & 0o222 == 0))
            .map(|wanted| {
                if wanted {
                    attr.mode & !0o222
                } else {
                    attr.mode | 0o200
                }
            });
        let times = (accessed.is_some() || modified.is_some()).then(|| {
            (
                accessed.unwrap_or(attr.atime),
                modified.unwrap_or(attr.mtime),
            )
        });
        let change = Change {
            mode,
            times,
            ..Change::default()
        };
        if !change.is_empty() {
            self.remote.set(&path, &change).await?;
            open.target.change(|attr| {
                attr.mode = mode.unwrap_or(attr.mode);
                (attr.atime, attr.mtime) = times.unwrap_or((attr.atime, attr.mtime));
            });
        }
        if read_only == Some(false) {
            *open.read_only_later.lock().unwrap() = false;
        }
        Ok(self.now(open))
    }

    pub(crate) async fn flush(&self, open: &Open) -> Answer<Item> {
        let attr = open.target.attr.lock().unwrap().attr;
        if open.itself.is_none() && attr.kind == Kind::File {
            self.remote.sync(&open.target.path()).await?;
        }
        Ok(self.now(open))
    }

    /// Whether the item can be deleted. Windows deletes when the last handle closes, and can't
    /// report a failure then, so what is certain to be refused is refused here.
    pub(crate) async fn can_delete(&self, open: &Open) -> Answer<()> {
        let path = open.entry.path();
        if path == self.root {
            return Err(Trouble::CannotDelete);
        }
        let item = self.remote.lstat(&path).await?;
        let folder = self.remote.lstat(parent(&path)).await?;
        if !may_delete(self.me, &folder, &item) {
            return Err(Fault::Access.into());
        }
        if item.kind == Kind::Dir && !self.remote.list(&path).await?.is_empty() {
            return Err(Fault::NotEmpty.into());
        }
        Ok(())
    }

    pub(crate) async fn delete(&self, open: &Open) -> Answer<()> {
        let path = open.entry.path();
        if path == self.root {
            return Err(Trouble::CannotDelete);
        }
        let folder = self.remote.lstat(&path).await?.kind == Kind::Dir;
        self.remote.remove(&path, folder).await?;
        self.ids.lock().unwrap().remove(&path);
        self.nodes.lock().unwrap().remove(&path);
        self.real.lock().unwrap().clear();
        Ok(())
    }

    /// The handle is done with.
    pub(crate) async fn close(&self, open: &Open) -> Answer<()> {
        if std::mem::take(&mut *open.read_only_later.lock().unwrap()) {
            self.set_basic(open, Some(true), None, None).await?;
        }
        Ok(())
    }

    /// Rename or move, with `replace` over a file that is there.
    pub(crate) async fn rename(&self, open: &Open, name: &[u16], replace: bool) -> Answer<()> {
        let from = open.entry.path();
        let to = self.place(name).await?;
        if from == to {
            return Ok(());
        }
        if from == self.root || to == self.root {
            return Err(Fault::Access.into());
        }
        let moved = if replace {
            match self.remote.lstat(&to).await {
                Ok(there) => {
                    let folder = open.entry.attr.lock().unwrap().attr.kind == Kind::Dir;
                    // As Windows has it: never over a folder, nor a folder over a file.
                    if folder || there.kind == Kind::Dir {
                        return Err(Fault::Access.into());
                    }
                }
                Err(Fault::NoEntry) => {}
                Err(fault) => return Err(fault.into()),
            }
            self.remote.rename(&from, &to).await
        } else {
            self.remote.rename_new(&from, &to).await
        };
        match moved {
            Err(Fault::NoEntry) => return Err(Trouble::NoFolder),
            moved => moved?,
        }
        self.ids.lock().unwrap().rename(&from, &to);
        self.real.lock().unwrap().clear();
        let mut nodes = self.nodes.lock().unwrap();
        nodes.remove(&to);
        for (path, node) in std::mem::take(&mut *nodes) {
            let path = if within(&path, &from) {
                let new = [&to, &path[from.len()..]].concat();
                if let Some(node) = node.upgrade() {
                    *node.path.lock().unwrap() = new.clone();
                }
                new
            } else {
                path
            };
            nodes.insert(path, node);
        }
        Ok(())
    }

    /// What is in the folder, in an order that stays the same: with `again` as it is now, else as
    /// it was when this handle last asked.
    pub(crate) async fn list(&self, open: &Open, again: bool) -> Answer<Listing> {
        // Never through a link that was opened as itself: what deletes a folder's contents would
        // delete another folder's.
        if open.itself.is_some() || open.target.attr.lock().unwrap().attr.kind != Kind::Dir {
            return Err(Trouble::NotAFolder);
        }
        if !again {
            return Ok(open.listing.lock().unwrap().clone());
        }
        let path = open.target.path();
        let entries = self.remote.list(&path).await?;
        let links: Vec<_> = (entries.iter().enumerate())
            .filter(|(_, (_, attr))| attr.kind == Kind::Link)
            .map(|(at, (name, _))| (at, child(&path, name)))
            .collect();
        let mut to_folders = std::collections::HashSet::new();
        for links in links.chunks(AT_ONCE) {
            let mut asked = tokio::task::JoinSet::new();
            for (at, link) in links.iter().cloned() {
                let remote = self.remote.clone();
                asked.spawn(async move { (at, remote.follow(&link).await) });
            }
            while let Some(answer) = asked.join_next().await {
                if let Ok((at, Ok(to))) = answer
                    && to.kind == Kind::Dir
                {
                    to_folders.insert(at);
                }
            }
        }
        let mut listing: Vec<_> = (entries.iter().enumerate())
            .map(|(at, (name, attr))| {
                let path = child(&path, name);
                let item = if attr.kind == Kind::Link {
                    self.link(&path, attr, to_folders.contains(&at))
                } else {
                    self.item(&path, attr)
                };
                (shown(name), item)
            })
            .collect();
        listing.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        if path != self.root {
            let itself = self.now(open);
            let dots = [vec![0x2e], vec![0x2e, 0x2e]].map(|name| (name, itself));
            listing.splice(0..0, dots);
        }
        let listing = Arc::new(listing);
        *open.listing.lock().unwrap() = listing.clone();
        Ok(listing)
    }

    /// Where a link opened as itself leads, from the folder it is in. Refused if that is outside.
    pub(crate) async fn link_target(&self, open: &Open) -> Answer<Vec<u16>> {
        if open.itself.is_none() {
            return Err(Trouble::NotALink);
        }
        let path = open.entry.path();
        let real = self.remote.resolve(&path).await?;
        let target = local_link(&self.root, &path, &real).ok_or(Fault::Access)?;
        Ok(target
            .split(|&b| b == b'/')
            .map(|part| match part {
                b"." | b".." => part.iter().map(|&b| u16::from(b)).collect(),
                _ => shown(part),
            })
            .collect::<Vec<_>>()
            .join(&u16::from(b'\\')))
    }

    /// The size of the server's disk and what is free there.
    pub(crate) async fn space(&self) -> Answer<Option<(u64, u64)>> {
        Ok(self.remote.space(&self.root).await?)
    }
}

/// Whether `me` may delete `item` from `folder`, as far as their permissions tell. An access
/// list on the server can only allow more where the group's bits say so.
fn may_delete(me: Option<u32>, folder: &Attr, item: &Attr) -> bool {
    let Some(me) = me.filter(|&me| me != 0) else {
        return me == Some(0) || folder.mode & 0o222 != 0;
    };
    if folder.uid == me {
        return folder.mode & 0o200 != 0;
    }
    let sticky = folder.mode & 0o1000 != 0;
    folder.mode & 0o022 != 0 && !(sticky && item.uid != me)
}

/// A name with a full stop in front, which other systems hide.
fn dotted(path: &[u8]) -> bool {
    path.rsplit(|&b| b == b'/')
        .next()
        .is_some_and(|name| name.starts_with(b"."))
}

fn seconds_now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as u32)
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    use super::super::nfs_bridge::tests::Local;
    use super::*;

    struct Shared {
        /// Beside the folder is `outside`, which must stay as it is.
        around: tempfile::TempDir,
        root: PathBuf,
        folder: Folder<Local>,
        runtime: tokio::runtime::Runtime,
    }

    impl Shared {
        fn new() -> Self {
            let around = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(around.path()).unwrap().join("shared");
            std::fs::create_dir_all(around.path().join("outside")).unwrap();
            std::fs::write(around.path().join("outside/keep.txt"), "keep").unwrap();
            std::fs::create_dir(&root).unwrap();
            let me = rustix::process::getuid().as_raw();
            Self {
                folder: Folder::new(Local, root.as_os_str().as_bytes().to_vec(), Some(me)),
                around,
                root,
                runtime: tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap(),
            }
        }

        fn run<T>(&self, future: impl Future<Output = T>) -> T {
            self.runtime.block_on(future)
        }

        fn open(&self, name: &str) -> Answer<(Open, Item)> {
            self.run(self.folder.open(&wide(name), false))
        }

        fn itself(&self, name: &str) -> Answer<(Open, Item)> {
            self.run(self.folder.open(&wide(name), true))
        }

        fn names(&self, open: &Open) -> Vec<String> {
            let listing = self.run(self.folder.list(open, true)).unwrap();
            let names = listing
                .iter()
                .map(|(name, _)| String::from_utf16(name).unwrap());
            names.collect()
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn trouble<T>(answer: Answer<T>) -> Trouble {
        answer.map(drop).unwrap_err()
    }

    #[test]
    fn files_are_made_written_read_and_cut_off() {
        let shared = Shared::new();
        let (folder, item) = (shared.run(shared.folder.create(&wide(r"\a"), true, false))).unwrap();
        assert!(item.folder);
        assert_eq!(shared.names(&folder), [".", ".."]);
        let (file, item) =
            (shared.run(shared.folder.create(&wide(r"\a\n.txt"), false, false))).unwrap();
        assert_eq!((item.size, item.folder, item.hidden), (0, false, false));
        let write = |at, within, data| {
            shared
                .run(shared.folder.write(&file, at, within, data))
                .unwrap()
        };
        assert_eq!(write(Some(0), false, b"hello").1.size, 5);
        assert_eq!(write(None, false, b" there").1.size, 11);
        // Within the file's size only.
        assert_eq!(write(Some(9), true, b"RE and more").0, 2);
        assert_eq!(write(Some(20), true, b"nothing").0, 0);
        assert_eq!(
            std::fs::read(shared.root.join("a/n.txt")).unwrap(),
            b"hello theRE"
        );

        // A second handle knows the size too.
        let (other, item) = shared.open(r"\a\n.txt").unwrap();
        assert_eq!(item.size, 11);
        let mut buffer = [0; 32];
        let read = |at, buffer: &mut [u8]| shared.run(shared.folder.read(&other, at, buffer));
        assert_eq!(read(6, &mut buffer), Ok(5));
        assert_eq!(&buffer[..5], b"theRE");
        assert_eq!(read(11, &mut buffer), Err(Trouble::EndOfFile));
        assert_eq!(shared.run(shared.folder.flush(&file)).unwrap().size, 11);
        assert_eq!(shared.run(shared.folder.space()), Ok(None));
        // Space set aside doesn't make it longer.
        assert_eq!(
            shared
                .run(shared.folder.set_size(&file, 4096, true))
                .unwrap()
                .size,
            11
        );
        assert_eq!(
            shared
                .run(shared.folder.set_size(&file, 5, false))
                .unwrap()
                .size,
            5
        );
        assert_eq!(shared.run(shared.folder.info(&other)).unwrap().size, 5);

        // Only where nothing is.
        let again = shared.run(shared.folder.create(&wide(r"\a\n.txt"), false, false));
        assert_eq!(trouble(again), Trouble::Far(Fault::Exists));
        let nowhere = shared.run(shared.folder.create(&wide(r"\b\n.txt"), false, false));
        assert_eq!(trouble(nowhere), Trouble::NoFolder);
        assert_eq!(trouble(shared.open(r"\b\n.txt")), Trouble::NoFolder);
        assert_eq!(
            trouble(shared.open(r"\a\m.txt")),
            Trouble::Far(Fault::NoEntry)
        );
        assert_eq!(trouble(shared.open(r"\a\..\..\outside")), Trouble::BadName);
    }

    #[test]
    fn read_only_and_dates_are_kept() {
        let shared = Shared::new();
        let name = wide(r"\locked");
        let (file, _) = (shared.run(shared.folder.create(&name, false, true))).unwrap();
        // Written before it becomes read-only.
        shared
            .run(shared.folder.write(&file, Some(0), false, b"x"))
            .unwrap();
        shared
            .run(
                shared
                    .folder
                    .set_basic(&file, None, None, Some(1_000_000_000)),
            )
            .unwrap();
        shared.run(shared.folder.close(&file)).unwrap();
        drop(file);
        let (file, item) = shared.open(r"\locked").unwrap();
        assert!(item.read_only);
        assert_eq!(item.modified, 1_000_000_000);
        let item = shared
            .run(shared.folder.set_basic(&file, Some(false), None, None))
            .unwrap();
        assert!(!item.read_only);
        assert_eq!(item.modified, 1_000_000_000);
    }

    #[test]
    fn links_are_followed_but_never_deleted_through() {
        let shared = Shared::new();
        std::fs::create_dir(shared.root.join("real")).unwrap();
        std::fs::write(shared.root.join("real/file"), "data").unwrap();
        symlink("real", shared.root.join("dir")).unwrap();
        symlink("real/file", shared.root.join("file")).unwrap();
        symlink("gone", shared.root.join("broken")).unwrap();
        symlink("../outside", shared.root.join("out")).unwrap();

        let (root, _) = shared.open(r"\").unwrap();
        let listing = shared.run(shared.folder.list(&root, true)).unwrap();
        let seen: Vec<_> = listing
            .iter()
            .map(|(name, item)| (String::from_utf16(name).unwrap(), item.link, item.folder))
            .collect();
        let expected = [
            ("broken", true, false),
            ("dir", true, true),
            ("file", true, false),
            ("out", true, true),
            ("real", false, true),
        ]
        .map(|(name, link, folder)| (name.to_owned(), link, folder));
        assert_eq!(seen, expected);

        // Opened as any program does, a link is what it points at.
        assert_eq!(shared.open(r"\file").unwrap().1.size, 4);
        assert_eq!(shared.open(r"\dir\file").unwrap().1.size, 4);
        assert!(!shared.open(r"\dir").unwrap().1.link);
        assert_eq!(
            trouble(shared.open(r"\broken")),
            Trouble::Far(Fault::NoEntry)
        );
        // Nothing outside the folder can be reached.
        for name in [r"\out", r"\out\keep.txt"] {
            assert_eq!(
                trouble(shared.open(name)),
                Trouble::Far(Fault::Access),
                "{name}"
            );
        }
        let made = shared.run(shared.folder.create(&wide(r"\out\new"), false, false));
        assert_eq!(trouble(made), Trouble::Far(Fault::Access));

        let (link, item) = shared.itself(r"\dir").unwrap();
        assert!(item.link && item.folder);
        assert_eq!(
            shared.run(shared.folder.link_target(&link)).unwrap(),
            wide("real")
        );
        assert_eq!(
            trouble(shared.run(shared.folder.list(&link, true))),
            Trouble::NotAFolder
        );
        shared.run(shared.folder.can_delete(&link)).unwrap();
        shared.run(shared.folder.delete(&link)).unwrap();
        let (out, _) = shared.itself(r"\out").unwrap();
        assert!(shared.run(shared.folder.link_target(&out)).is_err());
        shared.run(shared.folder.delete(&out)).unwrap();
        // Even a handle that followed the link deletes only the link.
        let (file, _) = shared.open(r"\file").unwrap();
        shared.run(shared.folder.delete(&file)).unwrap();
        assert_eq!(shared.names(&root), ["broken", "real"]);
        assert!(shared.root.join("real/file").exists());
        assert!(shared.around.path().join("outside/keep.txt").exists());
    }

    #[test]
    fn what_cannot_be_deleted_is_refused_beforehand() {
        let shared = Shared::new();
        std::fs::create_dir_all(shared.root.join("full")).unwrap();
        std::fs::write(shared.root.join("full/file"), "").unwrap();
        let can = |name: &str| {
            let (open, _) = shared.open(name).unwrap();
            shared.run(shared.folder.can_delete(&open))
        };
        assert_eq!(can(r"\"), Err(Trouble::CannotDelete));
        assert_eq!(can(r"\full"), Err(Trouble::Far(Fault::NotEmpty)));
        assert_eq!(can(r"\full\file"), Ok(()));
        if rustix::process::getuid().is_root() {
            return;
        }
        let mode = |mode| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(shared.root.join("full"), mode).unwrap();
        };
        mode(0o555);
        assert_eq!(can(r"\full\file"), Err(Trouble::Far(Fault::Access)));
        mode(0o755);

        let attr = |uid, mode| Attr {
            kind: Kind::File,
            size: 0,
            mode,
            uid,
            gid: 0,
            atime: 0,
            mtime: 0,
        };
        let file = attr(1, 0o644);
        assert!(!may_delete(Some(1), &attr(0, 0o755), &file));
        assert!(may_delete(Some(1), &attr(0, 0o1777), &file));
        assert!(!may_delete(Some(2), &attr(0, 0o1777), &file), "sticky");
        assert!(
            may_delete(Some(2), &attr(0, 0o775), &file),
            "perhaps by its group"
        );
        assert!(may_delete(Some(0), &attr(1, 0o555), &file));
        assert!(may_delete(None, &attr(1, 0o755), &file));
    }

    #[test]
    fn renaming_moves_open_handles_and_replaces_only_when_asked() {
        let shared = Shared::new();
        std::fs::create_dir(shared.root.join("folder")).unwrap();
        std::fs::write(shared.root.join("old"), "old").unwrap();
        std::fs::write(shared.root.join("there"), "there").unwrap();
        let (open, before) = shared.open(r"\old").unwrap();
        let (second, _) = shared.open(r"\old").unwrap();
        let rename = |open: &Open, to: &str, replace| {
            shared.run(shared.folder.rename(open, &wide(to), replace))
        };
        assert_eq!(
            rename(&open, r"\there", false),
            Err(Trouble::Far(Fault::Exists))
        );
        assert_eq!(
            rename(&open, r"\folder", true),
            Err(Trouble::Far(Fault::Access))
        );
        assert_eq!(rename(&open, r"\none\x", false), Err(Trouble::NoFolder));
        assert_eq!(std::fs::read(shared.root.join("there")).unwrap(), b"there");
        rename(&open, r"\there", true).unwrap();
        rename(&open, r"\folder\new", false).unwrap();
        // Both handles still lead to the file, which is the same one to Windows.
        shared
            .run(shared.folder.write(&second, None, false, b"er"))
            .unwrap();
        assert_eq!(
            std::fs::read(shared.root.join("folder/new")).unwrap(),
            b"older"
        );
        assert_eq!(shared.run(shared.folder.info(&open)).unwrap().id, before.id);
        let (folder, _) = shared.open(r"\folder").unwrap();
        rename(&folder, r"\Folder 2", false).unwrap();
        assert_eq!(shared.run(shared.folder.info(&open)).unwrap().size, 5);
    }

    #[test]
    fn names_windows_cannot_have_are_listed_and_opened() {
        let shared = Shared::new();
        std::fs::write(shared.root.join("12:30?"), "time").unwrap();
        std::fs::write(shared.root.join(".profile"), "").unwrap();
        let (root, _) = shared.open(r"\").unwrap();
        let listing = shared.run(shared.folder.list(&root, true)).unwrap();
        assert!(listing[0].1.hidden);
        assert_eq!(listing[1].0, wide("12\u{f03a}30\u{f03f}"));
        let name = [&wide(r"\")[..], &listing[1].0].concat();
        assert_eq!(shared.run(shared.folder.look(&name)).unwrap().size, 4);
        // A stream, a wildcard: Windows' own meaning, never the file's name.
        assert_eq!(trouble(shared.open(r"\12:30?")), Trouble::BadName);
        assert!(!Arc::ptr_eq(
            &listing,
            &shared.run(shared.folder.list(&root, true)).unwrap()
        ));
        let same = shared.run(shared.folder.list(&root, false)).unwrap();
        assert!(Arc::ptr_eq(
            &same,
            &shared.run(shared.folder.list(&root, false)).unwrap()
        ));
    }
}
