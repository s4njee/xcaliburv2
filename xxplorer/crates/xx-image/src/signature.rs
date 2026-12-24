//! Who signed a sums file (plan-imager.md §13, I5). A sums file from the server the image came
//! from only shows that the download is whole; signed with a key from elsewhere, it also shows
//! whose image it is.
//!
//! `gpgv` does the checking, where it is installed. Unlike `gpg` it only reads: it makes no
//! folder in the home, starts no agent and asks no server for keys.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::sums::{Expected, parse};

/// Detached signatures, as names for a sums file `{}`.
const DETACHED: &[&str] = &["{}.sign", "{}.gpg", "{}.asc", "{}.sig"];

/// Keys that distributions install for their images, beside the user's own.
const KEYRINGS: &[&str] = &[
    "/usr/share/keyrings/ubuntu-archive-keyring.gpg",
    "/usr/share/keyrings/debian-role-keys.gpg",
    "/usr/share/keyrings/debian-archive-keyring.gpg",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signature {
    /// By a key this computer has, with the name on it.
    Good { by: String },
    /// By a key it doesn't have.
    Unknown { key: String },
    /// The file isn't the one that was signed, or the key was withdrawn.
    Bad,
}

/// `gpgv` and the keys to check with.
#[derive(Clone, Debug)]
pub struct Checker {
    pub gpgv: PathBuf,
    pub keyrings: Vec<PathBuf>,
}

impl Checker {
    /// The user's. None without `gpgv`. `home` is their home folder.
    pub fn new(home: &Path) -> Option<Self> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        // An app on a Mac doesn't get the shell's PATH.
        let homebrew = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
        let gpgv = std::env::split_paths(&path)
            .chain(homebrew)
            .filter(|folder| folder.is_absolute())
            .map(|folder| folder.join("gpgv"))
            .find(|gpgv| gpgv.is_file())?;
        let gnupg = std::env::var_os("GNUPGHOME").map_or(home.join(".gnupg"), PathBuf::from);
        let own = ["pubring.kbx", "pubring.gpg"].map(|name| gnupg.join(name));
        let keyrings = own
            .into_iter()
            .chain(KEYRINGS.iter().map(PathBuf::from))
            .filter(|keyring| keyring.is_file())
            .collect();
        Some(Self { gpgv, keyrings })
    }

    /// Who signed the sums file that gave `expected` for the image called `name`. None if
    /// nobody did, or it can't be told. Starts a program.
    pub fn check(&self, expected: &Expected, name: &str) -> Option<Signature> {
        let sums = std::fs::read(&expected.file).ok()?;
        let agrees = |text: &[u8]| {
            let sum = parse(&String::from_utf8_lossy(text), name);
            sum.as_ref() == Some(&expected.sha256)
        };
        // Signed in the file itself, as Fedora does: only what is inside the signature counts.
        if sums.starts_with(b"-----BEGIN PGP SIGNED MESSAGE-----")
            || contains(&sums, b"\n-----BEGIN PGP SIGNED MESSAGE-----")
        {
            let (status, signed) = self.run(None, sums)?;
            return Some(match status {
                Signature::Good { .. } if !agrees(&signed) => Signature::Bad,
                status => status,
            });
        }
        let base = expected.file.to_str()?;
        let detached = (DETACHED.iter())
            .map(|pattern| PathBuf::from(pattern.replace("{}", base)))
            .find(|signature| signature.is_file())?;
        // It was read again: this must be the file that the sum came from.
        if !agrees(&sums) {
            return None;
        }
        Some(self.run(Some(&detached), sums)?.0)
    }

    /// What `gpgv` says of `text`, and the text that is signed if the signature is in it.
    fn run(&self, detached: Option<&Path>, text: Vec<u8>) -> Option<(Signature, Vec<u8>)> {
        let mut command = Command::new(&self.gpgv);
        command.args(["--status-fd", "2"]);
        // Without one it would take the user's list of trusted keys, which may not exist.
        if self.keyrings.is_empty() {
            command.args(["--keyring", "/dev/null"]);
        }
        for keyring in &self.keyrings {
            command.arg("--keyring").arg(keyring);
        }
        match detached {
            Some(signature) => command.arg("--").arg(signature).arg("-"),
            None => command.args(["--output", "-", "--", "-"]),
        };
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        let mut stdin = child.stdin.take()?;
        let feed = std::thread::spawn(move || {
            let _ = stdin.write_all(&text);
        });
        let output = child.wait_with_output();
        let _ = feed.join();
        let output = output.ok()?;
        Some((
            read_status(&String::from_utf8_lossy(&output.stderr))?,
            output.stdout,
        ))
    }
}

fn contains(text: &[u8], part: &[u8]) -> bool {
    text.windows(part.len()).any(|window| window == part)
}

/// The verdict in `--status-fd` lines. Of several signatures, as Ubuntu's files have, one that
/// is wrong decides, then one that is good.
fn read_status(text: &str) -> Option<Signature> {
    let mut found = None;
    for line in text.lines() {
        let Some(line) = line.strip_prefix("[GNUPG:] ") else {
            continue;
        };
        let mut words = line.splitn(3, ' ');
        let (what, key) = (words.next()?, words.next().unwrap_or_default());
        match what {
            "BADSIG" | "REVKEYSIG" => return Some(Signature::Bad),
            // An old image's key may have expired since.
            "GOODSIG" | "EXPKEYSIG" | "EXPSIG" => {
                let by = words.next().unwrap_or(key);
                let by: String = by.chars().filter(|c| !c.is_control()).collect();
                found = Some(Signature::Good { by });
            }
            "ERRSIG" if found.is_none() => {
                let key = key.to_owned();
                found = Some(Signature::Unknown { key });
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_is_read() {
        let good = "[GNUPG:] NEWSIG\n[GNUPG:] GOODSIG AB12 Ubuntu CD <cd@ubuntu.example>\n\
                    [GNUPG:] VALIDSIG 00\n";
        let by = "Ubuntu CD <cd@ubuntu.example>".to_owned();
        assert_eq!(read_status(good), Some(Signature::Good { by: by.clone() }));
        let unknown = "[GNUPG:] ERRSIG CD34 1 10 00 1700000000 9 -\n[GNUPG:] NO_PUBKEY CD34\n";
        let key = "CD34".to_owned();
        assert_eq!(read_status(unknown), Some(Signature::Unknown { key }));
        let both = format!("{unknown}{good}{unknown}");
        assert_eq!(read_status(&both), Some(Signature::Good { by }));
        let bad = format!("{good}[GNUPG:] BADSIG AB12 Ubuntu CD\n");
        assert_eq!(read_status(&bad), Some(Signature::Bad));
        assert_eq!(read_status("gpgv: no\n GOODSIG x\n"), None);
    }

    /// With real keys. `gpg` makes them, in a folder of its own.
    #[test]
    fn real_signatures_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let gpg = |args: &[&str]| {
            Command::new("gpg")
                .args(["--batch", "--quiet", "--yes", "--homedir"])
                .arg(dir.path())
                .args(["--passphrase", "", "--pinentry-mode", "loopback"])
                .args(args)
                .current_dir(dir.path())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let checker = Checker::new(dir.path());
        let user = "Test Images <images@example.org>";
        let made = gpg(&["--quick-gen-key", user, "ed25519", "sign", "never"]);
        let (Some(checker), true) = (checker, made) else {
            eprintln!("skipped: needs gpg and gpgv");
            return;
        };
        assert!(gpg(&["--output", "keys.gpg", "--export"]));
        let known = Checker {
            keyrings: vec![at("keys.gpg")],
            ..checker.clone()
        };
        let stranger = Checker {
            keyrings: Vec::new(),
            ..checker
        };
        let sum = "a".repeat(64);
        let sums = at("SHA256SUMS");
        std::fs::write(&sums, format!("{sum}  a.iso\n")).unwrap();
        let find = || crate::sums::find(&at("a.iso")).unwrap();
        let by = Signature::Good { by: user.into() };

        assert_eq!(known.check(&find(), "a.iso"), None, "not signed");
        assert!(gpg(&[
            "--output",
            "SHA256SUMS.gpg",
            "--detach-sign",
            "SHA256SUMS"
        ]));
        assert_eq!(known.check(&find(), "a.iso"), Some(by.clone()));
        let other = stranger.check(&find(), "a.iso");
        assert!(
            matches!(other, Some(Signature::Unknown { .. })),
            "{other:?}"
        );
        std::fs::write(&sums, format!("{}  a.iso\n", "b".repeat(64))).unwrap();
        assert_eq!(known.check(&find(), "a.iso"), Some(Signature::Bad));

        // Signed in the file itself.
        std::fs::remove_file(&sums).unwrap();
        std::fs::write(at("plain"), format!("SHA256 (a.iso) = {sum}\n")).unwrap();
        assert!(gpg(&["--output", "T-CHECKSUM", "--clearsign", "plain"]));
        assert_eq!(known.check(&find(), "a.iso"), Some(by));
        // A line put before the signed part names another sum: it isn't signed.
        let signed = std::fs::read_to_string(at("T-CHECKSUM")).unwrap();
        let forged = format!("SHA256 (a.iso) = {}\n{signed}", "c".repeat(64));
        std::fs::write(at("T-CHECKSUM"), forged).unwrap();
        assert_eq!(known.check(&find(), "a.iso"), Some(Signature::Bad));
        let _ = Command::new("gpgconf")
            .arg("--homedir")
            .arg(dir.path())
            .args(["--kill", "all"])
            .status();
    }
}
