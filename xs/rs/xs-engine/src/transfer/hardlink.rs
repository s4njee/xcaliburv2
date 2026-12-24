//! Receiver-side hard links: group source inodes, elect an anchor that holds the
//! data, publish aliases as links, and itemize them as `src/hardlink.cpp` does.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use xs_wire::OutputEvent;

use crate::output::Output;
use crate::protocol::{self, feature, EntryMeta, HardlinkKey, Options, T_BLK, T_CHR, T_LNK, T_REG};

use super::event::report_event;
use super::file::{refused, write_error};
use super::outbox::FrameOut;

/// A bound on what a peer can make this end hold, and far above what a real tree needs: a name
/// takes about 200 bytes. At 128 MiB, with 600 a name, snapshots of 1,000 files failed at 260.
const MAX_HARDLINK_BYTES: usize = 1 << 30;

#[derive(Clone, Debug)]
pub(super) struct HLinkMember {
    rel: Vec<u8>,
    /// Where it goes, if that is not `rel` under the destination.
    elsewhere: Option<Box<PathBuf>>,
    source: Vec<u8>,
    kind: u8,
    size: i64,
    pub(super) existed: bool,
    before_inode: Option<(u64, u64)>,
    /// `--link-dest`: the inode in the alternate directory that this name was linked to.
    alternate: Option<Box<(u64, u64)>>,
    /// An alternate directory had its data, which is in place by now.
    held: bool,
    /// `--compare-dest` has it, so it is made only if another name of the group is.
    omitted: bool,
    /// Its event is for when it is linked to another name; by itself it has nothing to say.
    quiet: bool,
    /// `--copy-dest`, `--compare-dest`: it is reported as a change from what was found there.
    compared: bool,
    follower: bool,
    /// Its path and source are left empty when they are `rel` and `source`.
    event: Option<Box<OutputEvent>>,
    /// `--remove-source-files`: its listing id and index, confirmed once it is linked.
    pub(super) removal: Option<(u32, u32)>,
}

impl HLinkMember {
    fn path(&self, dest: &Path) -> PathBuf {
        match &self.elsewhere {
            Some(path) => path.as_path().to_path_buf(),
            None => under(dest, &self.rel),
        }
    }

    /// Its own event, whole.
    fn event(&self) -> Option<OutputEvent> {
        let mut event = self.event.as_deref()?.clone();
        if event.path.is_empty() {
            event.path = self.rel.clone();
        }
        if event.source.is_empty() {
            event.source = self.source.clone();
        }
        Some(event)
    }
}

fn under(dest: &Path, rel: &[u8]) -> PathBuf {
    dest.join(OsStr::from_bytes(rel))
}

#[derive(Clone, Debug, Default)]
pub(super) struct HLinkGroup {
    members: Vec<HLinkMember>,
    leader: Option<usize>,
}

/// The receiver's view of `src/hardlink.cpp`: source inodes are claimed by the
/// first name that holds their data, later new names follow it, and every group
/// is linked once all data has arrived.
#[derive(Clone, Debug)]
pub(super) struct HardLinks {
    pub(super) enabled: bool,
    dest: PathBuf,
    groups: BTreeMap<HardlinkKey, HLinkGroup>,
    bytes: usize,
    /// Followers linked by `finalize_hardlinks`, for `--remove-source-files`.
    pub(super) linked: Vec<(u32, u32)>,
}

impl HardLinks {
    pub(super) fn new(enabled: bool, dest: &Path) -> Self {
        Self { enabled, dest: dest.to_path_buf(), groups: BTreeMap::new(), bytes: 0, linked: Vec::new() }
    }

    pub(super) fn key(entry: &EntryMeta, features: u64) -> Option<HardlinkKey> {
        if features & feature::HLINK == 0 {
            return None;
        }
        entry.attrs.hardlink_key(entry.kind, &entry.link)
    }

    pub(super) fn register_ready(&mut self, key: HardlinkKey, member: HLinkMember) -> io::Result<()> {
        self.register_transfer(key, member, false).map(|_| ())
    }

    /// A name that `--compare-dest` leaves out: it has none of the source's data.
    pub(super) fn register_omitted(&mut self, key: HardlinkKey, mut member: HLinkMember) -> io::Result<()> {
        member.omitted = true;
        let leader = self.groups.get(&key).and_then(|group| group.leader);
        self.register_transfer(key.clone(), member, false)?;
        if let Some(group) = self.groups.get_mut(&key) {
            group.leader = leader;
        }
        Ok(())
    }

    /// Returns true when this new name may reuse an inode another name holds.
    pub(super) fn register_transfer(&mut self, key: HardlinkKey, mut member: HLinkMember, may_follow: bool) -> io::Result<bool> {
        if member.elsewhere.as_ref().is_some_and(|path| **path == under(&self.dest, &member.rel)) {
            member.elsewhere = None;
        }
        let group = if self.groups.contains_key(&key) {
            0
        } else {
            std::mem::size_of::<(HLinkGroup, HardlinkKey)>() + key.target.capacity()
        };
        let bytes = std::mem::size_of::<HLinkMember>()
            + member.rel.capacity()
            + member.source.capacity()
            + member.elsewhere.as_ref().map_or(0, |path| std::mem::size_of::<PathBuf>() + path.capacity())
            + group;
        if self.bytes + bytes > MAX_HARDLINK_BYTES {
            return protocol::bad("protocol error: hard-link table exceeds its memory limit");
        }
        self.bytes += bytes;
        let group = self.groups.entry(key).or_default();
        let follows = may_follow && group.leader.is_some();
        member.follower = follows;
        group.leader.get_or_insert(group.members.len());
        group.members.push(member);
        Ok(follows)
    }

    pub(super) fn defer_event(&mut self, key: &HardlinkKey, rel: &[u8], mut event: OutputEvent) -> io::Result<()> {
        fn event_bytes(event: &OutputEvent) -> usize {
            std::mem::size_of::<OutputEvent>()
                + event.code.capacity()
                + event.path.capacity()
                + event.source.capacity()
                + event.target.capacity()
        }
        if let Some(member) = self.groups.get_mut(key).and_then(|group| group.members.iter_mut().rev().find(|m| m.rel == rel)) {
            if event.path == member.rel {
                event.path = Vec::new();
            }
            if event.source == member.source {
                event.source = Vec::new();
            }
            let bytes = self.bytes - member.event.as_deref().map_or(0, event_bytes) + event_bytes(&event);
            if bytes > MAX_HARDLINK_BYTES {
                return protocol::bad("protocol error: hard-link table exceeds its memory limit");
            }
            self.bytes = bytes;
            member.event = Some(Box::new(event));
            member.quiet = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[test]
    fn a_link_takes_a_new_name_and_replaces_an_old_one() {
        let root = tempfile::tempdir().unwrap();
        let [source, new, old] = ["source", "new", "old"].map(|name| root.path().join(name));
        fs::write(&source, "data").unwrap();
        fs::write(&old, "other").unwrap();
        for target in [&new, &old, &old] {
            publish_hardlink(&source, target, &Options::default()).unwrap();
            assert!(same_inode(&source, target), "{}", target.display());
        }
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 3, "no temporary name is left");
        assert!(publish_hardlink(&root.path().join("missing"), &new, &Options::default()).is_err());
        assert_eq!(fs::read(&new).unwrap(), b"data");
    }

    #[test]
    fn a_full_table_rejects_new_members_without_changing_state() {
        let mut links = HardLinks::new(true, Path::new("dest"));
        links.bytes = MAX_HARDLINK_BYTES;
        let key = HardlinkKey { dev: 1, ino: 2, kind: T_REG, target: Vec::new() };
        let member = HLinkMember {
            rel: b"name".to_vec(),
            elsewhere: None,
            source: Vec::new(),
            kind: T_REG,
            size: 0,
            existed: false,
            before_inode: None,
            alternate: None,
            held: false,
            omitted: false,
            quiet: false,
            compared: false,
            follower: false,
            event: None,
            removal: None,
        };
        let error = links.register_ready(key, member).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(links.bytes, MAX_HARDLINK_BYTES);
        assert!(links.groups.is_empty());
    }

    #[test]
    fn a_name_is_stored_once_and_its_path_and_event_come_back_whole() {
        let mut links = HardLinks::new(true, Path::new("dest"));
        let key = HardlinkKey { dev: 1, ino: 2, kind: T_REG, target: Vec::new() };
        let member = |rel: &str, path: &str| HLinkMember {
            rel: rel.into(),
            elsewhere: Some(Box::new(path.into())),
            source: b"from".to_vec(),
            kind: T_REG,
            size: 0,
            existed: false,
            before_inode: None,
            alternate: None,
            held: false,
            omitted: false,
            quiet: false,
            compared: false,
            follower: false,
            event: None,
            removal: None,
        };
        links.register_ready(key.clone(), member("sub/a", "dest/sub/a")).unwrap();
        links.register_ready(key.clone(), member("b", "other/c")).unwrap();
        for (path, source) in [("sub/a", "from"), ("b", "elsewhere")] {
            let event = OutputEvent { code: b">f".to_vec(), path: path.into(), source: source.into(), ..Default::default() };
            links.defer_event(&key, path.as_bytes(), event.clone()).unwrap();
            let held = links.groups[&key].members.iter().find(|member| member.rel == path.as_bytes()).unwrap();
            assert_eq!(held.event(), Some(event));
            assert!(held.event.as_ref().unwrap().path.is_empty());
        }
        let members = &links.groups[&key].members;
        assert!(members[0].elsewhere.is_none());
        assert_eq!(members[0].path(&links.dest), Path::new("dest/sub/a"));
        assert_eq!(members[1].path(&links.dest), Path::new("other/c"));
        assert!(std::mem::size_of::<HLinkMember>() <= 128);
    }
}

pub(super) fn hardlink_member(entry: &EntryMeta, rel: &[u8], path: &Path, before: Option<&super::file::Stat>) -> HLinkMember {
    let existed = before.map(|m| m.kind() == entry.kind).unwrap_or(false);
    HLinkMember {
        rel: rel.to_vec(),
        elsewhere: Some(Box::new(path.to_path_buf())),
        source: entry.output_source.clone(),
        kind: entry.kind,
        size: entry.attrs.size,
        existed,
        before_inode: if existed { before.map(|m| (m.dev(), m.ino())) } else { None },
        alternate: None,
        held: false,
        omitted: false,
        quiet: false,
        compared: false,
        follower: false,
        event: None,
        removal: None,
    }
}

impl HLinkMember {
    /// What linking it would change, should another name's data take its place.
    pub(super) fn would_change(&mut self, event: OutputEvent) {
        (self.event, self.quiet) = (Some(Box::new(event)), true);
    }

    pub(super) fn found_in_alternate(&mut self, inode: Option<(u64, u64)>, compared: bool) {
        (self.alternate, self.held, self.compared) = (inode.map(Box::new), true, compared);
    }

    /// Whether both were linked to one inode of an alternate directory.
    fn shares_alternate(&self, other: &Self) -> bool {
        self.alternate.is_some() && self.alternate == other.alternate
    }
}

pub(super) fn hardlink_dir(rel: &[u8]) -> &[u8] {
    match rel.iter().rposition(|&byte| byte == b'/') {
        Some(slash) => &rel[..slash],
        None => &[],
    }
}

/// Directories' order, rsync's: as if each name ended in a slash (`a-b` before `a`).
fn compare_dirs(left: &[u8], right: &[u8]) -> std::cmp::Ordering {
    let with_slash = |dir: &[u8]| dir.iter().copied().chain((!dir.is_empty()).then_some(b'/')).collect::<Vec<u8>>();
    if left == right {
        return std::cmp::Ordering::Equal;
    }
    with_slash(left).cmp(&with_slash(right))
}

pub(super) fn kind_letter(kind: u8) -> u8 {
    match kind {
        T_REG => b'f',
        T_LNK => b'L',
        T_CHR | T_BLK => b'D',
        _ => b'S',
    }
}

fn linked_event(member: &HLinkMember, anchor: &HLinkMember, already: bool, symlink_target: &[u8]) -> OutputEvent {
    let mut event = member.event.as_deref().cloned().unwrap_or_default();
    event.path = member.rel.clone();
    event.source = member.source.clone();
    event.kind = member.kind;
    event.size = member.size;
    if already {
        event.code = b"hf         ".to_vec();
        event.target = symlink_target.to_vec();
        event.hardlink_target = false;
    } else {
        event.target = anchor.rel.clone();
        event.hardlink_target = true;
        if !member.existed && !member.compared {
            event.code = b"hf+++++++++".to_vec();
        } else if event.code.is_empty() {
            event.code = b".f         ".to_vec();
        } else if member.kind == T_REG && event.code.get(2) == Some(&b'c') {
            // Nothing of its own was sent, so -c found nothing out.
            event.code[2] = b'.';
        }
    }
    if event.code.len() >= 2 {
        event.code[0] = b'h';
        event.code[1] = kind_letter(member.kind);
    }
    event
}

/// A dry run's already linked alias, with its own planned changes (`linked_event`'s
/// `already && dry_run` case).
fn preview_event(member: &HLinkMember, symlink_target: &[u8]) -> OutputEvent {
    let mut event = member.event.as_deref().cloned().unwrap_or_default();
    event.path = member.rel.clone();
    event.source = member.source.clone();
    event.kind = member.kind;
    event.size = member.size;
    event.target = symlink_target.to_vec();
    event.hardlink_target = false;
    if event.code.len() >= 2 {
        event.code[0] = b'h';
        event.code[1] = kind_letter(member.kind);
    }
    event
}

pub(super) fn same_inode(left: &Path, right: &Path) -> bool {
    match (fs::symlink_metadata(left), fs::symlink_metadata(right)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

/// Make `target` a link to `source`, replacing what is there. A new name is linked directly,
/// which leaves nothing half made and takes half as long as a temporary name and a rename.
/// With `--trash` what it replaces is kept.
pub(super) fn publish_hardlink(source: &Path, target: &Path, opts: &Options) -> io::Result<()> {
    if opts.trash.is_some() && fs::symlink_metadata(target).is_err() {
        super::file::note_added(opts, target, false)?;
    }
    match fs::hard_link(source, target) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        result => return result,
    }
    if same_inode(source, target) {
        return Ok(());
    }
    static ATTEMPT: AtomicU64 = AtomicU64::new(0);
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    for _ in 0..100 {
        let temp = parent.join(format!(".xsync-hardlink-{}-{}", std::process::id(), ATTEMPT.fetch_add(1, Ordering::Relaxed)));
        match fs::hard_link(source, &temp) {
            Ok(()) => {
                let result = super::file::keep_replaced(opts, target).and_then(|()| fs::rename(&temp, target));
                if result.is_err() {
                    let _ = fs::remove_file(&temp);
                }
                return result;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "cannot create a temporary hard link"))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_hardlinks<W: Write + Send + 'static>(
    hardlinks: &mut HardLinks,
    output: &mut FrameOut<W>,
    features: u64,
    opts: &Options,
    created_files: &mut u64,
    mut local_output: Option<&mut Output>,
    say_refused: &dyn Fn(&Path, io::Error),
) -> io::Result<()> {
    // Whether `target` is linked now. One name refused leaves the others.
    let link = |source: &Path, target: &Path| match publish_hardlink(source, target, opts) {
        Err(error) if refused(&error) => {
            say_refused(target, error);
            Ok(false)
        }
        linked => linked.map(|()| true).map_err(|error| write_error(target, error)),
    };
    let groups = std::mem::take(&mut hardlinks.groups);
    hardlinks.bytes = 0;
    let dest = std::mem::take(&mut hardlinks.dest);
    for (key, mut group) in groups {
        if group.members.is_empty() {
            continue;
        }
        // `hardlink_finalize` sorts by parent directory then relative name. A
        // regular group's first choice is its last member; an existing name wins.
        let mut order: Vec<usize> = (0..group.members.len()).collect();
        order.sort_by(|&left, &right| {
            let a = &group.members[left];
            let b = &group.members[right];
            compare_dirs(hardlink_dir(&a.rel), hardlink_dir(&b.rel)).then_with(|| a.rel.cmp(&b.rel))
        });
        let mut left = std::collections::HashSet::new();
        // The data comes from this name or a later one. What --compare-dest left out of a
        // directory before that one's stays out, as in rsync.
        let Some(supplier) = order.iter().find(|&&index| !group.members[index].omitted) else { continue };
        // rsync goes back to it when it has the whole list from the start.
        let whole_list = opts.delete_before || opts.delete_after || opts.delay_updates || opts.prune_empty;
        let from = hardlink_dir(&group.members[*supplier].rel).to_vec();
        order.retain(|&index| {
            let member = &group.members[index];
            let stays = !member.omitted || whole_list || compare_dirs(hardlink_dir(&member.rel), &from).is_ge();
            if !stays {
                left.insert(index);
            }
            stays
        });
        let mut anchor_index = order[0];
        if group.members[anchor_index].kind == T_REG {
            anchor_index = *order.iter().rfind(|&&index| !group.members[index].omitted).unwrap();
        }
        // As in rsync, what an alternate directory had counts as existing.
        for &index in &order {
            let member = &group.members[index];
            if !member.omitted && (member.existed || member.held) {
                anchor_index = index;
                break;
            }
        }
        // A dry run follows no member (`hardlink_follow`), so every name would exist: it
        // existed or was counted as transferred. Only the reporting below remains, and it
        // counts nothing, since the generator already counted every transfer.
        let would_exist =
            |group: &HLinkGroup, index: usize| opts.dry_run || fs::symlink_metadata(group.members[index].path(&dest)).is_ok();
        let mut failed = None;
        if !would_exist(&group, anchor_index) {
            // The name reported as transferred may be an alias. Link the name
            // that holds the data into it first, as hardlink_finalize does.
            let holder_index = group
                .leader
                .filter(|&i| would_exist(&group, i))
                .or_else(|| order.iter().copied().find(|&i| would_exist(&group, i)));
            let Some(holder_index) = holder_index else {
                if group.members.len() > 1 {
                    eprintln!(
                        "xs: cannot link \"{}\": its data was not transferred",
                        String::from_utf8_lossy(&group.members[0].rel)
                    );
                }
                continue;
            };
            if holder_index != anchor_index {
                let holder_path = group.members[holder_index].path(&dest);
                let holder_event = group.members[holder_index].event();
                if link(&holder_path, &group.members[anchor_index].path(&dest))? {
                    if !group.members[anchor_index].existed {
                        *created_files += 1;
                    }
                    if let Some(mut event) = holder_event {
                        event.path = group.members[anchor_index].rel.clone();
                        event.source = group.members[anchor_index].source.clone();
                        group.members[anchor_index].event = Some(Box::new(event));
                    }
                } else {
                    failed = Some(std::mem::replace(&mut anchor_index, holder_index));
                }
            }
        }
        let anchor = group.members[anchor_index].clone();
        let anchor_path = anchor.path(&dest);
        if let Some(event) = anchor.event().filter(|_| !anchor.quiet) {
            report_event(output, local_output.as_deref_mut(), features, opts, event)?;
        }
        for (index, member) in group.members.iter().enumerate() {
            if index == anchor_index || Some(index) == failed || left.contains(&index) {
                continue;
            }
            // A dry run writes no anchor, so an original alias counts as already linked
            // unless it was itself to be transferred (`hardlink_finalize`).
            let transferred = member.event.as_ref().is_some_and(|event| matches!(event.code.first(), Some(b'>' | b'<')));
            let already = if opts.dry_run {
                (member.existed && anchor.existed && member.before_inode == anchor.before_inode && !transferred)
                    || member.shares_alternate(&anchor)
            } else {
                same_inode(&anchor_path, &member.path(&dest))
            };
            if !already && !opts.dry_run {
                if !link(&anchor_path, &member.path(&dest))? {
                    continue;
                }
                if !member.existed {
                    *created_files += 1;
                }
            }
            let original = member.existed && anchor.existed && member.before_inode == anchor.before_inode
                || member.shares_alternate(&anchor);
            let already_output = original && already;
            // An already linked alias's planned attribute changes are still previewed.
            let preview = opts.dry_run
                && already_output
                && member.event.as_ref().is_some_and(|event| event.code.iter().skip(2).any(|&c| c != b'.' && c != b' '));
            if !already_output || preview || opts.output_unchanged {
                let event = if preview {
                    preview_event(member, &key.target)
                } else {
                    linked_event(member, &anchor, already_output, &key.target)
                };
                report_event(output, local_output.as_deref_mut(), features, opts, event)?;
            }
        }
        // A follower got no data of its own: it is in place once it shares the anchor's.
        if !opts.dry_run {
            for member in &group.members {
                if let (true, Some(removal)) = (member.follower, member.removal) {
                    if same_inode(&anchor_path, &member.path(&dest)) {
                        hardlinks.linked.push(removal);
                    }
                }
            }
        }
    }
    Ok(())
}
