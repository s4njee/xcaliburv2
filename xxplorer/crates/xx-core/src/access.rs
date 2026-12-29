//! The permissions doctor (`docs/research.md` idea 29): when something says "Permission denied",
//! find out why, in words, and the fix when there is a safe one.
//!
//! It replays what the kernel checks, in order: every folder on the way must let this user in
//! (`x`); then the item itself must allow what was asked (mode bits, or a POSIX access list
//! with its mask); the filesystem must be writable for changes; an immutable or append-only
//! attribute stops changes even for the owner; a sticky folder lets only an item's owner
//! remove it. When all of that allows the access, the reason is outside the file: a network
//! server's own rules, or a security module (SELinux, AppArmor). Headless and read-only: it
//! only looks (`lstat`, xattrs, `statx`, `statvfs`).

#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// What was being done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// Show a folder's contents.
    List,
    /// Read a file.
    Read,
    /// Change a file's contents.
    Write,
    /// Make something new in a folder (the target is the folder).
    Create,
    /// Delete, move away or rename an item.
    Remove,
}

/// Read, write, execute (search, for a folder).
const R: u32 = 4;
const W: u32 = 2;
const X: u32 = 1;

/// Who is asking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub uid: u32,
    /// The primary group and the supplementary ones.
    pub groups: Vec<u32>,
}

impl User {
    /// Windows' accounts have no such numbers, and nothing is decided by them there.
    #[cfg(windows)]
    pub fn current() -> Self {
        Self {
            uid: 0,
            groups: Vec::new(),
        }
    }

    /// This process's user.
    #[cfg(unix)]
    pub fn current() -> Self {
        let uid = rustix::process::getuid().as_raw();
        let mut groups = vec![rustix::process::getgid().as_raw()];
        groups.extend(
            rustix::process::getgroups()
                .unwrap_or_default()
                .into_iter()
                .map(|g| g.as_raw()),
        );
        groups.sort_unstable();
        groups.dedup();
        Self { uid, groups }
    }
}

/// A POSIX access list (`system.posix_acl_access`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Acl {
    /// Named users and their permissions.
    pub users: Vec<(u32, u32)>,
    /// Named groups.
    pub groups: Vec<(u32, u32)>,
    /// The owning group's own entry (the mode's group bits show the mask instead).
    pub owning_group: Option<u32>,
    pub mask: Option<u32>,
}

impl Acl {
    /// The kernel's xattr form: a version-2 header, then (tag u16, perm u16, id u32) entries.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let (head, entries) = bytes.split_first_chunk::<4>()?;
        if u32::from_le_bytes(*head) != 2 || !entries.len().is_multiple_of(8) {
            return None;
        }
        let mut acl = Acl::default();
        for e in entries.as_chunks::<8>().0 {
            let tag = u16::from_le_bytes([e[0], e[1]]);
            let perm = u32::from(u16::from_le_bytes([e[2], e[3]])) & 7;
            let id = u32::from_le_bytes([e[4], e[5], e[6], e[7]]);
            match tag {
                0x02 => acl.users.push((id, perm)),
                0x04 => acl.owning_group = Some(perm),
                0x08 => acl.groups.push((id, perm)),
                0x10 => acl.mask = Some(perm),
                _ => {} // owner, owning group, other: the mode bits hold them
            }
        }
        Some(acl)
    }
}

/// One item as the check sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub path: PathBuf,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub acl: Option<Acl>,
    pub immutable: bool,
    pub append_only: bool,
    /// The Mac's System Integrity Protection.
    pub protection: Option<Protection>,
}

/// How macOS keeps everyone, administrators included, from changing something (MAC-F9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protection {
    /// It and what is in it.
    System,
    /// It stays where it is, but its contents can change, such as /Applications.
    Place,
    /// It is on the sealed volume that holds macOS.
    Sealed,
}

impl Node {
    /// Windows has no such numbers, so this refuses nothing. `access_windows.rs` explains a
    /// refusal there.
    #[cfg(windows)]
    fn read(path: &Path) -> std::io::Result<Self> {
        let folder = std::fs::symlink_metadata(path)?.is_dir();
        Ok(Self {
            path: path.to_owned(),
            mode: if folder { 0o040_777 } else { 0o100_777 },
            uid: 0,
            gid: 0,
            acl: None,
            immutable: false,
            append_only: false,
            protection: None,
        })
    }

    #[cfg(unix)]
    fn read(path: &Path) -> std::io::Result<Self> {
        let meta = std::fs::symlink_metadata(path)?;
        #[cfg(target_os = "linux")]
        let (acl, immutable, append_only) = linux_node_details(path);
        #[cfg(target_os = "linux")]
        let protection = None;
        #[cfg(target_os = "macos")]
        let (acl, immutable, append_only, protection) = {
            use std::os::macos::fs::MetadataExt as _;
            const SF_RESTRICTED: u32 = 0x0008_0000;
            const SF_NOUNLINK: u32 = 0x0010_0000;
            let flags = meta.st_flags();
            (
                None,
                flags & (libc::UF_IMMUTABLE | libc::SF_IMMUTABLE) != 0,
                flags & (libc::UF_APPEND | libc::SF_APPEND) != 0,
                if flags & SF_RESTRICTED != 0 {
                    Some(Protection::System)
                } else {
                    (flags & SF_NOUNLINK != 0).then_some(Protection::Place)
                },
            )
        };
        Ok(Self {
            path: path.to_owned(),
            mode: meta.mode(),
            uid: meta.uid(),
            gid: meta.gid(),
            acl,
            immutable,
            append_only,
            protection,
        })
    }

    pub fn is_dir(&self) -> bool {
        self.mode & 0o170000 == 0o040000
    }
}

#[cfg(target_os = "linux")]
fn linux_node_details(path: &Path) -> (Option<Acl>, bool, bool) {
    let mut buf = vec![0u8; 4096];
    let acl = rustix::fs::lgetxattr(path, "system.posix_acl_access", &mut buf[..])
        .ok()
        .and_then(|n| Acl::parse(&buf[..n]));
    let (immutable, append_only) = rustix::fs::statx(
        rustix::fs::CWD,
        path,
        rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        rustix::fs::StatxFlags::BASIC_STATS,
    )
    .map(|s| {
        use rustix::fs::StatxAttributes as A;
        let on = s.stx_attributes & s.stx_attributes_mask;
        (on.contains(A::IMMUTABLE), on.contains(A::APPEND))
    })
    .unwrap_or_default();
    (acl, immutable, append_only)
}

/// Which part of the permissions applied to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Class {
    /// The user owns it.
    Owner,
    /// An access-list entry names the user.
    NamedUser,
    /// The owning group or an access-list group entry, and which groups those were.
    Group(Vec<u32>),
    Other,
}

/// What `class` allows (`allowed`) out of `wanted`, and whether an access-list mask took
/// away bits its entry gave.
fn evaluate(node: &Node, user: &User, wanted: u32) -> (Class, u32, bool) {
    let owner = (node.mode >> 6) & 7;
    let group = (node.mode >> 3) & 7;
    let other = node.mode & 7;
    if user.uid == node.uid {
        return (Class::Owner, owner, false);
    }
    // With an access list the mode's group bits are its mask.
    let mask = node.acl.as_ref().map(|acl| acl.mask.unwrap_or(group));
    let masked = |perm: u32| {
        (
            perm & mask.unwrap_or(7),
            mask.is_some_and(|m| perm & !m != 0),
        )
    };
    if let Some(&(_, perm)) = node
        .acl
        .as_ref()
        .and_then(|acl| acl.users.iter().find(|(id, _)| *id == user.uid))
    {
        let (allowed, cut) = masked(perm);
        return (Class::NamedUser, allowed, cut);
    }
    // The owning group: with an access list, its own entry (the mode's group bits are then the
    // mask); without one, the group bits.
    let owning = match &node.acl {
        Some(acl) => acl.owning_group.unwrap_or(group),
        None => group,
    };
    let mut matched = Vec::new();
    let mut best: Option<(u32, bool)> = None;
    let mut consider = |gid: u32, perm: u32, matched: &mut Vec<u32>| {
        matched.push(gid);
        let (allowed, cut) = masked(perm);
        // The kernel grants when any matching group entry holds every wanted bit.
        let better = match best {
            None => true,
            Some((have, _)) => allowed & wanted == wanted && have & wanted != wanted,
        };
        if better {
            best = Some((allowed, cut));
        }
    };
    if user.groups.contains(&node.gid) {
        consider(node.gid, owning, &mut matched);
    }
    if let Some(acl) = &node.acl {
        for &(gid, perm) in &acl.groups {
            if user.groups.contains(&gid) {
                consider(gid, perm, &mut matched);
            }
        }
    }
    if let Some((allowed, cut)) = best {
        return (Class::Group(matched), allowed, cut);
    }
    (Class::Other, other, false)
}

/// Why the access is refused, most specific first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// A folder on the way, or the item, doesn't give the user `missing` (r/w/x bits).
    Mode {
        node: Node,
        class: Class,
        missing: u32,
        /// An access-list mask took the bits away.
        masked: bool,
        /// The item is a folder on the way to the target (so `x` means "go in").
        on_the_way: bool,
    },
    /// The filesystem is mounted read-only.
    ReadOnly { mount: PathBuf, fstype: String },
    /// A FAT, exFAT or NTFS drive: permissions come from its mount options, not the files.
    MountOptions { mount: PathBuf, fstype: String },
    /// `chattr +i` or `+a`.
    Immutable { node: Node, append_only: bool },
    /// A sticky folder: only an item's owner (or the folder's) may remove it.
    Sticky { folder: Node, item: Node },
    /// macOS allows no one to change `node`.
    Protected { node: Node, by: Protection },
    /// Something on the way doesn't exist.
    Missing { path: PathBuf },
    /// The permissions allow it; a network server decides for itself.
    Remote { fstype: String },
    /// The permissions allow it, and a security module is enforcing.
    SecurityModule { name: String, label: Option<String> },
    /// Windows was asked, and refused.
    Windows { path: PathBuf, why: WindowsReason },
    /// Nothing found that refuses it now.
    Allowed,
}

/// What stops an access on Windows (WIN-V06).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowsReason {
    /// Programs have it open: the ones that are known, by name.
    InUse(Vec<String>),
    /// Its Read-only attribute is set.
    ReadOnly,
    /// The drive or card takes no changes.
    WriteProtected,
    /// Its permissions leave this out. No owner if even that is hidden.
    Rules {
        owner: Option<String>,
        /// The user may change the permissions.
        yours: bool,
        /// It is Windows' own.
        system: bool,
    },
    /// Controlled folder access is on.
    ControlledFolder,
    /// Encrypted by Windows for another account.
    Encrypted,
    /// BitLocker has locked the drive.
    LockedDrive,
    /// What has it doesn't answer.
    Offline,
    /// The app that supplies the online-only item isn't running.
    CloudProviderStopped,
    /// Windows Security found something in it.
    Infected,
    /// Refused although the permissions allow it, with Windows' own words.
    Unexplained(String),
}

/// What can be done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fix {
    /// The user owns the item: give the owner the missing bits.
    Chmod { path: PathBuf, from: u32, to: u32 },
    /// Windows: clear the Read-only attribute.
    ClearReadOnly(PathBuf),
    /// A command, for an administrator unless the finding says that the user can run it.
    Command(String),
}

/// The finding for one access.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnosis {
    pub target: PathBuf,
    pub need: Need,
    pub reason: Reason,
    pub fix: Option<Fix>,
    /// Every folder from `/` down to the target, as checked: the dialog's chain.
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub node: Node,
    /// Whether this step lets the access through.
    pub ok: bool,
}

/// The mount a path is on: its mount point, filesystem type, and whether it is read-only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub point: PathBuf,
    pub fstype: String,
    pub read_only: bool,
}

/// What the check reads from the system, so tests can stand in for it.
pub trait System {
    fn node(&self, path: &Path) -> std::io::Result<Node>;
    fn mount(&self, path: &Path) -> Option<Mount>;
    /// An enforcing security module, with the item's label when it has one.
    fn security(&self, path: &Path) -> Option<(String, Option<String>)>;
}

/// The running system.
pub struct Live;

impl System for Live {
    fn node(&self, path: &Path) -> std::io::Result<Node> {
        Node::read(path)
    }

    #[cfg(windows)]
    fn mount(&self, path: &Path) -> Option<Mount> {
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return None;
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            return None;
        };
        let letter = char::from(letter).to_ascii_uppercase();
        let volume = (xx_winapi::volumes::drive_letters().into_iter())
            .find(|drive| drive.letter == letter)?
            .volume?;
        Some(Mount {
            point: format!("{letter}:\\").into(),
            fstype: volume.filesystem,
            read_only: volume.read_only,
        })
    }

    #[cfg(target_os = "macos")]
    fn mount(&self, path: &Path) -> Option<Mount> {
        // What is about to be made isn't there yet.
        let there = path.ancestors().find_map(|p| rustix::fs::statfs(p).ok())?;
        let text = |field: &[libc::c_char]| -> Vec<u8> {
            (field.iter().map(|c| *c as u8))
                .take_while(|c| *c != 0)
                .collect()
        };
        Some(Mount {
            point: PathBuf::from(OsStr::from_bytes(&text(&there.f_mntonname))),
            fstype: String::from_utf8_lossy(&text(&there.f_fstypename)).into_owned(),
            read_only: there.f_flags & libc::MNT_RDONLY as u32 != 0,
        })
    }

    #[cfg(target_os = "linux")]
    fn mount(&self, path: &Path) -> Option<Mount> {
        let table = std::fs::read("/proc/self/mounts").ok()?;
        let mut best: Option<Mount> = None;
        for line in table.split(|&b| b == b'\n') {
            let mut fields = line.split(|&b| b == b' ');
            let (Some(_), Some(point), Some(fstype), Some(options)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let point = PathBuf::from(OsStr::from_bytes(&unescape(point)));
            if path.starts_with(&point)
                && best
                    .as_ref()
                    .is_none_or(|b| point.as_os_str().len() >= b.point.as_os_str().len())
            {
                best = Some(Mount {
                    point,
                    fstype: String::from_utf8_lossy(fstype).into_owned(),
                    read_only: options.split(|&b| b == b',').any(|o| o == b"ro"),
                });
            }
        }
        // A mount over a read-write one can still be read-only per superblock.
        if let Some(m) = &mut best
            && let Ok(vfs) = rustix::fs::statvfs(path)
        {
            m.read_only |= vfs.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY);
        }
        best
    }

    #[cfg(not(target_os = "linux"))]
    fn security(&self, _: &Path) -> Option<(String, Option<String>)> {
        None
    }

    #[cfg(target_os = "linux")]
    fn security(&self, path: &Path) -> Option<(String, Option<String>)> {
        let mut buf = vec![0u8; 512];
        let label = |name: &str, buf: &mut Vec<u8>| {
            rustix::fs::lgetxattr(path, name, &mut buf[..])
                .ok()
                .map(|n| {
                    String::from_utf8_lossy(&buf[..n])
                        .trim_end_matches('\0')
                        .to_owned()
                })
        };
        if std::fs::read("/sys/fs/selinux/enforce").is_ok_and(|v| v.starts_with(b"1")) {
            return Some(("SELinux".into(), label("security.selinux", &mut buf)));
        }
        // AppArmor confines programs, not files: only a confined xxplorer matters.
        let profile = std::fs::read_to_string("/proc/self/attr/apparmor/current")
            .or_else(|_| std::fs::read_to_string("/proc/self/attr/current"))
            .unwrap_or_default();
        let profile = profile.trim().trim_end_matches('\0');
        if !profile.is_empty() && profile != "unconfined" && profile.ends_with("(enforce)") {
            return Some(("AppArmor".into(), Some(profile.to_owned())));
        }
        None
    }
}

/// `/proc/mounts` escapes spaces and the like as `\040`.
#[cfg(target_os = "linux")]
fn unescape(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut i = 0;
    while i < field.len() {
        if field[i] == b'\\'
            && let Some(oct) = field.get(i + 1..i + 4)
            && oct.iter().all(|b| (b'0'..=b'7').contains(b))
        {
            out.push(oct.iter().fold(0u8, |n, b| n.wrapping_mul(8) + (b - b'0')));
            i += 4;
        } else {
            out.push(field[i]);
            i += 1;
        }
    }
    out
}

/// Filesystems whose permissions are set when mounting, not per file.
fn mount_owned(fstype: &str) -> bool {
    matches!(
        fstype,
        "vfat" | "msdos" | "exfat" | "ntfs" | "ntfs3" | "fuseblk" | "hfsplus" | "iso9660" | "udf"
    )
}

fn remote(fstype: &str) -> bool {
    matches!(
        fstype,
        "nfs"
            | "nfs4"
            | "cifs"
            | "smb3"
            | "smbfs"
            | "sshfs"
            | "9p"
            | "afs"
            | "afpfs"
            | "davfs"
            | "webdav"
    ) || fstype.starts_with("fuse.")
}

/// What macOS protects that `need` would change, and how. Never anything on Linux.
fn protected(path: &Path, need: Need, system: &dyn System) -> Option<(Node, Protection)> {
    let folder = match need {
        Need::List | Need::Read => return None,
        Need::Create | Need::Write => path,
        Need::Remove => path.parent()?,
    };
    if need == Need::Remove
        && let Ok(node) = system.node(path)
        && let Some(by) = node.protection
    {
        return Some((node, by));
    }
    let node = system.node(folder).ok()?;
    if node.protection == Some(Protection::System) {
        return Some((node, Protection::System));
    }
    let sealed = system.mount(folder).is_some_and(|m| {
        m.read_only
            && m.fstype == "apfs"
            && (m.point == Path::new("/") || m.point.starts_with("/System"))
    });
    sealed.then_some((node, Protection::Sealed))
}

/// Why macOS would refuse `need` on `path` whatever its permissions say, in a sentence. Looks at
/// the disk, but never at another one than the Mac's own, which could be slow.
pub fn refused_by_system(path: &Path, need: Need) -> Option<String> {
    if cfg!(not(target_os = "macos")) || path.starts_with("/Volumes") {
        return None;
    }
    protected(path, need, &Live).map(|(node, by)| protection_text(&node, by))
}

fn protection_text(node: &Node, by: Protection) -> String {
    let name = if node.path == Path::new("/") {
        "The top folder of the disk".into()
    } else {
        format!("“{}”", name(&node.path))
    };
    match by {
        Protection::System => {
            format!("{name} is protected by macOS: nobody can change, move or delete it.")
        }
        Protection::Place => format!(
            "{name} is needed by macOS where it is: what's in it can change, but it can't be \
             renamed, moved or deleted."
        ),
        Protection::Sealed => {
            format!("{name} is on the part of the disk that holds macOS, which can't be changed.")
        }
    }
}

/// Why `user` can't do `need` to `target`, on the running system.
pub fn diagnose(target: &Path, need: Need) -> Diagnosis {
    live(target, need, &User::current())
}

fn live(target: &Path, need: Need, user: &User) -> Diagnosis {
    #[cfg(windows)]
    {
        let _ = user;
        windows::diagnose(&absolute(target), need)
    }
    #[cfg(unix)]
    diagnose_with(target, need, user, &Live)
}

/// [`diagnose`] with the user and the system given.
pub fn diagnose_with(target: &Path, need: Need, user: &User, system: &dyn System) -> Diagnosis {
    let target = absolute(target);
    let mut steps = Vec::new();
    let done = |reason: Reason, fix: Option<Fix>, steps: Vec<Step>| Diagnosis {
        target: target.clone(),
        need,
        reason,
        fix,
        steps,
    };
    // Before the permissions: an administrator could do nothing about this either.
    if let Some((node, by)) = protected(&target, need, system) {
        let step = Step {
            node: node.clone(),
            ok: false,
        };
        return done(Reason::Protected { node, by }, None, vec![step]);
    }
    // Which item carries the final check: the target, or its folder for Create.
    let (folder, item) = match need {
        Need::Create => (target.clone(), None),
        Need::Remove => (
            target
                .parent()
                .map_or_else(|| target.clone(), Path::to_path_buf),
            Some(target.clone()),
        ),
        _ => (target.clone(), None),
    };
    // The folders on the way, `/` first, each needing `x`.
    let mut way: Vec<PathBuf> = folder.ancestors().skip(1).map(Path::to_path_buf).collect();
    way.reverse();
    if need == Need::Remove || need == Need::Create {
        way.push(folder.clone());
    }
    for (i, dir) in way.iter().enumerate() {
        let node = match system.node(dir) {
            Ok(node) => node,
            Err(_) => return done(Reason::Missing { path: dir.clone() }, None, steps),
        };
        let last = i + 1 == way.len() && matches!(need, Need::Remove | Need::Create);
        let wanted = if last { W | X } else { X };
        let (class, allowed, masked) = evaluate(&node, user, wanted);
        let missing = if user.uid == 0 { 0 } else { wanted & !allowed };
        let ok = missing == 0;
        steps.push(Step {
            node: node.clone(),
            ok,
        });
        if !ok {
            return mode_finding(
                node, class, missing, masked, !last, user, system, steps, &done,
            );
        }
        if last && node.immutable {
            return done(
                Reason::Immutable {
                    append_only: false,
                    node: node.clone(),
                },
                Some(chattr_fix(&node.path, false)),
                steps,
            );
        }
        if last && node.append_only && need == Need::Remove {
            return done(
                Reason::Immutable {
                    append_only: true,
                    node: node.clone(),
                },
                Some(chattr_fix(&node.path, true)),
                steps,
            );
        }
    }
    // The item itself.
    let checked = item.as_ref().unwrap_or(&target);
    let node = match system.node(checked) {
        Ok(node) => node,
        Err(_) if need == Need::Create => {
            return finish(&target, need, user, system, steps, &done);
        }
        Err(_) => {
            return done(
                Reason::Missing {
                    path: checked.clone(),
                },
                None,
                steps,
            );
        }
    };
    match need {
        Need::List | Need::Read | Need::Write => {
            let wanted = match need {
                Need::List => R | X,
                Need::Read => R,
                _ => W,
            };
            let wanted = if need == Need::List && !node.is_dir() {
                R
            } else {
                wanted
            };
            let (class, allowed, masked) = evaluate(&node, user, wanted);
            let missing = if user.uid == 0 { 0 } else { wanted & !allowed };
            steps.push(Step {
                node: node.clone(),
                ok: missing == 0,
            });
            if missing != 0 {
                return mode_finding(
                    node, class, missing, masked, false, user, system, steps, &done,
                );
            }
            if need == Need::Write && (node.immutable || node.append_only) {
                let append_only = !node.immutable;
                let fix = chattr_fix(&node.path, append_only);
                return done(Reason::Immutable { node, append_only }, Some(fix), steps);
            }
        }
        Need::Remove => {
            steps.push(Step {
                node: node.clone(),
                ok: !(node.immutable || node.append_only),
            });
            if node.immutable || node.append_only {
                let append_only = !node.immutable;
                let fix = chattr_fix(&node.path, append_only);
                return done(Reason::Immutable { node, append_only }, Some(fix), steps);
            }
            let folder_node = steps
                .iter()
                .rev()
                .nth(1)
                .map(|s| s.node.clone())
                .filter(|f| f.mode & 0o1000 != 0);
            if let Some(folder) = folder_node
                && user.uid != 0
                && user.uid != node.uid
                && user.uid != folder.uid
            {
                if let Some(step) = steps.last_mut() {
                    step.ok = false;
                }
                return done(Reason::Sticky { folder, item: node }, None, steps);
            }
        }
        Need::Create => {}
    }
    finish(&target, need, user, system, steps, &done)
}

/// The permissions allow it: a read-only filesystem, a server, or a security module.
fn finish(
    target: &Path,
    need: Need,
    _user: &User,
    system: &dyn System,
    steps: Vec<Step>,
    done: &dyn Fn(Reason, Option<Fix>, Vec<Step>) -> Diagnosis,
) -> Diagnosis {
    let mount = system.mount(target);
    if let Some(m) = &mount
        && m.read_only
        && matches!(need, Need::Write | Need::Create | Need::Remove)
    {
        return done(
            Reason::ReadOnly {
                mount: m.point.clone(),
                fstype: m.fstype.clone(),
            },
            None,
            steps,
        );
    }
    if let Some(m) = &mount
        && remote(&m.fstype)
    {
        return done(
            Reason::Remote {
                fstype: m.fstype.clone(),
            },
            None,
            steps,
        );
    }
    if let Some((name, label)) = system.security(target) {
        return done(Reason::SecurityModule { name, label }, None, steps);
    }
    done(Reason::Allowed, None, steps)
}

#[allow(clippy::too_many_arguments)]
fn mode_finding(
    node: Node,
    class: Class,
    missing: u32,
    masked: bool,
    on_the_way: bool,
    user: &User,
    system: &dyn System,
    steps: Vec<Step>,
    done: &dyn Fn(Reason, Option<Fix>, Vec<Step>) -> Diagnosis,
) -> Diagnosis {
    // FAT and NTFS drives: the mode is the mount's; chmod can't change it.
    if let Some(m) = system.mount(&node.path)
        && mount_owned(&m.fstype)
    {
        return done(
            Reason::MountOptions {
                mount: m.point,
                fstype: m.fstype,
            },
            None,
            steps,
        );
    }
    let fix = if class == Class::Owner && user.uid == node.uid {
        // The owner gets the missing bits: only the user's own access changes.
        let to = node.mode | (missing << 6);
        Some(Fix::Chmod {
            path: node.path.clone(),
            from: node.mode & 0o7777,
            to: to & 0o7777,
        })
    } else {
        None
    };
    done(
        Reason::Mode {
            node,
            class,
            missing,
            masked,
            on_the_way,
        },
        fix,
        steps,
    )
}

fn chattr_fix(path: &Path, append_only: bool) -> Fix {
    let path = quote(path);
    Fix::Command(match (cfg!(target_os = "macos"), append_only) {
        (true, true) => format!("sudo chflags nosappnd,nouappnd {path}"),
        (true, false) => format!("sudo chflags noschg,nouchg {path}"),
        (false, true) => format!("sudo chattr -a {path}"),
        (false, false) => format!("sudo chattr -i {path}"),
    })
}

/// `path` as one shell word.
pub fn quote(path: &Path) -> String {
    let text = path.to_string_lossy();
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    }
}

/// `rwx` words for bits: "read", "write", "go in" (a folder's x) or "run" (a file's).
fn bits(missing: u32, folder: bool) -> String {
    let mut words = Vec::new();
    if missing & R != 0 {
        words.push(if folder { "see inside" } else { "read" });
    }
    if missing & W != 0 {
        words.push(if folder { "change what's in" } else { "change" });
    }
    if missing & X != 0 {
        words.push(if folder { "go into" } else { "run" });
    }
    match words.as_slice() {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [a, b] => format!("{a} or {b}"),
        [a, b, c] => format!("{a}, {b} or {c}"),
        _ => words.join(", "),
    }
}

fn name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn user_name(uid: u32) -> String {
    crate::info::user_name(uid).unwrap_or_else(|| format!("user {uid}"))
}

fn group_name(gid: u32) -> String {
    crate::info::group_name(gid).unwrap_or_else(|| format!("group {gid}"))
}

impl Diagnosis {
    /// One sentence: what stops it.
    pub fn headline(&self) -> String {
        let what = match self.need {
            Need::List => "open",
            Need::Read => "read",
            Need::Write => "change",
            Need::Create => "add to",
            Need::Remove => "delete or move",
        };
        match &self.reason {
            Reason::Mode {
                node,
                missing,
                on_the_way: true,
                ..
            } => format!(
                "“{}”, a folder on the way, doesn't let you {} it.",
                name(&node.path),
                bits(*missing, true)
            ),
            Reason::Mode { node, missing, .. } => format!(
                "Its permissions don't let you {} “{}”.",
                bits(*missing, node.is_dir()),
                name(&node.path)
            ),
            Reason::ReadOnly { mount, .. } => format!(
                "“{}” is mounted read-only, so nothing on it can be changed.",
                name(mount)
            ),
            Reason::MountOptions { mount, fstype } => format!(
                "“{}” is a {} drive: who may use it was set when it was mounted.",
                name(mount),
                fs_label(fstype)
            ),
            Reason::Immutable {
                node,
                append_only: false,
            } if cfg!(target_os = "macos") => format!(
                "“{}” is locked: nobody can change, delete or rename it until it is unlocked.",
                name(&node.path)
            ),
            Reason::Immutable {
                node,
                append_only: false,
            } => format!(
                "“{}” is marked immutable: nobody can change, delete or rename it.",
                name(&node.path)
            ),
            Reason::Immutable {
                node,
                append_only: true,
            } => format!(
                "“{}” is append-only: it can only grow, not be changed or deleted.",
                name(&node.path)
            ),
            Reason::Sticky { folder, item } => format!(
                "Only the owner of “{}” ({}) can delete or move it out of “{}”.",
                name(&item.path),
                user_name(item.uid),
                name(&folder.path)
            ),
            Reason::Protected { node, by } => protection_text(node, *by),
            Reason::Windows { path, why } => windows_headline(&name(path), what, why),
            Reason::Missing { path } => format!("“{}” isn't there any more.", path.display()),
            Reason::Remote { fstype } => {
                format!("It's on a network share ({fstype}): the server refused, by its own rules.")
            }
            Reason::SecurityModule { name, .. } => {
                format!("Its permissions allow it, but {name} is enforcing and may refuse it.")
            }
            Reason::Allowed => format!(
                "Nothing stops you from trying to {what} “{}” now; it may have changed.",
                name(&self.target)
            ),
        }
    }

    /// More sentences: the facts behind the headline, and what can be done.
    pub fn details(&self) -> Vec<String> {
        let mut out = Vec::new();
        match &self.reason {
            Reason::Mode {
                node,
                class,
                missing,
                masked,
                ..
            } => {
                let perms = crate::entry::format_permissions(node.mode);
                out.push(format!(
                    "{perms}: owned by {}, group {}.",
                    user_name(node.uid),
                    group_name(node.gid)
                ));
                out.push(match class {
                    Class::Owner => "You own it, and the owner's permissions leave this out. \
                                     Owners can always change their own permissions."
                        .into(),
                    Class::NamedUser if *masked => {
                        "An access list names you, but its mask takes away what it gave.".into()
                    }
                    Class::NamedUser => "An access list names you, with less than this.".into(),
                    Class::Group(gids) => {
                        let names: Vec<String> = gids.iter().map(|g| group_name(*g)).collect();
                        if *masked {
                            format!(
                                "You're in {}; an access-list mask limits the group to less.",
                                names.join(", ")
                            )
                        } else {
                            format!(
                                "You're in {}, and the group's permissions leave this out.",
                                names.join(", ")
                            )
                        }
                    }
                    Class::Other => "You're neither its owner nor in its group, so “others” \
                                     applies, and that leaves this out."
                        .into(),
                });
                if node.acl.is_some() && !*masked {
                    out.push("It also has an access list (getfacl shows it).".into());
                }
                if !matches!(class, Class::Owner) {
                    out.push(format!(
                        "{} or an administrator can give you access{}.",
                        user_name(node.uid),
                        if *missing & X != 0 && node.is_dir() {
                            " to go in"
                        } else {
                            ""
                        }
                    ));
                }
            }
            Reason::ReadOnly { mount, fstype } => {
                out.push(format!(
                    "{} ({fstype}) is mounted read-only.",
                    mount.display()
                ));
                out.push(
                    "A drive is often mounted read-only when it has errors, or was left \
                     unclean by Windows."
                        .into(),
                );
            }
            Reason::MountOptions { mount, .. } => {
                out.push(format!(
                    "These filesystems keep no owners: every file on {} shows the owner and \
                     permissions it was mounted with, and chmod can't change them.",
                    mount.display()
                ));
                out.push("Unmounting and mounting it again as you usually helps.".into());
            }
            Reason::Immutable { .. } if cfg!(target_os = "macos") => out.push(
                "Its Locked flag is set. Its owner can clear it in Finder's Get Info, unless \
                 macOS or an administrator set it."
                    .into(),
            ),
            Reason::Immutable { append_only, .. } => out.push(if *append_only {
                "The append-only attribute (chattr +a) is set; an administrator can remove it."
                    .into()
            } else {
                "The immutable attribute (chattr +i) is set; an administrator can remove it.".into()
            }),
            Reason::Sticky { folder, .. } => out.push(format!(
                "“{}” has the sticky bit (like /tmp): items in it can be removed only by their \
                 owner or the folder's ({}).",
                name(&folder.path),
                user_name(folder.uid)
            )),
            Reason::Remote { .. } => out.push(
                "The server may map you to another user (root squash, a share's own \
                 permissions), so what xxplorer sees here isn't the whole story."
                    .into(),
            ),
            Reason::SecurityModule { label, .. } => {
                if let Some(label) = label {
                    out.push(format!("Label: {label}."));
                }
                out.push("The system's audit log says what was refused.".into());
            }
            Reason::Protected { by, .. } => {
                out.push(
                    match by {
                        Protection::Place => "System Integrity Protection keeps it in place.",
                        _ => "Only macOS and its updates change it, not even an administrator.",
                    }
                    .into(),
                );
                out.push("You can open it, and copy it to another folder.".into());
            }
            Reason::Windows { why, .. } => out.extend(windows_details(why)),
            Reason::Missing { .. } | Reason::Allowed => {}
        }
        match &self.fix {
            Some(Fix::Chmod { path, from, to }) => out.push(format!(
                "Fix: chmod {:o} → {:o} on {} gives you, its owner, what's missing.",
                from,
                to,
                name(path)
            )),
            Some(Fix::ClearReadOnly(path)) => {
                out.push(format!("Fix: turns Read-only off for “{}”.", name(path)))
            }
            Some(Fix::Command(command))
                if matches!(
                    self.reason,
                    Reason::Windows {
                        why: WindowsReason::Rules { yours: true, .. },
                        ..
                    }
                ) =>
            {
                out.push(format!("You can run this in Terminal: {command}"));
            }
            Some(Fix::Command(command)) => out.push(format!("An administrator can run: {command}")),
            None => {}
        }
        out
    }
}

fn windows_headline(name: &str, what: &str, why: &WindowsReason) -> String {
    match why {
        WindowsReason::InUse(programs) => match programs.as_slice() {
            [] => format!("Another program has “{name}” open."),
            [one] => format!("“{name}” is open in {one}."),
            [a, b, c, more @ ..] if more.len() > 1 => format!(
                "“{name}” is open in {a}, {b}, {c} and {} more programs.",
                more.len()
            ),
            [rest @ .., last] => format!("“{name}” is open in {} and {last}.", rest.join(", ")),
        },
        WindowsReason::ReadOnly => format!("“{name}” is marked Read-only."),
        WindowsReason::WriteProtected => {
            format!("The drive that “{name}” is on is write-protected.")
        }
        WindowsReason::Rules { .. } => format!("Its permissions don't let you {what} “{name}”."),
        WindowsReason::ControlledFolder => {
            format!("Windows Security seems to keep xxplorer from changing “{name}”.")
        }
        WindowsReason::Encrypted => {
            format!("Windows has encrypted “{name}” for another account.")
        }
        WindowsReason::LockedDrive => format!("BitLocker has locked the drive “{name}” is on."),
        WindowsReason::Offline => format!("What “{name}” is on doesn't answer."),
        WindowsReason::CloudProviderStopped => {
            format!("The cloud provider for “{name}” isn't running.")
        }
        WindowsReason::Infected => {
            format!("Windows Security blocks “{name}”: it found a virus or an unwanted program.")
        }
        WindowsReason::Unexplained(_) => {
            format!("Windows doesn't let you {what} “{name}”, and gives no reason.")
        }
    }
}

fn windows_details(why: &WindowsReason) -> Vec<String> {
    let one = |text: &str| vec![text.to_owned()];
    match why {
        WindowsReason::InUse(_) => one("Close it there, then try again."),
        WindowsReason::ReadOnly => Vec::new(),
        WindowsReason::WriteProtected => one(
            "Some cards and sticks have a switch for that. A CD or DVD takes no changes at all.",
        ),
        WindowsReason::Rules {
            owner,
            yours,
            system,
        } => {
            let mut out = Vec::new();
            if *system {
                out.push(
                    "It belongs to Windows itself, which only its own updates should change."
                        .into(),
                );
            } else if let Some(owner) = owner {
                out.push(format!("It belongs to {owner}."));
            }
            out.push(if *yours {
                "You may change its permissions: Properties ▸ Security.".into()
            } else if *system {
                "You can open and copy most of what is there.".into()
            } else {
                "Its owner or an administrator can give you access.".into()
            });
            out
        }
        WindowsReason::ControlledFolder => one(
            "Windows Security recorded a Controlled Folder Access block for this item. \
             See Protection history in Windows Security for details.",
        ),
        WindowsReason::Encrypted => one("Only that account, or one it was shared with, opens it."),
        WindowsReason::LockedDrive => {
            one("Open the drive in Explorer to unlock it with its password or recovery key.")
        }
        WindowsReason::Offline => {
            one("Check the network, the cable, or the app that keeps the folder in the cloud.")
        }
        WindowsReason::CloudProviderStopped => {
            one("Open the app that syncs this folder, then try again.")
        }
        WindowsReason::Infected => one("Windows Security ▸ Protection history says what it was."),
        WindowsReason::Unexplained(words) => vec![
            format!("Windows says: {words}"),
            "Its permissions seem to allow it. Security programs can refuse it on their own."
                .into(),
        ],
    }
}

fn fs_label(fstype: &str) -> &str {
    match fstype {
        "vfat" | "msdos" => "FAT",
        "exfat" => "exFAT",
        "ntfs" | "ntfs3" | "fuseblk" => "NTFS",
        "hfsplus" => "HFS+",
        "iso9660" | "udf" => "disc",
        other => other,
    }
}

/// The first of `checks` that is refused, tried in order (a copy: can it write the destination,
/// then can it read the source). When none is, the first check's finding.
pub fn diagnose_first(checks: &[(PathBuf, Need)]) -> Diagnosis {
    let user = User::current();
    let mut first = None;
    for (path, need) in checks {
        let d = live(path, *need, &user);
        if !matches!(d.reason, Reason::Allowed) {
            return d;
        }
        first.get_or_insert(d);
    }
    first.unwrap_or_else(|| live(Path::new("/"), Need::List, &user))
}

/// Whether [`diagnose`] can say more about an I/O error: one about permissions, and on Windows a
/// file that is in use or a drive that is locked.
pub fn can_explain(error: &std::io::Error) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    const LOCKED_DRIVE: i32 = 0x8031_0000_u32 as i32;
    is_permission_error(error)
        || cfg!(windows) && matches!(error.raw_os_error(), Some(SHARING_VIOLATION | LOCKED_DRIVE))
}

/// Explain an observed cloud refusal without repeating the operation that triggered it.
#[cfg(windows)]
pub fn diagnose_cloud_failure(
    target: &Path,
    need: Need,
    error: &std::io::Error,
) -> Option<Diagnosis> {
    xx_winapi::refusal::is_cloud_provider_stopped(error).then(|| Diagnosis {
        target: target.to_owned(),
        need,
        reason: Reason::Windows {
            path: target.to_owned(),
            why: WindowsReason::CloudProviderStopped,
        },
        fix: None,
        steps: Vec::new(),
    })
}

/// Whether an I/O error is about permissions (EACCES, EPERM, EROFS).
pub fn is_permission_error(error: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    matches!(
        error.kind(),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
    )
}

/// Do what [`Diagnosis::fix`] offers. A command is for the user to run.
pub fn apply(fix: &Fix) -> std::io::Result<()> {
    match fix {
        #[cfg(unix)]
        Fix::Chmod { path, from, to } => apply_chmod(path, *from, *to),
        #[cfg(windows)]
        Fix::ClearReadOnly(path) => windows::clear_read_only(path),
        _ => Err(std::io::ErrorKind::Unsupported.into()),
    }
}

/// Apply a [`Fix::Chmod`]: only when the item still has the mode and owner it was diagnosed
/// with, so a changed item is never touched.
#[cfg(unix)]
fn apply_chmod(path: &Path, from: u32, to: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::symlink_metadata(path)?;
    if meta.mode() & 0o7777 != from || meta.uid() != rustix::process::getuid().as_raw() {
        return Err(std::io::Error::other("it changed since it was checked"));
    }
    if meta.file_type().is_symlink() {
        return Err(std::io::Error::other("it is a link"));
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(to))
}

#[cfg(windows)]
#[path = "access_windows.rs"]
mod windows;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A made-up filesystem.
    #[derive(Default)]
    struct Fake {
        nodes: HashMap<PathBuf, Node>,
        mounts: Vec<Mount>,
        security: Option<(String, Option<String>)>,
    }

    impl Fake {
        fn add(&mut self, path: &str, mode: u32, uid: u32, gid: u32) -> &mut Node {
            let node = Node {
                path: path.into(),
                mode,
                uid,
                gid,
                acl: None,
                immutable: false,
                append_only: false,
                protection: None,
            };
            self.nodes.entry(path.into()).or_insert(node)
        }

        fn standard() -> Self {
            let mut fake = Fake::default();
            fake.add("/", 0o40755, 0, 0);
            fake.add("/home", 0o40755, 0, 0);
            fake.add("/home/me", 0o40700, 1000, 1000);
            fake.add("/home/bob", 0o40750, 1001, 1001);
            fake.add("/home/bob/notes.txt", 0o100644, 1001, 1001);
            fake.mounts.push(Mount {
                point: "/".into(),
                fstype: "ext4".into(),
                read_only: false,
            });
            fake
        }
    }

    impl System for Fake {
        fn node(&self, path: &Path) -> std::io::Result<Node> {
            self.nodes
                .get(path)
                .cloned()
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
        }

        fn mount(&self, path: &Path) -> Option<Mount> {
            self.mounts
                .iter()
                .filter(|m| path.starts_with(&m.point))
                .max_by_key(|m| m.point.as_os_str().len())
                .cloned()
        }

        fn security(&self, _: &Path) -> Option<(String, Option<String>)> {
            self.security.clone()
        }
    }

    fn me() -> User {
        User {
            uid: 1000,
            groups: vec![1000, 50],
        }
    }

    #[test]
    fn what_macos_protects_is_found_before_the_permissions() {
        let mut fake = Fake::default();
        fake.add("/", 0o40755, 0, 0);
        fake.add("/Applications", 0o40775, 0, 80).protection = Some(Protection::Place);
        fake.add("/Applications/Mine.app", 0o40755, 1000, 80);
        fake.add("/usr", 0o40755, 0, 0).protection = Some(Protection::System);
        fake.add("/usr/new", 0o40777, 1000, 0);
        fake.add("/etc", 0o40755, 0, 0);
        fake.mounts.push(Mount {
            point: "/".into(),
            fstype: "apfs".into(),
            read_only: true,
        });
        fake.mounts.push(Mount {
            point: "/Applications".into(),
            fstype: "apfs".into(),
            read_only: false,
        });
        let find = |path: &str, need| {
            let found = diagnose_with(Path::new(path), need, &me(), &fake);
            match found.reason {
                Reason::Protected { node, by } => Some((node.path.display().to_string(), by)),
                _ => None,
            }
        };
        let found = |path: &str, by| Some((path.to_owned(), by));
        use Protection::{Place, Sealed, System};
        // It stays, and can be added to.
        assert_eq!(
            find("/Applications", Need::Remove),
            found("/Applications", Place)
        );
        assert_eq!(find("/Applications", Need::Create), None);
        assert_eq!(find("/Applications/Mine.app", Need::Remove), None);
        assert_eq!(find("/usr", Need::Create), found("/usr", System));
        assert_eq!(find("/usr/new", Need::Remove), found("/usr", System));
        assert_eq!(find("/etc", Need::Create), found("/etc", Sealed));
        assert_eq!(find("/etc", Need::Remove), found("/", Sealed));
        // Looking is fine.
        assert_eq!(find("/usr", Need::List), None);
        let d = diagnose_with(Path::new("/usr/new"), Need::Remove, &me(), &fake);
        assert!(d.headline().contains("protected by macOS"));
        assert!(d.fix.is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn this_mac_says_what_it_protects() {
        for (path, need) in [
            ("/Applications", Need::Remove),
            ("/usr/bin", Need::Create),
            ("/bin/ls", Need::Remove),
            ("/System/Library", Need::Remove),
            ("/", Need::Create),
        ] {
            let refused = refused_by_system(Path::new(path), need);
            eprintln!("{path}: {refused:?}");
            assert!(refused.is_some(), "{path}");
        }
        let folder = tempfile::tempdir().unwrap();
        for (path, need) in [
            (Path::new("/Applications"), Need::Create),
            (Path::new("/usr/local"), Need::Create),
            (folder.path(), Need::Create),
            (folder.path(), Need::Remove),
        ] {
            assert_eq!(refused_by_system(path, need), None, "{}", path.display());
        }
    }

    #[test]
    fn a_folder_on_the_way_without_x_is_named() {
        let fake = Fake::standard();
        let d = diagnose_with(Path::new("/home/bob/notes.txt"), Need::Read, &me(), &fake);
        let Reason::Mode {
            node,
            class,
            missing,
            on_the_way,
            ..
        } = &d.reason
        else {
            panic!("{d:?}")
        };
        assert_eq!(node.path, Path::new("/home/bob"));
        assert_eq!((class, *missing, *on_the_way), (&Class::Other, X, true));
        assert_eq!(
            d.headline(),
            "“bob”, a folder on the way, doesn't let you go into it."
        );
        assert!(d.fix.is_none(), "not ours to change");
        assert_eq!(d.steps.len(), 3);
        assert!(!d.steps[2].ok);
    }

    #[test]
    fn an_owner_without_a_bit_gets_a_chmod() {
        let mut fake = Fake::standard();
        fake.add("/home/me/locked", 0o40300, 1000, 1000);
        let d = diagnose_with(Path::new("/home/me/locked"), Need::List, &me(), &fake);
        assert_eq!(
            d.fix,
            Some(Fix::Chmod {
                path: "/home/me/locked".into(),
                from: 0o300,
                to: 0o700
            })
        );
        assert_eq!(
            d.headline(),
            "Its permissions don't let you see inside “locked”."
        );
        // The owner class wins even when the group or others would allow it.
        fake.add("/home/me/odd.txt", 0o100077, 1000, 1000);
        let d = diagnose_with(Path::new("/home/me/odd.txt"), Need::Read, &me(), &fake);
        assert!(matches!(
            d.reason,
            Reason::Mode {
                class: Class::Owner,
                ..
            }
        ));
    }

    #[test]
    fn groups_and_access_lists() {
        let mut fake = Fake::standard();
        fake.add("/srv", 0o40755, 0, 0);
        fake.add("/srv/team", 0o40750, 0, 50);
        fake.add("/srv/team/plan.txt", 0o100640, 0, 50);
        // In group 50: may read, not write.
        let d = diagnose_with(Path::new("/srv/team/plan.txt"), Need::Write, &me(), &fake);
        assert!(
            matches!(d.reason, Reason::Mode { class: Class::Group(ref g), missing: W, .. } if g == &[50])
        );
        assert!(
            diagnose_with(Path::new("/srv/team/plan.txt"), Need::Read, &me(), &fake).reason
                == Reason::Allowed
        );
        // An ACL names me with rw, but its mask is r: masked.
        let n = fake.add("/srv/acl.txt", 0o100640, 0, 0);
        n.acl = Some(Acl {
            users: vec![(1000, 6)],
            groups: vec![],
            owning_group: None,
            mask: Some(4),
        });
        let d = diagnose_with(Path::new("/srv/acl.txt"), Need::Write, &me(), &fake);
        assert!(matches!(
            d.reason,
            Reason::Mode {
                class: Class::NamedUser,
                masked: true,
                ..
            }
        ));
        // An ACL group entry grants what the owning group doesn't.
        let n = fake.add("/srv/shared", 0o40770, 0, 0);
        n.acl = Some(Acl {
            users: vec![],
            groups: vec![(50, 7)],
            owning_group: Some(0),
            mask: Some(7),
        });
        let d = diagnose_with(Path::new("/srv/shared"), Need::Create, &me(), &fake);
        assert_eq!(d.reason, Reason::Allowed);
    }

    #[test]
    fn acl_bytes_parse() {
        // version 2; USER_OBJ rw; USER 1000 r; GROUP_OBJ r; MASK r; OTHER none
        let mut b = 2u32.to_le_bytes().to_vec();
        for (tag, perm, id) in [
            (1u16, 6u16, u32::MAX),
            (2, 4, 1000),
            (4, 4, u32::MAX),
            (0x10, 4, u32::MAX),
            (0x20, 0, u32::MAX),
        ] {
            b.extend(tag.to_le_bytes());
            b.extend(perm.to_le_bytes());
            b.extend(id.to_le_bytes());
        }
        assert_eq!(
            Acl::parse(&b),
            Some(Acl {
                users: vec![(1000, 4)],
                groups: vec![],
                owning_group: Some(4),
                mask: Some(4)
            })
        );
        assert_eq!(Acl::parse(&b[..7]), None);
    }

    #[test]
    fn read_only_immutable_sticky_and_drives() {
        let mut fake = Fake::standard();
        fake.add("/mnt", 0o40755, 0, 0);
        fake.add("/mnt/disk", 0o40777, 0, 0);
        fake.mounts.push(Mount {
            point: "/mnt/disk".into(),
            fstype: "ext4".into(),
            read_only: true,
        });
        let d = diagnose_with(Path::new("/mnt/disk"), Need::Create, &me(), &fake);
        assert!(
            matches!(d.reason, Reason::ReadOnly { ref mount, .. } if mount == Path::new("/mnt/disk"))
        );

        fake.add("/home/me/keep.txt", 0o100644, 1000, 1000)
            .immutable = true;
        let d = diagnose_with(Path::new("/home/me/keep.txt"), Need::Remove, &me(), &fake);
        assert!(matches!(
            d.reason,
            Reason::Immutable {
                append_only: false,
                ..
            }
        ));
        assert_eq!(
            d.fix,
            Some(Fix::Command(if cfg!(target_os = "macos") {
                "sudo chflags noschg,nouchg '/home/me/keep.txt'".into()
            } else {
                "sudo chattr -i '/home/me/keep.txt'".into()
            }))
        );

        fake.add("/tmp", 0o41777, 0, 0);
        fake.add("/tmp/bobs", 0o100666, 1001, 1001);
        let d = diagnose_with(Path::new("/tmp/bobs"), Need::Remove, &me(), &fake);
        assert!(matches!(d.reason, Reason::Sticky { .. }), "{d:?}");
        assert!(d.headline().contains("Only the owner"));
        fake.add("/tmp/mine", 0o100600, 1000, 1000);
        assert_eq!(
            diagnose_with(Path::new("/tmp/mine"), Need::Remove, &me(), &fake).reason,
            Reason::Allowed
        );

        fake.add("/media", 0o40755, 0, 0);
        fake.add("/media/STICK", 0o40755, 0, 0);
        fake.mounts.push(Mount {
            point: "/media/STICK".into(),
            fstype: "vfat".into(),
            read_only: false,
        });
        let d = diagnose_with(Path::new("/media/STICK"), Need::Create, &me(), &fake);
        assert!(matches!(d.reason, Reason::MountOptions { .. }));
        assert!(d.fix.is_none(), "chmod can't change a FAT drive");
    }

    #[test]
    fn beyond_the_permissions() {
        let mut fake = Fake::standard();
        fake.add("/net", 0o40777, 0, 0);
        fake.mounts.push(Mount {
            point: "/net".into(),
            fstype: "nfs4".into(),
            read_only: false,
        });
        let d = diagnose_with(Path::new("/net"), Need::Create, &me(), &fake);
        assert!(matches!(d.reason, Reason::Remote { .. }));
        fake.security = Some(("SELinux".into(), Some("user_home_t".into())));
        let d = diagnose_with(Path::new("/home/me"), Need::Create, &me(), &fake);
        assert!(matches!(d.reason, Reason::SecurityModule { .. }));
        assert!(d.details().iter().any(|l| l.contains("user_home_t")));
        let d = diagnose_with(Path::new("/home/gone/x"), Need::Read, &me(), &fake);
        assert!(
            matches!(d.reason, Reason::Missing { ref path } if path == Path::new("/home/gone"))
        );
    }

    /// On the real filesystem: a folder made unreadable, then fixed with the chmod offered.
    #[test]
    fn live_check_and_fix() {
        if rustix::process::getuid().is_root() {
            return; // root passes every mode check
        }
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("inside"), "x").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o300)).unwrap();
        let d = diagnose(&locked, Need::List);
        let Some(Fix::Chmod { path, from, to }) = d.fix.clone() else {
            panic!("{d:?}")
        };
        assert_eq!((from, to), (0o300, 0o700));
        assert!(
            apply_chmod(&path, 0o755, to).is_err(),
            "only from the mode it saw"
        );
        apply_chmod(&path, from, to).unwrap();
        assert!(std::fs::read_dir(&locked).is_ok());
        assert_eq!(diagnose(&locked, Need::List).reason, Reason::Allowed);
        assert!(is_permission_error(&std::io::Error::from_raw_os_error(13)));
        assert!(!is_permission_error(&std::io::Error::from_raw_os_error(2)));
    }

    #[test]
    fn windows_findings_are_said_in_words() {
        let of = |why, fix| Diagnosis {
            target: "/a/b".into(),
            need: Need::Remove,
            reason: Reason::Windows {
                path: "/a/b".into(),
                why,
            },
            fix,
            steps: Vec::new(),
        };
        let open = |programs: &[&str]| {
            let programs = programs.iter().map(|p| (*p).to_owned()).collect();
            of(WindowsReason::InUse(programs), None).headline()
        };
        assert_eq!(open(&[]), "Another program has “b” open.");
        assert_eq!(open(&["a.exe"]), "“b” is open in a.exe.");
        assert_eq!(
            open(&["a.exe", "b.exe", "c.exe"]),
            "“b” is open in a.exe, b.exe and c.exe."
        );
        assert_eq!(
            open(&["a", "b", "c", "d", "e"]),
            "“b” is open in a, b, c and 2 more programs."
        );
        let rules = |yours| {
            of(
                WindowsReason::Rules {
                    owner: Some(r"PC\ann".into()),
                    yours,
                    system: false,
                },
                Some(Fix::Command("icacls b".into())),
            )
        };
        assert_eq!(
            rules(true).headline(),
            "Its permissions don't let you delete or move “b”."
        );
        let last = |d: Diagnosis| d.details().pop().unwrap();
        assert_eq!(last(rules(true)), "You can run this in Terminal: icacls b");
        assert_eq!(last(rules(false)), "An administrator can run: icacls b");
    }
}
