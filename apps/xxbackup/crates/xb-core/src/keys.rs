//! The keys that open an encrypted repository (SEC-2). Each object in `keys/`
//! has the one identity of the repository, wrapped for a password or for the
//! key of a person. Changing them changes no stored data.

use crate::job::{Error, ErrorKind, Result, Secret};
use crate::repository::{KEYS, Repository, passphrase, wrapped_keys};
use serde::Serialize;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use xb_format::RepositoryIdentity;
use xb_format::snapshot::{Store, random_id};
use xb_store::Backend;
use xc_core::envelope::{
    Header, Identity, PluginPrompts, PluginScope, Unsealer, parse_identities, parse_recipient,
};
use zeroize::Zeroizing;

/// Asks for what age plugins need, such as a PIN.
#[derive(Clone)]
pub struct Prompts(pub Arc<dyn PluginPrompts>);

impl std::fmt::Debug for Prompts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Prompts")
    }
}

/// An identity file has short lines, and few of them.
const MAX_IDENTITIES: u64 = 1 << 20;

/// What a person has instead of a password.
pub(crate) struct Identities {
    /// Lines that can be the key of a repository itself, from a recovery kit.
    own: Vec<RepositoryIdentity>,
    all: Vec<Identity>,
}

impl Identities {
    pub(crate) fn read(path: &Path, prompts: Option<&Prompts>) -> Result<Self> {
        let failed = |error: io::Error| Error::io(error, "read", path);
        let _scope = prompts.map(|prompts| PluginScope::new(Arc::clone(&prompts.0)));
        let mut text = Zeroizing::new(Vec::with_capacity(4 << 10));
        std::fs::File::open(path)
            .map_err(failed)?
            .take(MAX_IDENTITIES)
            .read_to_end(&mut text)
            .map_err(failed)?;
        let own = text
            .split(|&byte| byte == b'\n')
            .filter_map(|line| str::from_utf8(line).ok())
            .filter_map(|line| RepositoryIdentity::from_key(&line.trim().into()).ok())
            .collect();
        let all = parse_identities(&text[..])
            .map_err(|error| error.context(format!("reading {}", path.display())))?;
        Ok(Self { own, all })
    }

    /// The identity of the repository, if one of these opens it.
    pub(crate) fn open(self, store: &dyn Backend) -> Result<Option<RepositoryIdentity>> {
        let keys = wrapped_keys(store)?;
        let unsealer = Unsealer::new(self.all);
        for (_, bytes) in &keys {
            if is_password(bytes)? {
                continue;
            }
            match unsealer.stream(&bytes[..]) {
                Ok(input) => return Ok(Some(RepositoryIdentity::read(input)?)),
                Err(error) if *error.kind() == ErrorKind::WrongPassword => {}
                Err(error) => return Err(error),
            }
        }
        for identity in self.own {
            if fits(store, &identity)? {
                return Ok(Some(identity));
            }
        }
        Ok(None)
    }
}

/// Whether this identity opens what the repository has. Without this check a
/// backup with a wrong one would make snapshots that nobody can read together.
fn fits(store: &dyn Backend, identity: &RepositoryIdentity) -> Result<bool> {
    for directory in ["snapshots/", "parts/"] {
        let objects = store.list(directory)?;
        if let Some(key) = objects.iter().find(|key| key.ends_with(".age")) {
            return Ok(identity.opens(store.get(key)?));
        }
    }
    Err(Error::invalid_request(
        "the repository is empty, so nothing shows whether this is its key. Use the password",
    ))
}

fn is_password(wrapped: &[u8]) -> Result<bool> {
    Ok(Header::read(wrapped)?.is_some_and(|header| header.is_passphrase()))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Key {
    pub id: String,
    /// Who can open it: "a passphrase" or "1 X25519 key".
    pub kind: String,
}

pub fn list(repo: &Repository) -> Result<Vec<Key>> {
    wrapped_keys(&**repo.store())?
        .into_iter()
        .map(|(id, bytes)| {
            let header = Header::read(&bytes[..])?;
            Ok(Key {
                id,
                kind: header.map_or_else(|| "damaged".into(), |header| header.describe()),
            })
        })
        .collect()
}

fn identity(repo: &Repository) -> Result<&RepositoryIdentity> {
    repo.identity()
        .ok_or_else(|| Error::invalid_request("the repository is not encrypted and has no keys"))
}

fn store_key(repo: &Repository, wrapped: &[u8]) -> Result<String> {
    let id = random_id()?;
    let mut bytes = wrapped;
    repo.store()
        .put_once(&format!("{KEYS}{id}.age"), &mut bytes)?;
    Ok(id)
}

pub fn add_password(repo: &Repository, password: &Secret) -> Result<String> {
    store_key(repo, &identity(repo)?.wrap(&passphrase(password)?)?)
}

/// Let the owner of this age recipient open the repository.
pub fn add_recipient(
    repo: &Repository,
    recipient: &str,
    prompts: Option<&Prompts>,
) -> Result<String> {
    let identity = identity(repo)?;
    let _scope = prompts.map(|prompts| PluginScope::new(Arc::clone(&prompts.0)));
    let recipient = parse_recipient(recipient)?;
    store_key(repo, &identity.wrap_for(recipient)?)
}

/// Remove a key, named by its ID or how that starts. The caller has the
/// repository to itself. Whoever opened it before may have kept its identity.
pub fn remove(repo: &Repository, name: &str) -> Result<String> {
    let mut keys = list(repo)?;
    let count = keys.len();
    keys.retain(|key| !name.is_empty() && key.id.starts_with(name));
    match &keys[..] {
        [] => Err(Error::no_such_member(format!("there is no key {name:?}"))),
        [_, _, ..] => Err(Error::invalid_request(format!(
            "{} keys start with {name}",
            keys.len()
        ))),
        [_] if count == 1 => Err(Error::invalid_request(
            "this is the only key, so nobody could open the repository without it",
        )),
        [key] => {
            repo.store().delete(&format!("{KEYS}{}.age", key.id))?;
            Ok(key.id.clone())
        }
    }
}

/// Replace the keys that the old password opens with one for the new. The
/// caller has the repository to itself.
pub fn change_password(repo: &Repository, old: &Secret, new: &Secret) -> Result<String> {
    let (old, fresh) = (passphrase(old)?, passphrase(new)?);
    let mut opened = Vec::new();
    for (id, bytes) in wrapped_keys(&**repo.store())? {
        if RepositoryIdentity::unwrap(&bytes, &old)?.is_some() {
            opened.push(id);
        }
    }
    if opened.is_empty() {
        return Err(Error::new(
            ErrorKind::WrongPassword,
            "no key of the repository opens with this password",
        ));
    }
    let id = add_password(repo, new)?;
    // The old keys go only if the new one is there and opens.
    let (_, bytes) = wrapped_keys(&**repo.store())?
        .into_iter()
        .find(|(known, _)| *known == id)
        .ok_or_else(|| Error::corrupt("the new key was not stored"))?;
    if RepositoryIdentity::unwrap(&bytes, &fresh)?.is_none() {
        return Err(Error::corrupt("the new key does not open"));
    }
    for id in opened {
        repo.store().delete(&format!("{KEYS}{id}.age"))?;
    }
    Ok(id)
}

/// Write the recovery kit, a page to print, to a new file.
pub fn export(repo: &Repository, location: &Path, file: &Path) -> Result<()> {
    let failed = |error: io::Error| Error::io(error, "create", file);
    // Where the repository is, seen from anywhere.
    let place = match crate::repository::address(location) {
        Some(_) => location.to_owned(),
        None => std::path::absolute(location).unwrap_or_else(|_| location.to_owned()),
    };
    let location = place.to_string_lossy();
    let page = identity(repo)?.recovery_kit(
        &repo.config().repo_id,
        &location,
        &crate::repository::timestamp(),
    )?;
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
        .map_err(failed)?;
    out.write_all(page.as_bytes())
        .and_then(|()| out.sync_all())
        .map_err(failed)
}
