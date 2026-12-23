//! Paste from another computer (backlog-experimental.md LAB-12, 2026-12-16): what the other
//! machine's xxplorer has copied, as `xxplorer --copied` prints it there over ssh.
//!
//! Paths stay bytes: they are written as arrays of byte values, not as text.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// In the binary, so the other machine's script runs only an xxplorer that knows `--copied`: an
/// older one would take the flag for a folder to open, and open a window there.
pub const MARKER: &str = "xxplorer-copied-v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copied {
    /// The other machine's own name for itself.
    pub machine: String,
    /// Cut rather than copied. A paste from another computer copies all the same: the
    /// originals stay where they are.
    pub cut: bool,
    pub paths: Vec<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct Wire {
    marker: String,
    machine: String,
    cut: bool,
    paths: Vec<Vec<u8>>,
}

impl Copied {
    pub fn to_json(&self) -> String {
        serde_json::to_string(&Wire {
            marker: MARKER.into(),
            machine: self.machine.clone(),
            cut: self.cut,
            paths: (self.paths.iter())
                .map(|p| p.as_os_str().as_bytes().to_vec())
                .collect(),
        })
        .expect("plain data")
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let wire: Wire = serde_json::from_slice(bytes)
            .map_err(|_| "The other computer's answer wasn't understood".to_owned())?;
        if wire.marker != MARKER {
            return Err("The other computer's xxplorer answers in another way".into());
        }
        let paths = (wire.paths.into_iter())
            .map(|p| PathBuf::from(OsString::from_vec(p)))
            .collect::<Vec<_>>();
        // Only whole paths from its root: nothing can point outside the mount.
        if (paths.iter()).any(|p| !p.is_absolute() || p.components().any(is_parent)) {
            return Err("The other computer named a path that can't be fetched".into());
        }
        Ok(Self {
            machine: wire.machine,
            cut: wire.cut,
            paths,
        })
    }

    /// "“a.jpg”", "“a.jpg” and “b.jpg”", "“a.jpg” and 4 more".
    pub fn summary(&self) -> String {
        let name = |p: &PathBuf| {
            let name = p.file_name().unwrap_or(p.as_os_str()).to_string_lossy();
            format!("“{name}”")
        };
        match self.paths.as_slice() {
            [] => "nothing".into(),
            [one] => name(one),
            [one, two] => format!("{} and {}", name(one), name(two)),
            [one, rest @ ..] => format!("{} and {} more", name(one), rest.len()),
        }
    }
}

fn is_parent(c: std::path::Component) -> bool {
    matches!(c, std::path::Component::ParentDir)
}

/// The shell script the other machine runs: its xxplorer, if it has one that knows `--copied`.
/// A Mac's is in an app bundle and not on the PATH of an ssh command.
pub fn script() -> String {
    format!(
        "PATH=\"$PATH:$HOME/.local/bin\"; \
         for x in \"$HOME/Applications/XXplorer.app/Contents/MacOS/xxplorer\" \
         /Applications/XXplorer.app/Contents/MacOS/xxplorer \"$(command -v xxplorer)\"; do \
         [ -f \"$x\" ] && [ -x \"$x\" ] && grep -qa {MARKER} \"$x\" && exec \"$x\" --copied; \
         done; exit 127"
    )
}

/// Where the other machine's `remote` path is under a mount of its `/`.
pub fn on_mount(mount: &Path, remote: &Path) -> Option<PathBuf> {
    let inside = remote.strip_prefix("/").ok()?;
    (!inside.components().any(is_parent)).then(|| mount.join(inside))
}

/// The machines to offer: `hosts.toml`'s, then the ssh config's `Host` names, without
/// patterns or repeats. `hosts` is each name with whether it is this machine.
pub fn machines(hosts: &[(String, bool)], ssh_config: &str) -> Vec<String> {
    let mut names: Vec<String> = (hosts.iter())
        .filter(|(_, local)| !local)
        .map(|(name, _)| name.clone())
        .collect();
    for line in ssh_config.lines() {
        let mut words = line.split_whitespace();
        if !words.next().is_some_and(|w| w.eq_ignore_ascii_case("host")) {
            continue;
        }
        for name in words {
            if !name.contains(['*', '?', '!']) && !names.iter().any(|n| n == name) {
                names.push(name.to_owned());
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_copied_crosses_as_bytes() {
        let copied = Copied {
            machine: "mbp".into(),
            cut: true,
            paths: vec![
                PathBuf::from("/Users/s/a.jpg"),
                PathBuf::from(OsString::from_vec(b"/Users/s/caf\xe9".to_vec())),
            ],
        };
        assert_eq!(
            Copied::from_json(copied.to_json().as_bytes()),
            Ok(copied.clone())
        );
        assert_eq!(copied.summary(), "“a.jpg” and “caf\u{fffd}”");
        let wrong = copied.to_json().replace(MARKER, "other");
        assert!(Copied::from_json(wrong.as_bytes()).is_err());
        for bad in ["relative/x", "/a/../../etc"] {
            let sneaky = Copied {
                paths: vec![PathBuf::from(bad)],
                ..copied.clone()
            };
            assert!(
                Copied::from_json(sneaky.to_json().as_bytes()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn remote_paths_land_under_the_mount() {
        let mount = Path::new("/run/user/1000/xxplorer/sftp/mbp");
        assert_eq!(
            on_mount(mount, Path::new("/Users/s/a.jpg")),
            Some(mount.join("Users/s/a.jpg"))
        );
        assert_eq!(on_mount(mount, Path::new("Users/s")), None);
        assert_eq!(on_mount(mount, Path::new("/a/../b")), None);
    }

    #[test]
    fn machines_come_from_hosts_and_ssh_config() {
        let hosts = [("local".to_owned(), true), ("apollo".to_owned(), false)];
        let config = "Host apollo\n  HostName 1.2.3.4\nHost mbp\nhost *.lan gitlab\nHost !x ?y\n";
        assert_eq!(machines(&hosts, config), ["apollo", "mbp", "gitlab"]);
    }

    #[test]
    fn the_script_runs_only_an_xxplorer_that_knows_the_flag() {
        let script = script();
        assert!(script.contains(MARKER) && script.ends_with("exit 127"));
        assert!(script.contains("exec \"$x\" --copied"));
    }
}
