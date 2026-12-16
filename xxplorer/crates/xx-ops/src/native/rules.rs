//! The access list as people see it (MAC-S4): who may do what, one rule at a time. A change
//! touches the rule it is about and leaves every other one, and those handed down by the folder
//! above, as they are.

use std::collections::HashSet;
use std::ffi::CString;
use std::fs::File;
use std::path::Path;
use std::{io, ptr};

use super::{Acl, Entry, check, sys};
use crate::control::Reservation;
use crate::mutations::{open_attributes, open_descendant, plan_attributes};

const READ: u64 = 1 << 1 | 1 << 7 | 1 << 9 | 1 << 11;
const RUN: u64 = 1 << 3;
const WRITE: u64 = 1 << 2 | 1 << 5 | 1 << 8 | 1 << 10;
const DELETE_INSIDE: u64 = 1 << 6;
const FILES_INHERIT: u32 = 1 << 5;
const FOLDERS_INHERIT: u32 = 1 << 6;

/// `membership.h`.
mod ids {
    use std::ffi::c_int;
    pub const USER: c_int = 0;
    pub const GROUP: c_int = 1;
    unsafe extern "C" {
        pub fn mbr_uid_to_uuid(id: u32, uuid: *mut u8) -> c_int;
        pub fn mbr_gid_to_uuid(id: u32, uuid: *mut u8) -> c_int;
        pub fn mbr_uuid_to_id(uuid: *const u8, id: *mut u32, kind: *mut c_int) -> c_int;
    }
}

/// What a person gets, in Finder's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessLevel {
    ReadWrite,
    Read,
    /// A drop box.
    Write,
}

impl AccessLevel {
    pub const ALL: [Self; 3] = [Self::ReadWrite, Self::Read, Self::Write];

    pub fn label(self) -> &'static str {
        match self {
            Self::ReadWrite => "Read & Write",
            Self::Read => "Read only",
            Self::Write => "Write only (Drop Box)",
        }
    }

    fn rights(self, folder: bool) -> u64 {
        let write = WRITE | if folder { DELETE_INSIDE } else { 0 };
        match self {
            Self::ReadWrite => READ | RUN | write,
            Self::Read => READ | RUN,
            Self::Write => WRITE | if folder { RUN } else { 0 },
        }
    }
}

/// One rule of an item's access list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessRule {
    /// The user's or group's name, or its number if it has none here.
    pub who: String,
    pub group: bool,
    pub allow: bool,
    rights: u64,
    id: [u8; 16],
    /// Handed down by the folder above.
    pub inherited: bool,
}

impl AccessRule {
    /// "Read & Write", or the rights by name.
    pub fn rights(&self) -> String {
        const READS: u64 = 1 << 1;
        const WRITES: u64 = 1 << 2;
        let simple = match (self.rights & READS != 0, self.rights & WRITES != 0) {
            (true, true) => Some("Read & Write"),
            (true, false) if self.rights & !(READ | RUN | 1 << 20) == 0 => Some("Read only"),
            (false, true) => Some("Write only"),
            _ => None,
        };
        // What is refused is best named exactly.
        if let Some(simple) = simple.filter(|_| self.allow) {
            return simple.into();
        }
        let words: Vec<&str> = [
            (1 << 1, "read"),
            (1 << 2, "write"),
            (1 << 3, "run or go in"),
            (1 << 4, "delete"),
            (1 << 5, "add to it"),
            (1 << 6, "delete what is inside"),
            (1 << 8 | 1 << 10, "change its information"),
            (1 << 12 | 1 << 13, "change permissions"),
        ]
        .into_iter()
        .filter(|(bits, _)| self.rights & bits != 0)
        .map(|(_, word)| word)
        .collect();
        if words.is_empty() {
            "see its information".into()
        } else {
            words.join(", ")
        }
    }

    fn same(&self, other: &Self) -> bool {
        (self.allow, self.rights, self.id) == (other.allow, other.rights, other.id)
    }
}

#[derive(Clone, Debug)]
pub enum RuleChange {
    /// For the user or group called `who`.
    Add {
        who: String,
        level: AccessLevel,
    },
    Remove(AccessRule),
}

/// How a change went: how many items have it, and the first that couldn't.
#[derive(Debug, Default)]
pub struct RuleReport {
    pub updated: usize,
    pub failed: usize,
    pub first_error: Option<String>,
}

fn describe(entry: Entry<'_>) -> io::Result<AccessRule> {
    let (tag, rights, id) = entry.rule()?;
    let (mut number, mut kind) = (0, 0);
    // SAFETY: a 16-byte identifier, and room for both answers.
    let known = unsafe { ids::mbr_uuid_to_id(id.as_ptr(), &mut number, &mut kind) } == 0;
    let group = kind == ids::GROUP;
    let name = known.then(|| match kind {
        ids::USER => xx_core::info::user_name(number),
        _ => xx_core::info::group_name(number),
    });
    Ok(AccessRule {
        who: name.flatten().unwrap_or_else(|| match known {
            true => number.to_string(),
            false => "Someone this Mac doesn't know".into(),
        }),
        group,
        allow: tag != sys::DENY,
        rights,
        id,
        inherited: entry.inherited(),
    })
}

/// The rules of `path`, in the order macOS checks them. None is usual.
pub fn access_rules(path: &Path) -> io::Result<Vec<AccessRule>> {
    let file = open_attributes(path, rustix::fs::OFlags::empty())?;
    Acl::read(&file)?
        .entries()
        .into_iter()
        .map(describe)
        .collect()
}

/// The identifier of the user or the group called `who`. A user wins.
fn identify(who: &str) -> io::Result<[u8; 16]> {
    let missing = || {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("There is no user or group called “{who}”"),
        )
    };
    let name = CString::new(who.trim())?;
    let mut id = [0; 16];
    // SAFETY: the name is terminated; the records are read at once, before another call of
    // this thread could replace them, and only for their number.
    let found = unsafe {
        let user = libc::getpwnam(name.as_ptr());
        if let Some(user) = user.as_ref() {
            ids::mbr_uid_to_uuid(user.pw_uid, id.as_mut_ptr())
        } else if let Some(group) = libc::getgrnam(name.as_ptr()).as_ref() {
            ids::mbr_gid_to_uuid(group.gr_gid, id.as_mut_ptr())
        } else {
            return Err(missing());
        }
    };
    if found == 0 { Ok(id) } else { Err(missing()) }
}

/// Change one rule of `path`, and for a folder those of everything `inside` it. `seen` are the
/// rules the user was shown; if they are others by now, nothing changes.
pub fn change_rules(
    path: &Path,
    seen: &[AccessRule],
    change: &RuleChange,
    inside: bool,
) -> io::Result<RuleReport> {
    xx_core::shares::refuse_writes(path)?;
    let id = match change {
        RuleChange::Add { who, .. } => identify(who)?,
        RuleChange::Remove(rule) => rule.id,
    };
    let root = open_attributes(path, rustix::fs::OFlags::empty())?;
    let meta = root.metadata()?;
    use std::os::unix::fs::MetadataExt;
    let _queue = Reservation::acquire(HashSet::from([meta.dev()]), || Ok(()))?;
    if access_rules(path)? != seen {
        return Err(io::Error::other(
            "Its permissions changed since they were shown",
        ));
    }
    let mut report = RuleReport::default();
    // The top item first: if that is refused, nothing inside is touched.
    apply(&root, change, id)?;
    report.updated = 1;
    if inside && meta.is_dir() {
        for (relative, expected) in plan_attributes(&root)? {
            let done = open_descendant(&root, &relative)
                .map_err(io::Error::from)
                .and_then(|file| {
                    let now = file.metadata()?;
                    if (now.dev(), now.ino()) != (expected.identity.0, expected.identity.1) {
                        return Err(io::Error::other("Item changed after planning"));
                    }
                    apply(&file, change, id)
                });
            match done {
                Ok(()) => report.updated += 1,
                Err(error) => {
                    report.failed += 1;
                    (report.first_error)
                        .get_or_insert_with(|| format!("{} · {error}", relative.display()));
                }
            }
        }
    }
    Ok(report)
}

fn apply(file: &File, change: &RuleChange, id: [u8; 16]) -> io::Result<()> {
    let acl = Acl::read(file)?;
    let folder = file.metadata()?.is_dir();
    let mut result = Acl::new()?;
    match change {
        RuleChange::Remove(rule) => {
            let mut changed = false;
            for entry in acl.entries() {
                if describe(entry)?.same(rule) {
                    changed = true;
                } else {
                    result.push(entry, entry.rule()?.1)?;
                }
            }
            if !changed {
                return Ok(());
            }
        }
        RuleChange::Add { level, .. } => {
            let rights = level.rights(folder);
            // macOS checks in this order: refusals, what is allowed, then what the folder
            // above handed down. A new rule replaces what the same person was allowed here.
            let mut added = false;
            for entry in acl.entries() {
                let (tag, mask, who) = entry.rule()?;
                let allowed_here = tag != sys::DENY && !entry.inherited();
                if !added && (allowed_here || entry.inherited()) {
                    result.allow(id, rights, folder)?;
                    added = true;
                }
                if !(allowed_here && who == id) {
                    result.push(entry, mask)?;
                }
            }
            if !added {
                result.allow(id, rights, folder)?;
            }
        }
    }
    result.write(file)
}

impl Acl {
    /// Append a rule that lets `id` have `rights`, also in what a `folder` gets later.
    fn allow(&mut self, id: [u8; 16], rights: u64, folder: bool) -> io::Result<()> {
        let (mut entry, mut flags) = (ptr::null_mut(), ptr::null_mut());
        // SAFETY: as in `push`; the identifier is copied by the call.
        unsafe {
            check(sys::acl_create_entry(&mut self.0, &mut entry))?;
            check(sys::acl_set_tag_type(entry, sys::ALLOW))?;
            check(sys::acl_set_qualifier(entry, id.as_ptr().cast()))?;
            check(sys::acl_set_permset_mask_np(entry, rights))?;
            if folder {
                check(sys::acl_get_flagset_np(entry, &mut flags))?;
                check(sys::acl_add_flag_np(flags, FILES_INHERIT))?;
                check(sys::acl_add_flag_np(flags, FOLDERS_INHERIT))?;
                check(sys::acl_set_flagset_np(entry, flags))?;
            }
        }
        Ok(())
    }
}

/// Lock or unlock `path` itself, as Finder's Get Info does. Only its owner can.
pub fn set_locked(path: &Path, locked: bool) -> io::Result<()> {
    xx_core::shares::refuse_writes(path)?;
    let file = open_attributes(path, rustix::fs::OFlags::empty())?;
    let flags = std::os::macos::fs::MetadataExt::st_flags(&file.metadata()?);
    let wanted = match locked {
        true => flags | libc::UF_IMMUTABLE,
        false => flags & !libc::UF_IMMUTABLE,
    };
    if wanted == flags {
        return Ok(());
    }
    super::set_flags(&file, wanted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn listed(path: &Path) -> String {
        let out = Command::new("/bin/ls")
            .arg("-led")
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    fn add(path: &Path, who: &str, level: AccessLevel, inside: bool) -> io::Result<RuleReport> {
        let change = RuleChange::Add {
            who: who.into(),
            level,
        };
        change_rules(path, &access_rules(path)?, &change, inside)
    }

    #[test]
    fn a_rule_is_added_replaced_and_removed_and_others_stay() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(access_rules(&file).unwrap().is_empty());
        let status = Command::new("/bin/chmod")
            .args(["+a", "everyone deny delete"])
            .arg(&file)
            .status();
        assert!(status.unwrap().success());

        add(&file, "staff", AccessLevel::Read, false).unwrap();
        let rules = access_rules(&file).unwrap();
        assert_eq!(rules.len(), 2, "{rules:?}");
        assert_eq!(
            (rules[0].allow, rules[0].rights()),
            (false, "delete".into())
        );
        assert_eq!(rules[0].who, "everyone");
        let staff = &rules[1];
        assert_eq!((staff.who.as_str(), staff.group), ("staff", true));
        assert_eq!((staff.allow, staff.rights()), (true, "Read only".into()));
        assert!(
            listed(&file).contains("group:staff allow read"),
            "{}",
            listed(&file)
        );

        add(&file, "staff", AccessLevel::ReadWrite, false).unwrap();
        let rules = access_rules(&file).unwrap();
        assert_eq!(rules.len(), 2, "replaced: {rules:?}");
        assert_eq!(rules[1].rights(), "Read & Write");

        let stale = &rules[..1];
        let change = RuleChange::Remove(rules[1].clone());
        assert!(change_rules(&file, stale, &change, false).is_err());
        change_rules(&file, &rules, &change, false).unwrap();
        let rules = access_rules(&file).unwrap();
        assert_eq!(rules.len(), 1);
        assert!(!rules[0].allow, "the refusal stays");
        assert!(add(&file, "nobody-by-this-name", AccessLevel::Read, false).is_err());
    }

    #[test]
    fn enclosed_items_keep_the_rules_they_had() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("top");
        std::fs::create_dir_all(top.join("inner")).unwrap();
        let deep = top.join("inner/deep");
        std::fs::write(&deep, b"x").unwrap();
        std::os::unix::fs::symlink(dir.path(), top.join("out")).unwrap();
        add(&deep, "wheel", AccessLevel::Write, false).unwrap();

        let report = add(&top, "staff", AccessLevel::Read, true).unwrap();
        assert_eq!((report.updated, report.failed), (3, 0), "{report:?}");
        let who = |path: &Path| -> Vec<String> {
            let rules = access_rules(path).unwrap();
            rules.into_iter().map(|rule| rule.who).collect()
        };
        assert_eq!(who(&deep), ["staff", "wheel"]);
        assert!(who(dir.path()).is_empty(), "the link wasn't followed");

        // What is made later gets it too.
        std::fs::write(top.join("later"), b"").unwrap();
        let later = access_rules(&top.join("later")).unwrap();
        assert!(later[0].inherited && later[0].who == "staff");

        let rules = access_rules(&top).unwrap();
        change_rules(&top, &rules, &RuleChange::Remove(rules[0].clone()), true).unwrap();
        assert_eq!(who(&deep), ["wheel"]);
        assert!(who(&top).is_empty());
    }

    #[test]
    fn a_locked_item_says_so_and_can_be_unlocked() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        set_locked(&file, true).unwrap();
        assert_eq!(
            crate::locked_items(std::slice::from_ref(&file)),
            std::slice::from_ref(&file)
        );
        assert!(std::fs::write(&file, b"y").is_err());
        assert!(add(&file, "staff", AccessLevel::Read, false).is_err());
        set_locked(&file, false).unwrap();
        std::fs::write(&file, b"y").unwrap();
    }
}
