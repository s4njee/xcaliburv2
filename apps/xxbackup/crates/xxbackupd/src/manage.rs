//! Make repositories and change their keys (GUI-7).

use crate::config::{Config, Result, access, failure};
use crate::log::{Level, log};
use std::path::{Path, PathBuf};
use std::time::Duration;
use xb_core::engine::Access;
use xb_core::job::Secret;
use xb_core::keys;
use xb_core::repository;
use xb_format::snapshot::{Compression, Encryption, LockMode, ObjectLock};
use xb_proto::{About, Ended, FailureKind, Hidden, Immutable, Key, Repository};

/// Somebody waits for the answer.
const PATIENCE: Duration = Duration::from_secs(5);

fn failed(error: xb_core::job::Error) -> xb_proto::Failure {
    failure(FailureKind::Other, error.message())
}

fn invalid(text: impl std::fmt::Display) -> xb_proto::Failure {
    failure(FailureKind::Invalid, text)
}

fn secret(hidden: &Hidden) -> Secret {
    Secret::new(hidden.expose().as_bytes())
}

fn quick(settings: &Repository) -> Access {
    Access {
        retry_lock: PATIENCE,
        ..access(settings)
    }
}

fn open(settings: &Repository) -> Result<(Access, xb_core::repository::Repository)> {
    let access = quick(settings);
    let repo = access.open(Path::new(&settings.url), &mut |_| Ok(None));
    Ok((access, repo.map_err(failed)?))
}

pub fn immutable(lock: Option<ObjectLock>) -> Option<Immutable> {
    lock.map(|lock| Immutable {
        mode: match lock.mode {
            LockMode::Governance => "governance".into(),
            LockMode::Compliance => "compliance".into(),
        },
        days: lock.days,
    })
}

pub fn about(repo: &xb_core::repository::Repository) -> Result<About> {
    let config = repo.config();
    let keys = match config.encryption {
        Encryption::Off => Vec::new(),
        _ => keys::list(repo).map_err(failed)?,
    };
    Ok(About {
        id: config.repo_id.clone(),
        created: config.created.clone(),
        encrypted: config.encryption != Encryption::Off,
        immutable: immutable(config.object_lock),
        part_size: config.part_target_size,
        keys: keys
            .into_iter()
            .map(|key| Key {
                id: key.id,
                kind: key.kind,
                internal: key.internal,
            })
            .collect(),
    })
}

/// Whether there is a repository. A place that does not answer is an error.
pub fn probe(settings: &Repository) -> Result<bool> {
    check(settings)?;
    repository::exists(Path::new(&settings.url)).map_err(failed)
}

fn check(settings: &Repository) -> Result<()> {
    crate::config::check(settings)?;
    if xb_proto::valid_name(&settings.name) {
        return Ok(());
    }
    Err(invalid(
        "A name has letters, digits, `.`, `_` and `-`, and starts with a letter or digit",
    ))
}

/// Make a repository, or with `existing` open one, and remember it. The daemon
/// keeps `password` in a file that only its user can read.
pub fn create(
    config: &Config,
    mut settings: Repository,
    password: Option<&Hidden>,
    lock: Option<&Immutable>,
    existing: bool,
) -> Result<()> {
    check(&settings)?;
    if config.repository(&settings.name).is_ok() {
        let name = &settings.name;
        return Err(invalid(format!(
            "there is a repository named `{name}` already"
        )));
    }
    let lock = lock.map(object_lock).transpose()?;
    let mut kept: Option<PathBuf> = None;
    if let Some(password) = password {
        if password.expose().is_empty() {
            return Err(invalid("a password cannot be empty"));
        }
        if password.expose().contains(['\n', '\r']) {
            return Err(invalid("a password has one line"));
        }
        let (file, new) = config.keep_password(&settings.name, password)?;
        settings.password_file = Some(file.to_string_lossy().into_owned());
        settings.password_command = None;
        kept = new.then_some(file);
    }
    let made = (|| {
        if existing {
            let (_, repo) = open(&settings)?;
            return if password.is_some() && repo.config().encryption == Encryption::Off {
                Err(invalid(
                    "the repository is not encrypted, so it has no password",
                ))
            } else {
                Ok(())
            };
        }
        let access = access(&settings);
        if access.identity.is_some() {
            return Err(invalid(
                "a new repository needs a password. Add the key of a person to it afterwards",
            ));
        }
        let source = access.password.map(|source| source.read());
        let password = source.transpose().map_err(failed)?;
        let path = Path::new(&settings.url);
        repository::create(path, Compression::Auto, password.as_ref(), lock)
            .map(drop)
            .map_err(failed)
    })();
    if let Err(error) = made {
        // Nothing opens with it.
        if let Some(file) = kept {
            let _ = std::fs::remove_file(file);
        }
        return Err(error);
    }
    config.put(&settings)?;
    let how = if existing { "added" } else { "created" };
    log(
        Level::Info,
        format!("{how} the repository {}", settings.name),
    );
    Ok(())
}

fn object_lock(lock: &Immutable) -> Result<ObjectLock> {
    if lock.days == 0 {
        return Err(invalid("a time of zero days locks nothing"));
    }
    Ok(ObjectLock {
        mode: match lock.mode.as_str() {
            "governance" => LockMode::Governance,
            "compliance" => LockMode::Compliance,
            other => return Err(invalid(format!("there is no mode `{other}`"))),
        },
        days: lock.days,
    })
}

pub fn recovery_kit(settings: &Repository) -> Result<Hidden> {
    let (_, repo) = open(settings)?;
    let kit = keys::recovery_kit(&repo, Path::new(&settings.url)).map_err(failed)?;
    log(
        Level::Info,
        format!("gave out the recovery kit of {}", settings.name),
    );
    Ok(Hidden::new(kit.as_str().to_owned()))
}

pub fn add_key(
    settings: &Repository,
    password: Option<&Hidden>,
    recipient: Option<&str>,
) -> Result<String> {
    let (access, repo) = open(settings)?;
    let _lease = access.lock_shared(&repo).map_err(failed)?;
    let id = match (password, recipient) {
        (Some(password), None) if !password.expose().is_empty() => {
            keys::add_password(&repo, &secret(password))
        }
        (None, Some(recipient)) => keys::add_recipient(&repo, recipient, None),
        _ => return Err(invalid("a key needs a password or an age recipient")),
    }
    .map_err(failed)?;
    log(
        Level::Info,
        format!("added the key {id} to {}", settings.name),
    );
    Ok(id)
}

pub fn remove_key(settings: &Repository, id: &str) -> Result<()> {
    let (access, repo) = open(settings)?;
    let _lease = access.lock_exclusive(&repo).map_err(failed)?;
    if access.uses(&repo, id).map_err(failed)? {
        return Err(invalid(
            "the backup service itself opens the repository with this key",
        ));
    }
    let id = keys::remove(&repo, id).map_err(failed)?;
    log(
        Level::Info,
        format!("removed the key {id} of {}", settings.name),
    );
    Ok(())
}

/// End the locks of programs that are gone.
pub fn unlock(settings: &Repository) -> Result<Vec<Ended>> {
    let ended = repository::unlock(Path::new(&settings.url), false).map_err(failed)?;
    Ok(ended
        .into_iter()
        .map(|holder| Ended {
            host: holder.host,
            pid: holder.pid,
            seconds: holder.age.as_secs(),
        })
        .collect())
}
