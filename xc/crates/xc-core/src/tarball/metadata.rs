//! GNU tar attributes carried by POSIX PAX records.
mod mapping;
mod mode;

pub use mapping::AccountMap;
pub use mode::Mode;

use super::Pax;
use crate::diagnostics::{self, Warning};
use crate::entry::{Entry, Kind, Restore, Source, selinux};
use crate::error::{Context, Result};
#[cfg(target_os = "linux")]
use crate::error::{bail, ensure};
use crate::platform::MetadataExt;
use filetime::FileTime;
#[cfg(unix)]
use std::cell::RefCell;
#[cfg(target_os = "linux")]
use std::collections::BTreeSet;
#[cfg(unix)]
use std::collections::{BTreeMap, HashMap};
#[cfg(target_os = "linux")]
use std::ffi::OsString;
use std::ffi::{CStr, CString, OsStr};
use std::fs::File;
use std::io::{self, Write};
#[cfg(unix)]
use std::ptr;
#[cfg(unix)]
use std::time::{Duration, Instant};
use tar::Header;
#[cfg(unix)]
use xattr::FileExt;

#[cfg(target_os = "linux")]
const ACL_ACCESS: &str = "system.posix_acl_access";
#[cfg(target_os = "linux")]
const ACL_DEFAULT: &str = "system.posix_acl_default";
const PAX_ACCESS: &[u8] = b"SCHILY.acl.access";
const PAX_DEFAULT: &[u8] = b"SCHILY.acl.default";
#[cfg(target_os = "macos")]
const PAX_FLAGS: &[u8] = b"SCHILY.fflags";
const PAX_XATTR: &[u8] = b"SCHILY.xattr.";
/// The access control list of macOS, FreeBSD and NFSv4.
#[cfg(target_os = "macos")]
const PAX_ACE: &[u8] = b"SCHILY.acl.ace";

pub(super) type Fields = Vec<(Vec<u8>, Vec<u8>)>;

#[derive(Default)]
pub struct Attributes {
    pub xattrs: bool,
    pub acls: bool,
    pub selinux: bool,
    include: Vec<CString>,
    exclude: Vec<CString>,
    /// Go on without an attribute that can't be read or is too large to store.
    lenient: bool,
    /// Also what gets in the way of an archive for someone else: on macOS, ACLs, flags against changes
    /// and when files were made.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    complete: bool,
}

/// The most that the attributes of one member may take in an archive that xc makes. A reader refuses
/// a header of more than 16 MiB.
#[cfg(unix)]
const MAX_ATTRIBUTES: usize = 8 << 20;

/// What `xc` stores and restores without being asked (XS-1). The names that say where a file was
/// downloaded from are left out, because archives are given to others.
const EVERYDAY: &[&str] = if cfg!(target_os = "macos") {
    &[
        "user.*",
        "com.apple.quarantine",
        "com.apple.FinderInfo",
        "com.apple.ResourceFork",
        "com.apple.metadata:_kMDItemUserTags",
    ]
} else {
    &["user.*"]
};
const PRIVATE: &[&str] = &["user.xdg.origin.*", "user.xdg.referrer.*"];

/// Whether the PAX record `key` holds an extended attribute, an ACL or a security label.
pub(crate) fn is_attribute(key: &[u8]) -> bool {
    [
        &b"SCHILY.xattr."[..],
        b"SCHILY.acl.",
        b"LIBARCHIVE.xattr.",
        b"RHT.security.",
    ]
    .iter()
    .any(|prefix| key.starts_with(prefix))
}

impl Attributes {
    /// The attributes that `xc` keeps by default: those that a person or a program gave a file, not
    /// those of the system. ACLs only with `acls`.
    pub fn everyday(xattrs: bool, acls: bool) -> Self {
        let names = |names: &[&str]| {
            names
                .iter()
                .map(|name| CString::new(*name).expect("no NUL in it"))
                .collect()
        };
        Self {
            xattrs,
            acls,
            selinux: false,
            include: names(EVERYDAY),
            exclude: names(PRIVATE),
            lenient: true,
            complete: false,
        }
    }

    /// Every attribute that can be read. What the kernel has in a form of its own, ACLs and labels,
    /// isn't also stored as an extended attribute.
    pub fn all() -> Self {
        let names = |names: &[&CStr]| names.iter().map(|&name| name.into()).collect();
        Self {
            xattrs: true,
            acls: true,
            selinux: true,
            include: names(&[c"*"]),
            exclude: names(&[
                c"system.posix_acl_*",
                c"security.selinux",
                c"com.apple.system.*",
                // The system gives every file its own, which nothing can change.
                c"com.apple.provenance",
            ]),
            lenient: true,
            complete: true,
        }
    }

    /// What to restore of `stored`, the attributes of a member of `kind`, and whether that leaves
    /// any out.
    pub(crate) fn restore_stored(
        &self,
        kind: &Kind,
        stored: super::Pax,
    ) -> Result<(Restore, bool)> {
        if stored.records().next().is_none() {
            return Ok((Restore::default(), false));
        }
        let mut restore = Restore {
            lenient: self.lenient,
            ..Restore::default()
        };
        self.restore_into(kind, &stored, &mut restore)?;
        let attributes = stored
            .records()
            .filter(|(key, _)| {
                is_attribute(key)
                    // bsdtar stores an attribute in both forms.
                    && key
                        .strip_prefix(b"LIBARCHIVE.xattr.")
                        .is_none_or(|name| stored.get(&[PAX_XATTR, name].concat()).is_none())
            })
            .count();
        Ok((restore, attributes > restore_count(&stored, self, kind)))
    }

    pub fn mask(&mut self, pattern: &OsStr, include: bool) -> Result<()> {
        let pattern = CString::new(pattern.as_encoded_bytes()).context("NUL in xattr mask")?;
        self.xattrs = true;
        if include {
            self.include.push(pattern);
        } else {
            self.exclude.push(pattern);
        }
        Ok(())
    }

    pub fn active(&self) -> bool {
        self.xattrs || self.acls || self.selinux
    }

    pub fn listing_marker(&self, pax: &Pax) -> Option<char> {
        if self.acls && (pax.get(PAX_ACCESS).is_some() || pax.get(PAX_DEFAULT).is_some()) {
            Some('+')
        } else if self.selinux && pax.get(selinux::PAX_KEY).is_some() {
            Some('.')
        } else if self.xattrs
            && pax.records().any(|(key, _)| {
                key.strip_prefix(PAX_XATTR)
                    .is_some_and(|name| self.permits(name, false))
            })
        {
            Some('*')
        } else {
            self.active().then_some(' ')
        }
    }

    pub fn list_details(&self, out: &mut dyn Write, pax: &Pax) -> io::Result<()> {
        if let Some(label) = pax.get(selinux::PAX_KEY).filter(|_| self.selinux) {
            out.write_all(b"  s: ")?;
            out.write_all(selinux::context(label))?;
            writeln!(out)?;
        }
        if self.acls && (pax.get(PAX_ACCESS).is_some() || pax.get(PAX_DEFAULT).is_some()) {
            out.write_all(b"  a: ")?;
            let mut first = true;
            for (key, prefix) in [
                (PAX_ACCESS, b"".as_slice()),
                (PAX_DEFAULT, b"default:".as_slice()),
            ] {
                if let Some(value) = pax.get(key) {
                    for line in value.split(|&byte| byte == b'\n' || byte == b',') {
                        let line = line.trim_ascii();
                        if line.is_empty() {
                            continue;
                        }
                        if !first {
                            out.write_all(b",")?;
                        }
                        first = false;
                        out.write_all(prefix)?;
                        out.write_all(line)?;
                    }
                }
            }
            writeln!(out)?;
        }
        if self.xattrs {
            for (key, value) in pax.records() {
                if let Some(name) = key
                    .strip_prefix(PAX_XATTR)
                    .filter(|name| self.permits(name, false))
                {
                    write!(out, "  x: {} ", value.len())?;
                    out.write_all(name)?;
                    writeln!(out)?;
                }
            }
        }
        Ok(())
    }

    fn permits(&self, name: &[u8], writing: bool) -> bool {
        if name.contains(&0) {
            return false;
        }
        let matches = |masks: &[CString]| {
            masks
                .iter()
                .any(|mask| super::pax_options::matches(mask, name))
        };
        (if self.include.is_empty() {
            writing
                || name.starts_with(b"user.")
                || (cfg!(target_os = "macos")
                    && matches!(
                        name,
                        b"com.apple.quarantine"
                            | b"com.apple.FinderInfo"
                            | b"com.apple.ResourceFork"
                    ))
        } else {
            matches(&self.include)
        }) && !matches(&self.exclude)
    }

    #[cfg(unix)]
    pub(super) fn gather(
        &self,
        source: &Source,
        file: Option<&File>,
        #[cfg_attr(not(target_os = "linux"), allow(unused_variables))] numeric: bool,
        fields: &mut Fields,
    ) -> Result<()> {
        if !self.active() {
            return Ok(());
        }
        let mut stored = 0;
        let left_out = |name: &OsStr, reason: String| {
            diagnostics::warn(Warning::AttributeNotStored {
                path: source.disk.clone(),
                name: name.to_string_lossy().into_owned(),
                reason,
            });
        };
        #[cfg(target_os = "linux")]
        let directory = matches!(source.entry.kind, Kind::Directory);
        let unsupported = |error: &io::Error| error.kind() == io::ErrorKind::Unsupported;
        let get = |name: &OsStr| -> io::Result<Option<Vec<u8>>> {
            (match file {
                Some(file) => file.get_xattr(name),
                None => xattr::get(&source.disk, name),
            })
            .or_else(|error| {
                if unsupported(&error) {
                    Ok(None)
                } else {
                    Err(error)
                }
            })
        };
        #[cfg(target_os = "linux")]
        if self.acls && !matches!(source.entry.kind, Kind::Symlink(_)) {
            let access = get(OsStr::new(ACL_ACCESS))?;
            let default = if directory {
                get(OsStr::new(ACL_DEFAULT))?
            } else {
                None
            };
            if access.is_some() || default.is_some() {
                let access = access.map_or_else(
                    || Ok(Acl::mode(source.entry.mode)),
                    |bytes| Acl::from_binary(&bytes),
                )?;
                fields.push((PAX_ACCESS.to_vec(), access.text(numeric)));
                if let Some(default) = default {
                    fields.push((
                        PAX_DEFAULT.to_vec(),
                        Acl::from_binary(&default)?.text(numeric),
                    ));
                }
            }
        }
        #[cfg(target_os = "macos")]
        if self.acls && self.complete && matches!(source.entry.kind, Kind::File | Kind::Directory) {
            match crate::macos_acl::read(&source.disk, file, source.entry.mode & 0o7777) {
                Ok(Some(list)) => fields.push((PAX_ACE.to_vec(), list)),
                Ok(None) => {}
                Err(error) => left_out(OsStr::new("ACL"), error.to_string()),
            }
        }
        #[cfg(target_os = "linux")]
        if self.selinux
            && let Some(label) = selinux::get(source, file)
        {
            fields.push((selinux::PAX_KEY.to_vec(), selinux::context(&label).to_vec()));
        }
        if self.xattrs {
            #[cfg(target_os = "macos")]
            if matches!(source.entry.kind, Kind::File | Kind::Directory)
                && let Some(flags) =
                    crate::macos_metadata::pax_flags(&source.metadata, self.complete)
            {
                fields.push((PAX_FLAGS.to_vec(), flags));
            }
            let names = match file {
                Some(file) => file.list_xattr(),
                None => xattr::list(&source.disk),
            };
            match names {
                Ok(names) => {
                    for name in names {
                        if !self.permits(name.as_encoded_bytes(), true) {
                            continue;
                        }
                        let value = match get(&name) {
                            Ok(Some(value)) => value,
                            Ok(None) => continue,
                            Err(error) if self.lenient => {
                                left_out(&name, error.to_string());
                                continue;
                            }
                            Err(error) => return Err(error.into()),
                        };
                        stored += value.len();
                        if self.lenient && stored > MAX_ATTRIBUTES {
                            left_out(&name, "it is too large for a tar header".to_owned());
                            stored -= value.len();
                            continue;
                        }
                        {
                            let mut key = PAX_XATTR.to_vec();
                            key.extend_from_slice(name.as_encoded_bytes());
                            fields.push((key, value));
                        }
                    }
                }
                Err(error) if unsupported(&error) => {}
                Err(error) if self.lenient => {
                    left_out(OsStr::new("extended attributes"), error.to_string());
                }
                Err(error) => return Err(error).context("listing extended attributes"),
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(super) fn gather(
        &self,
        source: &Source,
        _: Option<&File>,
        _: bool,
        _: &mut Fields,
    ) -> Result<()> {
        if self.active() {
            diagnostics::warn(Warning::AttributeNotStored {
                path: source.disk.clone(),
                name: "POSIX filesystem attributes".to_owned(),
                reason: "Windows does not provide these attributes".to_owned(),
            });
        }
        Ok(())
    }

    pub fn restore(
        &self,
        entry: &Entry,
        header: &Header,
        pax: &Pax,
        owner: bool,
        numeric: bool,
    ) -> Result<Restore> {
        let mut result = Restore {
            owner: owner
                .then(|| archive_owner(header, pax, numeric))
                .transpose()?,
            #[cfg(target_os = "linux")]
            selinux: pax
                .get(selinux::PAX_KEY)
                .filter(|_| {
                    self.selinux && !matches!(entry.kind, Kind::Hardlink(_) | Kind::Unsupported)
                })
                .map(selinux::terminated),
            ..Restore::default()
        };
        self.restore_into(&entry.kind, pax, &mut result)?;
        Ok(result)
    }

    #[cfg(unix)]
    fn restore_into(&self, kind: &Kind, pax: &Pax, result: &mut Restore) -> Result<()> {
        if !matches!(kind, Kind::File | Kind::Directory) {
            return Ok(());
        }
        let mut values = BTreeMap::new();
        #[cfg(target_os = "linux")]
        if self.acls {
            if let Some(value) = pax.get(PAX_ACCESS) {
                values.insert(OsString::from(ACL_ACCESS), Acl::from_text(value)?.binary());
            } else {
                // Replace any access ACL inherited during creation with the
                // effective mode (which may include an umask).
                result.clear_xattrs.push(OsString::from(ACL_ACCESS));
            }
            if matches!(kind, Kind::Directory) {
                if let Some(value) = pax.get(PAX_DEFAULT).filter(|bytes| !bytes.is_empty()) {
                    values.insert(OsString::from(ACL_DEFAULT), Acl::from_text(value)?.binary());
                } else {
                    result.clear_xattrs.push(OsString::from(ACL_DEFAULT));
                }
            }
        }
        if self.xattrs {
            #[cfg(target_os = "macos")]
            if let Some(flags) = pax.get(PAX_FLAGS) {
                let (now, last) = crate::macos_metadata::parse_pax_flags(flags, self.complete);
                result.bsd_flags = Some(now);
                result.last.flags = last;
            }
            #[cfg(target_os = "macos")]
            if self.acls && self.complete {
                result.last.acl = pax.get(PAX_ACE).map(<[u8]>::to_vec);
                result.clear_acl = true;
            }
            for (key, value) in pax.records() {
                if let Some(name) = key
                    .strip_prefix(PAX_XATTR)
                    .filter(|name| self.permits(name, false))
                {
                    values.insert(crate::platform::os_string(name), value.to_vec());
                }
            }
        }
        result.xattrs = values.into_iter().collect();
        Ok(())
    }

    #[cfg(windows)]
    fn restore_into(&self, _: &Kind, _: &Pax, _: &mut Restore) -> Result<()> {
        Ok(())
    }
}

/// How many of the attributes in `stored` are ones that `attributes` restores.
#[cfg(unix)]
fn restore_count(stored: &Pax, attributes: &Attributes, kind: &Kind) -> usize {
    if !matches!(kind, Kind::File | Kind::Directory) {
        return 0;
    }
    stored
        .records()
        .filter(|(key, value)| match key.strip_prefix(PAX_XATTR) {
            Some(name) => attributes.xattrs && attributes.permits(name, false),
            #[cfg(target_os = "macos")]
            None if *key == PAX_ACE => attributes.acls && attributes.complete,
            None => {
                cfg!(target_os = "linux")
                    && attributes.acls
                    && (*key == PAX_ACCESS
                        || *key == PAX_DEFAULT
                            && (value.is_empty() || matches!(kind, Kind::Directory)))
            }
        })
        .count()
}

#[cfg(windows)]
fn restore_count(_: &Pax, _: &Attributes, _: &Kind) -> usize {
    0
}

#[derive(Clone, Debug)]
pub struct Account {
    id: Option<u32>,
    name: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NameKind {
    User,
    Group,
}

impl Account {
    pub fn parse(arg: &OsStr, kind: NameKind, previous: Option<&Self>) -> Result<Self> {
        let bytes = arg.as_encoded_bytes();
        let parse_numeric = |number: &[u8]| {
            if number.is_empty() || number.trim_ascii_start().starts_with(b"-") {
                return Err(mapping::IdError::Invalid);
            }
            mapping::id_number(number)
        };
        let invalid = |num: &[u8]| {
            let name = String::from_utf8_lossy(num);
            anyhow::anyhow!("{name}: Invalid owner or group ID")
        };
        let (id, name) = if let Some(pos) = bytes.iter().position(|&b| b == b':') {
            let number = &bytes[pos + 1..];
            let id = parse_numeric(number).map_err(|_| invalid(number))?;
            (Some(id), (pos != 0).then(|| &bytes[..pos]))
        } else if bytes.first().is_some_and(u8::is_ascii_digit)
            && bytes.iter().all(u8::is_ascii_digit)
        {
            (
                Some(parse_numeric(bytes).map_err(|_| invalid(bytes))?),
                None,
            )
        } else {
            (local_id(bytes, kind), Some(bytes))
        };
        Ok(Self {
            id: id.filter(|&value| value != u32::MAX),
            name: name
                .map(<[u8]>::to_vec)
                .or_else(|| previous.and_then(|p| p.name.clone())),
        })
    }
}

#[derive(Default)]
pub struct CreateMetadata {
    /// Use the supplied entry mode and omit machine-specific access/change times.
    pub reproducible: bool,
    /// Leave access and change times out of a PAX header.
    pub only_modified: bool,
    pub atime: crate::entry::atime::Atime,
    pub attributes: Attributes,
    pub sparse: super::SparseOptions,
    pub owner: Option<Account>,
    pub group: Option<Account>,
    pub owner_map: AccountMap,
    pub group_map: AccountMap,
    pub numeric_owner: bool,
    pub hard_dereference: bool,
    pub time: Option<FileTime>,
    pub clamp: bool,
    pub mode: Option<Mode>,
    pub pax: super::PaxOptions,
}

#[derive(Debug)]
pub struct AccountRange {
    kind: NameKind,
    id: u32,
}

impl std::fmt::Display for AccountRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self.kind {
            NameKind::User => "uid_t",
            NameKind::Group => "gid_t",
        };
        write!(
            f,
            "value {} out of {kind} range 0..{}",
            self.id,
            Self::OCTAL_MAX
        )
    }
}

impl std::error::Error for AccountRange {}

impl AccountRange {
    const OCTAL_MAX: u32 = 0o7777777;
}

impl CreateMetadata {
    /// What the tars that `xc` makes keep of each file (XS-1): its time to the nanosecond, holes, and
    /// with `attributes` its extended attributes and ACLs. For [`Style::Pax`](super::Style::Pax).
    pub fn everyday(attributes: bool) -> Self {
        Self {
            only_modified: true,
            attributes: Attributes::everyday(attributes, attributes),
            sparse: super::SparseOptions {
                enabled: true,
                ..super::SparseOptions::default()
            },
            ..Self::default()
        }
    }

    pub(super) fn effective_time(&self, source: &Source) -> FileTime {
        let original = crate::times::modified(&source.metadata);
        self.time
            .filter(|&time| !self.clamp || time < original)
            .unwrap_or(original)
    }

    pub(super) fn write_header(
        &self,
        header: &mut Header,
        gnu: bool,
        pax: bool,
        source: &Source,
        fields: &mut Fields,
    ) -> Result<Fields, AccountRange> {
        let mut listing = Vec::new();
        let original_uid = source.metadata.uid();
        let original_gid = source.metadata.gid();
        let user = self.owner_map.get(original_uid).or(self.owner.as_ref());
        let group = self.group_map.get(original_gid).or(self.group.as_ref());
        let uid = user.and_then(|account| account.id).unwrap_or(original_uid);
        let gid = group.and_then(|account| account.id).unwrap_or(original_gid);
        let stored_id = |id: u32| {
            if pax && id > AccountRange::OCTAL_MAX {
                0
            } else {
                u64::from(id)
            }
        };
        if !pax && !gnu {
            for (kind, id) in [(NameKind::User, uid), (NameKind::Group, gid)] {
                if id > AccountRange::OCTAL_MAX {
                    return Err(AccountRange { kind, id });
                }
            }
        }
        header.set_uid(stored_id(uid));
        header.set_gid(stored_id(gid));
        if pax && uid > AccountRange::OCTAL_MAX {
            fields.push((b"uid".to_vec(), uid.to_string().into_bytes()));
        }
        if pax && gid > AccountRange::OCTAL_MAX {
            fields.push((b"gid".to_vec(), gid.to_string().into_bytes()));
        }
        if !self.numeric_owner {
            for (account, id, kind, key) in [
                (user, uid, NameKind::User, b"uname"),
                (group, gid, NameKind::Group, b"gname"),
            ] {
                if let Some(name) = account
                    .and_then(|a| a.name.clone())
                    .or_else(|| local_name(id, kind))
                {
                    let field = match kind {
                        NameKind::User => header.as_gnu_mut().map(|header| &mut header.uname),
                        NameKind::Group => header.as_gnu_mut().map(|header| &mut header.gname),
                    };
                    let field = if field.is_some() {
                        field
                    } else {
                        match kind {
                            NameKind::User => header.as_ustar_mut().map(|header| &mut header.uname),
                            NameKind::Group => {
                                header.as_ustar_mut().map(|header| &mut header.gname)
                            }
                        }
                    };
                    if let Some(field) = field {
                        let len = (field.len() - 1).min(name.len());
                        field[..len].copy_from_slice(&name[..len]);
                        if pax && (name.len() > field.len() || !name.is_ascii()) {
                            fields.push((key.to_vec(), name));
                        } else if len < name.len() {
                            // Creation reports the full account name even in a format
                            // whose fixed-width field cannot store it.
                            listing.push((key.to_vec(), name));
                        }
                    }
                }
            }
        }
        let time = self.effective_time(source);
        let seconds = time.unix_seconds();
        if gnu && seconds < 0 {
            let field = &mut header.as_old_mut().mtime;
            field.fill(0xff);
            field[4..].copy_from_slice(&seconds.to_be_bytes());
        } else {
            header.set_mtime(if pax && !(0..=0o77777777777).contains(&seconds) {
                0
            } else {
                seconds.max(0) as u64
            });
        }
        if self.reproducible {
            header.set_mode(source.entry.mode);
            if let Some(gnu) = header.as_gnu_mut() {
                gnu.atime.fill(0);
                gnu.ctime.fill(0);
            }
        }
        if pax {
            if time.nanoseconds() != 0 || !(0..=0o77777777777).contains(&seconds) {
                fields.push((b"mtime".to_vec(), pax_time(time)));
            }
            if !self.reproducible && !self.only_modified {
                fields.push((
                    b"atime".to_vec(),
                    pax_time(crate::times::accessed(&source.metadata)),
                ));
                fields.push((
                    b"ctime".to_vec(),
                    pax_time(FileTime::from_unix_time(
                        source.metadata.ctime(),
                        source.metadata.ctime_nsec() as u32,
                    )),
                ));
            }
        }
        if let Some(mode) = &self.mode {
            header.set_mode(mode.apply(source.entry.mode, source.metadata.is_dir()));
        }
        Ok(listing)
    }
}

pub(super) fn pax_time(time: FileTime) -> Vec<u8> {
    let nanos = i128::from(time.unix_seconds()) * 1_000_000_000 + i128::from(time.nanoseconds());
    let sign = if nanos < 0 { "-" } else { "" };
    let nanos = nanos.abs();
    let seconds = nanos / 1_000_000_000;
    let fraction = nanos % 1_000_000_000;
    if fraction == 0 {
        return format!("{sign}{seconds}").into_bytes();
    }
    let fraction = format!("{fraction:09}");
    format!("{sign}{seconds}.{}", fraction.trim_end_matches('0')).into_bytes()
}

pub fn archive_owner(header: &Header, pax: &Pax, numeric: bool) -> Result<(u32, u32)> {
    let user = pax.get(b"uname").or_else(|| header.username_bytes());
    let group = pax.get(b"gname").or_else(|| header.groupname_bytes());
    local_owner((header.uid()?, user), (header.gid()?, group), numeric)
}

/// The user and group on this system for these numbers and names in an archive.
pub(crate) fn local_owner(
    (uid, user): (u64, Option<&[u8]>),
    (gid, group): (u64, Option<&[u8]>),
    numeric: bool,
) -> Result<(u32, u32)> {
    let uid = u32::try_from(uid).context("archive UID is out of range")?;
    let gid = u32::try_from(gid).context("archive GID is out of range")?;
    let id = |name: Option<&[u8]>, fallback, kind| {
        if numeric {
            fallback
        } else {
            name.filter(|name: &&[u8]| !name.is_empty())
                .and_then(|name| local_id(name, kind))
                .unwrap_or(fallback)
        }
    };
    Ok((
        id(user, uid, NameKind::User),
        id(group, gid, NameKind::Group),
    ))
}

#[cfg(target_os = "linux")]
fn parse_id(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let id = std::str::from_utf8(bytes).ok()?.parse().ok()?;
    (id != u32::MAX).then_some(id)
}

/// Answers of the account database, which can take longer than archiving a small file.
#[cfg(unix)]
struct Accounts {
    names: HashMap<(NameKind, u32), Option<Vec<u8>>>,
    ids: HashMap<(NameKind, Vec<u8>), Option<u32>>,
    since: Instant,
}

#[cfg(unix)]
impl Accounts {
    /// A program can run for days, and accounts change.
    const LIFETIME: Duration = Duration::from_secs(5);
    /// An archive can name any number of accounts.
    const MOST: usize = 1024;

    fn with<T>(ask: impl FnOnce(&mut Self) -> T) -> T {
        thread_local! {
            static KNOWN: RefCell<Option<Accounts>> = const { RefCell::new(None) };
        }
        KNOWN.with_borrow_mut(|known| {
            let fresh = known.take().filter(|known| {
                known.since.elapsed() < Self::LIFETIME
                    && known.names.len() + known.ids.len() < Self::MOST
            });
            ask(known.insert(fresh.unwrap_or_else(|| Self {
                names: HashMap::new(),
                ids: HashMap::new(),
                since: Instant::now(),
            })))
        })
    }
}

#[cfg(unix)]
pub(crate) fn local_name(id: u32, kind: NameKind) -> Option<Vec<u8>> {
    Accounts::with(|known| {
        known
            .names
            .entry((kind, id))
            .or_insert_with(|| lookup(kind, None, id).map(|(_, name)| name))
            .clone()
    })
}

#[cfg(windows)]
pub(crate) fn local_name(_: u32, _: NameKind) -> Option<Vec<u8>> {
    None
}

#[cfg(unix)]
pub(crate) fn local_id(name: &[u8], kind: NameKind) -> Option<u32> {
    let text = CString::new(name).ok()?;
    Accounts::with(|known| {
        *known
            .ids
            .entry((kind, name.to_vec()))
            .or_insert_with(|| lookup(kind, Some(&text), 0).map(|(id, _)| id))
    })
}

#[cfg(windows)]
pub(crate) fn local_id(_: &[u8], _: NameKind) -> Option<u32> {
    None
}

#[cfg(unix)]
fn lookup(kind: NameKind, name: Option<&CStr>, id: u32) -> Option<(u32, Vec<u8>)> {
    let mut buffer = vec![0; 4096];
    loop {
        // SAFETY: The reentrant NSS functions borrow local records and caller-provided
        // storage. Copy the name before that storage is dropped or resized.
        let (code, found) = unsafe {
            match kind {
                NameKind::User => {
                    let mut record = std::mem::zeroed::<libc::passwd>();
                    let mut found = ptr::null_mut();
                    let code = if let Some(name) = name {
                        libc::getpwnam_r(
                            name.as_ptr(),
                            &mut record,
                            buffer.as_mut_ptr(),
                            buffer.len(),
                            &mut found,
                        )
                    } else {
                        libc::getpwuid_r(
                            id,
                            &mut record,
                            buffer.as_mut_ptr(),
                            buffer.len(),
                            &mut found,
                        )
                    };
                    if code == 0 && !found.is_null() && !record.pw_name.is_null() {
                        return Some((
                            record.pw_uid,
                            CStr::from_ptr(record.pw_name).to_bytes().to_vec(),
                        ));
                    }
                    (code, !found.is_null())
                }
                NameKind::Group => {
                    let mut record = std::mem::zeroed::<libc::group>();
                    let mut found = ptr::null_mut();
                    let code = if let Some(name) = name {
                        libc::getgrnam_r(
                            name.as_ptr(),
                            &mut record,
                            buffer.as_mut_ptr(),
                            buffer.len(),
                            &mut found,
                        )
                    } else {
                        libc::getgrgid_r(
                            id,
                            &mut record,
                            buffer.as_mut_ptr(),
                            buffer.len(),
                            &mut found,
                        )
                    };
                    if code == 0 && !found.is_null() && !record.gr_name.is_null() {
                        return Some((
                            record.gr_gid,
                            CStr::from_ptr(record.gr_name).to_bytes().to_vec(),
                        ));
                    }
                    (code, !found.is_null())
                }
            }
        };
        if code != libc::ERANGE || found || buffer.len() >= 65_536 {
            return None;
        }
        buffer.resize(2 * buffer.len(), 0);
    }
}

#[cfg(target_os = "linux")]
const USER_OBJ: u16 = 0x01;
#[cfg(target_os = "linux")]
const USER: u16 = 0x02;
#[cfg(target_os = "linux")]
const GROUP_OBJ: u16 = 0x04;
#[cfg(target_os = "linux")]
const GROUP: u16 = 0x08;
#[cfg(target_os = "linux")]
const MASK: u16 = 0x10;
#[cfg(target_os = "linux")]
const OTHER: u16 = 0x20;
#[cfg(target_os = "linux")]
const UNDEFINED: u32 = u32::MAX;

#[cfg(target_os = "linux")]
struct Ace {
    tag: u16,
    permissions: u16,
    id: u32,
}
#[cfg(target_os = "linux")]
struct Acl(Vec<Ace>);

#[cfg(target_os = "linux")]
impl Acl {
    fn mode(mode: u32) -> Self {
        Self(
            [(USER_OBJ, 6), (GROUP_OBJ, 3), (OTHER, 0)]
                .into_iter()
                .map(|(tag, shift)| Ace {
                    tag,
                    permissions: ((mode >> shift) & 7) as u16,
                    id: UNDEFINED,
                })
                .collect(),
        )
    }

    fn from_binary(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.starts_with(&2u32.to_le_bytes()) && (bytes.len() - 4).is_multiple_of(8),
            "invalid Linux ACL header"
        );
        let entries = bytes[4..]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|bytes| Ace {
                tag: u16::from_le_bytes([bytes[0], bytes[1]]),
                permissions: u16::from_le_bytes([bytes[2], bytes[3]]),
                id: u32::from_le_bytes(bytes[4..].try_into().expect("four byte ACL ID")),
            })
            .collect();
        Self::validated(entries)
    }

    fn from_text(bytes: &[u8]) -> Result<Self> {
        let mut entries = Vec::new();
        for line in bytes.split(|&b| matches!(b, b'\n' | b',')) {
            let line = line
                .split(|&b| b == b'#')
                .next()
                .unwrap_or(line)
                .trim_ascii();
            if line.is_empty() {
                continue;
            }
            let line = line.strip_prefix(b"default:").unwrap_or(line);
            let mut parts = line.split(|&b| b == b':');
            let tag = parts.next().unwrap_or_default();
            let name = parts.next().context("missing ACL name")?;
            let permissions = parts
                .next()
                .context("missing ACL permissions")?
                .trim_ascii();
            let identifier = parts.next().and_then(parse_id);
            let (tag, namespace) = match (tag, name.is_empty()) {
                (b"user" | b"u", true) => (USER_OBJ, None),
                (b"group" | b"g", true) => (GROUP_OBJ, None),
                (b"user" | b"u", false) => (USER, Some(NameKind::User)),
                (b"group" | b"g", false) => (GROUP, Some(NameKind::Group)),
                (b"mask" | b"m", true) => (MASK, None),
                (b"other" | b"o", true) => (OTHER, None),
                _ => bail!("unknown POSIX ACL tag"),
            };
            let id = if let Some(kind) = namespace {
                parse_id(name)
                    .or_else(|| local_id(name, kind))
                    .or(identifier)
                    .with_context(|| {
                        format!("unknown ACL account {}", String::from_utf8_lossy(name))
                    })?
            } else {
                UNDEFINED
            };
            ensure!(permissions.len() == 3, "invalid POSIX ACL permissions");
            let mut mode = 0;
            for (&actual, (flag, bit)) in permissions.iter().zip([(b'r', 4), (b'w', 2), (b'x', 1)])
            {
                if actual == flag {
                    mode |= bit;
                } else {
                    ensure!(actual == b'-', "invalid POSIX ACL permissions");
                }
            }
            entries.push(Ace {
                tag,
                permissions: mode,
                id,
            });
        }
        Self::validated(entries)
    }

    fn validated(mut entries: Vec<Ace>) -> Result<Self> {
        let mut seen = BTreeSet::new();
        for ace in &entries {
            ensure!(
                matches!(ace.tag, USER_OBJ | USER | GROUP_OBJ | GROUP | MASK | OTHER),
                "unsupported POSIX ACL tag"
            );
            ensure!(
                ace.permissions <= 7 && (ace.id != UNDEFINED) == matches!(ace.tag, USER | GROUP),
                "invalid POSIX ACL entry"
            );
            ensure!(seen.insert((ace.tag, ace.id)), "duplicate ACL entry");
        }
        for tag in [USER_OBJ, GROUP_OBJ, OTHER] {
            ensure!(
                seen.contains(&(tag, UNDEFINED)),
                "POSIX ACL requires owner, group and other entries"
            );
        }
        if entries.iter().any(|ace| matches!(ace.tag, USER | GROUP)) {
            ensure!(
                seen.contains(&(MASK, UNDEFINED)),
                "extended ACL requires a mask"
            );
        }
        entries.sort_by_key(|ace| (ace.tag, ace.id));
        Ok(Self(entries))
    }

    fn text(self, numeric: bool) -> Vec<u8> {
        let mut buffer = Vec::new();
        for ace in self.0 {
            let (tag, kind) = match ace.tag {
                USER_OBJ => (b"user".as_slice(), None),
                USER => (b"user".as_slice(), Some(NameKind::User)),
                GROUP_OBJ => (b"group".as_slice(), None),
                GROUP => (b"group".as_slice(), Some(NameKind::Group)),
                MASK => (b"mask".as_slice(), None),
                OTHER => (b"other".as_slice(), None),
                _ => unreachable!(),
            };
            buffer.extend_from_slice(tag);
            buffer.push(b':');
            if let Some(kind) = kind {
                let name = (!numeric)
                    .then(|| local_name(ace.id, kind))
                    .flatten()
                    .unwrap_or_else(|| ace.id.to_string().into_bytes());
                buffer.extend_from_slice(&name);
            }
            buffer.push(b':');
            for (bit, letter) in [(4, b'r'), (2, b'w'), (1, b'x')] {
                buffer.push(if ace.permissions & bit != 0 {
                    letter
                } else {
                    b'-'
                });
            }
            buffer.push(b'\n');
        }
        buffer
    }

    fn binary(self) -> Vec<u8> {
        let mut bytes = 2u32.to_le_bytes().to_vec();
        for ace in self.0 {
            bytes.extend(ace.tag.to_le_bytes());
            bytes.extend(ace.permissions.to_le_bytes());
            bytes.extend(ace.id.to_le_bytes());
        }
        bytes
    }
}
