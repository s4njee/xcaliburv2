//! Explicit local trust in a published signing key, optionally limited by name.

use crate::signing::PublicKeys;
use globset::{GlobBuilder, GlobMatcher};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, DirBuilder, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use xc_core::{Error, ErrorKind, Result, manifest};

const SUFFIX: &str = ".json";
const RECORD_LIMIT: u64 = 16 * 1024;

#[derive(Serialize)]
pub(crate) struct Signer {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    fingerprint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    slh_dsa: Option<&'static str>,
}

impl Signer {
    pub(crate) fn new(name: Option<String>, keys: &PublicKeys, include_slh: bool) -> Self {
        Self {
            name,
            fingerprint: keys.full_fingerprint(include_slh),
            slh_dsa: keys.slh_algorithm().filter(|_| include_slh),
        }
    }

    pub(crate) fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

impl fmt::Display for Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.name {
            Some(name) => write!(f, "{name} ({})", self.fingerprint),
            None => f.write_str(&self.fingerprint),
        }?;
        if let Some(slh) = self.slh_dsa {
            write!(f, " with {slh}")?;
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    public_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pattern: Option<String>,
}

pub(crate) struct Entry {
    name: String,
    pub(crate) keys: PublicKeys,
    scope: Option<GlobMatcher>,
}

impl Entry {
    pub(crate) fn signer(&self, include_slh: bool) -> Signer {
        Signer::new(Some(self.name.clone()), &self.keys, include_slh)
    }

    pub(crate) fn allows(&self, presented: Option<&OsStr>, signed: Option<&OsStr>) -> bool {
        self.scope.as_ref().is_none_or(|glob| {
            presented.zip(signed).is_some_and(|(presented, signed)| {
                glob.is_match(Path::new(presented)) && glob.is_match(Path::new(signed))
            })
        })
    }

    pub(crate) fn out_of_scope(
        &self,
        presented: Option<&OsStr>,
        signed: Option<&OsStr>,
        include_slh: bool,
    ) -> Error {
        let signer = self.signer(include_slh);
        let kind = ErrorKind::SignerOutOfScope {
            fingerprint: signer.fingerprint.clone(),
        };
        let Some((presented, signed)) = presented.zip(signed) else {
            return Error::new(
                kind,
                format!(
                    "signer {signer} has an archive-name rule but the signature has no usable signed archive name"
                ),
            );
        };
        Error::new(
            kind,
            format!(
                "signer {signer} is outside its trust scope for {} (signed as {})",
                manifest::encode_path(presented),
                manifest::encode_path(signed),
            ),
        )
    }
}

pub(crate) fn unknown(fingerprint: String) -> Error {
    let message = format!("unknown signer {fingerprint}");
    Error::new(ErrorKind::UnknownSigner { fingerprint }, message)
}

fn directory() -> Option<PathBuf> {
    x_config::config_home_in(&x_config::process_env).map(|base| {
        base.join(x_config::SUITE)
            .join("xc")
            .join("trusted-signers")
    })
}

fn check_permissions(path: &Path, metadata: &fs::Metadata) -> Result<()> {
    if metadata.permissions().mode() & 0o022 != 0 {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            format!(
                "trusted signer path {} must be writable only by its owner",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn scope(pattern: &str) -> Result<GlobMatcher> {
    if pattern.is_empty() || pattern.len() > 1024 || pattern.contains(['/', '\0']) {
        return Err(Error::invalid_request(
            "signer scope must be a basename glob of 1 to 1024 bytes",
        ));
    }
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|error| Error::invalid_request(format!("invalid signer scope: {error}")))
}

pub(crate) fn add(name: &str, public_key: &Path, pattern: Option<String>) -> Result<Signer> {
    crate::keys::validate_name(name)?;
    pattern.as_deref().map(scope).transpose()?;
    let keys = PublicKeys::read_bundle(public_key)?;
    let dir = directory().ok_or_else(|| {
        Error::invalid_request("set XDG_CONFIG_HOME or HOME for the trusted signer store")
    })?;
    DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    check_permissions(&dir, &fs::metadata(&dir)?)?;
    let path = dir.join(format!("{name}{SUFFIX}"));
    crate::backup::check_output(&path, false)?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    let record = Record {
        public_key: keys.bundle(),
        pattern,
    };
    serde_json::to_writer(&mut staged, &record).map_err(io::Error::from)?;
    writeln!(staged)?;
    staged.as_file().sync_all()?;
    crate::backup::publish(staged, &path, false)?;
    Ok(Signer::new(Some(name.to_owned()), &keys, true))
}

fn open(dir: &Path, name: &str) -> Result<Option<Entry>> {
    let path = dir.join(format!("{name}{SUFFIX}"));
    crate::warnings::protect(&path)?;
    let file = match File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io(error, "opening trust entry", &path)),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(Error::invalid_request(format!(
            "trust entry {name} must be a regular file"
        )));
    }
    check_permissions(dir, &fs::metadata(dir)?)?;
    check_permissions(&path, &metadata)?;
    let mut bytes = Vec::new();
    file.take(RECORD_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > RECORD_LIMIT {
        return Err(Error::corrupt(format!(
            "trust entry {name} exceeds its size limit"
        )));
    }
    let record: Record = serde_json::from_slice(&bytes)
        .map_err(|error| Error::corrupt(format!("invalid trust entry {name}: {error}")))?;
    let keys = PublicKeys::from_bundle(record.public_key.as_bytes())?;
    Ok(Some(Entry {
        name: name.to_owned(),
        keys,
        scope: record.pattern.as_deref().map(scope).transpose()?,
    }))
}

pub(crate) fn named(name: &Path) -> Result<Option<Entry>> {
    let Some(name) = name
        .to_str()
        .filter(|name| crate::keys::validate_name(name).is_ok())
    else {
        return Ok(None);
    };
    if let Some(dir) = directory() {
        return open(&dir, name);
    }
    Ok(None)
}

pub(crate) fn entries() -> Result<Vec<Entry>> {
    let Some(dir) = directory() else {
        return Ok(Vec::new());
    };
    let files = match fs::read_dir(&dir) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::io(error, "reading trusted signers", &dir)),
    };
    check_permissions(&dir, &fs::metadata(&dir)?)?;
    let mut names = Vec::new();
    for file in files {
        xc_core::check_interrupt()?;
        if let Some(name) = file?
            .file_name()
            .to_str()
            .and_then(|name| name.strip_suffix(SUFFIX))
        {
            crate::keys::validate_name(name)?;
            names.push(name.to_owned());
        }
    }
    names.sort_unstable();
    let mut entries = Vec::new();
    for name in &names {
        if let Some(entry) = open(&dir, name)? {
            entries.push(entry);
        }
    }
    Ok(entries)
}
