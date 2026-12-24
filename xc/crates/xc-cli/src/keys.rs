//! Named keys, for signing and for encryption, and their on-disk lifecycle.
mod identity;
mod keyring;
mod paper;
pub(crate) mod plugin;
mod protection;
mod recipients;
mod store;

use crate::diagnostics::Result;
use crate::passwd;
use crate::report::versioned;
use crate::signing::{AdditionalSignature, PrivateKeys};
use crate::strength::Weak;
use serde::Serialize;
use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use xc_core::Error;
use xc_core::envelope::{self, Recipient};
use zeroize::Zeroizing;

pub(crate) use identity::Keys;
use protection::Guard;
pub(crate) use protection::supplied;
pub(crate) use recipients::{defaults, resolve};
use store::KeyFiles;

/// What a key is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Signing,
    Encryption,
}

impl Kind {
    fn of(sign: bool) -> Self {
        if sign {
            Self::Signing
        } else {
            Self::Encryption
        }
    }

    /// Its name in paths and JSON.
    fn word(self) -> &'static str {
        match self {
            Self::Signing => "signing",
            Self::Encryption => "encryption",
        }
    }

    /// Its name at the start of a line.
    fn title(self) -> &'static str {
        match self {
            Self::Signing => "Signing",
            Self::Encryption => "Encryption",
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.word())
    }
}

#[derive(clap::Subcommand)]
pub(crate) enum Command {
    /// Generate a named key pair: a post-quantum encryption key, or a signing key.
    ///
    /// An encryption key opens the archives that are encrypted to it, on its own and without
    /// --identity. It is an age identity file, which age 1.3 and later read too.
    New {
        /// Generate independent Ed25519 and ML-DSA-65 signing keys instead of an encryption key.
        #[arg(long)]
        sign: bool,
        /// Name to use when encrypting, signing or showing the public key.
        name: String,
        /// Also generate an SLH-DSA key for optional hash-based signatures.
        #[arg(long, value_enum, requires = "sign", value_name = "ALGORITHM")]
        sign_also: Option<AdditionalSignature>,
        /// Make an X25519 encryption key, for people whose age is older than 1.3. A future quantum
        /// computer could open what is encrypted to it.
        #[arg(long, conflicts_with = "sign")]
        classic: bool,
        /// Encrypt the private key with an age passphrase.
        #[arg(long)]
        protect: bool,
        /// Encrypt the private key to a hardware key: FILE is the identity file that its age plugin
        /// makes, such as age-plugin-yubikey.
        #[arg(long, value_name = "FILE", conflicts_with_all = ["protect", "password_file", "password_fd"])]
        plugin: Option<PathBuf>,
        /// Print the key's public information as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        weak: Weak,
    },
    /// List named keys, saved recipients and their fingerprints.
    List {
        /// List signing keys only.
        #[arg(long)]
        sign: bool,
        /// Print public key information as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print a named key's public half, for others to encrypt to or to check signatures with.
    Show {
        /// Show the signing public key.
        #[arg(long)]
        sign: bool,
        /// Name of the key, or of saved recipients.
        name: String,
        /// Print the key's public information as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Save other people's public keys under a name, for -r NAME.
    AddRecipient {
        /// Local name. Several keys under one name make a group.
        name: String,
        /// Public keys (age1pq1… or age1…), or names of saved ones.
        #[arg(value_name = "RECIPIENT", required_unless_present = "file")]
        recipients: Vec<String>,
        /// Read public keys from a file, one a line, or - for stdin.
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        /// Save only if this is the fingerprint, as the keys' owner reads it out.
        #[arg(long, value_name = "FINGERPRINT")]
        fingerprint: Option<String>,
        /// Overwrite the recipients saved under this name.
        #[arg(long)]
        replace: bool,
        /// Print the saved recipients as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print a new passphrase of eight random words.
    Passphrase,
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
        /// Protect a signing key instead of an encryption key.
        #[arg(long)]
        sign: bool,
        /// Name of the key to protect.
        name: String,
        /// Remember the passphrase in the system keyring.
        #[arg(long)]
        keyring: bool,
        /// Encrypt the key to a hardware key instead of a passphrase: FILE is the identity file that
        /// its age plugin makes, such as age-plugin-yubikey. Who loses the hardware loses the key,
        /// so print it first, with xc key export --paper.
        #[arg(long, value_name = "FILE", conflicts_with = "keyring")]
        plugin: Option<PathBuf>,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        weak: Weak,
    },
    /// Print a private key for offline recovery.
    Export {
        /// Export a signing key instead of an encryption key.
        #[arg(long)]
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
        /// Import only a signing key. Without it, the backup says which kind it holds.
        #[arg(long)]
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
        /// Encrypt the recovered private key to a hardware key: FILE is the identity file that its
        /// age plugin makes.
        #[arg(long, value_name = "FILE", conflicts_with_all = ["protect", "password_file", "password_fd"])]
        plugin: Option<PathBuf>,
        /// Print the recovered key's public information as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        weak: Weak,
    },
}

#[derive(Serialize)]
struct KeyInfo {
    name: String,
    kind: &'static str,
    fingerprint: String,
    /// Whether a passphrase protects the private half; none for other people's keys.
    #[serde(skip_serializing_if = "Option::is_none")]
    protected: Option<bool>,
    /// The age plugin that protects the private half, or that encrypts to someone's key.
    #[serde(skip_serializing_if = "Option::is_none")]
    plugin: Option<String>,
    /// Whether what is encrypted to it resists a quantum computer.
    #[serde(skip_serializing_if = "Option::is_none")]
    post_quantum: Option<bool>,
    public_key: String,
}

impl KeyInfo {
    fn read(kind: Kind, name: &str) -> xc_core::Result<Self> {
        let key = KeyFiles::named(kind, name)?;
        let protected = Some(key.is_protected()?);
        let plugin = key.plugin_name()?;
        Ok(match kind {
            Kind::Signing => {
                let public = key.public()?;
                Self {
                    name: name.to_owned(),
                    kind: kind.word(),
                    fingerprint: public.fingerprint(),
                    protected,
                    plugin,
                    post_quantum: None,
                    public_key: public.bundle(),
                }
            }
            Kind::Encryption => Self {
                protected,
                plugin,
                ..Self::recipients(name, kind.word(), &[identity::recipient(&key)?])
            },
        })
    }

    fn recipients(name: &str, kind: &'static str, recipients: &[Recipient]) -> Self {
        let texts: Vec<String> = recipients.iter().map(|key| key.text.clone()).collect();
        Self {
            name: name.to_owned(),
            kind,
            fingerprint: envelope::fingerprint(&texts),
            protected: None,
            plugin: recipients.iter().find_map(|key| key.plugin.clone()),
            post_quantum: Some(recipients.iter().all(|key| key.post_quantum)),
            public_key: texts.join("\n") + "\n",
        }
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
    KeyFiles::lookup(Kind::Signing, prefix)
}

fn write_json(out: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *out, value).map_err(io::Error::from)?;
    writeln!(out)
}

fn list(out: &mut impl Write, sign: bool, json: bool) -> Result<()> {
    let mut keys = Vec::new();
    if !sign {
        for name in store::names(Kind::Encryption)? {
            keys.push(KeyInfo::read(Kind::Encryption, &name)?);
        }
    }
    for name in store::names(Kind::Signing)? {
        keys.push(KeyInfo::read(Kind::Signing, &name)?);
    }
    if !sign {
        for name in recipients::names()? {
            let saved = recipients::read(&name)?.unwrap_or_default();
            keys.push(KeyInfo::recipients(&name, "recipient", &saved));
        }
    }
    if json {
        return Ok(write_json(
            out,
            &keys.iter().map(versioned).collect::<Vec<_>>(),
        )?);
    }
    for key in keys {
        let detail = match key.protected {
            Some(true) => match &key.plugin {
                Some(plugin) => format!("protected by age-plugin-{plugin}"),
                None => "protected".to_owned(),
            },
            Some(false) => "unprotected".to_owned(),
            None => match key.public_key.lines().count() {
                1 => "1 key".to_owned(),
                n => format!("{n} keys"),
            },
        };
        let classic = match (&key.plugin, key.protected, key.post_quantum) {
            (Some(plugin), None, _) => format!("  age-plugin-{plugin}"),
            (_, _, Some(false)) => "  X25519".to_owned(),
            _ => String::new(),
        };
        writeln!(
            out,
            "{}  {}  {}  {detail}{classic}",
            key.name, key.fingerprint, key.kind
        )?;
    }
    Ok(())
}

/// How a new private key is stored.
struct Storage<'a> {
    protect: bool,
    plugin: Option<&'a Path>,
    weak: Weak,
    password: &'a passwd::Input,
    /// Whether the key itself comes from standard input.
    reserves_stdin: bool,
}

impl Storage<'_> {
    fn guard(&self, kind: Kind) -> Result<Option<Guard>> {
        if let Some(file) = self.plugin {
            return Ok(Some(Guard::Plugin(plugin::read(file)?)));
        }
        let supplied = supplied(self.password, self.reserves_stdin)?;
        if self.protect {
            let passphrase = protection::new_passphrase(kind, supplied, self.weak.weak_ok)?;
            return Ok(Some(Guard::Passphrase(passphrase)));
        }
        if supplied.is_some() {
            return Err(Error::invalid_request(format!(
                "use --protect to set the passphrase of a new {kind} key"
            ))
            .into());
        }
        Ok(None)
    }
}

fn report(out: &mut impl Write, kind: Kind, name: &str, json: bool) -> Result<()> {
    let info = KeyInfo::read(kind, name)?;
    if json {
        write_json(out, &versioned(&info))?;
    } else {
        writeln!(out, "{}  {}", info.name, info.fingerprint)?;
    }
    Ok(())
}

fn create_signing(name: &str, key: &PrivateKeys, storage: &Storage<'_>) -> Result<()> {
    let files = KeyFiles::named(Kind::Signing, name)?;
    Ok(files.create(key, storage.guard(Kind::Signing)?)?)
}

fn create_encryption(name: &str, secret: &str, storage: &Storage<'_>) -> Result<()> {
    let files = KeyFiles::named(Kind::Encryption, name)?;
    if recipients::read(name)?.is_some() {
        return Err(Error::invalid_request(format!(
            "{name} is the name of saved recipients; choose another name"
        ))
        .into());
    }
    let recipient = identity::create(&files, secret, storage.guard(Kind::Encryption)?)?;
    if !recipient.post_quantum {
        crate::warnings::note(
            crate::warnings::Kind::WeakEncryption,
            "an X25519 key is not safe against a future quantum computer: archives copied today \
             could be opened then",
        );
        crate::warnings::check()?;
    }
    Ok(())
}

/// Standard input, or the file at `path`.
fn open_input(path: Option<&Path>) -> Result<Box<dyn Read>> {
    Ok(match path {
        Some(path) => {
            crate::warnings::protect(path)?;
            Box::new(File::open(path)?)
        }
        None => Box::new(xc_core::cancel::stdin()?),
    })
}

fn add_recipient(
    name: &str,
    texts: &[String],
    file: Option<&Path>,
    fingerprint: Option<&str>,
    replace: bool,
) -> Result<KeyInfo> {
    validate_name(name)?;
    let mut keys = Vec::new();
    for text in texts {
        keys.extend(resolve(text)?);
    }
    if let Some(file) = file {
        let input = open_input(Some(file).filter(|path| *path != Path::new("-")))?;
        keys.extend(envelope::parse_recipients(BufReader::new(
            input.take(1 << 20),
        ))?);
    }
    let mut seen = std::collections::BTreeSet::new();
    keys.retain(|key| seen.insert(key.text.clone()));
    let info = KeyInfo::recipients(name, "recipient", &keys);
    if let Some(expected) = fingerprint
        && !expected.trim().eq_ignore_ascii_case(&info.fingerprint)
    {
        return Err(Error::invalid_request(format!(
            "the fingerprint is {}, not {}; nothing was saved",
            info.fingerprint,
            crate::listing::safe(expected)
        ))
        .into());
    }
    recipients::add(name, &keys, replace)?;
    Ok(info)
}

pub(crate) fn run(command: Command) -> Result<()> {
    let mut out = crate::stdout::stdout();
    match command {
        Command::New {
            sign,
            name,
            sign_also,
            classic,
            protect,
            plugin,
            password,
            weak,
            json,
        } => {
            validate_name(&name)?;
            let storage = Storage {
                protect,
                plugin: plugin.as_deref(),
                weak,
                password: &password,
                reserves_stdin: false,
            };
            if sign {
                create_signing(&name, &PrivateKeys::generate(sign_also)?, &storage)?;
            } else {
                xc_core::archive_secret::no_core_dumps();
                create_encryption(&name, &identity::generate(classic), &storage)?;
            }
            report(&mut out, Kind::of(sign), &name, json)?;
        }
        Command::List { sign, json } => list(&mut out, sign, json)?,
        Command::Show { sign, name, json } => {
            validate_name(&name)?;
            let saved = if sign { None } else { recipients::read(&name)? };
            let info = match saved {
                Some(saved) => KeyInfo::recipients(&name, "recipient", &saved),
                None => KeyInfo::read(Kind::of(sign), &name)?,
            };
            if json {
                write_json(&mut out, &versioned(&info))?;
            } else {
                out.write_all(info.public_key.as_bytes())?;
            }
        }
        Command::AddRecipient {
            name,
            recipients,
            file,
            fingerprint,
            replace,
            json,
        } => {
            let info = add_recipient(
                &name,
                &recipients,
                file.as_deref(),
                fingerprint.as_deref(),
                replace,
            )?;
            if json {
                write_json(&mut out, &versioned(&info))?;
            } else {
                writeln!(out, "{}  {}", info.name, info.fingerprint)?;
            }
        }
        Command::Passphrase => writeln!(out, "{}", *crate::strength::suggest()?)?,
        Command::Trust {
            name,
            public_key,
            pattern,
        } => {
            let signer = crate::trust::add(&name, &public_key, pattern)?;
            writeln!(out, "Trusted {signer}")?;
        }
        Command::Protect {
            sign,
            name,
            keyring,
            plugin,
            password,
            weak,
        } => {
            let kind = Kind::of(sign);
            let key = KeyFiles::named(kind, &name)?;
            let supplied = supplied(&password, false)?;
            match plugin {
                Some(file) => key.protect_with(&plugin::read(&file)?, supplied)?,
                None => key.protect(supplied, keyring, weak.weak_ok)?,
            }
            let info = KeyInfo::read(kind, &name)?;
            let by = info.plugin.map(|plugin| format!(" by age-plugin-{plugin}"));
            let by = by.unwrap_or_default();
            writeln!(out, "{}  {}  protected{by}", name, info.fingerprint)?;
        }
        Command::Export {
            sign,
            name,
            password,
            ..
        } => {
            let kind = Kind::of(sign);
            let key = KeyFiles::named(kind, &name)?;
            let passphrase = supplied(&password, false)?;
            let record = match kind {
                Kind::Signing => paper::encode(kind, &name, &key.private(passphrase)?.encode()?),
                Kind::Encryption => identity::to_paper(&key, &key.private_text(passphrase)?)?,
            };
            paper::print(kind, &mut out, &record)?;
        }
        Command::Import {
            sign,
            name,
            input,
            protect,
            plugin,
            password,
            weak,
            json,
            ..
        } => {
            let input = input.as_deref().filter(|path| *path != Path::new("-"));
            let mut record = Zeroizing::new(Vec::new());
            open_input(input)?
                .take(paper::LIMIT as u64 + 1)
                .read_to_end(&mut record)?;
            if record.len() > paper::LIMIT {
                return Err(Error::corrupt("the paper backup exceeds its size limit").into());
            }
            // Text without a known first line fails in decode, in its words.
            let kind = match paper::kind(&record) {
                Some(kind) if !sign => kind,
                _ => Kind::Signing,
            };
            let (saved_name, raw) = paper::decode(kind, &record)?;
            let name = name.as_deref().unwrap_or(saved_name);
            let storage = Storage {
                protect,
                plugin: plugin.as_deref(),
                weak,
                password: &password,
                reserves_stdin: input.is_none(),
            };
            match kind {
                Kind::Signing => create_signing(name, &PrivateKeys::decode(&raw)?, &storage)?,
                Kind::Encryption => {
                    let secret = std::str::from_utf8(&raw)
                        .map_err(|_| Error::corrupt("the paper backup holds no age identity"))?;
                    create_encryption(name, secret, &storage)?;
                }
            }
            report(&mut out, kind, name, json)?;
        }
    }
    out.flush()?;
    Ok(())
}
