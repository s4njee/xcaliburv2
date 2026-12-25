//! Create and open repositories, with their keys and local caches.

use crate::dedup::disk::DiskIndex;
use crate::files_cache::{FilesCache, Mode};
use crate::job::{Error, ErrorKind, Result, Secret};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use xb_format::snapshot::{Compression, Config, Encryption, Store, random_id};
use xb_format::{RepositoryIdentity, SecretString};
use xb_store::{Backend, LocalStore};

pub type Repository = xb_format::snapshot::Repository<Arc<dyn Backend>>;

const KEYS: &str = "keys/";
const ATTEMPTS: u32 = 3;
const MAX_KEY: u64 = 64 << 10;

/// Gives a password for each attempt, or `None` to stop trying.
pub type Passwords<'a> = dyn FnMut(u32) -> Result<Option<Secret>> + 'a;

fn passphrase(secret: &Secret) -> Result<SecretString> {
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

/// Create a repository in a new or empty directory. With a password it is
/// encrypted, and the password opens the wrapped key in `keys/`.
pub fn create(
    path: &Path,
    compression: Compression,
    password: Option<&Secret>,
) -> Result<Repository> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|error| Error::io(error, "create", path))?;
    // Never spread a repository over files that belong to something else.
    let mut names = std::fs::read_dir(path).map_err(|error| Error::io(error, "read", path))?;
    if names.next().is_some() {
        let reason = if path.join("config.json").exists() {
            "there is a repository already"
        } else {
            "the directory is not empty"
        };
        return Err(Error::new(
            ErrorKind::Conflict,
            format!("{}: {reason}", path.display()),
        ));
    }
    let store: Arc<dyn Backend> = Arc::new(LocalStore::open(path)?);
    let time = timestamp();
    let Some(password) = password else {
        let mut config = Config::plain(&time)?;
        config.compression = compression;
        return Ok(Repository::init(store, config)?);
    };
    let config = Config::encrypted(&time, compression)?;
    let identity = RepositoryIdentity::generate();
    let wrapped = identity.wrap(&passphrase(password)?)?;
    store.put_once(
        &format!("{KEYS}{}.age", random_id()?),
        &mut wrapped.as_slice(),
    )?;
    Ok(Repository::init_with_identity(store, config, identity)?)
}

/// Open the repository at `path`. `passwords` is asked only if it is encrypted.
pub fn open(path: &Path, passwords: &mut Passwords<'_>) -> Result<Repository> {
    let missing = |error: io::Error| {
        if error.kind() == io::ErrorKind::NotFound {
            Error::invalid_request(format!("{}: there is no repository", path.display()))
        } else {
            Error::io(error, "open", path)
        }
    };
    let store: Arc<dyn Backend> = Arc::new(LocalStore::open(path).map_err(missing)?);
    let config = Config::read(&store).map_err(missing)?;
    if config.encryption == Encryption::Off {
        return Ok(Repository::open(store)?);
    }
    let mut wrapped = Vec::new();
    for key in store.list(KEYS)? {
        let mut bytes = Vec::new();
        io::Read::read_to_end(&mut io::Read::take(store.get(&key)?, MAX_KEY), &mut bytes)?;
        wrapped.push(bytes);
    }
    if wrapped.is_empty() {
        return Err(Error::corrupt("the repository has lost its keys"));
    }
    for attempt in 1..=ATTEMPTS {
        let Some(password) = passwords(attempt)? else {
            break;
        };
        let password = passphrase(&password)?;
        for bytes in &wrapped {
            // Other kinds of keys are SEC-2.
            if let Some(identity) = RepositoryIdentity::unwrap(bytes, &password)? {
                return Ok(Repository::open_with_identity(store, identity)?);
            }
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
    let missing = |_| Error::invalid_request(format!("{}: there is no repository", path.display()));
    let store: Arc<dyn Backend> = Arc::new(LocalStore::open(path).map_err(missing)?);
    let config = Config::read(&store).map_err(missing)?;
    let host = crate::engine::host_name();
    crate::lock::unlock(&*store, &config.repo_id, &host, all)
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

    pub(crate) fn catalog(&self) -> PathBuf {
        self.directory.join("snapshots.db")
    }
}
