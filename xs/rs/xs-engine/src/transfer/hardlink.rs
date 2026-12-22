//! Receiver-side hard links: group source inodes, elect an anchor that holds the
//! data, publish aliases as links, and itemize them as `src/hardlink.cpp` does.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use xs_wire::OutputEvent;

use crate::output::Output;
use crate::protocol::{self, feature, EntryMeta, HardlinkKey, Options, T_REG};

use super::event::{kind_letter, report_event};
use super::outbox::FrameOut;

const MAX_HARDLINK_BYTES: usize = 128 << 20;

#[derive(Clone, Debug)]
pub(super) struct HLinkMember {
    rel: Vec<u8>,
    path: PathBuf,
    source: Vec<u8>,
    kind: u8,
    size: i64,
    pub(super) existed: bool,
    before_inode: Option<(u64, u64)>,
    /// `-b`: what was there, as it was.
    before: Option<super::file::Stat>,
    /// `--link-dest`: the inode in the alternate directory that this name was linked to.
    alternate: Option<(u64, u64)>,
    /// An alternate directory had its data, which is in place by now.
    held: bool,
    /// Its own data was asked for: --inplace writes that into the file from before, and keeps
    /// what was there itself.
    sent: bool,
    /// `--compare-dest` has it, so it is made only if another name of the group is.
    omitted: bool,
    /// Its event is for when it is linked to another name; by itself it has nothing to say.
    quiet: bool,
    /// `--copy-dest`, `--compare-dest`: it is reported as a change from what was found there.
    compared: bool,
    follower: bool,
    event: Option<OutputEvent>,
    /// `--remove-source-files`: its listing id and index, confirmed once it is linked.
    pub(super) removal: Option<(u32, u32)>,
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
    groups: BTreeMap<HardlinkKey, HLinkGroup>,
    bytes: usize,
    /// Followers linked by `finalize_hardlinks`, for `--remove-source-files`.
    pub(super) linked: Vec<(u32, u32)>,
}

impl HardLinks {
    pub(super)     fn new(enabled: bool) -> Self {
        Self { enabled, groups: BTreeMap::new(), bytes: 0, linked: Vec::new() }
    }

    pub(super)     fn key(entry: &EntryMeta, features: u64) -> Option<HardlinkKey> {
        if features & feature::HLINK == 0 {
            return None;
        }
        entry.attrs.hardlink_key(entry.kind, &entry.link)
    }

    pub(super) fn register_ready(&mut self, key: HardlinkKey, member: HLinkMember) -> io::Result<()> {
        self.register(key, member, false).map(|_| ())
    }

    /// A name that `--compare-dest` leaves out.
    pub(super) fn register_omitted(&mut self, key: HardlinkKey, mut member: HLinkMember) -> io::Result<()> {
        member.omitted = true;
        self.register_without_data(key, member)
    }

    fn register_without_data(&mut self, key: HardlinkKey, member: HLinkMember) -> io::Result<()> {
        let leader = self.groups.get(&key).and_then(|group| group.leader);
        self.register(key.clone(), member, false)?;
        // It has none of the source's data.
        if let Some(group) = self.groups.get_mut(&key) {
            group.leader = leader;
        }
        Ok(())
    }

    pub(super) fn register_transfer(&mut self, key: HardlinkKey, mut member: HLinkMember, may_follow: bool) -> io::Result<bool> {
        member.sent = true;
        self.register(key, member, may_follow)
    }

    /// Returns true when this new name may reuse an inode another name holds.
    fn register(&mut self, key: HardlinkKey, mut member: HLinkMember, may_follow: bool) -> io::Result<bool> {
        // Charge every member for a potential group as well as its retained paths.
        let bytes = std::mem::size_of::<(HLinkMember, HLinkGroup, HardlinkKey)>()
            + member.rel.capacity()
            + member.path.capacity()
            + member.source.capacity()
            + key.target.capacity();
        if self.bytes + bytes > MAX_HARDLINK_BYTES {
            return protocol::bad("protocol error: hard-link table exceeds its memory limit");
        }
        self.bytes += bytes;
        let group = self.groups.entry(key).or_default();
        let follows = may_follow && group.leader.is_some();
        member.follower = follows;
        member.sent &= !follows;
        group.leader.get_or_insert(group.members.len());
        group.members.push(member);
        Ok(follows)
    }

    pub(super) fn defer_event(&mut self, key: &HardlinkKey, rel: &[u8], event: OutputEvent) -> io::Result<()> {
        fn event_bytes(event: &OutputEvent) -> usize {
            event.code.capacity() + event.path.capacity() + event.source.capacity() + event.target.capacity()
        }
        if let Some(member) = self.groups.get_mut(key).and_then(|group| group.members.iter_mut().find(|m| m.rel == rel)) {
            let bytes = self.bytes - member.event.as_ref().map_or(0, event_bytes) + event_bytes(&event);
            if bytes > MAX_HARDLINK_BYTES {
                return protocol::bad("protocol error: hard-link table exceeds its memory limit");
            }
            self.bytes = bytes;
            member.event = Some(event);
            member.quiet = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[test]
    fn a_full_table_rejects_new_members_without_changing_state() {
        let mut links = HardLinks::new(true);
        links.bytes = MAX_HARDLINK_BYTES;
        let key = HardlinkKey { dev: 1, ino: 2, kind: T_REG, target: Vec::new() };
        let member = HLinkMember {
            rel: b"name".to_vec(), path: PathBuf::from("name"), source: Vec::new(), kind: T_REG,
            size: 0, existed: false, before_inode: None, before: None, alternate: None, held: false, sent: false, omitted: false, quiet: false, compared: false, follower: false, event: None, removal: None,
        };
        let error = links.register_ready(key, member).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(links.bytes, MAX_HARDLINK_BYTES);
        assert!(links.groups.is_empty());
    }
}

pub(super) fn hardlink_member(entry: &EntryMeta, rel: &[u8], path: &Path, before: Option<&super::file::Stat>) -> HLinkMember {
    let existed = before.map(|m| m.kind() == entry.kind).unwrap_or(false);
    HLinkMember {
        rel: rel.to_vec(),
        path: path.to_path_buf(),
        source: entry.output_source.clone(),
        kind: entry.kind,
        size: entry.attrs.size,
        existed,
        before_inode: if existed { before.map(|m| (m.dev(), m.ino())) } else { None },
        before: before.filter(|m| existed && m.is_file()).cloned(),
        alternate: None,
        held: false,
        sent: false,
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
        (self.event, self.quiet) = (Some(event), true);
    }

    fn supplies(&self) -> bool {
        !self.omitted
    }

    pub(super) fn found_in_alternate(&mut self, inode: Option<(u64, u64)>, compared: bool) {
        (self.alternate, self.held, self.compared) = (inode, true, compared);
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

fn linked_event(member: &HLinkMember, anchor: &HLinkMember, already: bool, symlink_target: &[u8]) -> OutputEvent {
    let mut event = member.event.clone().unwrap_or_default();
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
    let mut event = member.event.clone().unwrap_or_default();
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

pub(super) fn publish_hardlink(source: &Path, target: &Path) -> io::Result<()> {
    if same_inode(source, target) {
        return Ok(());
    }
    static ATTEMPT: AtomicU64 = AtomicU64::new(0);
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    for _ in 0..100 {
        let temp = parent.join(format!(".xsync-hardlink-{}-{}", std::process::id(), ATTEMPT.fetch_add(1, Ordering::Relaxed)));
        match fs::hard_link(source, &temp) {
            Ok(()) => {
                let result = fs::rename(&temp, target);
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

/// [`publish_hardlink`], whose failure is that name's alone. False when it failed.
/// With `-b` a file it replaces is kept, if it is still the one from before this run.
fn link_or_report(opts: &Options, source: &Path, target: &Path, before: Option<&super::file::Stat>) -> io::Result<bool> {
    let replaced = before.filter(|before| {
        opts.backup
            && !same_inode(source, target)
            && fs::symlink_metadata(target).is_ok_and(|there| (there.dev(), there.ino()) == (before.dev(), before.ino()))
    });
    let kept = replaced.map_or(Ok(()), |before| super::file::keep_as(opts, target, before));
    match kept.and_then(|()| publish_hardlink(source, target)) {
        Ok(()) => Ok(true),
        Err(error) if crate::attributes::one_name(&error) => {
            crate::attributes::call_failed("link", target, &error);
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_hardlinks<W: Write + Send + 'static>(
    hardlinks: &mut HardLinks,
    output: &mut FrameOut<W>,
    features: u64,
    opts: &Options,
    created_files: &mut u64,
    mut local_output: Option<&mut Output>,
) -> io::Result<()> {
    let groups = std::mem::take(&mut hardlinks.groups);
    hardlinks.bytes = 0;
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
        let Some(supplier) = order.iter().find(|&&index| group.members[index].supplies()) else { continue };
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
            anchor_index = *order.iter().rfind(|&&index| group.members[index].supplies()).unwrap();
        }
        // As in rsync, what an alternate directory had counts as existing.
        for &index in &order {
            if group.members[index].supplies() && (group.members[index].existed || group.members[index].held) {
                anchor_index = index;
                break;
            }
        }
        // A dry run follows no member (`hardlink_follow`), so every name would exist: it
        // existed or was counted as transferred. Only the reporting below remains, and it
        // counts nothing, since the generator already counted every transfer.
        let would_exist =
            |group: &HLinkGroup, index: usize| opts.dry_run || fs::symlink_metadata(&group.members[index].path).is_ok();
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
                        "xs-rs: cannot link \"{}\": its data was not transferred",
                        String::from_utf8_lossy(&group.members[0].rel)
                    );
                }
                continue;
            };
            if holder_index != anchor_index {
                let holder_path = group.members[holder_index].path.clone();
                let holder_event = group.members[holder_index].event.clone();
                if !link_or_report(opts, &holder_path, &group.members[anchor_index].path, None)? {
                    continue;
                }
                if !group.members[anchor_index].existed {
                    *created_files += 1;
                }
                if let Some(mut event) = holder_event {
                    event.path = group.members[anchor_index].rel.clone();
                    event.source = group.members[anchor_index].source.clone();
                    group.members[anchor_index].event = Some(event);
                }
            }
        }
        // Names of one inode change together, and whichever was looked at first says how: that
        // is told of the anchor.
        if group.members[anchor_index].existed {
            let says = |event: &OutputEvent| event.code.iter().skip(2).any(|&c| c != b'.' && c != b' ');
            if !group.members[anchor_index].event.as_ref().is_some_and(says) {
                let inode = group.members[anchor_index].before_inode;
                let told = order.iter().map(|&index| &group.members[index]).find(|member| {
                    member.existed
                        && member.before_inode == inode
                        && member.event.as_ref().is_some_and(|event| event.code[0] == b'.' && says(event))
                });
                if let Some(mut event) = told.and_then(|member| member.event.clone()) {
                    event.path = group.members[anchor_index].rel.clone();
                    event.source = group.members[anchor_index].source.clone();
                    group.members[anchor_index].event = Some(event);
                }
            }
        }
        let anchor = group.members[anchor_index].clone();
        if let Some(event) = anchor.event.clone().filter(|_| !anchor.quiet) {
            report_event(output, local_output.as_deref_mut(), features, opts, event)?;
        }
        for (index, member) in group.members.iter().enumerate() {
            if index == anchor_index || left.contains(&index) {
                continue;
            }
            // A dry run writes no anchor, so an original alias counts as already linked
            // unless it was itself to be transferred (`hardlink_finalize`).
            let transferred = member.event.as_ref().is_some_and(|event| matches!(event.code.first(), Some(b'>' | b'<')));
            let already = if opts.dry_run {
                (member.existed && anchor.existed && member.before_inode == anchor.before_inode && !transferred)
                    || member.alternate.is_some() && member.alternate == anchor.alternate
            } else {
                same_inode(&anchor.path, &member.path)
            };
            if !already && !opts.dry_run {
                if !link_or_report(
                    opts,
                    &anchor.path,
                    &member.path,
                    member.before.as_ref().filter(|_| !(member.sent && opts.inplace)),
                )? {
                    continue;
                }
                if !member.existed {
                    *created_files += 1;
                }
            }
            let original = member.existed && anchor.existed && member.before_inode == anchor.before_inode
                || member.alternate.is_some() && member.alternate == anchor.alternate;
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
                    if same_inode(&anchor.path, &member.path) {
                        hardlinks.linked.push(removal);
                    }
                }
            }
        }
    }
    Ok(())
}
