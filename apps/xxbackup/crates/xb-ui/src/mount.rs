//! Show a repository as a folder. `xxbackup mount` does it, in a process of its
//! own that goes on when the window closes.

use crate::link;
use std::fs;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use xb_proto::Repository;

/// Opening a repository far away can take this long.
const PATIENCE: Duration = Duration::from_secs(120);

/// Where a repository is mounted. Only this user can look into it.
pub fn place(name: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty())?;
    Some(Path::new(&dir).join("xxbackup").join(name))
}

pub fn is_mounted(place: &Path) -> bool {
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    has(&mounts, place)
}

fn has(mounts: &str, place: &Path) -> bool {
    let place = place.to_string_lossy();
    let place = place
        .replace('\\', "\\134")
        .replace(' ', "\\040")
        .replace('\t', "\\011")
        .replace('\n', "\\012");
    let mut places = mounts.lines().filter_map(|line| line.split(' ').nth(4));
    places.any(|it| it == place)
}

/// The settings of the repository go in the environment as far as they can,
/// because an address can have an account in it and others can see arguments.
fn command(repository: &Repository, place: &Path) -> Command {
    let mut command = Command::new(link::program("xxbackup"));
    command.arg("mount").arg(place).arg("--quiet");
    for name in ["XXB_PASSWORD_FILE", "XXB_IDENTITY_FILE"] {
        command.env_remove(name);
    }
    command.env("XXB_REPO", &repository.url);
    let settings = [
        ("XXB_PASSWORD_FILE", &repository.password_file),
        ("XXB_IDENTITY_FILE", &repository.identity),
        ("XXB_CACHE_DIR", &repository.cache_dir),
    ];
    for (name, value) in settings {
        if let Some(value) = value {
            command.env(name, value);
        }
    }
    if let Some(value) = &repository.password_command {
        command.arg("--password-command").arg(value);
    }
    if let Some(value) = repository.limit_download {
        command.arg("--limit-download").arg(value.to_string());
    }
    command
}

/// Mount it if it is not, and open it in the file manager.
pub fn mount(repository: &Repository) -> Result<(), String> {
    let place = place(&repository.name).ok_or("There is no XDG_RUNTIME_DIR to mount it in.")?;
    if !is_mounted(&place) {
        let failed = |error: std::io::Error| format!("{}: {error}", place.display());
        let mut dirs = fs::DirBuilder::new();
        dirs.recursive(true)
            .mode(0o700)
            .create(&place)
            .map_err(failed)?;
        fs::set_permissions(&place, fs::Permissions::from_mode(0o700)).map_err(failed)?;
        let mut child = command(repository, &place)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|error| match error.kind() {
                ErrorKind::NotFound => "The program xxbackup is not installed.".into(),
                _ => format!("xxbackup: {error}"),
            })?;
        let start = Instant::now();
        while !is_mounted(&place) {
            let ended = child.try_wait().map_err(failed)?;
            if ended.is_none() && start.elapsed() < PATIENCE {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            let mut words = String::new();
            if ended.is_none() {
                let _ = child.kill();
                let _ = child.wait();
                words = "It took too long to open the repository.".into();
            } else if let Some(output) = child.stderr.take() {
                let _ = output.take(4 << 10).read_to_string(&mut words);
            }
            let words = words.trim().trim_start_matches("error: ");
            return Err(match words {
                "" => "The repository could not be mounted.".into(),
                words => words.to_owned(),
            });
        }
        // Read what it says and wait for its end, so that it never waits for this.
        thread::spawn(move || {
            if let Some(mut output) = child.stderr.take() {
                let _ = std::io::copy(&mut output, &mut std::io::sink());
            }
            let _ = child.wait();
        });
    }
    let opened = Command::new("xdg-open")
        .arg(&place)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match opened {
        Ok(status) if status.success() => Ok(()),
        _ => Err(format!(
            "It is mounted at {}, but no file manager opened.",
            place.display()
        )),
    }
}

/// The process ends when its folder is gone.
pub fn unmount(name: &str) -> Result<(), String> {
    let place = place(name).ok_or("There is no XDG_RUNTIME_DIR.")?;
    let output = Command::new("fusermount3")
        .arg("-u")
        .arg(&place)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("fusermount3: {error}"))?;
    if output.status.success() || !is_mounted(&place) {
        let _ = fs::remove_dir(&place);
        return Ok(());
    }
    Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mount_is_found_by_its_whole_path() {
        let mounts = "36 35 98:0 / /run/user/1000/xxbackup/my\\040nas ro - fuse xxbackup ro\n";
        assert!(has(mounts, Path::new("/run/user/1000/xxbackup/my nas")));
        assert!(!has(mounts, Path::new("/run/user/1000/xxbackup/my")));
    }

    #[test]
    fn an_address_is_not_in_the_arguments() {
        let repository = Repository {
            name: "far".into(),
            url: "s3://bucket/place".into(),
            password_file: Some("/etc/password".into()),
            ..Repository::default()
        };
        let command = command(&repository, Path::new("/mnt"));
        let arguments: Vec<_> = command.get_args().collect();
        assert_eq!(arguments, ["mount", "/mnt", "--quiet"]);
        let mut settings = command.get_envs();
        assert!(settings.any(|(_, value)| value == Some("s3://bucket/place".as_ref())));
    }
}
