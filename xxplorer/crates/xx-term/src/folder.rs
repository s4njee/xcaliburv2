//! The user's shell, and taking it to a folder. The folder's name may hold anything, and what is
//! sent is typed at a prompt, so only plain ASCII goes there and only to shells whose quoting is
//! known: a line editor would act on a control character, and in some locales on an accent.

use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shell(String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Quoting {
    /// `'…'`, and `$'…'` with escapes.
    Ansi,
    /// `'…'` and nothing for other bytes.
    Posix,
    Fish,
}

impl Shell {
    pub fn new(program: String) -> Self {
        Self(program)
    }

    /// `$SHELL`, or `/bin/sh`.
    pub fn of_user() -> Self {
        let shell = std::env::var("SHELL").ok();
        Self(
            shell
                .filter(|shell| Path::new(shell).is_absolute() && Path::new(shell).is_file())
                .unwrap_or_else(|| "/bin/sh".into()),
        )
    }

    pub fn program(&self) -> &str {
        &self.0
    }

    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or_default()
    }

    /// Terminals on a Mac start login shells, which is where people's PATH is set.
    pub(crate) fn arguments(&self) -> Vec<String> {
        let login = cfg!(target_os = "macos") && self.quoting().is_some() && self.name() != "sh";
        if login { vec!["-l".into()] } else { Vec::new() }
    }

    fn quoting(&self) -> Option<Quoting> {
        match self.name() {
            "bash" | "zsh" | "ksh" => Some(Quoting::Ansi),
            "sh" | "dash" | "ash" => Some(Quoting::Posix),
            "fish" => Some(Quoting::Fish),
            _ => None,
        }
    }

    /// The line that takes the shell to `folder`. The space keeps it out of the history of
    /// shells set to leave such lines out.
    pub(crate) fn change_folder(&self, folder: &Path) -> Option<String> {
        Some(format!(" cd {}\r", self.quoted(folder)?))
    }

    /// `path` as one word of a command.
    pub(crate) fn quoted(&self, path: &Path) -> Option<String> {
        let bytes = path.as_os_str().as_bytes();
        if !path.is_absolute() || bytes.contains(&0) {
            return None;
        }
        let plain = bytes.iter().all(|b| (b' '..=b'~').contains(b));
        Some(match self.quoting()? {
            Quoting::Fish if plain => {
                let text = String::from_utf8_lossy(bytes);
                format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
            }
            Quoting::Fish => bytes.iter().map(|b| format!("\\X{b:02x}")).collect(),
            _ if plain => {
                let text = String::from_utf8_lossy(bytes);
                format!("'{}'", text.replace('\'', "'\\''"))
            }
            Quoting::Ansi => format!("$'{}'", octal(bytes)),
            // `$(…)` drops line breaks at the end.
            Quoting::Posix if bytes.ends_with(b"\n") => return None,
            Quoting::Posix => format!("\"$(printf '{}')\"", octal(bytes)),
        })
    }
}

/// Letters, digits and what paths have most as they are, other bytes as `\ooo`.
fn octal(bytes: &[u8]) -> String {
    (bytes.iter())
        .map(|&b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'.' | b'-' | b'_' | b' ' => {
                char::from(b).to_string()
            }
            _ => format!("\\{b:03o}"),
        })
        .collect()
}

pub(crate) fn environment() -> HashMap<String, String> {
    let mut env: HashMap<String, String> = [
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("TERM_PROGRAM", "xxplorer"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .into();
    // An app opened from the Finder has no locale, and shells then take accents for bytes.
    let unset = |name: &&str| std::env::var_os(name).is_none_or(|value| value.is_empty());
    if cfg!(target_os = "macos") && ["LC_ALL", "LC_CTYPE", "LANG"].iter().all(unset) {
        env.insert("LC_CTYPE".into(), "UTF-8".into());
    }
    env
}

/// The folder a process is in, if the system says.
#[cfg(target_os = "linux")]
pub fn of_process(pid: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(target_os = "macos")]
pub fn of_process(pid: i32) -> Option<PathBuf> {
    use std::ffi::{CStr, OsStr};
    let size = size_of::<libc::proc_vnodepathinfo>() as i32;
    // SAFETY: all zeros is a valid value, and the call writes at most `size` bytes to it.
    let info = unsafe {
        let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
        let to = (&raw mut info).cast();
        let got = libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, to, size);
        (got == size).then_some(info)?
    };
    // SAFETY: the kernel ends the path with a zero inside the array.
    let path = unsafe { CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast()) };
    Some(PathBuf::from(OsStr::from_bytes(path.to_bytes()))).filter(|path| path.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::process::Command;

    #[test]
    fn each_shell_goes_to_folders_with_any_name() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let mut names: Vec<&[u8]> = vec![
            b"plain",
            b"-dash first",
            b"it's \"quoted\" \\ `x` $HOME $(touch no) !! ; & |",
            "\u{e9}t\u{e9} \u{65e5}\u{672c}".as_bytes(),
            b"two\nlines\x1b[A\x03\ttab %s \\n",
        ];
        if cfg!(target_os = "linux") {
            names.push(b"not \xff text");
        }
        let mut tried = 0;
        for program in [
            "/bin/sh",
            "/bin/bash",
            "/bin/zsh",
            "/bin/dash",
            "/usr/bin/fish",
        ] {
            if !Path::new(program).exists() {
                continue;
            }
            tried += 1;
            for name in &names {
                let folder = dir.join(OsStr::from_bytes(name));
                std::fs::create_dir_all(&folder).unwrap();
                let line = Shell::new(program.into()).change_folder(&folder).unwrap();
                let typed = line.strip_suffix('\r').unwrap();
                assert!(
                    typed.bytes().all(|b| (b' '..=b'~').contains(&b)),
                    "{typed:?}"
                );
                let script = format!("{typed} && : > here");
                let done = Command::new(program).args(["-c", &script]).status();
                assert!(done.unwrap().success(), "{program}: {typed}");
                assert!(folder.join("here").exists(), "{program}: {typed}");
                std::fs::remove_file(folder.join("here")).unwrap();
            }
        }
        assert!(tried >= 2);
        assert!(!dir.join("no").exists());
    }

    #[test]
    fn other_shells_stay_where_they_are() {
        let go =
            |shell: &str, folder: &str| Shell::new(shell.into()).change_folder(Path::new(folder));
        assert_eq!(go("/usr/bin/nu", "/tmp"), None);
        assert_eq!(go("/bin/tcsh", "/tmp"), None);
        assert_eq!(go("/bin/sh", "relative"), None);
        assert_eq!(go("/bin/sh", "/ends\n"), None);
        assert_eq!(
            go("/usr/bin/fish", "/a'b\\"),
            Some(" cd '/a\\'b\\\\'\r".into())
        );
    }
}
