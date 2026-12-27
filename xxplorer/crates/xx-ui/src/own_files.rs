//! Removing what xxplorer keeps for this person, when they remove the program and ask for that too
//! (WIN-K03). Everything it keeps on Windows is in two folders of its own, and in Credential
//! Manager.

use std::io;
use std::path::{Path, PathBuf};

use xx_core::paths;
use xx_ops::archive::pending_archives;
use xx_ops::{pending_attribute_jobs, pending_jobs};
use xx_sys::site_headers::{Keyring, SiteHeaders};

/// The argument that the installer gives. It must be the only one.
pub const ARGUMENT: &str = "--remove-own-files";

/// The installer's `XXPLORER_REMOVE_FILES=1`. The answer names what stayed on purpose.
pub fn remove() -> Result<Option<PathBuf>, String> {
    remove_in(
        &paths::config_home().join("xxplorer"),
        &paths::state_home().join("xxplorer"),
        &Keyring::default(),
    )
}

fn remove_in(roaming: &Path, local: &Path, keyring: &Keyring) -> Result<Option<PathBuf>, String> {
    let mut problems = Vec::new();
    // First, while the list still says which there are.
    let headers = SiteHeaders::in_folder(roaming);
    for header in headers.list() {
        problems.extend(headers.remove(keyring, &header).err());
    }
    if problems.is_empty() {
        gone(roaming, &mut problems);
    }
    // A copy that was cut off can only be finished with its journal.
    let jobs = local.join("jobs");
    let unfinished = !pending_jobs(&jobs).is_empty()
        || !pending_archives(&jobs).is_empty()
        || !pending_attribute_jobs(&jobs).is_empty();
    if unfinished {
        match std::fs::read_dir(local) {
            Ok(entries) => {
                for entry in entries.flatten().filter(|entry| entry.path() != jobs) {
                    gone(&entry.path(), &mut problems);
                }
            }
            Err(error) => problems.push(format!("{}: {error}", local.display())),
        }
    } else {
        gone(local, &mut problems);
    }
    if problems.is_empty() {
        Ok(unfinished.then_some(jobs))
    } else {
        Err(problems.join("\n"))
    }
}

/// Remove a file or a folder. Of a link only the link goes.
fn gone(path: &Path, problems: &mut Vec<String>) {
    let result = std::fs::symlink_metadata(path).and_then(|meta| {
        if meta.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path))
        }
    });
    match result {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            problems.push(format!("{}: {error}", path.display()));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use xx_sys::site_headers::SiteHeader;

    #[test]
    fn everything_goes_but_nothing_a_link_leads_to() {
        let dir = tempfile::tempdir().unwrap();
        let [roaming, local, other] = ["roaming", "local", "other"].map(|n| dir.path().join(n));
        for folder in [&roaming, &local.join("logs"), &local.join("jobs"), &other] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(roaming.join("config.toml"), "").unwrap();
        fs::write(local.join("logs/today.log"), "").unwrap();
        fs::write(other.join("mine.txt"), "mine").unwrap();
        // A junction needs no rights.
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&local.join("link"), &other])
            .status()
            .unwrap();
        assert!(made.success());
        let keyring = Keyring::named(format!("XXplorer test {}", dir.path().display()));
        let headers = SiteHeaders::in_folder(&roaming);
        let header = SiteHeader {
            site: "example.com".into(),
            name: "Authorization".into(),
        };
        headers.save(&keyring, &header, "Bearer x").unwrap();

        assert_eq!(remove_in(&roaming, &local, &keyring), Ok(None));
        assert!(!roaming.exists() && !local.exists());
        assert_eq!(fs::read(other.join("mine.txt")).unwrap(), b"mine");
        // Its value went too: listed again, it has none.
        fs::create_dir(&roaming).unwrap();
        fs::write(
            roaming.join("download-headers"),
            "example.com Authorization\n",
        )
        .unwrap();
        assert!(headers.values(&keyring, "example.com").is_err());
        // Where nothing is, nothing is wrong.
        assert_eq!(remove_in(&roaming, &local, &keyring), Ok(None));
        assert_eq!(remove_in(&roaming, &local, &keyring), Ok(None));
    }
}
