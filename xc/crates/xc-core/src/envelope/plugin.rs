//! Keys on hardware (PQ3.7): `age-plugin-NAME` programs that hold a key, such as a YubiKey's or a
//! TPM's, and speak age's plugin protocol.
//!
//! A plugin is a program that is started, and it may ask a person for something. So it is used only
//! where the caller said how to ask, with a [`PluginScope`]; elsewhere a plugin's key is refused.

use super::{Identity, Recipient, Seal, Unwrapped, decrypt, with_identities};
use crate::error::{Error, ErrorKind, Result};
use crate::interned::intern;
use age::plugin::{IdentityPluginV1, RecipientPluginV1, ResolveError};
use age::secrecy::SecretString;
use age_core::format::{FileKey, Stanza};
use std::cell::RefCell;
use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::str::FromStr;
use std::sync::Arc;

/// How a plugin talks to a person. Its texts have no control characters.
///
/// # Example
///
/// ```
/// use std::sync::Arc;
/// use xc_core::envelope::{PluginPrompts, PluginScope, SecretString};
///
/// struct Dialogs;
///
/// impl PluginPrompts for Dialogs {
///     fn message(&self, plugin: &str, message: &str) {
///         println!("{plugin}: {message}");
///     }
///     fn confirm(&self, _: &str, _: &str, _: &str, _: Option<&str>) -> Option<bool> {
///         None // Nobody can be asked.
///     }
///     fn text(&self, _: &str, _: &str) -> Option<String> {
///         None
///     }
///     fn secret(&self, _: &str, _: &str) -> Option<SecretString> {
///         None
///     }
/// }
///
/// // Keys that this thread reads from here on may use plugins.
/// let _plugins = PluginScope::new(Arc::new(Dialogs));
/// ```
pub trait PluginPrompts: Send + Sync {
    /// Show `message`, such as "Please touch the YubiKey".
    fn message(&self, plugin: &str, message: &str);

    /// Ask to choose between `yes` and `no`. None when nobody can be asked.
    fn confirm(&self, plugin: &str, message: &str, yes: &str, no: Option<&str>) -> Option<bool>;

    /// Ask for a text that may be shown. None when nobody can be asked.
    fn text(&self, plugin: &str, message: &str) -> Option<String>;

    /// Ask for a secret, such as a PIN. None when nobody can be asked.
    fn secret(&self, plugin: &str, message: &str) -> Option<SecretString>;
}

thread_local! {
    static PROMPTS: RefCell<Option<Arc<dyn PluginPrompts>>> = const { RefCell::new(None) };
}

/// Lets keys that are read on this thread use age plugins until it is dropped, when what was before
/// comes back. A key keeps the prompts that it was read with.
pub struct PluginScope(Option<Arc<dyn PluginPrompts>>);

impl PluginScope {
    /// Allow plugins, which ask with `prompts`.
    pub fn new(prompts: Arc<dyn PluginPrompts>) -> Self {
        Self(PROMPTS.replace(Some(prompts)))
    }
}

impl Drop for PluginScope {
    fn drop(&mut self) {
        PROMPTS.replace(self.0.take());
    }
}

#[derive(Clone)]
struct Callbacks {
    prompts: Arc<dyn PluginPrompts>,
    plugin: Arc<str>,
}

/// A plugin's text without what could change a terminal.
fn clean(text: &str) -> String {
    text.trim()
        .chars()
        .map(|c| {
            let hides = matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
            if c.is_control() || hides { ' ' } else { c }
        })
        .collect()
}

impl age::Callbacks for Callbacks {
    fn display_message(&self, message: &str) {
        self.prompts.message(&self.plugin, &clean(message));
    }

    fn confirm(&self, message: &str, yes: &str, no: Option<&str>) -> Option<bool> {
        let no = no.map(clean);
        self.prompts
            .confirm(&self.plugin, &clean(message), &clean(yes), no.as_deref())
    }

    fn request_public_string(&self, description: &str) -> Option<String> {
        self.prompts.text(&self.plugin, &clean(description))
    }

    fn request_passphrase(&self, description: &str) -> Option<SecretString> {
        self.prompts.secret(&self.plugin, &clean(description))
    }
}

fn callbacks(plugin: &str) -> Result<Callbacks> {
    let prompts = PROMPTS.with_borrow(Clone::clone).ok_or_else(|| {
        Error::invalid_request(format!(
            "that key needs the program age-plugin-{plugin}, which can't be used here"
        ))
    })?;
    Ok(Callbacks {
        prompts,
        plugin: plugin.into(),
    })
}

fn missing(plugin: &str, error: ResolveError) -> Error {
    match error {
        ResolveError::MissingPlugin { .. } => {
            let program = format!("age-plugin-{plugin}");
            let helper = intern(&program);
            Error::new(
                ErrorKind::HelperMissing { helper },
                format!("that key needs the program {program}, which is not on the PATH"),
            )
        }
        error => Error::invalid_request(clean(&error.to_string())),
    }
}

/// What went wrong in a plugin, as an error that names it.
fn failed(plugin: &str, error: &str) -> Error {
    let helper = intern(&format!("age-plugin-{plugin}"));
    Error::new(ErrorKind::HelperFailed { helper }, clean(error))
}

/// A recipient that a plugin encrypts to. The program is started when something is encrypted.
struct ToPlugin {
    to: To,
    callbacks: Callbacks,
}

enum To {
    Recipient(age::plugin::Recipient),
    /// The public half of an identity.
    Identity(age::plugin::Identity),
}

impl age::Recipient for ToPlugin {
    fn wrap_file_key(
        &self,
        key: &FileKey,
    ) -> std::result::Result<(Vec<Stanza>, HashSet<String>), age::EncryptError> {
        let (name, recipients, identities) = match &self.to {
            To::Recipient(to) => (to.plugin(), std::slice::from_ref(to), &[][..]),
            To::Identity(to) => (to.plugin(), &[][..], std::slice::from_ref(to)),
        };
        RecipientPluginV1::new(name, recipients, identities, self.callbacks.clone())
            .map_err(|error| io::Error::other(missing(name, error)))?
            .wrap_file_key(key)
            .map_err(|error| io::Error::other(failed(name, &error.to_string())).into())
    }
}

impl ToPlugin {
    fn recipient(self, text: String) -> Recipient {
        Recipient {
            plugin: Some(self.callbacks.plugin.to_string()),
            key: Box::new(self),
            text,
            // Only the plugin knows, and those there are use classical keys.
            post_quantum: false,
            stanza: None,
        }
    }
}

/// The recipient `text`, if it is one for a plugin.
pub(super) fn recipient(text: &str) -> Result<Option<Recipient>> {
    let Ok(key) = age::plugin::Recipient::from_str(text) else {
        return Ok(None);
    };
    let callbacks = callbacks(key.plugin())?;
    let to = To::Recipient(key);
    Ok(Some(ToPlugin { to, callbacks }.recipient(text.to_owned())))
}

/// A key that a plugin holds. The program is started when something is decrypted.
struct FromPlugin(age::plugin::Identity, Callbacks);

impl age::Identity for FromPlugin {
    fn unwrap_stanza(&self, stanza: &Stanza) -> Option<Unwrapped> {
        self.unwrap_stanzas(std::slice::from_ref(stanza))
    }

    fn unwrap_stanzas(&self, stanzas: &[Stanza]) -> Option<Unwrapped> {
        // No plugin opens these, and starting one for nothing may ask for a touch or a PIN.
        if stanzas.iter().all(|stanza| {
            stanza.tag == "scrypt"
                || stanza.tag.ends_with("-grease")
                || super::KINDS.iter().any(|kind| kind.stanza == stanza.tag)
        }) {
            return None;
        }
        let name = self.0.plugin();
        let error = |error: Error| Some(Err(io::Error::other(error).into()));
        let key = match IdentityPluginV1::new(name, std::slice::from_ref(&self.0), self.1.clone()) {
            Ok(key) => key,
            Err(reason) => return error(missing(name, reason)),
        };
        match age::Identity::unwrap_stanzas(&key, stanzas)? {
            Ok(key) => Some(Ok(key)),
            Err(reason) => error(failed(name, &reason.to_string())),
        }
    }
}

/// The identity in a line of an identity file, if it is a plugin's.
pub(super) fn identity(line: &str) -> Result<Option<Identity>> {
    let Ok(key) = age::plugin::Identity::from_str(line) else {
        return Ok(None);
    };
    let callbacks = callbacks(key.plugin())?;
    Ok(Some(Box::new(FromPlugin(key, callbacks))))
}

/// A key on hardware that protects another key: what age needs to know to find it, which is what a
/// plugin prints for an identity file (`AGE-PLUGIN-…`).
///
/// ```no_run
/// # fn ask() -> std::sync::Arc<dyn xc_core::envelope::PluginPrompts> { unimplemented!() }
/// use xc_core::envelope::{PluginKey, PluginScope};
///
/// # fn main() -> xc_core::Result<()> {
/// let _plugins = PluginScope::new(ask());
/// let key = PluginKey::parse(&std::fs::read_to_string("yubikey.txt")?)?;
/// let sealed = key.protect(b"secret")?;
/// assert_eq!(key.open(&sealed, 100)?, b"secret");
/// # Ok(())
/// # }
/// ```
///
/// # Example
///
/// ```no_run
/// # use std::sync::Arc;
/// # use xc_core::envelope::{PluginPrompts, PluginScope};
/// # fn example(dialogs: Arc<dyn PluginPrompts>) -> xc_core::Result<()> {
/// use xc_core::envelope::PluginKey;
///
/// let _plugins = PluginScope::new(dialogs);
/// // What `age-plugin-yubikey --identity` prints.
/// let key = PluginKey::parse(&std::fs::read_to_string("yubikey.txt")?)?;
/// println!("held by {}", key.plugin());
/// let sealed = key.protect(b"another key")?;
/// // This one asks for a touch.
/// assert_eq!(key.open(&sealed, 1024)?, b"another key");
/// # Ok(())
/// # }
/// ```
pub struct PluginKey {
    key: age::plugin::Identity,
    callbacks: Callbacks,
}

impl PluginKey {
    /// Read an identity file, which must hold one plugin's identity and nothing else.
    pub fn parse(text: &str) -> Result<Self> {
        let mut lines = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        let key = match (lines.next(), lines.next()) {
            (Some(line), None) => age::plugin::Identity::from_str(line).ok(),
            _ => None,
        };
        // Never quote it: it may be another kind of key.
        let key = key.ok_or_else(|| {
            Error::invalid_request("not an identity file with one AGE-PLUGIN-… key")
        })?;
        let callbacks = callbacks(key.plugin())?;
        Ok(Self { key, callbacks })
    }

    /// The plugin's name: `yubikey` for `age-plugin-yubikey`.
    pub fn plugin(&self) -> &str {
        self.key.plugin()
    }

    /// The text that [`parse`](Self::parse) reads. It holds no secret for the plugins there are, whose
    /// secret stays in the hardware, but is best kept private.
    pub fn text(&self) -> String {
        self.key.to_string()
    }

    /// Encrypt `plain` to this key, as an age file that `age -d -i` opens with the same identity.
    pub fn protect(&self, plain: &[u8]) -> Result<Vec<u8>> {
        let to = ToPlugin {
            to: To::Identity(self.key.clone()),
            callbacks: self.callbacks.clone(),
        };
        let seal = Seal::Recipients(vec![to.recipient(String::new())]);
        let mut sealer = seal.wrap(Vec::new())?;
        sealer.write_all(plain)?;
        Ok(sealer.finish()?)
    }

    /// Decrypt `sealed`, at most `limit` bytes of it. This can ask for a touch or a PIN.
    pub fn open(&self, sealed: &[u8], limit: usize) -> Result<Vec<u8>> {
        let key: Identity = Box::new(FromPlugin(self.key.clone(), self.callbacks.clone()));
        let mut plain = Vec::with_capacity(limit);
        with_identities(vec![key], || decrypt(sealed))?
            .take(limit as u64)
            .read_to_end(&mut plain)?;
        Ok(plain)
    }
}
