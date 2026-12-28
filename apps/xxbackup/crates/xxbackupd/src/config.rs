//! The settings on disk. They are read again each time, so an editor or a
//! configuration management tool can change them too.

use crate::store::write;
use nix::fcntl::{Flock, FlockArg};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::net::SocketAddr;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use xb_core::engine::Access;
use xb_core::password::Source;
use xb_plan::Ready;
use xb_plan::file::{self, Located};
use xb_proto::{
    Channel, Channels, Failure, FailureKind, Hidden, Plan, Repository, Settings, valid_name,
};
use zeroize::Zeroizing;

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

#[derive(Clone, Copy, Debug)]
enum Kind {
    Repository,
    Plan,
}

impl Kind {
    fn folder(self) -> &'static str {
        match self {
            Self::Repository => "repositories",
            Self::Plan => "plans",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Repository => "repository",
            Self::Plan => "plan",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    root: PathBuf,
}

/// What can be read, and what is wrong with the others.
type Found<T> = (Vec<T>, Vec<Failure>);

impl Config {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn folder(&self) -> &Path {
        &self.root
    }

    /// A file with settings of the daemon, and its text if it is there.
    fn general<T: serde::de::DeserializeOwned + Default>(
        &self,
        name: &str,
    ) -> Result<(PathBuf, Option<String>, T)> {
        let path = self.root.join(name);
        match fs::read_to_string(&path) {
            Ok(text) => {
                let read = parse(&path, &text)?;
                Ok((path, Some(text), read))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((path, None, T::default())),
            Err(error) => Err(other(&path, error)),
        }
    }

    /// What did not change keeps its place and its comments.
    fn put_general<T>(&self, name: &str, new: &T) -> Result<()>
    where
        T: serde::Serialize + serde::de::DeserializeOwned + Default,
    {
        let (path, text, old) = self.general::<T>(name)?;
        let text = match text {
            Some(text) => crate::edit::update(&text, &old, new).map_err(invalid)?,
            None => toml::to_string(new).map_err(invalid)?,
        };
        write(&path, text.as_bytes()).map_err(|error| other(&path, error))
    }

    pub fn settings(&self) -> Result<Settings> {
        let (path, _, settings) = self.general("daemon.toml")?;
        check_settings(&settings)
            .map_err(|error| invalid(format!("{}: {error}", path.display())))?;
        Ok(settings)
    }

    pub fn put_settings(&self, settings: &Settings) -> Result<()> {
        check_settings(settings).map_err(invalid)?;
        self.put_general("daemon.toml", settings)
    }

    /// Who hears how backups went.
    pub fn channels(&self, system: bool) -> Result<Channels> {
        let (path, _, channels) = self.general("notify.toml")?;
        crate::notify::check(&channels, system)
            .map_err(|error| invalid(format!("{}: {error}", path.display())))?;
        Ok(channels)
    }

    pub fn put_channel(&self, channel: Channel, system: bool) -> Result<()> {
        let mut channels = self.channels(system)?;
        match channels.all.iter_mut().find(|it| it.name == channel.name) {
            Some(old) => *old = channel,
            None => channels.all.push(channel),
        }
        crate::notify::check(&channels, system).map_err(invalid)?;
        self.put_general("notify.toml", &channels)
    }

    pub fn remove_channel(&self, name: &str, system: bool) -> Result<()> {
        let mut channels = self.channels(system)?;
        let before = channels.all.len();
        channels.all.retain(|it| it.name != name);
        if channels.all.len() == before {
            return Err(failure(
                FailureKind::NotFound,
                format!("there is no channel named `{name}`"),
            ));
        }
        self.put_general("notify.toml", &channels)
    }

    fn file(&self, kind: Kind, name: &str) -> Result<PathBuf> {
        if !valid_name(name) {
            return Err(invalid(format!(
                "`{}` cannot be the name of a {}: use up to 64 letters, digits, `.`, `_` and `-`",
                name.escape_debug(),
                kind.name()
            )));
        }
        Ok(self.root.join(kind.folder()).join(format!("{name}.toml")))
    }

    /// By name.
    fn all<T>(&self, kind: Kind, read: impl Fn(&str) -> Result<T>) -> Result<Found<T>> {
        let folder = self.root.join(kind.folder());
        let entries = match fs::read_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok((Vec::new(), Vec::new()));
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
            match read(&name) {
                Ok(one) => good.push(one),
                Err(failure) => bad.push(failure),
            }
        }
        Ok((good, bad))
    }

    fn read(&self, kind: Kind, name: &str) -> Result<(PathBuf, String)> {
        let path = self.file(kind, name)?;
        match fs::read_to_string(&path) {
            Ok(text) => Ok((path, text)),
            Err(error) => Err(missing(kind, name, &path, error)),
        }
    }

    fn delete(&self, kind: Kind, name: &str) -> Result<()> {
        // Not found is an error, and a file that makes no sense can go too.
        let path = self.file(kind, name)?;
        fs::remove_file(&path).map_err(|error| missing(kind, name, &path, error))
    }

    pub fn repositories(&self) -> Result<Found<Repository>> {
        self.all(Kind::Repository, |name| self.repository(name))
    }

    pub fn repository(&self, name: &str) -> Result<Repository> {
        let (path, text) = self.read(Kind::Repository, name)?;
        let mut repository: Repository = parse(&path, &text)?;
        repository.name = name.to_owned();
        check(&repository)?;
        Ok(repository)
    }

    /// Only the user of the daemon can read the file, because it names
    /// password files and commands.
    pub fn put(&self, repository: &Repository) -> Result<()> {
        let path = self.file(Kind::Repository, &repository.name)?;
        check(repository)?;
        let text = toml::to_string(&Repository {
            name: String::new(),
            ..repository.clone()
        })
        .map_err(invalid)?;
        write(&path, text.as_bytes()).map_err(|error| other(&path, error))
    }

    /// Keep the password of a new repository in a file that only the user of
    /// the daemon can read. Also says whether the file is new.
    pub fn keep_password(&self, name: &str, password: &Hidden) -> Result<(PathBuf, bool)> {
        // Checks the name too.
        self.file(Kind::Repository, name)?;
        let folder = self.root.join("passwords");
        let failed = |error| other(&folder, error);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)
            .map_err(failed)?;
        let path = folder.join(name);
        let line = Zeroizing::new(format!("{}\n", password.expose()));
        if path.symlink_metadata().is_ok() {
            if fs::read(&path).is_ok_and(|there| *Zeroizing::new(there) == *line.as_bytes()) {
                return Ok((path, false));
            }
            // It can be the only way into a repository that was removed here.
            return Err(invalid(format!(
                "{} is there already. Move it away or choose another name",
                path.display()
            )));
        }
        write(&path, line.as_bytes()).map_err(|error| other(&path, error))?;
        Ok((path, true))
    }

    pub fn remove(&self, name: &str) -> Result<()> {
        let users: Vec<_> = self
            .plans()?
            .0
            .into_iter()
            .map(|ready| ready.plan)
            .filter(|plan| plan.destinations.iter().any(|it| it.repository == name))
            .map(|plan| plan.name)
            .collect();
        if !users.is_empty() {
            return Err(invalid(format!(
                "the repository `{name}` is a destination of {}",
                users.join(", ")
            )));
        }
        self.delete(Kind::Repository, name)
    }

    pub fn plans(&self) -> Result<Found<Ready>> {
        self.all(Kind::Plan, |name| self.plan(name))
    }

    pub fn plan(&self, name: &str) -> Result<Ready> {
        let (path, text) = self.read(Kind::Plan, name)?;
        file::read(name, &text).map_err(|error| invalid(format!("{}:{error}", path.display())))
    }

    /// What did not change keeps its place and its comments in the file.
    pub fn put_plan(&self, plan: &Plan) -> Result<()> {
        let (path, text) = self.plan_text(plan)?;
        write(&path, text.as_bytes()).map_err(|error| other(&path, error))
    }

    /// Where a plan is kept, and what the file will say.
    pub fn plan_text(&self, plan: &Plan) -> Result<(PathBuf, String)> {
        let path = self.file(Kind::Plan, &plan.name)?;
        let ready = Ready::new(plan.clone())?;
        for destination in &ready.plan.destinations {
            self.repository(&destination.repository)?;
        }
        let new = Plan {
            name: String::new(),
            ..ready.plan
        };
        let old = match fs::read_to_string(&path) {
            Ok(text) => {
                // What a person wrote is not replaced because of a mistake in it.
                let plan: Plan = toml::from_str(&text).map_err(|error| {
                    let path = path.display();
                    invalid(format!(
                        "{path} cannot be read, so it stays as it is: {error}"
                    ))
                })?;
                Some((text, plan))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(other(&path, error)),
        };
        let text = match old {
            Some((text, old)) if old == new => text,
            Some((text, old)) => crate::edit::update(&text, &old, &new).map_err(invalid)?,
            None => toml::to_string(&new).map_err(invalid)?,
        };
        Ok((path, text))
    }

    pub fn remove_plan(&self, name: &str) -> Result<()> {
        self.delete(Kind::Plan, name)
    }
}

fn parse<T: serde::de::DeserializeOwned>(path: &Path, text: &str) -> Result<T> {
    toml::from_str(text).map_err(|error| {
        let error = Located::from_toml(text, &error);
        invalid(format!("{}:{error}", path.display()))
    })
}

fn missing(kind: Kind, name: &str, path: &Path, error: io::Error) -> Failure {
    if error.kind() == io::ErrorKind::NotFound {
        failure(
            FailureKind::NotFound,
            format!("there is no {} named `{name}`", kind.name()),
        )
    } else {
        other(path, error)
    }
}

fn other(path: &Path, error: io::Error) -> Failure {
    failure(FailureKind::Other, format!("{}: {error}", path.display()))
}

fn check_settings(settings: &Settings) -> std::result::Result<(), String> {
    if settings.concurrent_jobs == 0 {
        return Err("concurrent-jobs has to be 1 or more".into());
    }
    if let Some(address) = &settings.metrics {
        address.parse::<SocketAddr>().map_err(|_| {
            format!("metrics has to be an address such as 127.0.0.1:9187, not `{address}`")
        })?;
    }
    let traces = settings.traces.as_deref();
    if traces.is_some_and(|url| !url.starts_with("http://") && !url.starts_with("https://")) {
        return Err("traces has to be an address with http:// or https://".into());
    }
    Ok(())
}

/// The daemon has no current directory that would mean something to a user.
pub(crate) fn check(repository: &Repository) -> Result<()> {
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
        limits: xb_core::repository::Limits {
            upload: repository.limit_upload,
            download: repository.limit_download,
        },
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
        assert_eq!(config.repositories().unwrap(), (Vec::new(), Vec::new()));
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

    const PLAN: &str = r#"# The files of all people here
sources = ["/home"] # not /root
tags = [ "a" ]

[schedule]
# At night
cron = "0 2 * * *"
catch-up = true

[retention]
daily = 7

# The one in the cellar
[[destination]]
repository = "nas"
"#;

    fn planned() -> (tempfile::TempDir, Config, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::new(dir.path().into());
        config.put(&nas()).unwrap();
        let file = dir.path().join("plans/home.toml");
        fs::create_dir(file.parent().unwrap()).unwrap();
        fs::write(&file, PLAN).unwrap();
        (dir, config, file)
    }

    #[test]
    fn a_plan_keeps_its_comments() {
        let (_dir, config, file) = planned();
        let mut plan = config.plan("home").unwrap().plan;
        config.put_plan(&plan).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), PLAN);

        plan.sources.push("/srv".into());
        plan.schedule.as_mut().unwrap().cron = Some("0 3 * * *".into());
        plan.tags.clear();
        plan.rpo = Some("2d".into());
        plan.retention.as_mut().unwrap().prune = true;
        config.put_plan(&plan).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        for line in [
            "# The files of all people here",
            "# not /root",
            "# At night",
            "# The one in the cellar",
            "catch-up = true",
            "cron = \"0 3 * * *\"",
        ] {
            assert!(text.contains(line), "{line} is not in\n{text}");
        }
        assert!(!text.contains("tags"));
        assert_eq!(config.plan("home").unwrap().plan, plan);

        plan.retention = None;
        plan.destinations[0].enabled = false;
        config.put_plan(&plan).unwrap();
        assert_eq!(config.plan("home").unwrap().plan, plan);
        config.remove_plan("home").unwrap();
        config.put_plan(&plan).unwrap();
        assert_eq!(config.plan("home").unwrap().plan, plan);
    }

    #[test]
    fn plans_and_their_repositories_belong_together() {
        let (_dir, config, file) = planned();
        let error = config.remove("nas").unwrap_err();
        assert!(error.message.contains("home"), "{}", error.message);
        let mut plan = config.plan("home").unwrap().plan;
        plan.destinations[0].repository = "gone".into();
        assert_eq!(
            config.put_plan(&plan).unwrap_err().kind,
            FailureKind::NotFound
        );
        fs::write(&file, "sources = [\"/home\"]\ncolour = 1").unwrap();
        let (good, bad) = config.plans().unwrap();
        assert!(good.is_empty());
        assert!(bad[0].message.contains("home.toml:2:1: "), "{bad:?}");
    }

    #[test]
    fn the_settings_of_the_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::new(dir.path().into());
        assert_eq!(config.settings().unwrap(), Settings::default());
        let file = dir.path().join("daemon.toml");
        fs::write(&file, "concurrent-jobs = 4").unwrap();
        assert_eq!(config.settings().unwrap().concurrent_jobs, 4);
        fs::write(&file, "concurrent-jobs = 0").unwrap();
        config.settings().unwrap_err();
    }

    #[test]
    fn the_examples_of_the_manual() {
        let text = include_str!("../../../docs/daemon.md");
        let examples: Vec<_> = text
            .split("```toml\n")
            .skip(1)
            .map(|rest| rest.split("```").next().unwrap())
            .collect();
        let plan: Plan = toml::from_str(examples[0]).unwrap();
        Ready::new(plan).unwrap();
        let settings: Settings = toml::from_str(examples[1]).unwrap();
        assert_eq!(settings, Settings::default());
        let settings: Settings = toml::from_str(examples[2]).unwrap();
        assert!(settings.metrics.is_some() && settings.traces.is_some());
        let channels: Channels = toml::from_str(examples[3]).unwrap();
        crate::notify::check(&channels, false).unwrap();
    }
}
