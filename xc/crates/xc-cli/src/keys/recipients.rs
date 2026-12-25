//! Other people's public keys under local names, and who archives are encrypted to when a command
//! does not say.

use super::{KeyFiles, Kind, identity, store, validate_name};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use xc_core::envelope::{self, Recipient};
use xc_core::{Error, Result};

const LIMIT: u64 = 1 << 20;
/// The recipients of what is in a folder, and below it.
const FOLDER_FILE: &str = ".xc-recipients";

fn path(name: &str) -> Option<PathBuf> {
    store::data_directory("recipients").map(|dir| dir.join(format!("{name}.txt")))
}

/// The names that were saved.
pub(super) fn names() -> Result<Vec<String>> {
    store::names_in(store::data_directory("recipients"), ".txt")
}

/// The recipients saved as `name`.
pub(super) fn read(name: &str) -> Result<Option<Vec<Recipient>>> {
    if validate_name(name).is_err() {
        return Ok(None);
    }
    let Some(path) = path(name) else {
        return Ok(None);
    };
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io(error, "opening", &path)),
    };
    envelope::parse_recipients(BufReader::new(file.take(LIMIT)))
        .map(Some)
        .map_err(|error| error.context(format!("reading the recipients called {name}")))
}

/// Save `recipients` as `name`.
pub(super) fn add(name: &str, recipients: &[Recipient], replace: bool) -> Result<()> {
    validate_name(name)?;
    if KeyFiles::lookup(Kind::Encryption, Path::new(name))?.is_some() {
        return Err(Error::invalid_request(format!(
            "{name} is one of your own encryption keys; choose another name"
        )));
    }
    if recipients.iter().any(|key| key.post_quantum)
        && recipients.iter().any(|key| !key.post_quantum)
    {
        return Err(Error::invalid_request(
            "a list can't mix post-quantum recipients with X25519 or hardware keys: no archive can be \
             encrypted to both",
        ));
    }
    let path = path(name)
        .ok_or_else(|| Error::invalid_request("set XDG_DATA_HOME or HOME for the key store"))?;
    let dir = xc_core::parent_of(&path);
    store::private_directory(dir)?;
    let mut text = String::new();
    for recipient in recipients {
        text.push_str(&recipient.text);
        text.push('\n');
    }
    let staged = store::stage(dir, text.as_bytes())?;
    if replace {
        staged.persist(&path).map_err(|error| error.error)?;
    } else if let Err(error) = staged.persist_noclobber(&path) {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            return Err(Error::invalid_request(format!(
                "recipients called {name} are saved already; --replace overwrites them"
            )));
        }
        return Err(error.error.into());
    }
    File::open(dir)?.sync_all()?;
    Ok(())
}

/// The recipients that `text` stands for: a public key, one of your own keys, or a saved name.
pub(crate) fn resolve(text: &str) -> Result<Vec<Recipient>> {
    let text = text.trim();
    if validate_name(text).is_ok() && !text.starts_with("age1") {
        if let Some(files) = KeyFiles::lookup(Kind::Encryption, Path::new(text))? {
            return Ok(vec![identity::recipient(&files)?]);
        }
        if let Some(recipients) = read(text)? {
            return Ok(recipients);
        }
        // An identity pasted by mistake never reaches the message.
        if !text.to_ascii_uppercase().starts_with("AGE-") {
            return Err(Error::invalid_request(format!(
                "no key or recipient is called {text}; xc key list shows the names, and \
                 xc key add-recipient saves one"
            )));
        }
    }
    Ok(vec![envelope::parse_recipient(text)?])
}

/// The recipients in a file: public keys as `age -R` reads them, or names.
fn read_file(path: &Path) -> Result<Vec<Recipient>> {
    let label = crate::listing::safe(&path.to_string_lossy());
    let read = || -> Result<Vec<Recipient>> {
        let mut found = Vec::new();
        for line in BufReader::new(File::open(path)?.take(LIMIT)).lines() {
            let line = line?;
            let line = line.trim();
            if !line.is_empty() && !line.starts_with('#') {
                found.extend(resolve(line)?);
            }
        }
        if found.is_empty() {
            return Err(Error::invalid_request("it names no recipients"));
        }
        Ok(found)
    };
    read().map_err(|error| error.context(format!("reading {label}")))
}

/// The nearest folder file at or above `source`. One that belongs to someone else could add its
/// owner's key to your archives, so it is an error.
fn folder_file(source: &Path) -> Result<Option<PathBuf>> {
    // A missing source is the command's to report.
    let Ok(source) = fs::canonicalize(source) else {
        return Ok(None);
    };
    for dir in source.ancestors() {
        let path = dir.join(FOLDER_FILE);
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        // SAFETY: geteuid has no preconditions.
        if metadata.uid() != unsafe { libc::geteuid() } && metadata.uid() != 0 {
            return Err(Error::invalid_request(format!(
                "{} belongs to another user, so xc does not trust it; name recipients with -r",
                crate::listing::safe(&path.to_string_lossy())
            )));
        }
        return Ok(Some(path));
    }
    Ok(None)
}

/// Who to encrypt `sources` to when nobody was named: the nearest `.xc-recipients`, else the
/// setting `encrypt.recipients`. Says so, since the choice is not on the command line.
pub(crate) fn defaults(sources: &[PathBuf]) -> Result<Vec<Recipient>> {
    let mut files = BTreeSet::new();
    for source in sources {
        files.extend(folder_file(source)?);
    }
    if files.len() > 1 {
        return Err(Error::invalid_request(format!(
            "the sources are under different {FOLDER_FILE} files; name recipients with -r"
        )));
    }
    let (origin, recipients) = if let Some(path) = files.first() {
        (path.to_string_lossy().into_owned(), read_file(path)?)
    } else {
        let mut recipients = Vec::new();
        for name in crate::config::get().encrypt_recipients() {
            recipients.extend(
                resolve(name).map_err(|error| error.context("reading encrypt.recipients"))?,
            );
        }
        ("encrypt.recipients".to_owned(), recipients)
    };
    if !recipients.is_empty() {
        let shown: Vec<String> = recipients.iter().map(Recipient::fingerprint).collect();
        crate::warnings::tip(format!("encrypting to {}, from {origin}", shown.join(", ")));
    }
    Ok(recipients)
}
