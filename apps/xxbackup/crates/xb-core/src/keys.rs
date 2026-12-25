//! The keys that open an encrypted repository (SEC-2). Each object in `keys/`
//! has the one identity of the repository, wrapped for a password or for the
//! key of a person. Changing them changes no stored data.

use crate::job::{Error, ErrorKind, Result, Secret};
use crate::repository::{KEYS, Repository, passphrase, wrapped_keys};
use serde::Serialize;
use std::collections::HashSet;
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

    /// The identities of the repository, if one of these opens it.
    pub(crate) fn open(self, store: &dyn Backend) -> Result<Option<Ring>> {
        let keys = wrapped_keys(store)?;
        // Any line can be the key of a person, or that of a repository, which
        // since a rotation is there for itself too.
        let mut own: Option<Ring> = None;
        let mut unknown = Vec::new();
        for identity in self.own {
            let ring = Ring::new(identity, &keys);
            if ring.proven {
                if own
                    .as_ref()
                    .is_none_or(|best| ring.earlier.len() > best.earlier.len())
                {
                    own = Some(ring);
                }
            } else if ring.links.is_empty() {
                unknown.push(ring.current);
            }
        }
        if let Some(ring) = own {
            return Ok(fits(store, &ring)?.then_some(ring));
        }
        let unsealer = Unsealer::new(self.all);
        let ring = Ring::find(&keys, |bytes| {
            if is_password(bytes)? {
                return Ok(None);
            }
            match unsealer.stream(bytes) {
                Ok(input) => Ok(Some(RepositoryIdentity::read(input)?)),
                Err(error) if *error.kind() == ErrorKind::WrongPassword => Ok(None),
                Err(error) => Err(error),
            }
        })?;
        if ring.is_some() || unknown.is_empty() {
            return Ok(ring);
        }
        // From a kit, where the newest comes first.
        let mut unknown = unknown.into_iter();
        let ring = unknown.next().map(|current| {
            let mut ring = Ring::new(current, &[]);
            unknown.for_each(|identity| ring.add(identity));
            ring
        });
        match ring {
            Some(ring) if fits(store, &ring)? => Ok(Some(ring)),
            _ => Ok(None),
        }
    }
}

/// The identity for new objects, and those that were replaced since (SEC-7).
/// Each of these is in `keys/` too, wrapped for the one that took its place.
pub(crate) struct Ring {
    current: RepositoryIdentity,
    /// The newest first.
    earlier: Vec<RepositoryIdentity>,
    /// The objects in `keys/` that these have opened.
    links: HashSet<String>,
    /// The current one is in `keys/` for itself.
    proven: bool,
}

type Wrapped = [(String, Vec<u8>)];

impl Ring {
    pub(crate) fn new(current: RepositoryIdentity, keys: &Wrapped) -> Self {
        let mut ring = Self {
            current,
            earlier: Vec::new(),
            links: HashSet::new(),
            proven: false,
        };
        loop {
            let found = keys.iter().find_map(|(id, bytes)| {
                // Damaged ones and passwords are for others to look at.
                let person = is_password(bytes).is_ok_and(|password| !password);
                if ring.links.contains(id) || !person {
                    return None;
                }
                let earlier = ring
                    .all()
                    .find_map(|identity| identity.unwrap_earlier(bytes))?;
                Some((id.clone(), earlier))
            });
            let Some((id, identity)) = found else {
                return ring;
            };
            ring.links.insert(id);
            ring.proven |= identity.is(&ring.current);
            ring.add(identity);
        }
    }

    fn all(&self) -> impl Iterator<Item = &RepositoryIdentity> {
        std::iter::once(&self.current).chain(&self.earlier)
    }

    fn add(&mut self, identity: RepositoryIdentity) {
        if !self.all().any(|known| known.is(&identity)) {
            self.earlier.push(identity);
        }
    }

    /// What `open` finds in the keys. After a rotation that was interrupted a
    /// password can open two, and the newer one opens the other.
    pub(crate) fn find(
        keys: &Wrapped,
        mut open: impl FnMut(&[u8]) -> Result<Option<RepositoryIdentity>>,
    ) -> Result<Option<Self>> {
        let mut best: Option<Self> = None;
        for (id, bytes) in keys {
            if best.as_ref().is_some_and(|best| best.links.contains(id)) {
                continue;
            }
            if let Some(identity) = open(bytes)? {
                let ring = Self::new(identity, keys);
                if best
                    .as_ref()
                    .is_none_or(|best| ring.earlier.len() > best.earlier.len())
                {
                    best = Some(ring);
                }
            }
            // To try a password takes a second, so only where it can matter.
            let rest = |ring: &Self| {
                keys.iter().any(|(id, bytes)| {
                    !ring.links.contains(id) && is_password(bytes).is_ok_and(|it| !it)
                })
            };
            if best.as_ref().is_some_and(|best| !rest(best)) {
                break;
            }
        }
        Ok(best)
    }

    pub(crate) fn open(self, store: Arc<dyn Backend>) -> Result<Repository> {
        let repo = Repository::open_with_identity(store, self.current)?;
        Ok(repo.with_earlier(self.earlier)?)
    }
}

/// Whether these identities open the newest that the repository has. Without
/// this check a backup with a wrong one would make snapshots that nobody can
/// read together.
fn fits(store: &dyn Backend, ring: &Ring) -> Result<bool> {
    let opens = |key: &str| -> Result<bool> {
        for identity in ring.all() {
            if identity.opens(store.get(key)?) {
                return Ok(true);
            }
        }
        Ok(false)
    };
    let mut commits = store.list("snapshots/")?;
    commits.retain(|key| key.ends_with("/snapshot.json.age"));
    // An ID starts with the time.
    commits.sort_unstable();
    if let Some(newest) = commits.last() {
        // A rewritten one has the same time as the one it replaces, which is
        // still there for a while and opens with the old key.
        let time = |key: &str| key.split('-').next().unwrap_or(key).to_owned();
        let at = commits.partition_point(|key| time(key) < time(newest));
        let mut opened = 0;
        for key in &commits[at..] {
            opened += usize::from(opens(key)?);
        }
        if opened == commits.len() - at {
            return Ok(true);
        }
        if opened > 0 || opens(&commits[0])? {
            return Err(Error::new(
                ErrorKind::WrongPassword,
                "this key was replaced and does not open the newest snapshots. Use the password \
                 or a newer recovery kit",
            ));
        }
        return Ok(false);
    }
    let parts = store.list("parts/")?;
    if let Some(key) = parts.iter().find(|key| key.ends_with(".age")) {
        return opens(key);
    }
    if !ring.links.is_empty() {
        return Ok(true);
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
    /// A rotation made it for the repository itself. It is no way in.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub internal: bool,
}

pub fn list(repo: &Repository) -> Result<Vec<Key>> {
    let keys = wrapped_keys(&**repo.store())?;
    let links = links(repo, &keys);
    keys.into_iter()
        .map(|(id, bytes)| {
            let header = Header::read(&bytes[..])?;
            let internal = links.contains(&id);
            let kind = match header {
                _ if internal => "the key of the repository, since a rotation".into(),
                Some(header) => header.describe(),
                None => "damaged".into(),
            };
            Ok(Key { id, kind, internal })
        })
        .collect()
}

/// The objects that rotations made for the identities themselves.
fn links(repo: &Repository, keys: &Wrapped) -> HashSet<String> {
    let opens = |bytes: &[u8]| {
        repo.identity()
            .into_iter()
            .chain(repo.earlier())
            .any(|identity| identity.unwrap_earlier(bytes).is_some())
    };
    keys.iter()
        .filter(|(_, bytes)| is_password(bytes).is_ok_and(|it| !it) && opens(bytes))
        .map(|(id, _)| id.clone())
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

/// Whether the password or one of the identities opens this key.
pub(crate) fn opens(
    repo: &Repository,
    id: &str,
    password: Option<&Secret>,
    identities: Option<Identities>,
) -> Result<bool> {
    let keys = wrapped_keys(&**repo.store())?;
    let mut chosen = keys
        .iter()
        .filter(|(known, _)| !id.is_empty() && known.starts_with(id));
    let unsealer = identities.map(|identities| Unsealer::new(identities.all));
    let password = password.map(passphrase).transpose()?;
    chosen.try_fold(false, |opens, (_, bytes)| {
        Ok(opens
            || if is_password(bytes)? {
                match &password {
                    Some(password) => RepositoryIdentity::unwrap(bytes, password)?.is_some(),
                    None => false,
                }
            } else {
                match unsealer
                    .as_ref()
                    .map(|unsealer| unsealer.stream(&bytes[..]))
                {
                    Some(Err(error)) if *error.kind() != ErrorKind::WrongPassword => {
                        return Err(error);
                    }
                    Some(result) => result.is_ok(),
                    None => false,
                }
            })
    })
}

/// Remove a key, named by its ID or how that starts. The caller has the
/// repository to itself. Whoever opened it before may have kept its identity.
pub fn remove(repo: &Repository, name: &str) -> Result<String> {
    let mut keys = list(repo)?;
    let count = keys.iter().filter(|key| !key.internal).count();
    keys.retain(|key| !name.is_empty() && key.id.starts_with(name));
    match &keys[..] {
        [] => Err(Error::no_such_member(format!("there is no key {name:?}"))),
        [_, _, ..] => Err(Error::invalid_request(format!(
            "{} keys start with {name}",
            keys.len()
        ))),
        [key] if key.internal => Err(Error::invalid_request(
            "a rotation made this key, and older snapshots may need it",
        )),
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

/// Who can open the repository after a rotation.
pub enum Way {
    Password(Secret),
    /// The owner of this age recipient.
    Recipient(String),
}

/// Give the repository a new identity for all new objects. Only these `ways`
/// lead to it, so all other keys are removed, for which `remove_others` has to
/// allow it if there are more. The old identity stays readable for whoever has
/// the new one. The caller has the repository to itself and goes on with the
/// repository that this returns.
pub fn rotate(
    repo: &Repository,
    ways: &[Way],
    remove_others: bool,
    prompts: Option<&Prompts>,
) -> Result<(Repository, Vec<String>)> {
    let old = identity(repo)?;
    let store = repo.store();
    let before = wrapped_keys(&**store)?;
    let links = links(repo, &before);
    let ways_in = before.iter().filter(|(id, _)| !links.contains(id));
    let removed: Vec<&String> = ways_in.map(|(id, _)| id).collect();
    if ways.is_empty() {
        return Err(Error::invalid_request(
            "nobody could open the repository with its new key",
        ));
    }
    if removed.len() > ways.len() && !remove_others {
        return Err(Error::invalid_request(format!(
            "the repository has {} keys, and only {} would open it afterwards. Name others with \
             --recipient, or let --remove-others remove them and add them again later",
            removed.len(),
            ways.len()
        )));
    }

    let new = RepositoryIdentity::generate();
    // The way back to older data comes first. All of it is made before any of
    // it is stored, as a recipient can be wrong.
    // The second shows that a recovery kit has the key of this repository.
    let mut objects = vec![old.wrap_for_identity(&new)?, new.wrap_for_identity(&new)?];
    {
        let _scope = prompts.map(|prompts| PluginScope::new(Arc::clone(&prompts.0)));
        for way in ways {
            objects.push(match way {
                Way::Password(password) => new.wrap(&passphrase(password)?)?,
                Way::Recipient(recipient) => new.wrap_for(parse_recipient(recipient)?)?,
            });
        }
    }
    let mut ids = Vec::new();
    let mut stored = || -> Result<()> {
        for object in &objects {
            ids.push(store_key(repo, object)?);
        }
        // The old keys go only if the new ones are there.
        let after = wrapped_keys(&**store)?;
        let there = |id: &String, object: &Vec<u8>| {
            after
                .iter()
                .any(|(known, bytes)| known == id && bytes == object)
        };
        if !ids
            .iter()
            .zip(&objects)
            .all(|(id, object)| there(id, object))
        {
            return Err(Error::corrupt("the new keys were not stored"));
        }
        Ok(())
    };
    if let Err(error) = stored() {
        for id in ids {
            let _ = store.delete(&format!("{KEYS}{id}.age"));
        }
        return Err(error);
    }
    for id in removed {
        store.delete(&format!("{KEYS}{id}.age"))?;
    }
    let ring = Ring::new(new, &wrapped_keys(&**store)?);
    ids.drain(..2);
    Ok((ring.open(Arc::clone(store))?, ids))
}

/// The recovery kit, a page to print.
pub fn recovery_kit(repo: &Repository, location: &Path) -> Result<Zeroizing<String>> {
    // Where the repository is, seen from anywhere.
    let place = match crate::repository::address(location) {
        Some(_) => location.to_owned(),
        None => std::path::absolute(location).unwrap_or_else(|_| location.to_owned()),
    };
    let location = place.to_string_lossy();
    let earlier: Vec<_> = repo.earlier().collect();
    Ok(identity(repo)?.recovery_kit(
        &earlier,
        &repo.config().repo_id,
        &location,
        &crate::repository::timestamp(),
    )?)
}

/// Write the recovery kit to a new file.
pub fn export(repo: &Repository, location: &Path, file: &Path) -> Result<()> {
    let failed = |error: io::Error| Error::io(error, "create", file);
    let page = recovery_kit(repo, location)?;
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
