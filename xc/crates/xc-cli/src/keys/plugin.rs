//! How `age-plugin-NAME` programs, which hold keys on hardware, talk to the person at the terminal.

use crate::progress::warning_line;
use age::secrecy::{ExposeSecret, SecretString};
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use xc_core::envelope::{PluginKey, PluginPrompts, PluginScope};
use xc_core::{Error, Result};
use zeroize::Zeroizing;

/// Whether nobody may be asked anything, as with `--no-input`.
static QUIET: AtomicBool = AtomicBool::new(false);

/// Lets this thread use plugins from now on.
pub(crate) fn allow() -> PluginScope {
    PluginScope::new(Arc::new(Terminal))
}

/// Never ask a question. What a plugin says still shows, such as that it waits for a touch.
pub(crate) fn no_questions() {
    QUIET.store(true, Ordering::Relaxed);
}

/// The plugin's key in the identity file at `path`.
pub(super) fn read(path: &Path) -> Result<PluginKey> {
    let shown = crate::listing::safe(&path.to_string_lossy());
    let text = std::fs::read(path)
        .map(Zeroizing::new)
        .map_err(|error| Error::io(error, "opening", path))?;
    // What isn't text isn't a key either.
    let text = std::str::from_utf8(&text).unwrap_or_default();
    PluginKey::parse(text).map_err(|error| error.context(format!("reading {shown}")))
}

struct Terminal;

impl Terminal {
    fn can_ask() -> bool {
        !QUIET.load(Ordering::Relaxed) && crate::age_args::terminal()
    }
}

impl PluginPrompts for Terminal {
    fn message(&self, plugin: &str, message: &str) {
        warning_line(format!("xc: {plugin}: {message}"));
    }

    fn confirm(&self, plugin: &str, message: &str, yes: &str, no: Option<&str>) -> Option<bool> {
        let no = no.unwrap_or("cancel");
        let question = format!("{message} (y: {yes}, n: {no})");
        loop {
            let answer = self.text(plugin, &question)?;
            match answer.trim().chars().next() {
                Some('y' | 'Y') => return Some(true),
                Some('n' | 'N') => return Some(false),
                _ => {}
            }
        }
    }

    fn text(&self, plugin: &str, message: &str) -> Option<String> {
        if !Self::can_ask() {
            return None;
        }
        let mut output = io::stderr().lock();
        write!(output, "{plugin}: {message}: ").ok()?;
        output.flush().ok()?;
        let mut line = String::new();
        let read = io::stdin().lock().read_line(&mut line).ok()?;
        (read > 0).then(|| line.trim_end_matches(['\r', '\n']).to_owned())
    }

    fn secret(&self, plugin: &str, message: &str) -> Option<SecretString> {
        if !Self::can_ask() {
            return None;
        }
        let secret = crate::passwd::prompt_with(&format!("{plugin}: {message}: ")).ok()?;
        let text = std::str::from_utf8(secret.expose()).ok()?;
        Some(SecretString::from(text.to_owned())).filter(|text| !text.expose_secret().is_empty())
    }
}
