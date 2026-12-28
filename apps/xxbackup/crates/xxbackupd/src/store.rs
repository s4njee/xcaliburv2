//! What the daemon remembers: when plans ran, and the jobs that ended (DMN-4).

use crate::log::{Level, log};
use jiff::{Timestamp, ToSpan, Zoned};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use xb_proto::{Job, Size, State};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanState {
    /// What the next run counts from.
    pub last: Timestamp,
    /// When the daemon first saw the plan.
    pub seen: Timestamp,
    /// Repositories whose scheduled backup has not come to its end.
    #[serde(default)]
    pub unfinished: BTreeSet<String>,
    /// By repository, when the last good backup started.
    #[serde(default)]
    pub success: BTreeMap<String, Timestamp>,
    /// By repository, when all files were last read.
    #[serde(default)]
    pub full: BTreeMap<String, Timestamp>,
    /// By repository, when people were last told that the backup is too old.
    #[serde(default)]
    pub told: BTreeMap<String, Timestamp>,
    /// By repository, when the last drill was started.
    #[serde(default)]
    pub drilled: BTreeMap<String, Timestamp>,
}

pub struct Store {
    folder: PathBuf,
    plans: Mutex<BTreeMap<String, PlanState>>,
    /// By repository. They can be measured again, so nothing is lost with the file.
    sizes: Mutex<BTreeMap<String, Size>>,
    /// Held while the history is written.
    history: Mutex<()>,
}

/// Whole or not at all, and only for the user of the daemon.
pub fn write(path: &Path, text: &[u8]) -> io::Result<()> {
    let folder = path.parent().expect("a file is in a folder");
    fs::create_dir_all(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(text)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    File::open(folder)?.sync_all()
}

impl Store {
    /// Also forgets jobs that ended more than `days` ago.
    pub fn open(folder: PathBuf, days: u32, now: &Zoned) -> io::Result<Self> {
        fs::create_dir_all(&folder)?;
        let plans = match fs::read(folder.join("plans.json")) {
            Ok(text) => serde_json::from_slice(&text).unwrap_or_else(|error| {
                let message = format!("the times of the last runs cannot be read: {error}");
                log(Level::Warning, message);
                BTreeMap::new()
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => return Err(error),
        };
        let sizes = fs::read(folder.join("sizes.json")).unwrap_or_default();
        let store = Self {
            sizes: Mutex::new(serde_json::from_slice(&sizes).unwrap_or_default()),
            folder,
            plans: Mutex::new(plans),
            history: Mutex::new(()),
        };
        store.clean(days, now)?;
        Ok(store)
    }

    pub fn get(&self, plan: &str) -> Option<PlanState> {
        self.plans.lock().unwrap().get(plan).cloned()
    }

    /// Change what is known about a plan that was first seen `now`.
    pub fn update(&self, plan: &str, now: Timestamp, change: impl FnOnce(&mut PlanState)) {
        let mut plans = self.plans.lock().unwrap();
        let state = plans.entry(plan.to_owned()).or_insert_with(|| PlanState {
            last: now,
            seen: now,
            unfinished: BTreeSet::new(),
            success: BTreeMap::new(),
            full: BTreeMap::new(),
            told: BTreeMap::new(),
            drilled: BTreeMap::new(),
        });
        change(state);
        self.save(&plans);
    }

    pub fn remove(&self, plan: &str) {
        let mut plans = self.plans.lock().unwrap();
        if plans.remove(plan).is_some() {
            self.save(&plans);
        }
    }

    fn save(&self, plans: &BTreeMap<String, PlanState>) {
        let text = serde_json::to_vec_pretty(plans).expect("this has only text in it");
        if let Err(error) = write(&self.folder.join("plans.json"), &text) {
            let message = format!("cannot remember when plans ran: {error}");
            log(Level::Error, message);
        }
    }

    pub fn sizes(&self) -> BTreeMap<String, Size> {
        self.sizes.lock().unwrap().clone()
    }

    pub fn measured(&self, repository: &str, size: Size) {
        let mut sizes = self.sizes.lock().unwrap();
        sizes.insert(repository.to_owned(), size);
        let text = serde_json::to_vec(&*sizes).expect("this has only text in it");
        if let Err(error) = write(&self.folder.join("sizes.json"), &text) {
            let message = format!("cannot remember how big {repository} is: {error}");
            log(Level::Error, message);
        }
    }

    fn file(&self) -> PathBuf {
        self.folder.join("history.jsonl")
    }

    /// All jobs that ended, the oldest first. A line that was cut is left out.
    fn read(&self) -> io::Result<Vec<Job>> {
        let file = match File::open(self.file()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            file => file?,
        };
        let lines = BufReader::new(file).split(b'\n');
        let mut jobs = Vec::new();
        for line in lines {
            if let Ok(job) = serde_json::from_slice(&line?) {
                jobs.push(job);
            }
        }
        Ok(jobs)
    }

    /// All that is known, the oldest first.
    pub fn all(&self) -> Vec<Job> {
        self.read().unwrap_or_default()
    }

    /// Jobs that ended after this time, the oldest first.
    pub fn since(&self, start: Timestamp) -> Vec<Job> {
        let mut jobs = self.read().unwrap_or_default();
        jobs.retain(|job| {
            let ended = job.finished.as_ref().and_then(|time| time.parse().ok());
            ended.is_some_and(|time: Timestamp| time > start)
        });
        jobs
    }

    /// Forget jobs that ended more than `days` ago.
    pub fn clean(&self, days: u32, now: &Zoned) -> io::Result<()> {
        let _held = self.history.lock().unwrap();
        let Ok(start) = now.checked_sub(i64::from(days).days()) else {
            return Ok(());
        };
        let start = start.timestamp();
        let mut text = Vec::new();
        for job in self.read()? {
            let ended = job.finished.as_ref().and_then(|time| time.parse().ok());
            if ended.is_none_or(|time: Timestamp| time >= start) {
                serde_json::to_writer(&mut text, &job)?;
                text.push(b'\n');
            }
        }
        match fs::read(self.file()) {
            Ok(old) if old != text => write(&self.file(), &text),
            _ => Ok(()),
        }
    }

    pub fn ended(&self, job: &Job) {
        let _held = self.history.lock().unwrap();
        let add = || {
            let mut line = serde_json::to_vec(job)?;
            line.push(b'\n');
            let mut file = File::options()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(self.file())?;
            file.write_all(&line)
        };
        if let Err(error) = add() {
            log(Level::Error, format!("cannot write the history: {error}"));
        }
    }

    /// The newest first.
    pub fn history(
        &self,
        plan: Option<&str>,
        before: Option<u64>,
        limit: usize,
    ) -> io::Result<Vec<Job>> {
        let mut jobs = self.read()?;
        jobs.retain(|job| {
            before.is_none_or(|before| job.id < before)
                && plan.is_none_or(|plan| job.plan.as_deref() == Some(plan))
        });
        jobs.sort_by_key(|job| std::cmp::Reverse(job.id));
        jobs.truncate(limit);
        Ok(jobs)
    }

    /// The daemon ended a scheduled drill, so it is due again.
    pub fn not_drilled(&self, job: &Job) {
        if let Some(plan) = &job.plan
            && job.scheduled
            && self.get(plan).is_some()
        {
            self.update(plan, Timestamp::now(), |state| {
                state.drilled.remove(&job.repository);
            });
        }
    }

    /// A backup of a plan ended. `stopped` when the daemon ended it.
    pub fn backed_up(&self, job: &Job, full: bool, stopped: bool) {
        let Some(plan) = &job.plan else { return };
        // The plan can be gone by now.
        if self.get(plan).is_none() {
            return;
        }
        let good = matches!(job.state, State::Succeeded | State::Partial);
        let started = job.started.parse().unwrap_or_else(|_| Timestamp::now());
        self.update(plan, started, |state| {
            if job.scheduled && !(stopped && job.state == State::Cancelled) {
                state.unfinished.remove(&job.repository);
            }
            if good {
                state.success.insert(job.repository.clone(), started);
                state.told.remove(&job.repository);
                if full || !state.full.contains_key(&job.repository) {
                    state.full.insert(job.repository.clone(), started);
                }
            }
        });
    }
}
