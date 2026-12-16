//! Named signing keys and their on-disk lifecycle.
mod keyring;
mod paper;
mod protection;
mod store;

use crate::diagnostics::Result;
use crate::passwd;
use crate::signing::{AdditionalSignature, PrivateKeys};
use serde::Serialize;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use xc_core::Error;
use zeroize::Zeroizing;

pub(crate) use protection::supplied;
use store::KeyFiles;

#[derive(clap::Subcommand)]
pub(crate) enum Command {
    /// Generate a named key pair.
    New {
        /// Generate independent Ed25519 and ML-DSA-65 signing keys.
        #[arg(long, required = true)]
        sign: bool,
        /// Name to use when signing or showing the public key.
        name: String,
        /// Also generate an SLH-DSA key for optional hash-based signatures.
        #[arg(long, value_enum, value_name = "ALGORITHM")]
        sign_also: Option<AdditionalSignature>,
        /// Encrypt the private key with an age passphrase.
        #[arg(long)]
        protect: bool,
        /// Print the key's public information as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        password: passwd::Input,
    },
    /// List named keys and fingerprints.
    List {
        /// List managed signing keys.
        #[arg(long)]
        sign: bool,
        /// Print public key information as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print a named key's public half.
    Show {
        /// Show the signing public key.
        #[arg(long, required = true)]
        sign: bool,
        /// Name of the key to show.
        name: String,
        /// Print the key's public information as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Trust a published signing key under a local name.
    Trust {
        /// Local name for the signer.
        name: String,
        /// Public bundle produced by xc key show --sign.
        #[arg(value_name = "PUBKEY")]
        public_key: PathBuf,
        /// Limit this trust entry to archive basenames matching this glob.
        #[arg(long = "for", value_name = "PATTERN")]
        pattern: Option<String>,
    },
    /// Encrypt a private key or save its passphrase in the system wallet.
    Protect {
        /// Protect a signing key.
        #[arg(long, required = true)]
        sign: bool,
        /// Name of the key to protect.
        name: String,
        /// Remember the passphrase in the system keyring.
        #[arg(long)]
        keyring: bool,
        #[command(flatten)]
        password: passwd::Input,
    },
    /// Print a private key for offline recovery.
    Export {
        /// Export a signing key.
        #[arg(long, required = true)]
        sign: bool,
        /// Name of the key to back up.
        name: String,
        /// Write a printable backup with checksums and a QR code.
        #[arg(long, required = true)]
        paper: bool,
        #[command(flatten)]
        password: passwd::Input,
    },
    /// Recover a private key from a printable backup.
    Import {
        /// Import a signing key.
        #[arg(long, required = true)]
        sign: bool,
        /// Restore the key under this name. Defaults to the name in the backup.
        name: Option<String>,
        /// Parse a printable backup and verify its line checksums.
        #[arg(long, required = true)]
        paper: bool,
        /// Read the backup from a file. The default is stdin.
        #[arg(long, value_name = "FILE")]
        input: Option<PathBuf>,
        /// Encrypt the recovered private key with an age passphrase.
        #[arg(long)]
        protect: bool,
        /// Print the recovered key's public information as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        password: passwd::Input,
    },
}

#[derive(Serialize)]
struct KeyInfo<'a> {
    name: &'a str,
    kind: &'static str,
    fingerprint: String,
    protected: bool,
    public_key: String,
}

impl<'a> KeyInfo<'a> {
    fn read(name: &'a str, key: &KeyFiles) -> xc_core::Result<Self> {
        let public = key.public()?;
        Ok(Self {
            name,
            kind: "signing",
            fingerprint: public.fingerprint(),
            protected: key.is_protected()?,
            public_key: public.bundle(),
        })
    }
}

pub(super) fn validate_name(name: &str) -> xc_core::Result<()> {
    if name.len() <= 64
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Ok(());
    }
    Err(Error::invalid_request(
        "key names must begin with a letter or digit and use up to 64 ASCII letters, digits, dots, hyphens, or underscores",
    ))
}

pub(crate) fn lookup(prefix: &Path) -> xc_core::Result<Option<KeyFiles>> {
    KeyFiles::lookup(prefix)
}

fn write_json(out: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *out, value).map_err(io::Error::from)?;
    writeln!(out)
}

fn list(out: &mut impl Write, json: bool) -> Result<()> {
    let mut names = Vec::new();
    if let Some(dir) = store::directory() {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => Some(entries),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        for entry in entries.into_iter().flatten() {
            xc_core::check_interrupt()?;
            if let Ok(file) = entry?.file_name().into_string()
                && let Some(name) = file
                    .strip_suffix(".key")
                    .filter(|name| validate_name(name).is_ok())
            {
                names.push(name.to_owned());
            }
        }
    }
    names.sort();
    let keys = names
        .iter()
        .map(|name| KeyInfo::read(name, &KeyFiles::named(name)?))
        .collect::<xc_core::Result<Vec<_>>>()?;
    if json {
        write_json(out, &keys)?;
    } else {
        for key in keys {
            let protection = if key.protected {
                "protected"
            } else {
                "unprotected"
            };
            writeln!(
                out,
                "{}  {}  signing  {}",
                key.name, key.fingerprint, protection
            )?;
        }
    }
    Ok(())
}

fn create(
    out: &mut impl Write,
    name: &str,
    key: &PrivateKeys,
    protect: bool,
    password: &passwd::Input,
    reserves_stdin: bool,
    json: bool,
) -> Result<()> {
    let files = KeyFiles::named(name)?;
    let supplied = supplied(password, reserves_stdin)?;
    let passphrase = if protect {
        Some(protection::new_passphrase(supplied)?)
    } else {
        if supplied.is_some() {
            return Err(
                Error::invalid_request("use --protect to set a signing key passphrase").into(),
            );
        }
        None
    };
    files.create(key, passphrase)?;
    let info = KeyInfo::read(name, &files)?;
    if json {
        write_json(out, &info)?;
    } else {
        writeln!(out, "{}  {}", info.name, info.fingerprint)?;
    }
    Ok(())
}

pub(crate) fn run(command: Command) -> Result<()> {
    let mut out = crate::stdout::stdout();
    match command {
        Command::New {
            name,
            sign_also,
            protect,
            password,
            json,
            ..
        } => {
            validate_name(&name)?;
            create(
                &mut out,
                &name,
                &PrivateKeys::generate(sign_also)?,
                protect,
                &password,
                false,
                json,
            )?;
        }
        Command::List { json, .. } => list(&mut out, json)?,
        Command::Show { name, json, .. } => {
            let files = KeyFiles::named(&name)?;
            if json {
                write_json(&mut out, &KeyInfo::read(&name, &files)?)?;
            } else {
                out.write_all(files.public()?.bundle().as_bytes())?;
            }
        }
        Command::Trust {
            name,
            public_key,
            pattern,
        } => {
            let signer = crate::trust::add(&name, &public_key, pattern)?;
            writeln!(out, "Trusted {signer}")?;
        }
        Command::Protect {
            name,
            keyring,
            password,
            ..
        } => {
            let key = KeyFiles::named(&name)?;
            key.protect(supplied(&password, false)?, keyring)?;
            writeln!(out, "{}  {}  protected", name, key.public()?.fingerprint())?;
        }
        Command::Export { name, password, .. } => {
            let key = KeyFiles::named(&name)?.private(supplied(&password, false)?)?;
            let record = paper::encode(&name, &key.encode()?);
            paper::print(&mut out, &record)?;
        }
        Command::Import {
            name,
            input,
            protect,
            password,
            json,
            ..
        } => {
            let input = input.as_deref().filter(|path| *path != Path::new("-"));
            let input_stream: Box<dyn Read> = match input {
                Some(path) => {
                    crate::warnings::protect(path)?;
                    Box::new(File::open(path)?)
                }
                None => Box::new(xc_core::cancel::stdin()?),
            };
            let mut record = Zeroizing::new(Vec::new());
            input_stream
                .take(paper::LIMIT as u64 + 1)
                .read_to_end(&mut record)?;
            if record.len() > paper::LIMIT {
                return Err(Error::corrupt("paper signing key exceeds its size limit").into());
            }
            let (saved_name, raw) = paper::decode(&record)?;
            let key = PrivateKeys::decode(&raw)?;
            create(
                &mut out,
                name.as_deref().unwrap_or(saved_name),
                &key,
                protect,
                &password,
                input.is_none(),
                json,
            )?;
        }
    }
    out.flush()?;
    Ok(())
}
