//! Where a password comes from when nobody types it (SEC-6). It is never an
//! argument: only the name of a file or a command is.

use crate::job::{Error, ErrorKind, Result, Secret};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, IsTerminal, Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Names a file with the password.
pub const FILE_VARIABLE: &str = "XXB_PASSWORD_FILE";
/// The systemd credential: `LoadCredential=xxbackup.password:/path`.
pub const CREDENTIAL: &str = "xxbackup.password";
const CREDENTIALS_VARIABLE: &str = "CREDENTIALS_DIRECTORY";
const MAX_LEN: usize = 64 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    File(PathBuf),
    /// Run by `sh -c`. Its output is the password.
    Command(OsString),
}

impl Source {
    /// What the environment offers: `XXB_PASSWORD_FILE`, then systemd.
    pub fn from_environment(variable: impl Fn(&str) -> Option<OsString>) -> Option<Self> {
        let set = |name| variable(name).filter(|value| !value.is_empty());
        if let Some(file) = set(FILE_VARIABLE) {
            return Some(Self::File(file.into()));
        }
        let file = Path::new(&set(CREDENTIALS_VARIABLE)?).join(CREDENTIAL);
        file.exists().then_some(Self::File(file))
    }

    pub fn read(&self) -> Result<Secret> {
        match self {
            Self::File(path) => {
                let file = File::open(path).map_err(|error| Error::io(error, "open", path))?;
                secret(file).map_err(|error| Error::io(error, "read", path))
            }
            Self::Command(command) => from_command(command),
        }
    }
}

/// One line. The buffer has its final size from the start, so that growing
/// it leaves no copies behind.
fn secret(mut input: impl Read) -> io::Result<Secret> {
    let mut bytes = zeroize::Zeroizing::new(vec![0; MAX_LEN + 1]);
    let mut len = 0;
    loop {
        match input.read(&mut bytes[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let mut text = &bytes[..len];
    text = text.strip_suffix(b"\n").unwrap_or(text);
    text = text.strip_suffix(b"\r").unwrap_or(text);
    let reason = if len > MAX_LEN {
        "it is too long for a password"
    } else if text.is_empty() {
        "it has no password"
    } else if text.contains(&b'\n') {
        "it has more than one line"
    } else if str::from_utf8(text).is_err() {
        "the password is not UTF-8"
    } else {
        return Ok(Secret::new(text));
    };
    Err(io::Error::new(io::ErrorKind::InvalidData, reason))
}

fn from_command(command: &OsStr) -> Result<Secret> {
    let failed = |reason: String| {
        Error::new(
            ErrorKind::PasswordRequired,
            format!("the password command {reason}"),
        )
    };
    // It can ask on the terminal through stdin and stderr. Where nobody sits at one, what it says belongs
    // to the error: a service would write it among its own messages. A file takes it, because a
    // pipe stays open as long as something that the command left running has it.
    let watched = io::stdin().is_terminal() || io::stderr().is_terminal();
    let mut said = (!watched).then(tempfile::tempfile).transpose()?;
    let stderr = match &said {
        Some(file) => file.try_clone()?.into(),
        None => Stdio::inherit(),
    };
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(command)
        .stdout(Stdio::piped())
        .stderr(stderr)
        .spawn()
        .map_err(|error| failed(format!("did not start: {error}")))?;
    let result = secret(child.stdout.take().expect("stdout is piped"));
    let status = child.wait()?;
    if !status.success() {
        let reason = said.as_mut().map(last_words).transpose()?;
        let reason = reason.filter(|reason| !reason.is_empty());
        let reason = reason.map_or_else(String::new, |reason| format!(": {reason}"));
        return Err(failed(format!("failed with {status}{reason}")));
    }
    result.map_err(|error| failed(format!("gave no password: {error}")))
}

/// The end of what a command said, in one line.
fn last_words(file: &mut File) -> io::Result<String> {
    const MOST: u64 = 600;
    let len = file.seek(io::SeekFrom::End(0))?;
    file.seek(io::SeekFrom::Start(len.saturating_sub(MOST)))?;
    let mut bytes = Vec::new();
    file.take(MOST).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    Ok(words.join(" "))
}
