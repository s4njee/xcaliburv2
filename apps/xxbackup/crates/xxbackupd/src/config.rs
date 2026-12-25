//! The settings on disk. They are read again each time, so an editor or a
//! configuration management tool can change them too.

use nix::fcntl::{Flock, FlockArg};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use xb_core::engine::Access;
use xb_core::password::Source;
use xb_proto::{Failure, FailureKind, Repository, valid_name};

pub type Result<T> = std::result::Result<T, Failure>;

pub fn failure(kind: FailureKind, message: impl std::fmt::Display) -> Failure {
    Failure {
        kind,
        message: message.to_string(),
    }
}

fn invalid(message: impl std::fmt::Display) -> Failure {
    failure(FailureKind::Invalid, message)
}

#[derive(Clone, Debug)]
pub struct Config {
    root: PathBuf,
}

impl Config {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn file(&self, name: &str) -> Result<PathBuf> {
        if !valid_name(name) {
            return Err(invalid(format!(
                "`{}` cannot be the name of a repository: use up to 64 letters, digits, `.`, `_` and `-`",
                name.escape_debug()
            )));
        }
        Ok(self.root.join("repositories").join(format!("{name}.toml")))
    }

    /// All that can be read, by name, and what is wrong with the others.
    pub fn repositories(&self) -> Result<(Vec<Repository>, Vec<Failure>)> {
        let folder = self.root.join("repositories");
        let entries = match fs::read_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Default::default());
            }
            entries => entries.map_err(|error| other(&folder, error))?,
        };
        let mut names = Vec::new();
        for entry in entries {
            let path = entry.map_err(|error| other(&folder, error))?.path();
            if path.extension() == Some(OsStr::new("toml"))
                && let Some(name) = path.file_stem().and_then(OsStr::to_str)
                && valid_name(name)
            {
                names.push(name.to_owned());
            }
        }
        names.sort();
        let (mut good, mut bad) = (Vec::new(), Vec::new());
        for name in names {
            match self.repository(&name) {
                Ok(repository) => good.push(repository),
                Err(failure) => bad.push(failure),
            }
        }
        Ok((good, bad))
    }

    pub fn repository(&self, name: &str) -> Result<Repository> {
        let path = self.file(name)?;
        let text = fs::read_to_string(&path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                failure(
                    FailureKind::NotFound,
                    format!("there is no repository named `{name}`"),
                )
            } else {
                other(&path, error)
            }
        })?;
        let mut repository: Repository = toml::from_str(&text)
            .map_err(|error| invalid(format!("{}: {}", path.display(), error.message())))?;
        repository.name = name.to_owned();
        check(&repository)?;
        Ok(repository)
    }

    pub fn put(&self, repository: &Repository) -> Result<()> {
        let path = self.file(&repository.name)?;
        check(repository)?;
        let text = toml::to_string(&Repository {
            name: String::new(),
            ..repository.clone()
        })
        .map_err(invalid)?;
        self.write(&path, &text)
            .map_err(|error| other(&path, error))
    }

    pub fn remove(&self, name: &str) -> Result<()> {
        // Not found is an error, and a file that makes no sense can go too.
        let path = self.file(name)?;
        fs::remove_file(&path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                failure(
                    FailureKind::NotFound,
                    format!("there is no repository named `{name}`"),
                )
            } else {
                other(&path, error)
            }
        })
    }

    /// Whole or not at all. Only the user of the daemon can read it, because
    /// it names password files and commands.
    fn write(&self, path: &Path, text: &str) -> io::Result<()> {
        let folder = path.parent().expect("a file is in a folder");
        fs::create_dir_all(folder)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(text.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        File::open(folder)?.sync_all()
    }
}

fn other(path: &Path, error: io::Error) -> Failure {
    failure(FailureKind::Other, format!("{}: {error}", path.display()))
}

/// The daemon has no current directory that would mean something to a user.
fn check(repository: &Repository) -> Result<()> {
    let url = &repository.url;
    if !url.contains("://") && !Path::new(url).is_absolute() {
        return Err(invalid(format!(
            "`{url}` is neither an address nor a path from the root"
        )));
    }
    let files = [
        &repository.password_file,
        &repository.identity,
        &repository.cache_dir,
    ];
    for file in files.into_iter().flatten() {
        if !Path::new(file).is_absolute() {
            return Err(invalid(format!("`{file}` is not a path from the root")));
        }
    }
    if repository.password_file.is_some() && repository.password_command.is_some() {
        return Err(invalid(
            "use a password file or a password command, not both",
        ));
    }
    Ok(())
}

/// How to open the repository. Without a file or a command, a credential from
/// systemd named `xxbackup.NAME` or else `xxbackup.password` has the password.
pub fn access(repository: &Repository) -> Access {
    let credential = || {
        let folder = PathBuf::from(std::env::var_os("CREDENTIALS_DIRECTORY")?);
        [repository.name.as_str(), "password"]
            .into_iter()
            .map(|name| folder.join(format!("xxbackup.{name}")))
            .find(|file| file.exists())
            .map(Source::File)
    };
    let password = match (&repository.password_file, &repository.password_command) {
        (Some(file), _) => Some(Source::File(file.into())),
        (None, Some(command)) => Some(Source::Command(command.into())),
        (None, None) => credential(),
    };
    Access {
        password,
        identity: repository.identity.as_ref().map(PathBuf::from),
        cache: repository.cache_dir.as_ref().map(PathBuf::from),
        limit_upload: repository.limit_upload,
        // Another computer can be at work there.
        retry_lock: std::time::Duration::from_secs(600),
        ..Access::default()
    }
}

/// One daemon for each socket. The lock goes with the process.
pub fn lock(path: &Path) -> io::Result<Flock<File>> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    Flock::lock(file, FlockArg::LockExclusiveNonblock).map_err(|(_, error)| {
        if error == nix::errno::Errno::EWOULDBLOCK {
            io::Error::new(io::ErrorKind::AddrInUse, "another daemon is running")
        } else {
            error.into()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn nas() -> Repository {
        Repository {
            name: "nas".into(),
            url: "sftp://me@nas/backups".into(),
            password_file: Some("/etc/xxbackup/nas.password".into()),
            limit_upload: Some(1 << 20),
            ..Repository::default()
        }
    }

    #[test]
    fn a_repository_comes_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::new(dir.path().join("new"));
        assert_eq!(config.repositories().unwrap(), Default::default());
        config.put(&nas()).unwrap();
        assert_eq!(config.repository("nas").unwrap(), nas());
        let file = dir.path().join("new/repositories/nas.toml");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::write(file.with_file_name("bad.toml"), "url = 3").unwrap();
        fs::write(file.with_file_name("notes.txt"), "hello").unwrap();
        let (good, bad) = config.repositories().unwrap();
        assert_eq!((good.len(), bad.len()), (1, 1));
        config.remove("bad").unwrap();
        config.remove("nas").unwrap();
        assert_eq!(
            config.remove("nas").unwrap_err().kind,
            FailureKind::NotFound
        );
    }

    #[test]
    fn what_the_daemon_could_not_use_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::new(dir.path().into());
        let changes: [fn(&mut Repository); 5] = [
            |it| it.name = "../escape".into(),
            |it| it.url = "backups".into(),
            |it| it.password_file = Some("password".into()),
            |it| it.identity = Some("~/key".into()),
            |it| it.password_command = Some("pass show nas".into()),
        ];
        for change in changes {
            let mut repository = nas();
            change(&mut repository);
            let error = config.put(&repository).unwrap_err();
            assert_eq!(error.kind, FailureKind::Invalid, "{error:?}");
        }
        assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    }
}
