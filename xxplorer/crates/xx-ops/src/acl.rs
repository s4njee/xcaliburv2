//! Access control lists on Linux (V20): `system.posix_acl_access` says who may use an item, and
//! `system.posix_acl_default` what new items in a folder start with. The mode's group bits are
//! the access list's mask, the most that anyone but the owner and others can have.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The kernel's numbers.
#[cfg(any(target_os = "linux", test))]
mod form {
    pub const OWNER: u16 = 0x01;
    pub const USER: u16 = 0x02;
    pub const OWNING_GROUP: u16 = 0x04;
    pub const GROUP: u16 = 0x08;
    pub const MASK: u16 = 0x10;
    pub const OTHER: u16 = 0x20;
    pub const NOBODY: u32 = u32::MAX;
    pub const VERSION: u32 = 2;
}
#[cfg(any(target_os = "linux", test))]
use form::*;

/// One list, with permissions as in a mode: 4 to read, 2 to write, 1 to run or go in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acl {
    owner: u8,
    group: u8,
    other: u8,
    /// None only without named users and groups.
    mask: Option<u8>,
    users: BTreeMap<u32, u8>,
    groups: BTreeMap<u32, u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AclWho {
    User(u32),
    Group(u32),
}

/// What a person gets, in the words the Mac uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AclLevel {
    ReadWrite,
    Read,
    /// A drop box.
    Write,
    Nothing,
}

impl AclLevel {
    pub const ALL: [Self; 4] = [Self::ReadWrite, Self::Read, Self::Write, Self::Nothing];

    pub fn label(self) -> &'static str {
        match self {
            Self::ReadWrite => "Read & Write",
            Self::Read => "Read only",
            Self::Write => "Write only (Drop Box)",
            Self::Nothing => "No access",
        }
    }

    /// `runs`: it is a folder, or a program.
    fn bits(self, runs: bool) -> u8 {
        let bits = match self {
            Self::ReadWrite => 6,
            Self::Read => 4,
            Self::Write => 2,
            Self::Nothing => return 0,
        };
        bits | u8::from(runs)
    }
}

/// One named user or group, as shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AclEntry {
    pub who: AclWho,
    bits: u8,
    mask: u8,
}

impl AclEntry {
    /// "Read & Write", and what the mask leaves of it if that is less.
    pub fn rights(&self, folder: bool) -> String {
        let left = self.bits & self.mask;
        if left == self.bits {
            rights(self.bits, folder)
        } else {
            let (all, left) = (rights(self.bits, folder), rights(left, folder));
            format!("{all}, but the mask leaves: {left}")
        }
    }
}

fn rights(bits: u8, folder: bool) -> String {
    let run = bits & 1 != 0;
    let words = match bits & 6 {
        6 => "Read & Write",
        4 => "Read only",
        2 => "Write only",
        _ if run => return if folder { "Go in only" } else { "Run only" }.into(),
        _ => return "No access".into(),
    };
    match (folder, run) {
        (true, false) => format!("{words}, but not go in"),
        (false, true) => format!("{words}, and run"),
        _ => words.into(),
    }
}

/// Give `who` a level, or take their entry out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AclChange {
    pub who: AclWho,
    pub level: Option<AclLevel>,
    /// In the list that new items in a folder start with, instead of the item's own. Files
    /// have none, so there it does nothing.
    pub for_new_items: bool,
}

impl Acl {
    pub(crate) fn from_mode(mode: u32) -> Self {
        let bits = |shift: u32| ((mode >> shift) & 7) as u8;
        Self {
            owner: bits(6),
            group: bits(3),
            other: bits(0),
            mask: None,
            users: BTreeMap::new(),
            groups: BTreeMap::new(),
        }
    }

    /// The kernel's form: the version, then (tag u16, permissions u16, id u32) for each entry.
    #[cfg(any(target_os = "linux", test))]
    fn parse(bytes: &[u8]) -> Option<Self> {
        let (head, entries) = bytes.split_first_chunk::<4>()?;
        if u32::from_le_bytes(*head) != VERSION || !entries.len().is_multiple_of(8) {
            return None;
        }
        let (mut owner, mut group, mut other, mut mask) = (None, None, None, None);
        let (mut users, mut groups) = (BTreeMap::new(), BTreeMap::new());
        for e in entries.as_chunks::<8>().0 {
            let bits = u8::try_from(u16::from_le_bytes([e[2], e[3]])).ok()?;
            let id = u32::from_le_bytes([e[4], e[5], e[6], e[7]]);
            let before = match u16::from_le_bytes([e[0], e[1]]) {
                OWNER => owner.replace(bits),
                OWNING_GROUP => group.replace(bits),
                OTHER => other.replace(bits),
                MASK => mask.replace(bits),
                USER => users.insert(id, bits),
                GROUP => groups.insert(id, bits),
                _ => return None,
            };
            if before.is_some() || bits > 7 {
                return None;
            }
        }
        let named = !users.is_empty() || !groups.is_empty();
        (mask.is_some() || !named).then_some(())?;
        Some(Self {
            owner: owner?,
            group: group?,
            other: other?,
            mask,
            users,
            groups,
        })
    }

    /// The kernel wants the entries in this order.
    #[cfg(any(target_os = "linux", test))]
    fn bytes(&self) -> Vec<u8> {
        let mut bytes = VERSION.to_le_bytes().to_vec();
        let mut add = |tag: u16, bits: u8, id: u32| {
            bytes.extend_from_slice(&tag.to_le_bytes());
            bytes.extend_from_slice(&u16::from(bits).to_le_bytes());
            bytes.extend_from_slice(&id.to_le_bytes());
        };
        add(OWNER, self.owner, NOBODY);
        for (id, bits) in &self.users {
            add(USER, *bits, *id);
        }
        add(OWNING_GROUP, self.group, NOBODY);
        for (id, bits) in &self.groups {
            add(GROUP, *bits, *id);
        }
        if let Some(mask) = self.mask {
            add(MASK, mask, NOBODY);
        }
        add(OTHER, self.other, NOBODY);
        bytes
    }

    fn is_named(&self) -> bool {
        !self.users.is_empty() || !self.groups.is_empty()
    }

    pub fn entries(&self) -> Vec<AclEntry> {
        let entry = |who, bits: &u8| AclEntry {
            who,
            bits: *bits,
            mask: self.mask.unwrap_or(7),
        };
        let users = (self.users.iter()).map(|(id, bits)| entry(AclWho::User(*id), bits));
        let groups = (self.groups.iter()).map(|(id, bits)| entry(AclWho::Group(*id), bits));
        users.chain(groups).collect()
    }

    /// What the owning group has of its own, once the mode shows the mask instead.
    pub fn owning_group(&self, folder: bool) -> Option<String> {
        self.mask?;
        Some(rights(self.group, folder))
    }

    /// Give `who` these permissions. The mask grows by them and no more, so an entry that it
    /// held back gets nothing that nobody asked for beyond that.
    fn set(&mut self, who: AclWho, bits: u8) {
        self.mask = Some(self.mask.unwrap_or(self.group) | bits);
        match who {
            AclWho::User(id) => self.users.insert(id, bits),
            AclWho::Group(id) => self.groups.insert(id, bits),
        };
    }

    fn remove(&mut self, who: AclWho) {
        match who {
            AclWho::User(id) => self.users.remove(&id),
            AclWho::Group(id) => self.groups.remove(&id),
        };
        // Without a mask the group would get what the mask kept from it.
        if !self.is_named()
            && let Some(mask) = self.mask.take()
        {
            self.group &= mask;
        }
    }
}

/// Both lists of an item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AclLists {
    pub access: Acl,
    /// Only folders have one.
    pub default: Option<Acl>,
}

impl AclLists {
    /// The lists with `change` made. A file that isn't a program doesn't become one.
    pub(crate) fn with(&self, change: &AclChange, mode: u32) -> Self {
        let folder = mode & 0o170000 == 0o040000;
        let mut lists = self.clone();
        if change.for_new_items {
            if !folder {
                return lists;
            }
            match change.level {
                Some(level) => {
                    let base = || Acl::from_mode(owner_group_other(&self.access));
                    (lists.default.get_or_insert_with(base)).set(change.who, level.bits(true));
                }
                None => {
                    if let Some(default) = &mut lists.default {
                        default.remove(change.who);
                    }
                    // It was there for the names.
                    lists.default = lists.default.filter(Acl::is_named);
                }
            }
            return lists;
        }
        match change.level {
            Some(level) => {
                let runs = folder || mode & 0o111 != 0;
                lists.access.set(change.who, level.bits(runs));
            }
            None => lists.access.remove(change.who),
        }
        lists
    }
}

/// What a new default list starts from: the folder's own permissions, without the names.
fn owner_group_other(acl: &Acl) -> u32 {
    u32::from(acl.owner) << 6 | u32::from(acl.group) << 3 | u32::from(acl.other)
}

/// The access lists of `path`. None: the disk keeps none. Blocking.
pub fn acl_lists(path: &Path) -> io::Result<Option<AclLists>> {
    let file = crate::mutations::open_attributes(path, rustix::fs::OFlags::empty())?;
    match system::read(&file) {
        Ok(lists) => Ok(Some(lists)),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(None),
        Err(error) => Err(error),
    }
}

/// Through a handle opened for its attributes only, which pins the item.
pub(crate) use system::{read, write};

#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use rustix::fs::{XattrFlags, getxattr, removexattr, setxattr};
    use rustix::io::Errno;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;

    const ACCESS: &str = "system.posix_acl_access";
    const DEFAULT: &str = "system.posix_acl_default";

    fn handle(file: &File) -> String {
        format!("/proc/self/fd/{}", file.as_raw_fd())
    }

    fn get(file: &File, name: &str) -> io::Result<Option<Acl>> {
        // The kernel's limit for any attribute.
        let mut buf = vec![0u8; 64 * 1024];
        match getxattr(handle(file).as_str(), name, &mut buf[..]) {
            Ok(len) => (Acl::parse(&buf[..len]).map(Some)).ok_or_else(|| {
                io::Error::other("its access list has a form xxplorer doesn't know")
            }),
            Err(Errno::NODATA) => Ok(None),
            Err(Errno::OPNOTSUPP) => Err(io::ErrorKind::Unsupported.into()),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn read(file: &File) -> io::Result<AclLists> {
        let meta = file.metadata()?;
        let access = get(file, ACCESS)?;
        Ok(AclLists {
            access: access.unwrap_or_else(|| Acl::from_mode(meta.mode())),
            default: if meta.is_dir() {
                get(file, DEFAULT)?
            } else {
                None
            },
        })
    }

    /// A list without names becomes the mode, and the kernel keeps no list then.
    pub(crate) fn write(file: &File, now: &AclLists, lists: &AclLists) -> io::Result<()> {
        let path = handle(file);
        let path = path.as_str();
        if now.default != lists.default {
            match &lists.default {
                Some(default) => {
                    setxattr(path, DEFAULT, &default.bytes(), XattrFlags::empty())?;
                }
                None => match removexattr(path, DEFAULT) {
                    Ok(()) | Err(Errno::NODATA) => {}
                    Err(error) => return Err(error.into()),
                },
            }
        }
        if now.access != lists.access {
            setxattr(path, ACCESS, &lists.access.bytes(), XattrFlags::empty())?;
        }
        Ok(())
    }
}

/// A Mac's lists are of another kind ([`crate::change_rules`]).
#[cfg(target_os = "macos")]
mod system {
    use super::*;

    pub(crate) fn read(_: &File) -> io::Result<AclLists> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(crate) fn write(_: &File, _: &AclLists, _: &AclLists) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANNA: AclWho = AclWho::User(1001);
    const STAFF: AclWho = AclWho::Group(50);

    fn change(who: AclWho, level: Option<AclLevel>, for_new_items: bool) -> AclChange {
        AclChange {
            who,
            level,
            for_new_items,
        }
    }

    fn shown(acl: &Acl, folder: bool) -> Vec<String> {
        acl.entries().iter().map(|e| e.rights(folder)).collect()
    }

    #[test]
    fn the_kernels_form_there_and_back() {
        let mut acl = Acl::from_mode(0o100640);
        assert_eq!(Acl::parse(&acl.bytes()), Some(acl.clone()));
        acl.set(STAFF, 6);
        acl.set(ANNA, 4);
        let bytes = acl.bytes();
        let tags: Vec<u8> = bytes[4..].chunks(8).map(|entry| entry[0]).collect();
        assert_eq!(tags, [0x01, 0x02, 0x04, 0x08, 0x10, 0x20]);
        assert_eq!(Acl::parse(&bytes), Some(acl));
        // Cut off, another version, no mask, an entry twice.
        assert_eq!(Acl::parse(&bytes[..bytes.len() - 1]), None);
        assert_eq!(Acl::parse(&[&[3], &bytes[1..]].concat()), None);
        let without_mask = [&bytes[..36], &bytes[44..]].concat();
        assert_eq!(Acl::parse(&without_mask), None);
        assert_eq!(Acl::parse(&[&bytes[..], &bytes[4..12]].concat()), None);
        assert_eq!(Acl::parse(b""), None);
    }

    #[test]
    fn the_mask_grows_only_by_what_is_given() {
        let lists = AclLists {
            access: Acl::from_mode(0o100640),
            default: None,
        };
        let lists = lists.with(&change(ANNA, Some(AclLevel::ReadWrite), false), 0o100640);
        assert_eq!(lists.access.mask, Some(6));
        assert_eq!(lists.access.group, 4);
        assert_eq!(shown(&lists.access, false), ["Read & Write"]);
        // Someone took writing away with chmod g-w.
        let mut held = lists.clone();
        held.access.mask = Some(4);
        assert_eq!(
            shown(&held.access, false),
            ["Read & Write, but the mask leaves: Read only"]
        );
        let more = held.with(&change(STAFF, Some(AclLevel::Read), false), 0o100640);
        assert_eq!(more.access.mask, Some(4), "Anna still can't write");
        // The group had rw- in the list, and r-- through the mask.
        held.access.group = 6;
        let none = held.with(&change(ANNA, None, false), 0o100640);
        assert_eq!(none.access, Acl::from_mode(0o100640));
    }

    #[test]
    fn folders_can_be_entered_and_files_dont_become_programs() {
        let of = |mode: u32, for_new_items| {
            let lists = AclLists {
                access: Acl::from_mode(mode),
                default: None,
            };
            lists.with(&change(ANNA, Some(AclLevel::Read), for_new_items), mode)
        };
        assert_eq!(of(0o040700, false).access.users[&1001], 5);
        assert_eq!(of(0o100644, false).access.users[&1001], 4);
        assert_eq!(of(0o100755, false).access.users[&1001], 5);
        assert_eq!(of(0o100644, true).default, None);
        let folder = of(0o040750, true);
        assert_eq!(folder.access, Acl::from_mode(0o040750));
        let default = folder.default.clone().unwrap();
        assert_eq!((default.owner, default.group, default.other), (7, 5, 0));
        assert_eq!(shown(&default, true), ["Read only"]);
        let gone = folder.with(&change(ANNA, None, true), 0o040750);
        assert_eq!(gone.default, None);
    }
}
