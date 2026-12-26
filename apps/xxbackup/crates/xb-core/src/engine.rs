//! Runs requests: opens the repository, takes the lock, calls the right
//! operation and reports to the job. The CLI and the daemon both use it.

use crate::apps::{self, App};
use crate::backup::{self, BackupSpec, Source};
use crate::check::{self, Subset};
use crate::dedup::{DedupIndex, MemoryIndex};
use crate::drill::{self, DrillOptions};
use crate::dump;
use crate::files_cache::Mode as CacheMode;
use crate::fs_snapshot::{self, Provider};
use crate::hooks::Hooks;
use crate::job::{
    self, Answer, Error, Event, JobContext, JobHandle, JobPath, QuestionKind, Reporter, Request,
    Result, Secret, Warning, is_default,
};
use crate::keys::{self, Identities, Prompts};
use crate::ledger;
use crate::lock::{Lease, Mode};
use crate::password;
use crate::prune::{self, PruneOptions};
use crate::rekey;
use crate::repair;
use crate::replicate;
use crate::repository::{self, Caches, Limits, Repository};
use crate::restore::{self, RestoreOptions};
use crate::retention;
use crate::rewrite;
use crate::scan::{DiskScanner, ScanOptions};
use crate::select::{Excludes, Selection};
use crate::signing;
use crate::snapshots::{self, Filter, GroupBy, Summary};
use crate::stdin::Input;
use crate::tape;
use serde::{Deserialize, Serialize};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use xb_format::snapshot::Snapshot;
use xb_store::Backend;

/// How to reach a repository: what every command has in common.
#[derive(Clone, Debug, Default)]
pub struct Access {
    /// `None` asks a question for each attempt.
    pub password: Option<password::Source>,
    /// A file with age identities, which open the repository without a password.
    pub identity: Option<PathBuf>,
    /// Lets the identities be those of age plugins.
    pub prompts: Option<Prompts>,
    pub cache: Option<PathBuf>,
    /// How long to wait for others that use the repository.
    pub retry_lock: Duration,
    /// Read without a lock, for a repository that cannot be written to.
    pub no_lock: bool,
    pub limits: Limits,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BackupOptions {
    pub excludes: Excludes,
    pub one_file_system: bool,
    pub numeric_ids: bool,
    pub read_special: bool,
    /// The name of this computer unless given.
    pub host: Option<String>,
    pub tags: Vec<String>,
    /// RFC 3339 or a local date and time. Now unless given.
    pub time: Option<String>,
    pub description: String,
    /// `None` finds the newest snapshot of the same group.
    pub parent: Option<String>,
    /// `None` is host and paths.
    pub group_by: Option<GroupBy>,
    /// `ctime,size,inode`, `mtime,size,inode`, `size` or `off`, which reads every file.
    pub files_cache: Option<String>,
    /// Zero means the available parallelism.
    pub threads: usize,
    /// Back up this instead of files. There are no sources then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Input>,
    /// Databases and containers to back up with the files.
    #[serde(skip_serializing_if = "is_default")]
    pub apps: Vec<App>,
    /// Read files from a snapshot of their file system.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fs_snapshot: Option<Provider>,
    /// Commands around the backup. A dry run has none of them.
    #[serde(skip_serializing_if = "is_default")]
    pub hooks: Hooks,
    /// Store every file whole and new, for `tar -x` alone.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub standalone: bool,
    /// The file with the minisign secret key that signs the snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign: Option<JobPath>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CheckOptions {
    /// With `read_data`, which parts to read. All unless given.
    pub subset: Option<Subset>,
    /// Only compare the stored parts with their public checksums, without a password.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub storage: bool,
    /// A file with public keys. One of them has to have signed each snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signatures: Option<JobPath>,
}

/// How a tar becomes a snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ImportOptions {
    /// The name of this computer unless given.
    pub host: Option<String>,
    pub tags: Vec<String>,
    /// RFC 3339 or a local date and time. Now unless given.
    pub time: Option<String>,
    pub description: String,
    /// The file with the minisign secret key that signs the snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign: Option<JobPath>,
}

const PROGRAM: &str = concat!("xxbackup ", env!("CARGO_PKG_VERSION"));

pub fn host_name() -> String {
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    if name.is_empty() {
        "localhost".into()
    } else {
        name
    }
}

/// The user's name, or the number if it has none.
fn user_name() -> String {
    let uid = nix::unistd::Uid::effective();
    match nix::unistd::User::from_uid(uid) {
        Ok(Some(user)) if !user.name.is_empty() => user.name,
        _ => uid.to_string(),
    }
}

impl Access {
    /// Open a repository. `ask` gives a password for the given attempt when
    /// no other source has one.
    pub fn open(
        &self,
        path: &Path,
        ask: &mut dyn FnMut(u32) -> Result<Option<Secret>>,
    ) -> Result<Repository> {
        if let Some(file) = &self.identity {
            let identities = Identities::read(file, self.prompts.as_ref())?;
            return repository::open_with_keys(path, self.limits, identities);
        }
        repository::open(path, self.limits, &mut |attempt| match &self.password {
            // It would only say the same again.
            Some(_) if attempt > 1 => Err(Error::new(
                job::ErrorKind::WrongPassword,
                "no key of the repository opens with this password",
            )),
            Some(source) => source.read().map(Some),
            None => ask(attempt),
        })
    }

    /// Whether this is how it opens the repository, so that without the key
    /// named `id` it could not any more.
    pub fn uses(&self, repo: &Repository, id: &str) -> Result<bool> {
        if let Some(file) = &self.identity {
            let identities = Identities::read(file, self.prompts.as_ref())?;
            return keys::opens(repo, id, None, Some(identities));
        }
        let password = self.password.as_ref().map(|source| source.read());
        keys::opens(repo, id, password.transpose()?.as_ref(), None)
    }

    pub fn caches(&self, repo: &Repository) -> Result<Caches> {
        Caches::new(self.cache.as_deref(), &repo.config().repo_id)
    }

    fn lock(&self, repo: &Repository, mode: Mode, ctx: &JobContext) -> Result<Lease> {
        self.acquire(repo, mode, &mut || ctx.check_cancelled())
    }

    fn acquire(
        &self,
        repo: &Repository,
        mode: Mode,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Lease> {
        Lease::acquire(
            Arc::clone(repo.store()),
            &repo.config().repo_id,
            &host_name(),
            mode,
            self.retry_lock,
            check,
        )
    }

    /// A lock for commands that are not jobs.
    pub fn lock_shared(&self, repo: &Repository) -> Result<Lease> {
        self.acquire(repo, Mode::Shared, &mut || Ok(()))
    }

    /// The same, with nobody else at work.
    pub fn lock_exclusive(&self, repo: &Repository) -> Result<Lease> {
        self.acquire(repo, Mode::Exclusive, &mut || Ok(()))
    }

    fn lock_to_read(&self, repo: &Repository, ctx: &JobContext) -> Result<Option<Lease>> {
        if self.no_lock {
            return Ok(None);
        }
        self.lock(repo, Mode::Shared, ctx).map(Some)
    }

    fn open_for(&self, path: &JobPath, ctx: &mut JobContext) -> Result<Repository> {
        self.open(&path.0, &mut |attempt| {
            let question = QuestionKind::Password {
                repo: path.clone(),
                attempt,
            };
            Ok(match ctx.ask(question)? {
                Answer::Password { password } => Some(password),
                _ => None,
            })
        })
    }
}

/// Start a backup, restore, check or prune. The others are quick enough to be calls.
pub fn start(request: Request, access: Access) -> Result<JobHandle> {
    if !matches!(
        request,
        Request::Backup { .. }
            | Request::Restore { .. }
            | Request::Dump { .. }
            | Request::Check { .. }
            | Request::Drill { .. }
            | Request::Prune { .. }
            | Request::Retain { .. }
            | Request::RepairIndex { .. }
            | Request::RepairSnapshots { .. }
            | Request::Rewrite { .. }
            | Request::Rekey { .. }
            | Request::Replicate { .. }
            | Request::ImportTar { .. }
    ) {
        return Err(Error::invalid_request("this request is not a job"));
    }
    job::start(request, move |request, ctx| match request {
        Request::Backup {
            repo,
            sources,
            dry_run,
            options,
        } if dry_run => run_backup(&access, &repo, &sources, dry_run, &options, ctx).map(drop),
        Request::Backup {
            repo,
            sources,
            options,
            ..
        } => {
            let hooks = options.hooks.clone();
            hooks.around(repo.0.as_os_str(), ctx, |ctx| {
                run_backup(&access, &repo, &sources, false, &options, ctx)
            })
        }
        Request::Restore {
            repo,
            snapshot,
            target,
            filter,
            options,
        } => run_restore(&access, &repo, &snapshot, &target.0, &filter, &options, ctx),
        Request::Dump {
            repo,
            snapshot,
            target,
            archive,
            filter,
            options,
        } => {
            let repo = access.open_for(&repo, ctx)?;
            let _lease = access.lock_to_read(&repo, ctx)?;
            let snapshot = find(&access, &repo, &snapshot, &filter)?;
            dump::save(&repo, &snapshot, &options, archive, &target.0, ctx)
        }
        Request::Drill {
            repo,
            snapshot,
            filter,
            options,
        } => run_drill(&access, &repo, &snapshot, &filter, &options, ctx),
        Request::Check {
            repo,
            read_data,
            options,
        } => {
            if options.storage {
                return check_storage(&access, &repo.0, options.subset, ctx);
            }
            let trusted = options
                .signatures
                .as_ref()
                .map(|file| signing::trusted(&file.0))
                .transpose()?;
            let repo = access.open_for(&repo, ctx)?;
            let _lease = access.lock_to_read(&repo, ctx)?;
            let subset = read_data.then_some(options.subset);
            check::check_signed(&repo, subset, trusted.as_ref(), ctx)?.result()
        }
        Request::Prune {
            repo,
            dry_run,
            options,
        } => {
            let repo = access.open_for(&repo, ctx)?;
            run_prune(&access, &repo, dry_run, options, ctx)
        }
        Request::Retain {
            repo,
            filter,
            group_by,
            policy,
            prune,
        } => {
            let repo = access.open_for(&repo, ctx)?;
            let lease = access.lock(&repo, Mode::Shared, ctx)?;
            let mut found = snapshots::list(&repo, access.caches(&repo).ok().as_ref())?;
            found.retain(|snapshot| filter.matches(snapshot));
            let plan = policy.plan(found, group_by, false)?;
            let gone = retention::gone(&plan)?;
            ctx.check_cancelled()?;
            if !gone.is_empty() {
                ledger::forget(&repo, &gone, lease.timestamp()?)?;
            }
            drop(lease);
            let all: usize = plan.iter().map(|(_, decisions)| decisions.len()).sum();
            ctx.emit(Event::Forgotten {
                kept: (all - gone.len()) as u64,
                forgotten: gone.len() as u64,
            })?;
            match prune {
                Some(options) => run_prune(&access, &repo, false, options, ctx),
                None => Ok(()),
            }
        }
        Request::Replicate {
            repo,
            destination,
            dry_run,
            every,
        } => {
            let every = every
                .filter(|_| !dry_run)
                .map(|seconds| Duration::from_secs(seconds.max(1)));
            run_replicate(&access, &repo.0, &destination.0, dry_run, every, ctx)
        }
        Request::RepairIndex { repo, dry_run } => {
            let repo = access.open_for(&repo, ctx)?;
            let lease = access.lock(&repo, Mode::Shared, ctx)?;
            repair::index(&repo, dry_run, ctx, &lease).map(drop)
        }
        Request::RepairSnapshots {
            repo,
            dry_run,
            options,
        } => {
            let signer = options.sign.as_ref();
            let signer = signer.map(|file| signing::read(&file.0)).transpose()?;
            let mut repo = access.open_for(&repo, ctx)?;
            // Two repairs at the same time would do everything twice.
            let mode = if dry_run {
                Mode::Shared
            } else {
                Mode::Exclusive
            };
            let lease = access.lock(&repo, mode, ctx)?;
            repair::snapshots(&mut repo, signer, &options, dry_run, ctx, &lease).map(drop)
        }
        Request::Rewrite {
            repo,
            snapshots,
            filter,
            dry_run,
            options,
        } => {
            let signer = options.sign.as_ref();
            let signer = signer.map(|file| signing::read(&file.0)).transpose()?;
            let mut repo = access.open_for(&repo, ctx)?;
            let mode = if dry_run {
                Mode::Shared
            } else {
                Mode::Exclusive
            };
            let lease = access.lock(&repo, mode, ctx)?;
            rewrite::rewrite(
                &mut repo, signer, &snapshots, &filter, &options, dry_run, ctx, &lease,
            )
            .map(drop)
        }
        Request::Rekey {
            repo,
            dry_run,
            sign,
        } => {
            let mut repo = access.open_for(&repo, ctx)?;
            run_rekey(&access, &mut repo, dry_run, sign.as_ref(), ctx)
        }
        Request::ImportTar { repo, tar, options } => {
            run_import(&access, &repo, &tar.0, &options, ctx)
        }
        _ => unreachable!("checked before the start"),
    })
}

fn check_storage(
    access: &Access,
    path: &Path,
    subset: Option<Subset>,
    ctx: &mut JobContext,
) -> Result<()> {
    let (store, repo_id) = repository::storage(path)?;
    let _lease = (!access.no_lock)
        .then(|| {
            Lease::acquire(
                Arc::clone(&store),
                &repo_id,
                &host_name(),
                Mode::Shared,
                access.retry_lock,
                &mut || ctx.check_cancelled(),
            )
        })
        .transpose()?;
    check::storage(&*store, subset, ctx)?.result()
}

/// Prune a repository that is open already.
pub fn start_prune(
    path: JobPath,
    repo: Repository,
    access: Access,
    options: PruneOptions,
) -> Result<JobHandle> {
    let request = Request::Prune {
        repo: path,
        dry_run: false,
        options,
    };
    job::start(request, move |_, ctx| {
        run_prune(&access, &repo, false, options, ctx)
    })
}

/// [`Request::Rekey`] for a repository that is open already.
pub fn start_rekey(
    path: JobPath,
    mut repo: Repository,
    access: Access,
    sign: Option<JobPath>,
) -> Result<JobHandle> {
    let request = Request::Rekey {
        repo: path,
        dry_run: false,
        sign: sign.clone(),
    };
    job::start(request, move |_, ctx| {
        run_rekey(&access, &mut repo, false, sign.as_ref(), ctx)
    })
}

fn run_rekey(
    access: &Access,
    repo: &mut Repository,
    dry_run: bool,
    sign: Option<&JobPath>,
    ctx: &mut JobContext,
) -> Result<()> {
    let signer = sign.map(|file| signing::read(&file.0)).transpose()?;
    let mode = if dry_run {
        Mode::Shared
    } else {
        Mode::Exclusive
    };
    let lease = access.lock(repo, mode, ctx)?;
    rekey::rekey(repo, signer, dry_run, ctx, &lease).map(drop)
}

fn run_prune(
    access: &Access,
    repo: &Repository,
    dry_run: bool,
    options: PruneOptions,
    ctx: &mut JobContext,
) -> Result<()> {
    // Nobody else may read or write. What a dry run says can be out of date.
    let mode = if dry_run {
        Mode::Shared
    } else {
        Mode::Exclusive
    };
    let lease = access.lock(repo, mode, ctx)?;
    prune::prune(repo, options, dry_run, ctx, &lease)?;
    Ok(())
}

fn snapshot_time(time: Option<&str>) -> Result<String> {
    Ok(match time {
        Some(time) => snapshots::parse_time(time)?
            .strftime("%Y-%m-%dT%H:%M:%SZ")
            .to_string(),
        None => repository::timestamp(),
    })
}

/// When this backup is. Times are whole seconds, and two in the same one have no order, so that
/// `latest` could be the older one. Unless the time was given, wait for a second without a snapshot.
fn time_after(known: &[Summary], time: String, given: bool) -> String {
    let mut time = time;
    while !given && known.iter().any(|snapshot| snapshot.time == time) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        time = repository::timestamp();
    }
    time
}

fn run_import(
    access: &Access,
    path: &JobPath,
    tar: &Path,
    options: &ImportOptions,
    ctx: &mut JobContext,
) -> Result<()> {
    let time = snapshot_time(options.time.as_deref())?;
    let signer = options
        .sign
        .as_ref()
        .map(|file| signing::read(&file.0))
        .transpose()?;
    let input: Box<dyn std::io::Read + Send> = if tar == Path::new("-") {
        Box::new(std::io::stdin())
    } else {
        Box::new(std::fs::File::open(tar).map_err(|error| Error::io(error, "open", tar))?)
    };
    let mut repo = access.open_for(path, ctx)?;
    if let Some(signer) = signer {
        repo.sign_with(signer);
    }
    let lease = access.lock(&repo, Mode::Shared, ctx)?;
    let caches = access.caches(&repo)?;
    let known = snapshots::list(&repo, Some(&caches))?;
    let time = time_after(&known, time, options.time.is_some());
    let mut index = caches.index()?;
    index.sync_where(&repo, |id| known.iter().any(|snapshot| snapshot.id == id))?;
    let mut tags = options.tags.clone();
    tags.sort();
    tags.dedup();
    let spec = BackupSpec {
        time,
        host: options.host.clone().unwrap_or_else(host_name),
        user: user_name(),
        tags,
        description: options.description.clone(),
        parent: None,
        program: PROGRAM.into(),
        // What the tar has is at the top of the snapshot.
        sources: vec![Source {
            disk: "/".into(),
            tree: PathBuf::new(),
            from: None,
        }],
        scan: ScanOptions::default(),
        numeric_ids: true,
        read_special: false,
        standalone: false,
        dry_run: false,
        pace: backup::Pace::default(),
    };
    backup::import_tar(&repo, &spec, input, &mut index, ctx, &mut || lease.check())?;
    Ok(())
}

/// What a copy of a snapshot is called.
fn copied(snapshot: &Snapshot, standalone: bool) -> BackupSpec {
    let sources = snapshot.paths.iter().map(|path| Source {
        disk: path.0.clone(),
        tree: PathBuf::new(),
        from: None,
    });
    BackupSpec {
        time: snapshot.time.clone(),
        host: snapshot.host.clone(),
        user: snapshot.user.clone(),
        tags: snapshot.tags.clone(),
        description: snapshot.description.clone(),
        parent: None,
        program: PROGRAM.into(),
        sources: sources.collect(),
        scan: ScanOptions::default(),
        numeric_ids: true,
        read_special: false,
        standalone,
        dry_run: false,
        pace: backup::Pace::default(),
    }
}

/// Copy a snapshot into another repository, whole and for `tar -x` alone, or
/// copy snapshots so that they share what the repository has. Both
/// repositories are open already.
pub fn start_copy(
    request: Request,
    from: (Access, Repository),
    to: (Access, Repository),
    filter: Filter,
) -> Result<JobHandle> {
    let (names, standalone) = match &request {
        Request::Export { snapshot, .. } => (vec![snapshot.clone()], true),
        Request::Copy { snapshots, .. } => (snapshots.clone(), false),
        _ => return Err(Error::invalid_request("this request is not a copy")),
    };
    job::start(request, move |_, ctx| {
        let (access, repo) = &from;
        let _lease = access.lock_to_read(repo, ctx)?;
        let mut known = snapshots::list(repo, access.caches(repo).ok().as_ref())?;
        known.retain(|snapshot| filter.matches(snapshot));
        let mut chosen: Vec<&Summary> = Vec::new();
        for name in &names {
            let snapshot = snapshots::resolve(&known, name)?;
            if !chosen.contains(&snapshot) {
                chosen.push(snapshot);
            }
        }
        if names.is_empty() {
            chosen.extend(&known);
        }
        let (access, to) = &to;
        let lease = access.lock(to, Mode::Shared, ctx)?;
        if standalone {
            let mut index = MemoryIndex::default();
            return copy_one(repo, to, chosen[0], true, &mut index, ctx, &lease);
        }

        if repo.config().repo_id == to.config().repo_id {
            return Err(Error::invalid_request(
                "this is a copy of the same repository. Use replicate to bring it up to date",
            ));
        }
        let caches = access.caches(to)?;
        let mut there = snapshots::list(to, Some(&caches))?;
        let mut index = caches.index()?;
        index.sync_where(to, |id| there.iter().any(|snapshot| snapshot.id == id))?;
        let mut skipped = 0u64;
        for snapshot in chosen {
            ctx.check_cancelled()?;
            // Each stands for one there, so two that look the same both go.
            if let Some(at) = there.iter().position(|other| is_copy(other, snapshot)) {
                there.swap_remove(at);
                skipped += 1;
                continue;
            }
            copy_one(repo, to, snapshot, false, &mut index, ctx, &lease)?;
        }
        if skipped > 0 {
            ctx.report(Event::Warning(Warning {
                path: None,
                message: format!("{skipped} snapshots were there already"),
            }))?;
        }
        Ok(())
    })
}

/// Copy one snapshot to a tape, whole and for `tar -x` alone. What is written about it comes once the
/// job has ended well.
pub fn start_tape(
    request: Request,
    from: (Access, Repository),
    filter: Filter,
    copy: tape::Copy,
    drive: tape::Drive,
) -> Result<(JobHandle, Arc<OnceLock<tape::Entry>>)> {
    let Request::Export { snapshot, .. } = &request else {
        return Err(Error::invalid_request("this request is not an export"));
    };
    let name = snapshot.clone();
    let written = Arc::new(OnceLock::new());
    let result = Arc::clone(&written);
    let job = job::start(request, move |_, ctx| {
        let (access, repo) = &from;
        let lease = access.lock_to_read(repo, ctx)?;
        let mut known = snapshots::list(repo, access.caches(repo).ok().as_ref())?;
        known.retain(|snapshot| filter.matches(snapshot));
        let id = snapshots::resolve(&known, &name)?.id.parse()?;
        let snapshot = repo
            .snapshot(&id)?
            .ok_or_else(|| Error::no_such_member("the snapshot is gone"))?;
        let spec = copied(&snapshot, true);
        let original = tape::Original {
            repo,
            snapshot: &snapshot,
            spec: &spec,
        };
        let mut check = || lease.as_ref().map_or(Ok(()), Lease::check);
        let entry = tape::export(original, &copy, drive, ctx, &mut check)?;
        let _ = result.set(entry);
        Ok(())
    })?;
    Ok((job, written))
}

fn copy_one(
    from: &Repository,
    to: &Repository,
    snapshot: &Summary,
    standalone: bool,
    index: &mut dyn DedupIndex,
    ctx: &mut JobContext,
    lease: &Lease,
) -> Result<()> {
    let snapshot = from
        .snapshot(&snapshot.id.parse()?)?
        .ok_or_else(|| Error::no_such_member("the snapshot is gone"))?;
    let spec = copied(&snapshot, standalone);
    backup::export(from, &snapshot, to, &spec, index, ctx, &mut || {
        lease.check()
    })
    .map(drop)
}

/// Whether both are the same backup. IDs differ between repositories.
fn is_copy(a: &Summary, b: &Summary) -> bool {
    let key = |snapshot: &Summary| {
        (
            snapshot.instant(),
            snapshot.entries,
            snapshot.files,
            snapshot.bytes,
        )
    };
    key(a) == key(b)
        && (&a.host, &a.user, &a.paths) == (&b.host, &b.user, &b.paths)
        && (&a.tags, &a.description) == (&b.tags, &b.description)
}

fn run_replicate(
    access: &Access,
    from: &Path,
    to: &Path,
    dry_run: bool,
    every: Option<Duration>,
    ctx: &mut JobContext,
) -> Result<()> {
    let once = |ctx: &mut JobContext| -> Result<()> {
        let (source, repo_id) = repository::storage(from)?;
        let lock = |store: &Arc<dyn Backend>, ctx: &JobContext| {
            Lease::acquire(
                Arc::clone(store),
                &repo_id,
                &host_name(),
                Mode::Shared,
                access.retry_lock,
                &mut || ctx.check_cancelled(),
            )
        };
        let reading = (!access.no_lock).then(|| lock(&source, ctx)).transpose()?;
        if dry_run && !repository::exists(to)? {
            let nothing = tempfile::tempdir()?;
            let target = repository::place(nothing.path(), Limits::default())?;
            let check = || Ok(());
            return replicate::replicate(&*source, &*target, true, ctx, &check).map(drop);
        }
        let target = repository::place(to, access.limits)?;
        replicate::begin(&*source, &*target, dry_run)?;
        let writing = (!dry_run).then(|| lock(&target, ctx)).transpose()?;
        let check = || {
            for lease in [&reading, &writing].into_iter().flatten() {
                lease.check()?;
            }
            Ok(())
        };
        replicate::replicate(&*source, &*target, dry_run, ctx, &check).map(drop)
    };
    let Some(every) = every else {
        return once(ctx);
    };
    loop {
        if let Err(error) = once(ctx) {
            ctx.check_cancelled()?;
            // A place that is another repository stays that. The rest may pass.
            if matches!(
                error.kind(),
                job::ErrorKind::Conflict | job::ErrorKind::InvalidRequest
            ) {
                return Err(error);
            }
            ctx.report(Event::Warning(Warning {
                path: None,
                message: format!("this time it failed: {error}"),
            }))?;
        }
        let next = std::time::Instant::now() + every;
        while std::time::Instant::now() < next {
            ctx.check_cancelled()?;
            std::thread::sleep(Duration::from_millis(200).min(every));
        }
    }
}

fn run_backup(
    access: &Access,
    path: &JobPath,
    sources: &[JobPath],
    dry_run: bool,
    options: &BackupOptions,
    ctx: &mut JobContext,
) -> Result<String> {
    // Mistakes in the options come out before anything is opened.
    let selection = Selection::new(&options.excludes)?;
    let mut sources = match &options.input {
        Some(input) => {
            let tree = input.tree()?;
            vec![Source {
                disk: Path::new("/").join(&tree),
                tree,
                from: None,
            }]
        }
        None => sources
            .iter()
            .map(|path| {
                Source::absolute(&path.0).map_err(|error| Error::io(error, "find", &path.0))
            })
            .collect::<Result<Vec<_>>>()?,
    };
    let trees = {
        let disks: Vec<_> = sources.iter().map(|source| source.disk.as_path()).collect();
        apps::check(&options.apps, &disks)?
    };
    if options.input.is_some() && !options.apps.is_empty() {
        return Err(Error::invalid_request(
            "a backup is of one input or of applications",
        ));
    }
    let volumes = |app: &App| app.kind == apps::Kind::Container;
    if options.standalone && options.apps.iter().any(volumes) {
        return Err(Error::invalid_request(
            "a standalone snapshot cannot have the volumes of a container",
        ));
    }
    let time = snapshot_time(options.time.as_deref())?;
    let cache_mode = match options.files_cache.as_deref() {
        None => Some(CacheMode::default()),
        Some("off") => None,
        Some(mode) => Some(mode.parse::<CacheMode>().map_err(Error::invalid_request)?),
    };

    let signer = options
        .sign
        .as_ref()
        .map(|file| signing::read(&file.0))
        .transpose()?;

    let mut repo = access.open_for(path, ctx)?;
    if let Some(signer) = signer {
        repo.sign_with(signer);
    }
    let lease = access.lock(&repo, Mode::Shared, ctx)?;
    let caches = access.caches(&repo)?;
    let known = snapshots::list(&repo, Some(&caches))?;
    let time = time_after(&known, time, options.time.is_some() || dry_run);
    let mut next = Summary {
        id: String::new(),
        time: time.clone(),
        host: options.host.clone().unwrap_or_else(host_name),
        user: user_name(),
        paths: sources
            .iter()
            .map(|source| source.disk.clone().into())
            .chain(trees.iter().map(|tree| Path::new("/").join(tree).into()))
            .collect(),
        tags: options.tags.clone(),
        description: options.description.clone(),
        parent: None,
        program: PROGRAM.into(),
        standalone: options.standalone,
        entries: 0,
        files: 0,
        bytes: 0,
    };
    next.tags.sort();
    next.tags.dedup();
    next.parent = match &options.parent {
        Some(name) => Some(snapshots::resolve(&known, name)?.id.clone()),
        None => snapshots::parent(&known, &next, options.group_by.unwrap_or_default())
            .map(|parent| parent.id.clone()),
    };

    let mut index = caches.index()?;
    index.sync_where(&repo, |id| known.iter().any(|snapshot| snapshot.id == id))?;
    let disks: Vec<&Path> = sources.iter().map(|source| source.disk.as_path()).collect();
    let files = cache_mode
        .filter(|_| options.input.is_none() && !options.standalone)
        .map(|mode| caches.files(&disks, mode))
        .transpose()?;
    // The repository and the cache change while they are read, and neither
    // has a place in a backup of itself.
    let skip = [path.0.as_path(), caches.directory()]
        .iter()
        .filter_map(|path| path.metadata().ok())
        .map(|meta| (meta.dev(), meta.ino()))
        .collect();
    let mut frozen = fs_snapshot::Snapshots::default();
    if let Some(provider) = options.fs_snapshot.filter(|_| !dry_run)
        && options.input.is_none()
    {
        frozen.take(provider, &mut sources, &|| ctx.cancelled())?;
        for missing in std::mem::take(&mut frozen.missing) {
            let named = sources.iter().any(|source| source.disk == missing.path);
            let wanted = !options.one_file_system && !named && !selection.covers(&missing.path);
            if missing.message != fs_snapshot::NOT_INSIDE || wanted {
                if missing.partial {
                    ctx.incomplete();
                }
                ctx.report(Event::Warning(Warning {
                    path: Some(missing.path.into()),
                    message: missing.message,
                }))?;
            }
        }
    }
    let spec = BackupSpec {
        time,
        host: next.host,
        user: next.user,
        tags: next.tags,
        description: next.description,
        parent: next.parent.map(|parent| parent.parse()).transpose()?,
        program: next.program,
        scan: ScanOptions {
            threads: options.threads,
            one_file_system: options.one_file_system,
            filter: (!selection.is_empty()).then(|| Arc::new(selection) as _),
            skip,
        },
        numeric_ids: options.numeric_ids,
        read_special: options.read_special,
        standalone: options.standalone,
        dry_run,
        pace: backup::Pace::default(),
        sources,
    };
    let report = if let Some(input) = &options.input {
        let (stream, _guard) = input.open()?;
        backup::backup_stream(&repo, &spec, stream, &mut index, ctx, &mut || lease.check())
    } else if options.apps.is_empty() {
        backup::backup(
            &repo,
            &spec,
            &DiskScanner,
            files.as_ref(),
            &mut index,
            ctx,
            &mut || lease.check(),
        )
    } else {
        let asked: &[App] = if dry_run {
            ctx.report(Event::Warning(Warning {
                path: None,
                message: "a dry run asks no databases and stops no containers, \
                          so they are missing in the numbers"
                    .into(),
            }))?;
            &[]
        } else {
            &options.apps
        };
        let plan = apps::plan(asked, trees, &|| ctx.cancelled());
        plan.and_then(|plan| {
            let report = backup::backup_with(
                &repo,
                &spec,
                &DiskScanner,
                files.as_ref(),
                plan.trees,
                plan.pieces,
                &mut index,
                ctx,
                &mut || lease.check(),
            );
            for message in plan.notes.take() {
                ctx.incomplete();
                let _ = ctx.report(Event::Warning(Warning {
                    path: None,
                    message,
                }));
            }
            report
        })
    };
    for message in frozen.remove() {
        // Then the backup's own result still counts.
        ctx.incomplete();
        let _ = ctx.report(Event::Warning(Warning {
            path: None,
            message,
        }));
    }
    let snapshot = report?.snapshot;
    Ok(snapshot.map_or_else(String::new, |snapshot| {
        snapshot.snapshot_id.as_str().to_owned()
    }))
}

fn find(access: &Access, repo: &Repository, name: &str, filter: &Filter) -> Result<Snapshot> {
    let caches = access.caches(repo)?;
    let mut known = snapshots::list(repo, Some(&caches))?;
    known.retain(|snapshot| filter.matches(snapshot));
    let id = snapshots::resolve(&known, name)?.id.parse()?;
    repo.snapshot(&id)?
        .ok_or_else(|| Error::no_such_member("the snapshot is gone"))
}

fn run_drill(
    access: &Access,
    path: &JobPath,
    name: &str,
    filter: &Filter,
    options: &DrillOptions,
    ctx: &mut JobContext,
) -> Result<()> {
    let repo = access.open_for(path, ctx)?;
    let _lease = access.lock_to_read(&repo, ctx)?;
    let snapshot = find(access, &repo, name, filter)?;
    drill::drill(&repo, &snapshot, path.0.as_os_str(), options, ctx).map(drop)
}

fn run_restore(
    access: &Access,
    path: &JobPath,
    name: &str,
    target: &Path,
    filter: &Filter,
    options: &RestoreOptions,
    ctx: &mut JobContext,
) -> Result<()> {
    let repo = access.open_for(path, ctx)?;
    let _lease = access.lock_to_read(&repo, ctx)?;
    let snapshot = find(access, &repo, name, filter)?;
    let options = RestoreOptions {
        // An address is not a path that exists.
        repository: path.0.canonicalize().ok(),
        ..options.clone()
    };
    restore::restore(&repo, &snapshot, target, &options, ctx)?;
    Ok(())
}
