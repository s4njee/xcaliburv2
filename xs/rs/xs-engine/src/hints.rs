//! What to do about a common error, one line for each kind, after everything else a copy says
//! (UX-U32). Only for a person: not under the name `rsync`, with `-q` or `--progress=json`.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use crate::cli::Cli;
use crate::errors::{Detail, Side};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hint {
    Write,
    Locked,
    Owner,
    Kept,
    Read,
    Privacy,
    Closed,
}

const ALL: [Hint; 7] = [Hint::Write, Hint::Locked, Hint::Owner, Hint::Kept, Hint::Read, Hint::Privacy, Hint::Closed];

/// Which of them this run's errors call for, as bits.
static WANTED: AtomicU32 = AtomicU32::new(0);
/// The command that tries the remote shell alone.
static SHELL: Mutex<Option<String>> = Mutex::new(None);

impl Hint {
    fn of(line: &str, detail: &Detail) -> Option<Hint> {
        let owner = line.starts_with("xs: chown ") || line.starts_with("xs: chgrp ");
        Some(match (detail.side, detail.errno?) {
            (Side::Receiver, libc::EPERM | libc::EACCES) if owner => Hint::Owner,
            (Side::Receiver, libc::EPERM | libc::EACCES) if line.starts_with("xs: failed to set ") => Hint::Kept,
            (Side::Receiver, libc::EACCES) => Hint::Write,
            (Side::Receiver, libc::EPERM) => Hint::Locked,
            (Side::Sender, libc::EACCES) => Hint::Read,
            // macOS keeps parts of a home folder from programs without Full Disk Access.
            (Side::Sender, libc::EPERM) if cfg!(target_os = "macos") => Hint::Privacy,
            _ => return None,
        })
    }

    fn text(self) -> &'static str {
        match self {
            Hint::Write => "this user may not write there: `ls -ld` on the folder shows who may",
            Hint::Locked => "the destination refuses changes even to its owner: it may be locked (`chflags` or `chattr`), or a system folder",
            Hint::Owner => "only root can give files away, and FAT, exFAT and SMB keep no owners: --no-o --no-g copies without them",
            Hint::Kept => "only an owner may set these, on a disk that keeps them, and not on a locked file: --no-p --no-t copies without them",
            Hint::Read => "this user may not read some of the source: `ls -l` on the file shows who may",
            Hint::Privacy => "macOS may keep these from your terminal: System Settings, Privacy & Security, Full Disk Access",
            Hint::Closed => "run the same command again to go on from here; --reconnect does that by itself",
        }
    }
}

/// Whether nothing has said yet how to install xs on `host` (UX-U25). It is remembered, so the
/// next run is told only that rsync does the copy.
pub(crate) fn first_install_hint(host: &[u8]) -> bool {
    use std::io::Write;
    let Some(path) = crate::ciphers::cached("install-hints") else { return true };
    let known = std::fs::read(&path).unwrap_or_default();
    if known.split(|&byte| byte == b'\n').any(|line| line == host) {
        return false;
    }
    let _ = path.parent().map(std::fs::create_dir_all);
    // What cannot be remembered is said again.
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).create(true).open(&path) {
        let _ = file.write_all(&[host, b"\n"].concat());
    }
    true
}

/// An error was said: `line`, about `detail`.
pub(crate) fn note(line: &str, detail: &Detail) {
    if let Some(hint) = Hint::of(line, detail) {
        want(hint);
    }
}

fn want(hint: Hint) {
    WANTED.fetch_or(1 << hint as u32, Ordering::Relaxed);
}

/// The connection was lost after a copy had begun.
pub(crate) fn connection_lost() {
    want(Hint::Closed);
}

/// The remote shell ended before xs answered: a wrong host, key or password, mostly.
pub(crate) fn no_connection(cli: &Cli, host: &[u8]) {
    let mut words = crate::remote::shell_words(cli);
    words.push(std::ffi::OsString::from(String::from_utf8_lossy(host).into_owned()));
    words.push("true".into());
    let plain = |byte: &u8| byte.is_ascii_alphanumeric() || b"@%+=:,./-_[]".contains(byte);
    let words: Vec<String> = words
        .iter()
        .map(|word| match std::os::unix::ffi::OsStrExt::as_bytes(word.as_os_str()) {
            bytes if !bytes.is_empty() && bytes.iter().all(plain) => String::from_utf8_lossy(bytes).into_owned(),
            bytes => String::from_utf8_lossy(&crate::remote::shell_quote(bytes)).into_owned(),
        })
        .collect();
    *SHELL.lock().unwrap() = Some(words.join(" "));
}

/// Say them, at the end of a client's run.
pub(crate) fn say(cli: &Cli) {
    if crate::cli::as_rsync() || cli.verbose < 0 || cli.progress_mode == crate::progress::Mode::Json {
        return;
    }
    if let Some(command) = SHELL.lock().unwrap().take() {
        eprintln!("xs: hint: check the connection by itself with `{command}`");
    }
    let wanted = WANTED.swap(0, Ordering::Relaxed);
    let retried = cli.reconnect.is_some() || cli.reconnect_child || cli.watch_child;
    for hint in ALL.into_iter().filter(|hint| wanted & 1 << *hint as u32 != 0 && !(retried && *hint == Hint::Closed)) {
        eprintln!("xs: hint: {}", hint.text());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_calls_for_the_hint_of_its_side_and_cause() {
        let hint = |line: &str, side, errno| Hint::of(line, &Detail { side, path: None, errno });
        for (line, side, errno, wanted) in [
            ("xs: write failed on \"a\": …", Side::Receiver, Some(libc::EACCES), Some(Hint::Write)),
            ("xs: write failed on \"a\": …", Side::Receiver, Some(libc::EPERM), Some(Hint::Locked)),
            ("xs: chown \"a\" failed: …", Side::Receiver, Some(libc::EPERM), Some(Hint::Owner)),
            ("xs: failed to set times on \"a\": …", Side::Receiver, Some(libc::EPERM), Some(Hint::Kept)),
            ("xs: send_files failed to open \"a\": …", Side::Sender, Some(libc::EACCES), Some(Hint::Read)),
            ("xs: write failed on \"a\": …", Side::Receiver, Some(libc::ENOSPC), None),
            ("xs: write failed on \"a\": …", Side::Receiver, None, None),
        ] {
            assert_eq!(hint(line, side, errno), wanted, "{line} {errno:?}");
        }
    }
}
