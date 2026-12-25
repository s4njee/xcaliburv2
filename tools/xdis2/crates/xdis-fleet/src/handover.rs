//! The coordinator moves to another machine (backlog.md G23.2). The machine before copies its
//! ledger and the checked results; the new one settles them, and has the ledger from the moment
//! that it is in place there. Until then the old ledger is closed, but still whole.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use xdis_core::{JobState, SourceId, Spec};
use xdis_pipeline::{Layout, files, probe::source_id};
use xdis_store::{Arrival, Backups, Kept, Store};
use xdis_wire::AgentFacts;

use crate::deploy::Machine;
use crate::host::{Defaults, load_targets};
use crate::socket::lock_ledger;

const LEDGER: &str = "fleet.db";
const RECEIPTS: &str = "receipts.jsonl";

/// A job that xq is to start on the new machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    pub job: i64,
    pub priority: i64,
}

/// What the machine before says of itself and asks for.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u16,
    pub build: String,
    pub token: String,
    pub from: String,
    pub to: String,
    /// The other machines of the fleet.
    pub machines: Vec<String>,
    /// Where the agent of `to` has its files, or nothing if it never said so.
    #[serde(with = "xdis_core::path_serde")]
    pub root: PathBuf,
    /// The unfinished jobs.
    pub jobs: Vec<Wanted>,
    /// The checked results that go along.
    pub bytes: u64,
    /// In xq's order.
    pub queue: Vec<Queued>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Wanted {
    pub job: i64,
    #[serde(with = "xdis_core::path_serde")]
    pub source: PathBuf,
    pub size: u64,
    pub mtime_ns: i64,
    pub sample: Option<String>,
    /// The nearest folder of the output that is there now; publishing makes the rest.
    #[serde(with = "xdis_core::path_serde")]
    pub output: PathBuf,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Answer {
    /// The ledger of this move is in place.
    pub taken: bool,
    /// Why it cannot move here.
    pub problems: Vec<String>,
    pub notes: Vec<String>,
    /// Where the files go.
    #[serde(default, with = "xdis_core::path_serde")]
    pub folder: PathBuf,
}

/// The places of the coordinator on this machine.
pub struct Here {
    pub database: PathBuf,
    pub socket: PathBuf,
    /// The parent of the coordinator's `xdis2` folder.
    pub scratch: PathBuf,
    pub backups: Backups,
}

impl Here {
    fn layout(&self) -> Layout {
        Layout::new(&self.scratch)
    }

    fn defaults(&self) -> Result<Defaults> {
        Ok(Defaults {
            ssh: x_hosts::ssh::shared_dir()?.join("xdis2-move"),
            scratch: self.scratch.clone(),
            slots: 1,
            floor: 0,
        })
    }

    fn incoming(&self, token: &str) -> PathBuf {
        self.layout().root.join("moving").join(token)
    }

    fn open(&self) -> Result<Store> {
        Ok(Store::open_moved(self.backups.clone(), &self.database)?)
    }
}

fn unfinished(state: JobState) -> bool {
    !matches!(state, JobState::Published | JobState::Withdrawn)
}

fn existing(output: &Path) -> PathBuf {
    let folder = output.ancestors().skip(1).find(|folder| folder.is_dir());
    folder.unwrap_or(output).into()
}

/// What `to` must know. `queue` is xq's.
pub fn manifest(
    here: &Here,
    store: &Store,
    to: &str,
    token: &str,
    queue: Vec<Queued>,
) -> Result<Manifest> {
    let targets = load_targets(&here.defaults()?)?;
    let from = targets
        .iter()
        .find(|target| target.remote().is_none())
        .context("this machine is not in hosts.toml")?;
    let from = from.defaults.name.clone();
    ensure!(from != to, "the coordinator is on {to} already");
    ensure!(
        targets.iter().any(|target| target.defaults.name == to),
        "unknown fleet host {to}"
    );
    let facts = store.facts(to)?;
    let facts = facts.and_then(|text| serde_json::from_str::<AgentFacts>(&text).ok());
    let mut jobs = Vec::new();
    for job in store.jobs(None)? {
        if unfinished(job.state) {
            jobs.push(Wanted {
                job: job.id,
                size: job.spec.source_id.size,
                mtime_ns: job.spec.source_id.mtime_ns,
                source: job.spec.source,
                sample: job.spec.source_sample,
                output: existing(&job.spec.output),
            });
        }
    }
    let kept = store.kept_results(to)?;
    Ok(Manifest {
        version: xdis_wire::VERSION,
        build: env!("CARGO_PKG_VERSION").into(),
        token: token.into(),
        machines: targets
            .iter()
            .map(|target| target.defaults.name.clone())
            .filter(|name| *name != from && *name != to)
            .collect(),
        from,
        to: to.into(),
        root: facts.map(|facts| facts.scratch_root).unwrap_or_default(),
        jobs,
        bytes: kept
            .iter()
            .filter(|kept| kept.artifact.host != to)
            .map(|kept| kept.artifact.size)
            .sum(),
        queue,
    })
}

/// Asks the other machine whether it can take the ledger, or whether it has done so.
pub fn ask(machine: &Machine, manifest: &Manifest) -> Result<Answer> {
    call(machine, manifest, "coordinator take --check")
}

fn call(machine: &Machine, manifest: &Manifest, command: &str) -> Result<Answer> {
    let output = machine
        .xdis2(command, &serde_json::to_vec(manifest)?)
        .with_context(|| {
            format!(
                "ask xdis2 on {} (`xdis2 fleet upgrade {0}` gives it this version)",
                machine.name
            )
        })?;
    serde_json::from_slice(&output).with_context(|| {
        format!(
            "{} answered {:?}",
            machine.name,
            String::from_utf8_lossy(&output)
        )
    })
}

/// The lock of the ledger, once the coordinator that has it has stopped.
pub fn wait_for_lock(here: &Here) -> Result<fs::File> {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        match lock_ledger(&here.database) {
            Ok(lock) => return Ok(lock),
            Err(error) if Instant::now() >= deadline => {
                return Err(error).context("the coordinator did not stop");
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// Copies everything to `answer.folder` there and has it put in place. The caller holds the lock,
/// and the ledger is closed.
pub fn send(
    here: &Here,
    machine: &Machine,
    manifest: &Manifest,
    answer: &Answer,
    say: &dyn Fn(&str),
) -> Result<Answer> {
    ensure!(
        answer.folder.is_absolute(),
        "{} named no folder for the files",
        machine.name
    );
    let (copy, _) = here.backups.take()?;
    say("copying the ledger");
    machine.copy_to(&copy, &answer.folder.join(LEDGER))?;
    let receipts = here.backups.receipts_file();
    if receipts.is_file() {
        machine.copy_to(&receipts, &answer.folder.join(RECEIPTS))?;
    }
    let layout = here.layout();
    for wanted in &manifest.jobs {
        let folder = layout.job_dir(wanted.job);
        if folder.is_dir() {
            say(&format!("copying the results of job {}", wanted.job));
            machine.copy_to(&folder, &answer.folder.join(wanted.job.to_string()))?;
        }
    }
    say("putting the ledger in place there");
    call(machine, manifest, "coordinator take")
}

/// Why this machine cannot take the ledger, and what will be different.
pub fn check(here: &Here, manifest: &Manifest) -> Result<Answer> {
    let mut answer = Answer::default();
    ensure!(
        manifest.version == xdis_wire::VERSION,
        "xdis2 here is another version; `xdis2 fleet upgrade {}` gives it the same",
        manifest.to
    );
    ensure!(
        !manifest.token.is_empty() && manifest.token.bytes().all(|b| b.is_ascii_hexdigit()),
        "the move has no valid token"
    );
    if here.database.exists() {
        let store = here.open()?;
        let moved = store.moved()?;
        if moved
            .as_ref()
            .is_some_and(|moved| !moved.away && moved.token == manifest.token)
        {
            answer.taken = true;
            return Ok(answer);
        }
        let closed = moved.is_some_and(|moved| moved.away);
        let open = store.jobs(None)?;
        let open = open.iter().filter(|job| unfinished(job.state)).count();
        if !closed && open > 0 {
            answer.problems.push(format!(
                "it has a ledger of its own with {open} unfinished jobs"
            ));
        }
    }
    if UnixStream::connect(&here.socket).is_ok() {
        answer.problems.push(
            "a coordinator runs there; stop it, and `systemctl --user stop xdis2.socket` if that \
             is installed"
                .into(),
        );
    }
    match load_targets(&here.defaults()?) {
        Err(error) => answer.problems.push(format!("its hosts.toml: {error:#}")),
        Ok(targets) => {
            let own = targets.iter().find(|target| target.remote().is_none());
            let own = own.expect("load_targets supplies a local host");
            if own.defaults.name != manifest.to {
                answer.problems.push(format!(
                    "its hosts.toml calls this machine {}, not {}: give {1} no ssh there",
                    own.defaults.name, manifest.to
                ));
            }
            let named = |name: &String| targets.iter().any(|target| target.defaults.name == *name);
            for name in manifest.machines.iter().filter(|name| !named(name)) {
                answer.problems.push(format!(
                    "its hosts.toml has no {name}, whose work would be lost"
                ));
            }
            if !named(&manifest.from) {
                answer.notes.push(format!(
                    "{} is not in its hosts.toml, so it leaves the fleet and its running chunks \
                     start again elsewhere",
                    manifest.from
                ));
            }
            if own.scratch != here.scratch {
                answer.problems.push(format!(
                    "its hosts.toml has the scratch folder {} for {}, and its coordinator uses \
                     {}: they must be one, so name it as coordinator_scratch in xdis2.toml",
                    own.scratch.display(),
                    manifest.to,
                    here.scratch.display()
                ));
            }
            let root = here.layout().root;
            if !manifest.root.as_os_str().is_empty() && manifest.root != root {
                answer.notes.push(format!(
                    "its scratch folder becomes {}, so the chunks that run on {} start again; \
                     [fleet] coordinator_scratch in its xdis2.toml can keep {}",
                    root.display(),
                    manifest.to,
                    manifest.root.parent().unwrap_or(&manifest.root).display()
                ));
            }
        }
    }
    for wanted in &manifest.jobs {
        if let Err(error) = source_here(wanted) {
            answer
                .problems
                .push(format!("job {}: {error:#}", wanted.job));
        }
        if let Err(error) = nix::unistd::access(&wanted.output, nix::unistd::AccessFlags::W_OK) {
            answer.problems.push(format!(
                "job {}: cannot write to {}: {error}",
                wanted.job,
                wanted.output.display()
            ));
        }
        if answer.problems.len() >= 10 {
            answer.problems.push("and maybe more".into());
            break;
        }
    }
    answer.folder = here.incoming(&manifest.token);
    if answer.problems.is_empty() {
        fs::create_dir_all(&answer.folder).with_context(|| answer.folder.display().to_string())?;
        let room = nix::sys::statvfs::statvfs(&answer.folder)?;
        let free = room.blocks_available() as u64 * room.fragment_size() as u64;
        if free < manifest.bytes.saturating_add(1 << 30) {
            answer.problems.push(format!(
                "{} has too little space for {} of results",
                answer.folder.display(),
                x_term::fmt::size(manifest.bytes)
            ));
        }
    }
    Ok(answer)
}

fn source_here(wanted: &Wanted) -> Result<SourceId> {
    let shown = || wanted.source.display().to_string();
    let meta = fs::metadata(&wanted.source).with_context(shown)?;
    let id = source_id(&meta);
    let same = (id.size, id.mtime_ns) == (wanted.size, wanted.mtime_ns)
        && match &wanted.sample {
            Some(sample) => files::source_sample(&wanted.source).with_context(shown)? == *sample,
            None => true,
        };
    ensure!(same, "{} is another file there", wanted.source.display());
    Ok(id)
}

/// Puts the ledger and the results that were sent in place. From the moment that the ledger has
/// its name, this machine is the coordinator.
pub fn take(here: &Here, manifest: &Manifest) -> Result<Answer> {
    let _lock = lock_ledger(&here.database)?;
    let mut answer = check(here, manifest)?;
    if answer.taken {
        return Ok(answer);
    }
    if !answer.problems.is_empty() {
        bail!("{}", answer.problems.join("; "));
    }
    let folder = here.incoming(&manifest.token);
    let layout = here.layout();
    let sent = folder.join(LEDGER);
    let mut store = Store::open_moved(Backups::new(&sent, None), &sent)?;

    let mut sources = BTreeMap::new();
    for job in store.jobs(None)? {
        // A finished one only so that the same file is known when it is added again.
        if let Some(id) = seen_here(&job.spec) {
            sources.insert(job.id, id);
        }
    }
    for wanted in &manifest.jobs {
        let from = folder.join(wanted.job.to_string());
        if from.is_dir() {
            merge(&from, &layout.job_dir(wanted.job))?;
        }
    }
    let mut results = BTreeMap::new();
    for Kept { task, artifact } in store.kept_results(&manifest.to)? {
        let Some(path) = layout.artifact(task.job, task.kind, task.ordinal) else {
            continue;
        };
        if artifact.host == manifest.to && artifact.path != path && artifact.path.is_file() {
            // It has collected this for its own mux.
            fs::create_dir_all(path.parent().expect("inside the job's folder"))?;
            let _ = fs::remove_file(&path);
            files::link_or_copy_no_replace(&artifact.path, &path, artifact.size, &artifact.xxh3)
                .with_context(|| artifact.path.display().to_string())?;
        }
        let same = files::hash_file(&path)
            .is_ok_and(|(size, hash)| (size, hash) == (artifact.size, artifact.xxh3));
        if same {
            results.insert(task.id, path);
        }
    }
    let again = store.arrive(&Arrival {
        token: &manifest.token,
        from: &manifest.from,
        here: &manifest.to,
        sources: &sources,
        results: &results,
        salt: &xdis_pipeline::salt(),
    })?;
    store.close()?;
    here.backups.add_receipts(&folder.join(RECEIPTS))?;
    if let Some(old) = here.backups.restore(&sent)? {
        answer
            .notes
            .push(format!("the ledger that was there is {}", old.display()));
    }
    if again > 0 {
        answer.notes.push(format!(
            "{again} checked results did not come along and are made again"
        ));
    }
    answer.taken = true;
    // Also what moves that broke off have left.
    let moving = folder.parent().expect("inside the scratch folder");
    if let Err(error) = fs::remove_dir_all(moving) {
        answer.notes.push(format!("{}: {error}", moving.display()));
    }
    Ok(answer)
}

fn seen_here(spec: &Spec) -> Option<SourceId> {
    let id = source_id(&fs::metadata(&spec.source).ok()?);
    let known = &spec.source_id;
    ((id.size, id.mtime_ns) == (known.size, known.mtime_ns)).then_some(id)
}

/// Moves every file under `from` to the same place under `to`, over what is there.
fn merge(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_name().to_string_lossy().contains(".partial.") {
            // A chunk that the agent there still works on, or did.
            continue;
        }
        if entry.file_type()?.is_dir() {
            merge(&entry.path(), &target)?;
        } else {
            fs::rename(entry.path(), &target).with_context(|| target.display().to_string())?;
        }
    }
    Ok(())
}
