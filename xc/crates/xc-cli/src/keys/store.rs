use super::{keyring, paper, protection, validate_name};
use crate::signing::{PrivateKeys, PublicKeys};
use age::secrecy::SecretString;
use std::fs::{self, DirBuilder, File, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use xc_core::{Error, ErrorKind, Result};
use zeroize::Zeroizing;

pub(super) fn directory() -> Option<PathBuf> {
    x_config::data_home_in(&x_config::process_env).map(|base| {
        base.join(x_config::SUITE)
            .join("xc")
            .join("keys")
            .join("signing")
    })
}

pub(crate) struct KeyFiles {
    name: String,
    public: PathBuf,
    private: PathBuf,
}

pub(super) struct Stored {
    bytes: Zeroizing<Vec<u8>>,
    before: Metadata,
}

pub(super) struct Unlocked {
    pub(super) keys: PrivateKeys,
    passphrase: Option<SecretString>,
}

impl KeyFiles {
    fn at(dir: &Path, name: &str) -> Self {
        Self {
            name: name.to_owned(),
            public: dir.join(format!("{name}.pub")),
            private: dir.join(format!("{name}.key")),
        }
    }

    pub(super) fn named(name: &str) -> Result<Self> {
        validate_name(name)?;
        let dir = directory().ok_or_else(|| {
            Error::invalid_request("set XDG_DATA_HOME or HOME for the XC signing key store")
        })?;
        Ok(Self::at(&dir, name))
    }

    pub(crate) fn lookup(name: &Path) -> Result<Option<Self>> {
        let Some(name) = name.to_str().filter(|name| validate_name(name).is_ok()) else {
            return Ok(None);
        };
        let Some(dir) = directory() else {
            return Ok(None);
        };
        let files = Self::at(&dir, name);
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
        crate::warnings::protect(path)?;
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|error| Error::io(error, "opening", path))?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(Error::invalid_request(
                "managed signing key must be a regular file",
            ));
        }
        if private && metadata.permissions().mode() & 0o077 != 0 {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "signing private key requires owner-only permissions",
            ));
        }
        Ok(file)
    }

    pub(crate) fn public(&self) -> Result<PublicKeys> {
        let mut bytes = Vec::new();
        self.open(&self.public, false)?
            .take(paper::LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > paper::LIMIT {
            return Err(Error::corrupt(
                "managed signing public key exceeds its size limit",
            ));
        }
        PublicKeys::from_bundle(&bytes)
    }

    pub(super) fn read(&self) -> Result<Stored> {
        let mut file = self.open(&self.private, true)?;
        let before = file.metadata()?;
        let mut bytes = Zeroizing::new(Vec::new());
        (&mut file)
            .take(paper::LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > paper::LIMIT {
            return Err(Error::corrupt("managed signing key exceeds its size limit"));
        }
        if !xc_core::entry::unchanged_file(&before, &file.metadata()?) {
            return Err(Error::source_changed(
                "signing key changed while reading it",
            ));
        }
        Ok(Stored { bytes, before })
    }

    pub(super) fn is_protected(&self) -> Result<bool> {
        let mut magic = [0; b"age-encryption.org/".len()];
        let mut file = self.open(&self.private, true)?;
        match file.read_exact(&mut magic) {
            Ok(()) => Ok(protection::protected(&magic)),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                Err(Error::corrupt("incomplete managed signing key"))
            }
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn private(&self, password: Option<SecretString>) -> Result<PrivateKeys> {
        Ok(self.unlock(&self.read()?, password)?.keys)
    }

    fn unlock(&self, stored: &Stored, password: Option<SecretString>) -> Result<Unlocked> {
        let (plain, passphrase);
        let bytes = if protection::protected(&stored.bytes) {
            let (data, password) = protection::unlock(&stored.bytes, password)?;
            plain = data;
            passphrase = Some(password);
            plain.as_slice()
        } else {
            passphrase = None;
            stored.bytes.as_slice()
        };
        let (name, raw) = paper::decode(bytes)?;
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
        Ok(Unlocked { keys, passphrase })
    }

    pub(super) fn create(&self, keys: &PrivateKeys, password: Option<SecretString>) -> Result<()> {
        let dir = xc_core::parent_of(&self.private);
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let metadata = fs::symlink_metadata(dir)?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "XC signing key directory requires owner-only permissions",
            ));
        }
        let raw = keys.encode()?;
        let record = paper::encode(&self.name, &raw);
        let encrypted;
        let bytes = if let Some(password) = &password {
            encrypted = protection::encrypt(record.as_bytes(), password)?;
            encrypted.as_slice()
        } else {
            record.as_bytes()
        };
        let private = stage(dir, bytes)?;
        let public = stage(dir, keys.public()?.bundle().as_bytes())?;
        crate::rewrite::publish_new_bundle(
            (self.private.clone(), private),
            vec![(self.public.clone(), public)],
            || Ok(()),
        )
    }

    pub(super) fn protect(&self, explicit: Option<SecretString>, enroll: bool) -> Result<()> {
        let current = self.read()?;
        if protection::protected(&current.bytes) && !enroll {
            return Ok(());
        }
        if protection::protected(&current.bytes) {
            let unlocked = self.unlock(&current, explicit)?;
            let _lock = self.lock_unchanged(&current)?;
            return keyring::store(&current.bytes, &unlocked.passphrase.expect("protected key"));
        }
        self.unlock(&current, None)?;
        let password = protection::new_passphrase(explicit)?;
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
            return Err(Error::source_changed(
                "signing key changed before protection could be saved",
            ));
        }
        xc_core::check_interrupt()?;
        Ok(lock)
    }
}

fn stage(dir: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(dir)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}
