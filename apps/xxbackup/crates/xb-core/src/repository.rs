//! Create and open repositories, with their keys and local caches.

use crate::dedup::disk::DiskIndex;
use crate::files_cache::{FilesCache, Mode};
use crate::job::{Error, ErrorKind, Result, Secret};
use crate::keys::{Identities, Ring};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use xb_format::snapshot::{
    Compression, Config, Encryption, ObjectLock, SPECIFICATION, SPECIFICATION_KEY, Store, random_id,
};
use xb_format::{RepositoryIdentity, SecretString};
pub use xb_store::Limits;
use xb_store::{Backend, Limited, LocalStore};

pub type Repository = xb_format::snapshot::Repository<Arc<dyn Backend>>;

pub(crate) const KEYS: &str = "keys/";
const ATTEMPTS: u32 = 3;
const MAX_KEY: u64 = 64 << 10;

/// Gives a password for each attempt, or `None` to stop trying.
pub type Passwords<'a> = dyn FnMut(u32) -> Result<Option<Secret>> + 'a;

pub(crate) fn passphrase(secret: &Secret) -> Result<SecretString> {
    let text = str::from_utf8(secret.expose())
        .map_err(|_| Error::invalid_request("the password is not UTF-8"))?;
    if text.is_empty() {
        return Err(Error::invalid_request("the password is empty"));
    }
    Ok(SecretString::from(text))
}

/// The current time as the format writes it.
pub fn timestamp() -> String {
    jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

/// The address, if `path` is one of remote storage and not a directory.
pub(crate) fn address(path: &Path) -> Option<&str> {
    path.to_str()
        .filter(|address| xb_store::is_address(address))
}

fn remote(address: &str) -> Result<Arc<dyn Backend>> {
    xb_store::open_address(address).map_err(|error| match error.kind() {
        io::ErrorKind::InvalidInput => Error::invalid_request(error.to_string()),
        _ => Error::io(error, "open", Path::new(address)),
    })
}

fn store(path: &Path) -> Result<Arc<dyn Backend>> {
    Ok(match address(path) {
        Some(address) => remote(address)?,
        None => Arc::new(LocalStore::open(path).map_err(|error| missing(error, path))?),
    })
}

/// Whether there is a repository. An address that does not answer is an error.
pub fn exists(path: &Path) -> Result<bool> {
    let store = match address(path) {
        Some(address) => remote(address)?,
        None => match LocalStore::open(path) {
            Ok(store) => Arc::new(store) as Arc<dyn Backend>,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(Error::io(error, "open", path)),
        },
    };
    match store.get("config.json") {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(Error::io(error, "open", path)),
    }
}

fn missing(error: io::Error, path: &Path) -> Error {
    if error.kind() == io::ErrorKind::NotFound {
        Error::invalid_request(format!("{}: there is no repository", path.display()))
    } else {
        Error::io(error, "open", path)
    }
}

/// Fail if something is stored at the place for a new repository, which must
/// not spread over files that belong to something else.
fn occupied(path: &Path, repository: bool, place: &str) -> Error {
    let reason = if repository {
        "there is a repository already".to_owned()
    } else {
        format!("the {place} is not empty")
    };
    Error::new(ErrorKind::Conflict, format!("{}: {reason}", path.display()))
}

fn new_store(path: &Path) -> Result<Arc<dyn Backend>> {
    if let Some(address) = address(path) {
        let store = remote(address)?;
        let keys = store
            .list("")
            .map_err(|error| Error::io(error, "list", path))?;
        if !keys.is_empty() {
            let repository = keys.iter().any(|key| key == "config.json");
            return Err(occupied(path, repository, "place"));
        }
        xb_store::check_write_once(&*store).map_err(|error| Error::io(error, "write to", path))?;
        return Ok(store);
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|error| Error::io(error, "create", path))?;
    let mut names = std::fs::read_dir(path).map_err(|error| Error::io(error, "read", path))?;
    if names.next().is_some() {
        let repository = path.join("config.json").exists();
        return Err(occupied(path, repository, "directory"));
    }
    Ok(Arc::new(LocalStore::open(path)?))
}

/// Create a repository in a new or empty directory, or at an unused address.
/// With a password it is encrypted, and the password opens the wrapped key in
/// `keys/`. `lock` makes storage refuse deletion for a time, if it can.
pub fn create(
    path: &Path,
    compression: Compression,
    password: Option<&Secret>,
    lock: Option<ObjectLock>,
) -> Result<Repository> {
    let store = new_store(path)?;
    if let Some(lock) = lock {
        let failed = |error| Error::io(error, "lock objects in", path);
        store.lock_objects(lock).map_err(failed)?;
        // A server without this can say so, or say nothing. The specification
        // is there in any case, and nothing of the repository is yet.
        store
            .put_once(SPECIFICATION_KEY, &mut SPECIFICATION.as_bytes())
            .and_then(|()| store.extend_lock(SPECIFICATION_KEY))
            .and_then(|missing| {
                if missing {
                    Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "the server ignores the time it was given",
                    ))
                } else {
                    Ok(())
                }
            })
            .map_err(failed)?;
    }
    let time = timestamp();
    let Some(password) = password else {
        let mut config = Config::plain(&time)?;
        config.compression = compression;
        config.object_lock = lock;
        return Ok(Repository::init(store, config)?);
    };
    let mut config = Config::encrypted(&time, compression)?;
    config.object_lock = lock;
    let identity = RepositoryIdentity::generate();
    let wrapped = identity.wrap(&passphrase(password)?)?;
    store.put_once(
        &format!("{KEYS}{}.age", random_id()?),
        &mut wrapped.as_slice(),
    )?;
    Ok(Repository::init_with_identity(store, config, identity)?)
}

/// The wrapped keys with their IDs.
pub(crate) fn wrapped_keys(store: &dyn Backend) -> Result<Vec<(String, Vec<u8>)>> {
    let mut wrapped = Vec::new();
    for key in store.list(KEYS)? {
        let mut bytes = Vec::new();
        io::Read::read_to_end(&mut io::Read::take(store.get(&key)?, MAX_KEY), &mut bytes)?;
        let id = key.trim_start_matches(KEYS).trim_end_matches(".age");
        wrapped.push((id.to_owned(), bytes));
    }
    Ok(wrapped)
}

/// Open a repository with the keys of a person or a recovery kit. One that is
/// not encrypted needs none.
pub(crate) fn open_with_keys(
    path: &Path,
    limits: Limits,
    identities: Identities,
) -> Result<Repository> {
    let (store, config) = limited(path, limits)?;
    if config.encryption == Encryption::Off {
        return Ok(Repository::open(store)?);
    }
    let ring = identities.open(&*store)?.ok_or_else(|| {
        Error::new(
            ErrorKind::WrongPassword,
            "no key in the identity file opens the repository",
        )
    })?;
    ring.open(store)
}

fn limited(path: &Path, limits: Limits) -> Result<(Arc<dyn Backend>, Config)> {
    let mut store = store(path)?;
    if limits != Limits::default() {
        store = Arc::new(Limited::new(store, limits));
    }
    let config = configured(&store, path)?;
    Ok((store, config))
}

/// Read the config, and lock objects from now on if it says so.
fn configured(store: &Arc<dyn Backend>, path: &Path) -> Result<Config> {
    let config = Config::read(store).map_err(|error| missing(error, path))?;
    if let Some(lock) = config.object_lock {
        store
            .lock_objects(lock)
            .map_err(|error| Error::io(error, "lock objects in", path))?;
    }
    Ok(config)
}

/// Open the repository at `path`. `passwords` is asked only if it is encrypted.
pub fn open(path: &Path, limits: Limits, passwords: &mut Passwords<'_>) -> Result<Repository> {
    let (store, config) = limited(path, limits)?;
    unlock_with(store, &config, passwords)
}

/// The same with storage that is open.
pub(crate) fn unlock_with(
    store: Arc<dyn Backend>,
    config: &Config,
    passwords: &mut Passwords<'_>,
) -> Result<Repository> {
    if config.encryption == Encryption::Off {
        return Ok(Repository::open(store)?);
    }
    let wrapped = wrapped_keys(&*store)?;
    if wrapped.is_empty() {
        return Err(Error::corrupt("the repository has lost its keys"));
    }
    for attempt in 1..=ATTEMPTS {
        let Some(password) = passwords(attempt)? else {
            break;
        };
        let password = passphrase(&password)?;
        let ring = Ring::find(&wrapped, |bytes| {
            Ok(RepositoryIdentity::unwrap(bytes, &password)?)
        })?;
        if let Some(ring) = ring {
            return ring.open(store);
        }
        if attempt == ATTEMPTS {
            return Err(Error::new(
                ErrorKind::WrongPassword,
                "no key of the repository opens with this password",
            ));
        }
    }
    Err(Error::new(
        ErrorKind::PasswordRequired,
        "the repository is encrypted and needs a password",
    ))
}

/// End leases as [`crate::lock::unlock`] does. The password is not needed.
pub fn unlock(path: &Path, all: bool) -> Result<Vec<crate::lock::Holder>> {
    let (store, repo_id) = storage(path)?;
    let host = crate::engine::host_name();
    crate::lock::unlock(&*store, &repo_id, &host, all)
}

/// The place for a copy of a repository, which need not be there.
pub(crate) fn place(path: &Path, limits: Limits) -> Result<Arc<dyn Backend>> {
    if address(path).is_none() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .map_err(|error| Error::io(error, "create", path))?;
    }
    let store = store(path)?;
    Ok(if limits == Limits::default() {
        store
    } else {
        Arc::new(Limited::new(store, limits))
    })
}

/// The storage of a repository and its ID, for work that needs no password.
pub(crate) fn storage(path: &Path) -> Result<(Arc<dyn Backend>, String)> {
    let store = store(path)?;
    let config = configured(&store, path)?;
    Ok((store, config.repo_id))
}

/// The local files that make work on one repository faster. Everything in
/// them can be made again.
#[derive(Clone, Debug)]
pub struct Caches {
    directory: PathBuf,
}

impl Caches {
    /// `root` if given, else `XXB_CACHE_DIR`, `/var/cache/xxbackup` for root
    /// and the user's cache directory for others.
    pub fn new(root: Option<&Path>, repo_id: &str) -> Result<Self> {
        let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let root = if let Some(root) = root {
            root.to_owned()
        } else if let Some(root) = set("XXB_CACHE_DIR") {
            root.into()
        } else if rustix::process::geteuid().is_root() {
            "/var/cache/xxbackup".into()
        } else if let Some(root) = set("XDG_CACHE_HOME") {
            Path::new(&root).join("xxbackup")
        } else if let Some(home) = set("HOME") {
            Path::new(&home).join(".cache/xxbackup")
        } else {
            return Err(Error::invalid_request("there is no place for the cache"));
        };
        let directory = root.join(repo_id);
        // The cache names every file that was backed up.
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)
            .map_err(|error| Error::io(error, "create", &directory))?;
        Ok(Self { directory })
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn index(&self) -> Result<DiskIndex> {
        Ok(DiskIndex::open(&self.directory.join("index.db"))?)
    }

    /// The files cache of one set of sources, so plans do not disturb each other.
    pub fn files(&self, sources: &[&Path], mode: Mode) -> Result<FilesCache> {
        let mut hasher = blake3::Hasher::new();
        for source in sources {
            hasher.update(source.as_os_str().as_bytes());
            hasher.update(&[0]);
        }
        let name = format!("files-{}.db", &hasher.finalize().to_hex()[..16]);
        Ok(FilesCache::open(&self.directory.join(name), mode)?)
    }

    pub(crate) fn files_catalog(&self) -> PathBuf {
        self.directory.join("files.db")
    }

    pub(crate) fn catalog(&self) -> PathBuf {
        self.directory.join("snapshots.db")
    }
}
