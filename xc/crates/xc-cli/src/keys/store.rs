use super::protection::Guard;
use super::{Kind, keyring, paper, protection, validate_name};
use crate::signing::{PrivateKeys, PublicKeys};
use age::secrecy::SecretString;
use std::fs::{self, DirBuilder, File, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use xc_core::envelope::PluginKey;
use xc_core::{Error, ErrorKind, Result};
use zeroize::Zeroizing;

pub(super) fn directory(kind: Kind) -> Option<PathBuf> {
    data_directory(kind.word())
}

/// A folder of xc's under the suite's data folder: `keys/WHAT`.
pub(super) fn data_directory(what: &str) -> Option<PathBuf> {
    x_config::data_home_in(&x_config::process_env).map(|base| {
        base.join(x_config::SUITE)
            .join("xc")
            .join("keys")
            .join(what)
    })
}

/// The names of the stored keys of a kind, sorted.
pub(super) fn names(kind: Kind) -> Result<Vec<String>> {
    names_in(directory(kind), ".key")
}

/// The names of the files in `dir` that end in `suffix`, sorted.
pub(super) fn names_in(dir: Option<PathBuf>, suffix: &str) -> Result<Vec<String>> {
    let Some(dir) = dir else {
        return Ok(Vec::new());
    };
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::io(error, "reading", &dir)),
    };
    let mut names = Vec::new();
    for entry in entries {
        xc_core::check_interrupt()?;
        if let Ok(file) = entry?.file_name().into_string()
            && let Some(name) = file
                .strip_suffix(suffix)
                .filter(|name| validate_name(name).is_ok())
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

pub(crate) struct KeyFiles {
    kind: Kind,
    name: String,
    public: PathBuf,
    private: PathBuf,
    /// The identity of the hardware key that protects the private half.
    plugin: PathBuf,
}

pub(super) struct Stored {
    bytes: Zeroizing<Vec<u8>>,
    before: Metadata,
}

/// A private key file without its protection.
struct Unlocked {
    plain: Zeroizing<Vec<u8>>,
    passphrase: Option<SecretString>,
}

impl KeyFiles {
    fn at(kind: Kind, dir: &Path, name: &str) -> Self {
        Self {
            kind,
            name: name.to_owned(),
            public: dir.join(format!("{name}.pub")),
            private: dir.join(format!("{name}.key")),
            plugin: dir.join(format!("{name}.plugin")),
        }
    }

    pub(super) fn named(kind: Kind, name: &str) -> Result<Self> {
        validate_name(name)?;
        let dir = directory(kind).ok_or_else(|| {
            Error::invalid_request(format!(
                "set XDG_DATA_HOME or HOME for the XC {kind} key store"
            ))
        })?;
        Ok(Self::at(kind, &dir, name))
    }

    pub(crate) fn lookup(kind: Kind, name: &Path) -> Result<Option<Self>> {
        let Some(name) = name.to_str().filter(|name| validate_name(name).is_ok()) else {
            return Ok(None);
        };
        let Some(dir) = directory(kind) else {
            return Ok(None);
        };
        let files = Self::at(kind, &dir, name);
        let mut found = false;
        for path in [&files.private, &files.public] {
            match fs::symlink_metadata(path) {
                Ok(_) => {
                    found = true;
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(Error::io(error, "checking", path)),
            }
        }
        Ok(found.then_some(files))
    }

    fn open(&self, path: &Path, private: bool) -> Result<File> {
        let kind = self.kind;
        crate::warnings::protect(path)?;
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|error| Error::io(error, "opening", path))?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(Error::invalid_request(format!(
                "managed {kind} key must be a regular file"
            )));
        }
        if private && metadata.permissions().mode() & 0o077 != 0 {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                format!("{kind} private key requires owner-only permissions"),
            ));
        }
        Ok(file)
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    /// The private key file as it is stored.
    pub(super) fn private_bytes(&self) -> Result<Zeroizing<Vec<u8>>> {
        Ok(self.read()?.bytes)
    }

    /// The signing key's public half.
    pub(crate) fn public(&self) -> Result<PublicKeys> {
        PublicKeys::from_bundle(&self.public_text()?)
    }

    pub(super) fn public_text(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.open(&self.public, false)?
            .take(paper::LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > paper::LIMIT {
            return Err(Error::corrupt(format!(
                "managed {} public key exceeds its size limit",
                self.kind
            )));
        }
        Ok(bytes)
    }

    pub(super) fn read(&self) -> Result<Stored> {
        let mut file = self.open(&self.private, true)?;
        let before = file.metadata()?;
        let mut bytes = Zeroizing::new(Vec::new());
        (&mut file)
            .take(paper::LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > paper::LIMIT {
            return Err(Error::corrupt(format!(
                "managed {} key exceeds its size limit",
                self.kind
            )));
        }
        if !xc_core::entry::unchanged_file(&before, &file.metadata()?) {
            return Err(Error::source_changed(format!(
                "{} key changed while reading it",
                self.kind
            )));
        }
        Ok(Stored { bytes, before })
    }

    pub(super) fn is_protected(&self) -> Result<bool> {
        let mut magic = [0; b"age-encryption.org/".len()];
        let mut file = self.open(&self.private, true)?;
        match file.read_exact(&mut magic) {
            Ok(()) => Ok(protection::protected(&magic)),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Err(Error::corrupt(
                format!("incomplete managed {} key", self.kind),
            )),
            Err(error) => Err(error.into()),
        }
    }

    /// The hardware key that protects the private half.
    fn plugin_key(&self) -> Result<PluginKey> {
        let mut text = Zeroizing::new(String::new());
        self.open(&self.plugin, true)?
            .take(paper::LIMIT as u64)
            .read_to_string(&mut text)?;
        PluginKey::parse(&text)
            .map_err(|error| error.context(format!("reading what protects the key {}", self.name)))
    }

    /// The age plugin that protects the private half, if one does.
    pub(super) fn plugin_name(&self) -> Result<Option<String>> {
        if !protection::needs_plugin(&self.read()?.bytes) {
            return Ok(None);
        }
        // Without its file the key is useless, and the list says so instead of failing.
        let name = self.plugin_key().map(|key| key.plugin().to_owned());
        Ok(Some(name.unwrap_or_else(|_| "unknown".to_owned())))
    }

    /// The signing key, unlocked.
    pub(crate) fn private(&self, password: Option<SecretString>) -> Result<PrivateKeys> {
        let plain = self.unlock(&self.read()?, password)?.plain;
        self.signing_keys(&plain)
    }

    /// The private key file's text, unlocked.
    pub(super) fn private_text(
        &self,
        password: Option<SecretString>,
    ) -> Result<Zeroizing<Vec<u8>>> {
        Ok(self.unlock(&self.read()?, password)?.plain)
    }

    fn signing_keys(&self, plain: &[u8]) -> Result<PrivateKeys> {
        let (name, raw) = paper::decode(Kind::Signing, plain)?;
        if name != self.name {
            return Err(Error::corrupt(
                "stored signing key name differs from its path",
            ));
        }
        let keys = PrivateKeys::decode(&raw)?;
        if self.public()?.bundle() != keys.public()?.bundle() {
            return Err(Error::corrupt(
                "stored signing private and public keys differ",
            ));
        }
        Ok(keys)
    }

    fn unlock(&self, stored: &Stored, password: Option<SecretString>) -> Result<Unlocked> {
        xc_core::archive_secret::no_core_dumps();
        let unlocked = if protection::needs_plugin(&stored.bytes) {
            Unlocked {
                plain: protection::open(&self.plugin_key()?, &stored.bytes)?,
                passphrase: None,
            }
        } else if protection::protected(&stored.bytes) {
            let (plain, passphrase) = protection::unlock(self.kind, &stored.bytes, password)?;
            Unlocked {
                plain,
                passphrase: Some(passphrase),
            }
        } else {
            Unlocked {
                plain: stored.bytes.clone(),
                passphrase: None,
            }
        };
        match self.kind {
            Kind::Signing => {
                self.signing_keys(&unlocked.plain)?;
            }
            Kind::Encryption => {
                super::identity::check(self, &unlocked.plain)?;
            }
        }
        Ok(unlocked)
    }

    pub(super) fn create(&self, keys: &PrivateKeys, guard: Option<Guard>) -> Result<()> {
        let record = paper::encode(Kind::Signing, &self.name, &keys.encode()?);
        self.publish(record.as_bytes(), keys.public()?.bundle().as_bytes(), guard)
    }

    /// Write a new pair of files, never over existing ones.
    pub(super) fn publish(&self, plain: &[u8], public: &[u8], guard: Option<Guard>) -> Result<()> {
        let dir = xc_core::parent_of(&self.private);
        private_directory(dir)?;
        let encrypted;
        let bytes = if let Some(guard) = &guard {
            encrypted = guard.encrypt(plain)?;
            encrypted.as_slice()
        } else {
            plain
        };
        let private = stage(dir, bytes)?;
        let mut sides = vec![(self.public.clone(), stage(dir, public)?)];
        if let Some(Guard::Plugin(key)) = &guard {
            sides.push((
                self.plugin.clone(),
                stage(dir, plugin_text(key).as_bytes())?,
            ));
        }
        crate::rewrite::publish_new_bundle((self.private.clone(), private), sides, || Ok(()))
    }

    /// Encrypt the private half to a hardware key instead of a passphrase, or of nothing.
    pub(super) fn protect_with(
        &self,
        key: &PluginKey,
        password: Option<SecretString>,
    ) -> Result<()> {
        let current = self.read()?;
        if protection::needs_plugin(&current.bytes) {
            return Err(Error::invalid_request(format!(
                "{} is protected by a hardware key already; to change it, print the key with \
                 xc key export --paper and import it under another name",
                self.name
            )));
        }
        let plain = self.unlock(&current, password)?.plain;
        let cipher = Guard::Plugin(PluginKey::parse(&key.text())?).encrypt(&plain)?;
        let dir = xc_core::parent_of(&self.private);
        let beside = stage(dir, plugin_text(key).as_bytes())?;
        let temp = stage(dir, &cipher)?;
        let _lock = self.lock_unchanged(&current)?;
        // What finds the hardware key has to be there before the private key needs it. A file from an
        // earlier try that was stopped here protects nothing.
        beside
            .persist(&self.plugin)
            .map_err(|error| Error::io(error.error, "protecting", &self.plugin))?;
        File::open(dir)?.sync_all()?;
        temp.persist(&self.private)
            .map_err(|error| Error::io(error.error, "protecting", &self.private))?;
        if protection::protected(&current.bytes) {
            keyring::discard(&current.bytes);
        }
        Ok(())
    }

    pub(super) fn protect(
        &self,
        explicit: Option<SecretString>,
        enroll: bool,
        weak_ok: bool,
    ) -> Result<()> {
        let current = self.read()?;
        if protection::protected(&current.bytes) && !enroll {
            return Ok(());
        }
        if protection::needs_plugin(&current.bytes) {
            return Err(Error::invalid_request(
                "a hardware key protects this key, so there is no passphrase to remember",
            ));
        }
        if protection::protected(&current.bytes) {
            let unlocked = self.unlock(&current, explicit)?;
            let _lock = self.lock_unchanged(&current)?;
            return keyring::store(&current.bytes, &unlocked.passphrase.expect("protected key"));
        }
        self.unlock(&current, None)?;
        let password = protection::new_passphrase(self.kind, explicit, weak_ok)?;
        let cipher = protection::encrypt(&current.bytes, &password)?;
        let temp = stage(xc_core::parent_of(&self.private), &cipher)?;
        let _lock = self.lock_unchanged(&current)?;
        if enroll {
            keyring::store(&cipher, &password)?;
        }
        let replaced = (|| {
            xc_core::check_interrupt()?;
            temp.persist(&self.private)
                .map_err(|error| Error::io(error.error, "protecting", &self.private))?;
            Ok(())
        })();
        if enroll && replaced.is_err() {
            keyring::discard(&cipher);
        }
        replaced
    }

    fn lock_unchanged(&self, current: &Stored) -> Result<File> {
        let lock = crate::rewrite::lock_parent(&self.private)?;
        if !fs::symlink_metadata(&self.private)
            .is_ok_and(|now| xc_core::entry::unchanged_file(&current.before, &now))
        {
            return Err(Error::source_changed(format!(
                "{} key changed before protection could be saved",
                self.kind
            )));
        }
        xc_core::check_interrupt()?;
        Ok(lock)
    }
}

/// The file beside a private key that says which hardware key protects it.
fn plugin_text(key: &PluginKey) -> Zeroizing<String> {
    Zeroizing::new(format!(
        "# The hardware key that opens the .key file beside this one, for age -d -i\n{}\n",
        key.text()
    ))
}

/// Make `dir` for its owner alone, or check that it is.
pub(super) fn private_directory(dir: &Path) -> Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let metadata = fs::symlink_metadata(dir)?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "XC key directory requires owner-only permissions",
        ));
    }
    Ok(())
}

pub(super) fn stage(dir: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(dir)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}
