//! The part that an application would have: it holds the open archive, starts jobs, answers their
//! questions and says what to show.

use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use xc_core::browse::{
    ArchiveIndex, EntryKind, IndexCache, ListOptions, NodeId, OpenOptions, TempArea,
};
use xc_core::job::{
    Convert, CreateEncoding, CreateMapped, Edit, Engine, Extract, ExtractSelected, JobHandle,
    JobResult, Limits, MemberSelector, OverwritePolicy, Renaming, Request, SourceMapping,
    SpecialPermissions, Status, Test,
};
use xc_core::messages::{self, Catalogued, Message};
use xc_core::progress::{Event, Meter};
use xc_core::questions::{Answer, OnConflict, Options, Question, QuestionKind, Secret};
use xc_core::worker::Worker;
use xc_core::{Error, ErrorKind, ErrorReport, Result, capabilities};

// region: preferences
/// What the user can set.
pub struct Preferences {
    /// The `xc` program, to run each job in a process of its own.
    pub worker: Option<PathBuf>,
    /// What an extraction may write before it asks.
    pub limits: Limits,
    /// The most memory that a worker may use, where the system can limit it.
    pub worker_memory: Option<u64>,
    /// How long a worker may be silent before it is stopped.
    pub idle: Duration,
    /// How long a question waits. Then the job does the safe thing.
    pub patience: Option<Duration>,
    /// Where copies for "open with" go.
    pub temporary: PathBuf,
    /// Where the lists of files stay, to open an archive again quickly.
    pub cache: Option<IndexCache>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            worker: None,
            limits: Limits {
                ask: true,
                ..Limits::default()
            },
            worker_memory: None,
            idle: Duration::from_secs(120),
            patience: None,
            temporary: TempArea::default_location(),
            cache: IndexCache::default_location().map(IndexCache::new),
        }
    }
}
// endregion

/// Something that the user does.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    /// Open an archive in the window.
    Open {
        archive: PathBuf,
        /// Only for a script. An application takes it from a password field.
        password: Option<String>,
    },
    /// Go to a folder. The root has no name.
    List { folder: String },
    /// Show the start of a file.
    Preview { file: String },
    /// Open a file with another program, and close that again.
    OpenWith { file: String },
    /// Look at what an extraction would do.
    Review {
        destination: PathBuf,
        #[serde(default)]
        selected: Vec<String>,
    },
    /// Extract the selected files and folders, or everything.
    Extract {
        destination: PathBuf,
        #[serde(default)]
        selected: Vec<String>,
        #[serde(default)]
        without_folders: bool,
        /// What the user answers, in order.
        #[serde(default)]
        answers: Vec<Reply>,
        /// Press the cancel button when it asks or gets going.
        #[serde(default)]
        cancel: bool,
    },
    /// Do again what the last job left undone.
    Retry {
        #[serde(default)]
        answers: Vec<Reply>,
    },
    /// Make a new archive of files and folders.
    Create {
        archive: PathBuf,
        sources: Vec<PathBuf>,
        level: Option<u32>,
        #[serde(default)]
        answers: Vec<Reply>,
        #[serde(default)]
        cancel: bool,
    },
    /// Drop files into the open archive.
    Add {
        sources: Vec<PathBuf>,
        folder: String,
    },
    /// Delete from the open archive.
    Remove { selected: Vec<PathBuf> },
    /// Rename in the open archive.
    Rename { from: PathBuf, to: PathBuf },
    /// Check the open archive for damage.
    Test,
    /// Save the open archive as another format.
    Convert { output: PathBuf },
    /// Extract what can be read of the open archive, which is damaged.
    Salvage { destination: PathBuf },
}

/// An answer in a script. [`Answer`] has no password in its JSON form, so that none is ever stored.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum Reply {
    Password { password: String },
    Other(Answer),
}

impl From<Reply> for Answer {
    fn from(reply: Reply) -> Self {
        match reply {
            Reply::Password { password } => Self::Password {
                password: Secret::new(password),
            },
            Reply::Other(answer) => answer,
        }
    }
}

/// An open window.
pub struct Client<S> {
    engine: Engine,
    worker: Option<Worker>,
    preferences: Preferences,
    open: Option<ArchiveIndex>,
    /// The open archive's password, once the user gave it.
    password: Option<Secret>,
    last: Option<(Request, JobResult)>,
    show: S,
}

impl<S: FnMut(Value)> Client<S> {
    pub fn new(preferences: Preferences, show: S) -> Self {
        let worker = preferences.worker.as_ref().map(|program| {
            let limits = xc_core::worker::Limits {
                memory_bytes: preferences.worker_memory,
                cpu_seconds: None,
            };
            Worker::new(program)
                .limits(limits)
                .idle_timeout(Some(preferences.idle))
        });
        Self {
            engine: Engine::with_temp_area(TempArea::new(&preferences.temporary)),
            worker,
            preferences,
            open: None,
            password: None,
            last: None,
            show,
        }
    }

    /// Do `step`. A failure ends nothing but the step.
    pub fn step(&mut self, step: Step) {
        if let Err(error) = self.act(step) {
            self.show_error(&ErrorReport::from(&error));
        }
    }

    fn act(&mut self, step: Step) -> Result<()> {
        match step {
            Step::Open { archive, password } => {
                self.password = password.map(Secret::new);
                self.open_archive(archive)
            }
            Step::List { folder } => self.list(&folder),
            Step::Preview { file } => self.preview(&file),
            Step::OpenWith { file } => self.open_with(&file),
            Step::Review {
                destination,
                selected,
            } => self.review(destination, &selected),
            Step::Extract {
                destination,
                selected,
                without_folders,
                answers,
                cancel,
            } => {
                let mut request = self.extraction(destination, &selected)?;
                request.flatten = without_folders;
                self.run(Request::ExtractSelected(request), answers, cancel)
            }
            Step::Retry { answers } => {
                let again = self
                    .last
                    .as_ref()
                    .and_then(|(request, result)| result.retry(request));
                match again {
                    Some(request) => self.run(request, answers, false),
                    None => Ok(()),
                }
            }
            Step::Create {
                archive,
                sources,
                level,
                answers,
                cancel,
            } => {
                let mut encoding = CreateEncoding::default();
                encoding.level = level;
                let request = CreateMapped {
                    archive,
                    sources: sources.into_iter().map(named).collect::<Result<_>>()?,
                    excludes: Vec::new(),
                    follow_symlinks: false,
                    one_file_system: false,
                    encoding,
                    overwrite: OverwritePolicy::Ask,
                };
                self.run(Request::CreateMapped(request), answers, cancel)
            }
            Step::Add { sources, folder } => {
                let mut edit = self.edit()?;
                for source in sources {
                    let mut mapping = named(source)?;
                    mapping.member = PathBuf::from(&folder).join(mapping.member);
                    edit.add_as.push(mapping);
                }
                self.change(edit)
            }
            Step::Remove { selected } => {
                let mut edit = self.edit()?;
                edit.remove = selected;
                self.change(edit)
            }
            Step::Rename { from, to } => {
                let mut edit = self.edit()?;
                edit.rename.push(Renaming { from, to });
                self.change(edit)
            }
            Step::Test => {
                let archive = self.archive()?.path().to_owned();
                let cache = self.preferences.cache.as_ref();
                let testing = cache.and_then(|cache| cache.testing(&archive));
                self.run(Request::Test(Test { archive }), Vec::new(), false)?;
                if let (Some(testing), Some((_, result))) = (testing, &self.last)
                    && result.status == Status::Succeeded
                {
                    testing.passed();
                }
                Ok(())
            }
            Step::Convert { output } => {
                let request = Convert {
                    archive: self.archive()?.path().to_owned(),
                    output,
                    format: None,
                    level: None,
                    overwrite: false,
                    rar: None,
                };
                self.run(Request::Convert(request), Vec::new(), false)
            }
            Step::Salvage { destination } => {
                let mut request = self.extraction(destination, &[])?;
                request.special_permissions = SpecialPermissions::Clear;
                self.run(Request::Salvage(request), Vec::new(), false)
            }
        }
    }

    // region: open
    /// Open an archive off the UI thread, and say which menu items to enable.
    fn open_archive(&mut self, archive: PathBuf) -> Result<()> {
        self.open = None;
        let support = capabilities::of_archive(&archive)?.support;
        let mut options = OpenOptions::new();
        if let Some(cache) = &self.preferences.cache {
            options = options.cache(cache.clone());
        }
        if let Some(password) = &self.password {
            options = options.password(password.clone())?;
        }
        let index = ArchiveIndex::open_with(&archive, &options)?;
        let info = index.info();
        (self.show)(json!({
            "show": "archive",
            "entries": index.len(),
            "comment": info.comment,
            // Or show when, which is the number.
            "tested": info.tested.is_some(),
            "menu": {
                "extract": support.extract.is_available(),
                "test": support.test.is_available(),
                "change": support.edit.is_available(),
            },
            "save_as": capabilities::all()
                .iter()
                .filter(|format| format.convert.is_available())
                .map(|format| json!(format.format))
                .collect::<Vec<_>>(),
        }));
        self.open = Some(index);
        Ok(())
    }

    fn archive(&self) -> Result<&ArchiveIndex> {
        self.open
            .as_ref()
            .ok_or_else(|| Error::invalid_request("no archive is open"))
    }

    fn node(&self, path: &str) -> Result<NodeId> {
        let found = self.archive()?.tree().lookup(path);
        found.ok_or_else(|| Error::invalid_request(format!("the archive has no {path}")))
    }

    fn list(&mut self, folder: &str) -> Result<()> {
        let node = self.node(folder)?;
        let rows = self.archive()?.tree().list(node, &ListOptions::default());
        let rows: Vec<_> = rows
            .nodes
            .iter()
            .map(|row| {
                json!({
                    "name": row.name,
                    "kind": row.kind,
                    // To warn about it. An extraction refuses it.
                    "unsafe": row.unsafe_name.is_some(),
                })
            })
            .collect();
        (self.show)(json!({ "show": "folder", "rows": rows }));
        Ok(())
    }

    fn preview(&mut self, file: &str) -> Result<()> {
        let index = self.archive()?;
        let entry = index
            .tree()
            .node(self.node(file)?)
            .and_then(|node| node.entry);
        let entry = entry.ok_or_else(|| Error::invalid_request("a folder has no preview"))?;
        let start = index.preview(entry, 64 << 10)?;
        (self.show)(json!({ "show": "preview", "text": String::from_utf8_lossy(&start) }));
        Ok(())
    }
    // endregion

    // region: temporary
    /// The copy is ours until it is dropped, so keep it as long as the other program can need it.
    fn open_with(&mut self, file: &str) -> Result<()> {
        let index = self.archive()?;
        let entry = index
            .tree()
            .node(self.node(file)?)
            .and_then(|node| node.entry);
        let entry = entry.ok_or_else(|| Error::invalid_request("a folder can't be opened"))?;
        let copy = index.extract_to_temp(entry, self.engine.temp_area())?;
        let shown = json!({
            "show": "opened",
            "bytes": copy.path().metadata().map_or(0, |metadata| metadata.len()),
            "path": copy.path(),
        });
        (self.show)(shown);
        drop(copy);
        Ok(())
    }
    // endregion

    // region: request
    fn extraction(&self, destination: PathBuf, selected: &[String]) -> Result<ExtractSelected> {
        let index = self.archive()?;
        let mut selection = Vec::new();
        for path in selected {
            let node = index.tree().node(self.node(path)?);
            selection.push(match node {
                // The ID also finds a file whose name is not text.
                Some(node) if node.kind != EntryKind::Directory && node.entry.is_some() => {
                    MemberSelector::Id(node.entry.expect("just seen"))
                }
                _ => MemberSelector::Tree(path.into()),
            });
        }
        if selected.is_empty() {
            selection.push(MemberSelector::Glob("**".into()));
        }
        Ok(ExtractSelected {
            extract: Extract {
                archive: index.path().to_owned(),
                destination,
                conflicts: OnConflict::Ask,
                strip_components: 0,
                members: Vec::new(),
                keep_going: true,
                limits: self.preferences.limits,
            },
            selection,
            re_root: false,
            flatten: false,
            special_permissions: SpecialPermissions::Ask,
            matching: Default::default(),
        })
    }

    fn review(&mut self, destination: PathBuf, selected: &[String]) -> Result<()> {
        let request = Request::ExtractSelected(self.extraction(destination, selected)?);
        let plan = match &self.password {
            Some(password) => self.engine.plan_with_password(request, password.clone())?,
            None => self.engine.plan(request)?,
        };
        let preview = plan.preview();
        (self.show)(json!({
            "show": "review",
            "files": preview.write_entries,
            "bytes": preview.write_bytes,
            "fits": preview.required_bytes <= preview.available_bytes,
            "conflicts": preview.conflicts.iter().map(|it| &it.path).collect::<Vec<_>>(),
        }));
        Ok(())
    }
    // endregion

    fn edit(&self) -> Result<Edit> {
        Ok(Edit {
            verify: false,
            archive: self.archive()?.path().to_owned(),
            add: Vec::new(),
            add_as: Vec::new(),
            remove: Vec::new(),
            rename: Vec::new(),
            comment: None,
        })
    }

    /// Change the open archive, and show what it has now.
    fn change(&mut self, edit: Edit) -> Result<()> {
        let archive = edit.archive.clone();
        self.run(Request::Edit(edit), Vec::new(), false)?;
        self.open_archive(archive)
    }

    // region: job
    fn start(&self, request: Request) -> Result<JobHandle> {
        let options = Options {
            timeout: self.preferences.patience,
        };
        match &self.worker {
            Some(worker) => worker.start_with(request, options),
            None => self.engine.start_with(request, options),
        }
    }

    /// Run a job to its end. An application has this loop on a thread of its own, or calls
    /// `try_recv` on each frame.
    fn run(&mut self, request: Request, answers: Vec<Reply>, cancel: bool) -> Result<()> {
        // An option that the format doesn't have fails here, before anything is touched.
        let job = self.start(request.clone())?;
        let mut meter = Meter::new(Instant::now());
        let mut answers = answers.into_iter();
        while let Some(event) = job.events().recv() {
            meter.apply(&event, Instant::now());
            match &event {
                Event::Phase(phase) => {
                    let shown =
                        json!({ "show": "phase", "text": text(phase.catalogued(), &Value::Null) });
                    (self.show)(shown);
                }
                Event::Warning(warning) => {
                    let shown = json!({ "show": "warning", "text": text(warning.catalogued(), &json!(warning)) });
                    (self.show)(shown);
                }
                Event::Question(_) if cancel => job.cancel(),
                Event::Question(question) => self.answer(&job, question, &mut answers),
                Event::EntryStarted { .. } if cancel => job.cancel(),
                // The rest moves the progress bar.
                _ => {}
            }
        }
        let result = job.wait();
        self.show_result(&result, meter.percent());
        self.last = Some((request, result));
        Ok(())
    }
    // endregion

    // region: questions
    fn answer(
        &mut self,
        job: &JobHandle,
        question: &Question,
        answers: &mut impl Iterator<Item = Reply>,
    ) {
        // The password of the open archive, before anyone has to type it again.
        if let (QuestionKind::Password { attempt: 1, .. }, Some(password)) =
            (&question.kind, &self.password)
        {
            let password = password.clone();
            if job
                .answer(question.id, Answer::Password { password })
                .is_ok()
            {
                return;
            }
        }
        let message = match &question.kind {
            QuestionKind::Confirmation { action, .. } => action.catalogued(),
            kind => kind.catalogued(),
        };
        (self.show)(json!({
            "show": "question",
            "id": message.id,
            "text": text(message, &json!(question.kind)),
        }));
        for answer in answers {
            // One that doesn't fit leaves the question open.
            match job.answer(question.id, answer.into()) {
                Ok(()) => return,
                Err(error) => self.show_error(&ErrorReport::from(&error)),
            }
        }
        // The user closed the window.
        job.cancel();
    }
    // endregion

    // region: result
    fn show_result(&mut self, result: &JobResult, percent: Option<u64>) {
        let report = |entries: &[xc_core::job::EntryReport]| -> Vec<Value> {
            let row = |entry: &xc_core::job::EntryReport| json!({ "path": entry.path, "code": entry.reason.code() });
            entries.iter().map(row).collect()
        };
        (self.show)(json!({
            "show": "result",
            "status": result.status,
            "entries": result.entries,
            "percent": percent,
            "failed": report(&result.failed),
            "skipped": report(&result.skipped),
            "limitations": result
                .limitations
                .iter()
                .map(|limitation| limitation.catalogued().id)
                .collect::<Vec<_>>(),
        }));
        if let Some(error) = &result.error {
            self.show_error(error);
        }
    }
    // endregion

    // region: errors
    fn show_error(&mut self, error: &ErrorReport) {
        // The user asked for it.
        if error.kind == ErrorKind::Cancelled {
            return;
        }
        // What the button of the dialog does.
        let offer = match error.kind {
            ErrorKind::PasswordRequired | ErrorKind::WrongPassword => Some("password"),
            ErrorKind::Corrupt { .. } | ErrorKind::Truncated => Some("salvage"),
            ErrorKind::SourceChanged
            | ErrorKind::WorkerCrashed { .. }
            | ErrorKind::TimedOut
            | ErrorKind::NoSpace => Some("retry"),
            _ => None,
        };
        (self.show)(json!({
            "show": "error",
            "code": error.code(),
            "text": text(error.kind.catalogued(), &json!(error.kind)),
            "suggestion": messages::suggestion(&error.kind).map(|message| text(message, &Value::Null)),
            "offer": offer,
            "details": error.message,
        }));
    }
    // endregion
}

// region: messages
/// The text of `message` in the user's language. This client only has English, so it takes the text
/// from the catalogue instead of a table by `message.id`.
fn text(message: &Message, values: &Value) -> String {
    let mut text = message.english.to_owned();
    for name in message.parameters {
        let value = match &values[*name] {
            Value::String(value) => value.clone(),
            value => value.to_string(),
        };
        text = text.replace(&format!("{{{name}}}"), &value);
    }
    text
}
// endregion

/// `source` under its own name.
fn named(source: PathBuf) -> Result<SourceMapping> {
    let name = source
        .file_name()
        .ok_or_else(|| Error::invalid_request("choose a file or folder with a name"))?;
    Ok(SourceMapping {
        member: name.into(),
        source,
    })
}
