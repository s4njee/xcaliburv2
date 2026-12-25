//! What a file has besides its content: extended attributes, ACLs, labels
//! and the names of its owner. xc reads them (xc LIB-8).

use nix::unistd::{Gid, Group, Uid, User};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
use std::rc::Rc;
use xb_format::Metadata;
use xb_format::snapshot::{Acl, ByteName, Entry, Xattr};
use xc_core::diagnostics::{self, Warning};
use xc_core::stream::meta::{Keep, MemberMeta};

pub(crate) const SELINUX: &str = "security.selinux";

/// The part of an entry's metadata that takes more than a `stat` to read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Attributes {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub xattrs: Vec<Xattr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acl: Option<Acl>,
}

impl Attributes {
    pub fn of(entry: &Entry) -> Self {
        Self {
            xattrs: entry.xattrs.clone(),
            acl: entry.acl.clone(),
        }
    }

    pub fn put(self, entry: &mut Entry) {
        entry.xattrs = self.xattrs;
        entry.acl = self.acl;
    }
}

/// Read the attributes of `path` itself into `into`. Attributes that cannot
/// be read are left out, and the returned messages say which.
pub(crate) fn read(path: &Path, into: &mut Metadata) -> io::Result<Vec<String>> {
    let messages = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&messages);
    let meta = diagnostics::scope(
        move |warning| sink.borrow_mut().push(describe(warning)),
        || MemberMeta::read(path, path, Keep::All),
    )
    .map_err(io::Error::other)?;
    let mut messages = messages.take();
    into.xattrs = meta
        .xattrs
        .into_iter()
        .map(|(name, value)| (OsString::from_vec(name), value))
        .collect();
    if let Some(label) = meta.selinux {
        into.xattrs.insert(SELINUX.into(), label);
    }
    let mut text = |acl: Option<Vec<u8>>| {
        let acl = String::from_utf8(acl?);
        if acl.is_err() {
            messages.push("the ACL is not text".into());
        }
        acl.ok().filter(|text| !text.is_empty())
    };
    into.acl_access = text(meta.acl);
    into.acl_default = text(meta.default_acl);
    Ok(messages)
}

pub(crate) fn describe(warning: &Warning) -> String {
    match warning {
        Warning::AttributeNotStored { name, reason, .. } => format!("{name}: {reason}"),
        Warning::SelinuxRead { reason, .. } | Warning::SelinuxWrite { reason, .. } => {
            format!("SELinux label: {reason}")
        }
        other => format!("{other:?}"),
    }
}

/// The names of users and groups, each looked up once.
#[derive(Default)]
pub(crate) struct Names {
    users: HashMap<u32, Option<OsString>>,
    groups: HashMap<u32, Option<OsString>>,
}

impl Names {
    pub fn fill(&mut self, meta: &mut Metadata) {
        let found = |name: String| Some(OsString::from(name)).filter(|name| !name.is_empty());
        meta.uname = self
            .users
            .entry(meta.uid)
            .or_insert_with(|| {
                let user = User::from_uid(Uid::from_raw(meta.uid)).ok().flatten()?;
                found(user.name)
            })
            .clone();
        meta.gname = self
            .groups
            .entry(meta.gid)
            .or_insert_with(|| {
                let group = Group::from_gid(Gid::from_raw(meta.gid)).ok().flatten()?;
                found(group.name)
            })
            .clone();
    }
}

/// The value of an attribute as it was on disk.
pub(crate) fn xattr_bytes(xattr: &Xattr) -> io::Result<(Vec<u8>, Vec<u8>)> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let ByteName(name) = &xattr.name;
    let value = STANDARD
        .decode(&xattr.value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok((name.clone().into_os_string().into_vec(), value))
}

/// For xc's restorer.
pub(crate) fn member_meta(entry: &Entry, meta: &mut MemberMeta) -> io::Result<()> {
    for xattr in &entry.xattrs {
        let (name, value) = xattr_bytes(xattr)?;
        if name == SELINUX.as_bytes() {
            meta.selinux = Some(value);
        } else {
            meta.xattrs.insert(name, value);
        }
    }
    if let Some(acl) = &entry.acl {
        meta.acl = acl.access.clone().map(String::into_bytes);
        meta.default_acl = acl.default.clone().map(String::into_bytes);
    }
    Ok(())
}
