//! The download queue (plan-downloads.md, DL-02): a list of links that come down a few at a time,
//! each over several streams, and that survives a restart.
//!
//! `xs-download` fetches one file. This decides which run, what each is called, whether it fits,
//! and what to say when one fails. Nothing is overwritten, and a file gets its name only when it
//! is whole.
//!
//! Every call returns at once: folders and servers are only touched on the downloads' own threads.
#[cfg_attr(windows, path = "deliver_windows.rs")]
mod deliver;
mod origin;
mod store;

use std::ffi::{OsStr, OsString};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use url::Url;
pub use xs_download::{
    Checksum, StreamSnapshot, StreamState, is_url, parse_url, private as is_private, site,
    site_header,
};
use xs_download::{
    Client, Download, Error, Offer, Place, Request, Settings, SiteHeaders, SpeedLimit,
};
use xx_core::names::Rules;

use store::{Record, Saved, Store};

/// The most streams one download can have.
pub const MAX_STREAMS: usize = 16;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct DownloadId(i64);

impl DownloadId {
    /// A number of its own among all downloads ever listed, to name it by.
    pub fn number(self) -> u64 {
        self.0 as u64
    }

    /// An id that is in no list, for tests of what shows downloads.
    #[doc(hidden)]
    pub fn for_tests(number: i64) -> Self {
        Self(number)
    }
}

/// Looks up the headers saved for a site (its host, and its port unless that is the usual one)
/// when a download from it starts, on that download's thread: a keyring may ask the user first
/// (DL-02.7). The error is part of a sentence, and must not hold a value.
#[derive(Clone)]
pub struct SignIn(pub Arc<SignInLookup>);

pub type SignInLookup = dyn Fn(&str) -> Result<Vec<(String, String)>, String> + Send + Sync;

impl std::fmt::Debug for SignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignIn")
    }
}

/// How the queue shares out connections. The defaults are aria2's `-x4 -s4 -j4`, with a cap so
/// that one site never gets all sixteen.
#[derive(Clone, Debug)]
pub struct DownloadOptions {
    /// Streams per download, for the ones added from now on.
    pub streams: usize,
    /// Downloads running at once.
    pub at_once: usize,
    /// Connections to one server, over all downloads.
    pub per_server: usize,
    /// The most bytes per second over all downloads. A change applies to running ones too.
    pub speed_limit: Option<u64>,
    /// Headers for sites that need a sign-in.
    pub sign_in: Option<SignIn>,
    /// Attempts per request, and the wait between them.
    pub tries: usize,
    pub retry_wait: Duration,
    /// How long a server may send nothing.
    pub timeout: Duration,
    /// How often a download that didn't fit looks again.
    pub recheck: Duration,
    /// The free bytes where a folder is.
    pub free_space: fn(&Path) -> io::Result<u64>,
    /// Whether a path's folder can hold its partial file. Where it can't, the file comes down to
    /// this computer first and is copied once it is whole (DL-04.4).
    pub can_stage: fn(&Path) -> io::Result<bool>,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            streams: 4,
            at_once: 4,
            per_server: 8,
            speed_limit: None,
            sign_in: None,
            tries: 5,
            retry_wait: Duration::from_secs(2),
            timeout: Duration::from_secs(30),
            recheck: Duration::from_secs(5),
            free_space: |folder| xx_core::fs::free_space(folder).map(|(free, _)| free),
            can_stage: xs_download::can_stage,
        }
    }
}

/// A link to add.
#[derive(Clone, Debug)]
pub struct NewDownload {
    pub url: Url,
    pub folder: PathBuf,
    /// The name to give the file, instead of the server's or the link's.
    pub name: Option<OsString>,
    /// Add it without starting it.
    pub paused: bool,
    /// Streams for this one, instead of [`DownloadOptions::streams`].
    pub streams: Option<usize>,
    /// What the whole file must match; one that doesn't is not kept (DL-02.6).
    pub check: Option<Check>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Check {
    Digest(Checksum),
    /// The digest in the `.sha256` file next to the link's file.
    Beside,
}

impl Check {
    fn saved(&self) -> String {
        match self {
            Self::Digest(checksum) => checksum.to_string(),
            Self::Beside => store::BESIDE.into(),
        }
    }

    fn load(text: &str) -> Result<Self, String> {
        match text {
            store::BESIDE => Ok(Self::Beside),
            digest => Checksum::parse(digest).map(Self::Digest),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DownloadState {
    /// For a place among the running ones.
    Waiting,
    /// Asking the server about the file.
    Connecting,
    Downloading,
    /// It is whole, and on its way from this computer to its folder.
    Copying,
    Paused,
    /// It needs `needed` bytes more and there are `free`. It starts by itself when it fits.
    NoSpace {
        needed: u64,
        free: u64,
        /// It is this computer that is full, not the folder: the file comes here first.
        here: bool,
    },
    Done,
    /// Why, as a sentence to show.
    Failed(String),
}

/// One download, as it stands now.
#[derive(Clone, Debug)]
pub struct DownloadRow {
    pub id: DownloadId,
    pub url: String,
    pub folder: PathBuf,
    /// The file's name: the link's until the server has answered.
    pub name: OsString,
    pub state: DownloadState,
    pub done: u64,
    pub total: Option<u64>,
    /// The pieces and what each has, while it runs.
    pub streams: Vec<StreamSnapshot>,
    /// Whether the server sends parts of files. Without it there is one stream.
    pub ranges: Option<bool>,
}

impl DownloadRow {
    pub fn path(&self) -> PathBuf {
        self.folder.join(&self.name)
    }

    /// Whether it is running or about to, so its numbers change.
    pub fn is_active(&self) -> bool {
        matches!(
            self.state,
            DownloadState::Waiting
                | DownloadState::Connecting
                | DownloadState::Downloading
                | DownloadState::Copying
        )
    }
}

struct Row {
    record: Record,
    state: State,
    /// Bytes received, while nothing runs.
    done: u64,
    run: Option<Run>,
}

/// A row's own state. What a running one is doing comes from its progress.
#[derive(Clone, Debug, PartialEq)]
enum State {
    Waiting,
    Running,
    Paused,
    NoSpace { needed: u64, free: u64, here: bool },
    Done,
    Failed,
}

struct Run {
    download: Arc<Download>,
    /// Told to stop, but its thread hasn't ended. It no longer counts as running.
    stopping: bool,
    copying: bool,
}

impl Row {
    fn path(&self) -> PathBuf {
        self.record.folder.join(&self.record.name)
    }

    fn received(&self) -> u64 {
        self.run
            .as_ref()
            .map_or(self.done, |run| run.download.progress().done())
    }

    fn stop(&mut self) {
        if let Some(run) = &mut self.run {
            run.stopping = true;
            run.download.control().cancel();
        }
    }

    fn removed(&self) -> bool {
        self.record.saved == Saved::Removed
    }

    fn shown(&self) -> DownloadRow {
        let record = &self.record;
        let mut row = DownloadRow {
            id: record.id,
            url: record.url.clone(),
            folder: record.folder.clone(),
            name: record.name.clone(),
            state: match self.state {
                State::Waiting => DownloadState::Waiting,
                State::Running => DownloadState::Connecting,
                State::Paused => DownloadState::Paused,
                State::NoSpace { needed, free, here } => {
                    DownloadState::NoSpace { needed, free, here }
                }
                State::Done => DownloadState::Done,
                State::Failed => DownloadState::Failed(record.message.clone()),
            },
            done: self.done,
            total: record.total,
            streams: Vec::new(),
            ranges: None,
        };
        if let Some(run) = &self.run {
            let now = run.download.progress().snapshot();
            // Until the pieces are laid out, what an earlier run saved is still the best answer.
            if !now.streams.is_empty() {
                row.done = now.done;
                row.total = now.total;
                row.ranges = now.server.ranges;
                if self.state == State::Running {
                    row.state = if run.copying {
                        DownloadState::Copying
                    } else {
                        DownloadState::Downloading
                    };
                    row.streams = now.streams;
                }
            }
        }
        row
    }
}

struct Inner {
    store: Store,
    rows: Vec<Row>,
    options: DownloadOptions,
    client: Arc<Client>,
    /// One for every client this queue makes.
    speed: Arc<SpeedLimit>,
    sites: Arc<SiteHeaders>,
    closing: bool,
    /// A thread is watching for space.
    watching: bool,
}

impl Inner {
    fn row(&mut self, id: DownloadId) -> Option<&mut Row> {
        self.rows.iter_mut().find(|row| row.record.id == id)
    }

    fn known(&mut self, id: DownloadId) -> Result<&mut Row> {
        self.row(id)
            .filter(|row| !row.removed())
            .context("That download is no longer in the list")
    }

    fn save(&self, id: DownloadId) -> Result<()> {
        if let Some(row) = self.rows.iter().find(|row| row.record.id == id) {
            self.store.update(&row.record)?;
        }
        Ok(())
    }
}

struct Shared {
    inner: Mutex<Inner>,
    /// A run ended, or the queue is closing.
    changed: Condvar,
    generation: AtomicU64,
    /// Holds the partial files whose own folders can't, each in a folder named by its id.
    parts: PathBuf,
}

/// The queue. Clones are the same queue. Call [`close`](Self::close) before the program ends.
#[derive(Clone)]
pub struct DownloadQueue(Arc<Shared>);

fn client(
    options: &DownloadOptions,
    speed: &Arc<SpeedLimit>,
    sites: &Arc<SiteHeaders>,
) -> Arc<Client> {
    Arc::new(Client::new(Settings {
        connections: options.streams.clamp(1, MAX_STREAMS),
        server_connections: Some(options.per_server.max(1)),
        speed: Some(speed.clone()),
        sites: Some(sites.clone()),
        min_split: 1 << 20,
        tries: options.tries.max(1),
        retry_wait: options.retry_wait,
        timeout: options.timeout,
        ..Settings::default()
    }))
}

impl DownloadQueue {
    /// Opens the list kept in `database`. What had not finished is paused.
    pub fn open(database: &Path, options: DownloadOptions) -> Result<Self> {
        let store = Store::open(database)?;
        let rows: Vec<_> = store
            .load()?
            .into_iter()
            .map(|record| Row {
                state: match record.saved {
                    Saved::Unfinished | Saved::Removed => State::Paused,
                    Saved::Done => State::Done,
                    Saved::Failed => State::Failed,
                },
                done: match record.saved {
                    Saved::Done => record.total.unwrap_or(0),
                    _ => 0,
                },
                record,
                run: None,
            })
            .collect();
        let partial: Vec<_> = rows
            .iter()
            .filter(|row| row.record.placed && row.state != State::Done)
            .map(|row| row.record.id)
            .collect();
        let removed: Vec<_> = rows
            .iter()
            .filter(|row| row.removed())
            .map(|row| row.record.id)
            .collect();
        let speed = Arc::new(SpeedLimit::new(options.speed_limit));
        let sites = Arc::new(SiteHeaders::default());
        let queue = Self(Arc::new(Shared {
            inner: Mutex::new(Inner {
                client: client(&options, &speed, &sites),
                speed,
                sites,
                store,
                rows,
                options,
                closing: false,
                watching: false,
            }),
            changed: Condvar::new(),
            generation: AtomicU64::new(0),
            parts: database.with_file_name("download-parts"),
        }));
        if !partial.is_empty() || !removed.is_empty() {
            // A share that doesn't answer must not hold up the start.
            let shared = queue.0.clone();
            std::thread::Builder::new()
                .name("downloads-found".into())
                .spawn(move || {
                    for id in removed {
                        shared.discard(id);
                    }
                    for id in partial {
                        shared.find_partial(id);
                    }
                })?;
        }
        Ok(queue)
    }

    /// Goes up when a download is added, removed or changes state. The bytes of a running one
    /// change without it.
    pub fn generation(&self) -> u64 {
        self.0.generation.load(Relaxed)
    }

    /// The list, in order.
    pub fn rows(&self) -> Vec<DownloadRow> {
        let inner = self.0.lock();
        inner
            .rows
            .iter()
            .filter(|row| !row.removed())
            .map(Row::shown)
            .collect()
    }

    /// Adds links to the end of the list, all or none, and starts what there is room for.
    pub fn add(&self, new: Vec<NewDownload>) -> Result<Vec<DownloadId>> {
        let mut inner = self.0.lock();
        let streams = inner.options.streams.clamp(1, MAX_STREAMS);
        let paused: Vec<_> = new.iter().map(|new| new.paused).collect();
        let mut records = new
            .into_iter()
            .map(|new| {
                // The same checks as a typed link: HTTP(S) only, and no password in it.
                let url = parse_url(new.url.as_str()).map_err(anyhow::Error::msg)?;
                ensure!(
                    new.folder.is_absolute(),
                    "Downloads need the full path of a folder"
                );
                if let Some(name) = &new.name
                    && (!xs_download::safe_name(name.as_encoded_bytes()) || name.len() > NAME_MAX)
                {
                    bail!("“{}” can't be a file name", name.to_string_lossy());
                }
                let named = new.name.is_some();
                let name = new.name.unwrap_or_else(|| {
                    xs_download::url_name(&url)
                        .map_or_else(|| "download".into(), xs_download::os_name)
                });
                Ok(Record {
                    id: DownloadId(0),
                    url: url.into(),
                    folder: new.folder,
                    name,
                    named,
                    placed: false,
                    streams: new
                        .streams
                        .map_or(streams, |streams| streams.clamp(1, MAX_STREAMS)),
                    checksum: new.check.map(|check| check.saved()),
                    total: None,
                    saved: Saved::Unfinished,
                    message: String::new(),
                    finished: None,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        inner.store.add(&mut records)?;
        let ids = records.iter().map(|record| record.id).collect();
        inner
            .rows
            .extend(records.into_iter().zip(paused).map(|(record, paused)| Row {
                record,
                state: if paused {
                    State::Paused
                } else {
                    State::Waiting
                },
                done: 0,
                run: None,
            }));
        self.0.start(&mut inner);
        Ok(ids)
    }

    /// Stops a download and keeps what it has, when the server lets it be continued.
    pub fn pause(&self, id: DownloadId) -> Result<()> {
        let mut inner = self.0.lock();
        let row = inner.known(id)?;
        if matches!(
            row.state,
            State::Waiting | State::Running | State::NoSpace { .. }
        ) {
            row.done = row.received().max(row.done);
            row.stop();
            row.state = State::Paused;
            self.0.start(&mut inner);
        }
        Ok(())
    }

    /// Puts a paused or failed download, or one that didn't fit, back in line.
    pub fn resume(&self, id: DownloadId) -> Result<()> {
        let mut inner = self.0.lock();
        let row = inner.known(id)?;
        if matches!(
            row.state,
            State::Paused | State::Failed | State::NoSpace { .. }
        ) {
            row.state = State::Waiting;
            row.record.saved = Saved::Unfinished;
            row.record.message.clear();
            inner.save(id)?;
            self.0.start(&mut inner);
        }
        Ok(())
    }

    /// Takes a download off the list. Its partial file is deleted; a finished file is kept.
    pub fn remove(&self, id: DownloadId) -> Result<()> {
        let mut inner = self.0.lock();
        let row = inner.known(id)?;
        let finished = row.state == State::Done;
        row.record.saved = Saved::Removed;
        row.state = State::Paused;
        let running = row.run.is_some();
        row.stop();
        if finished && !running {
            inner.store.delete(id)?;
            inner.rows.retain(|row| row.record.id != id);
        } else {
            // Written first: if the program ends before the partial file is gone, the next start
            // deletes it. A running download's own thread does it as it ends.
            inner.save(id)?;
            if !running {
                let shared = self.0.clone();
                std::thread::Builder::new()
                    .name("download-discard".into())
                    .spawn(move || shared.discard(id))?;
            }
        }
        self.0.start(&mut inner);
        Ok(())
    }

    /// Takes the downloads that finished at least `ago` off the list; their files stay.
    pub fn clear_finished(&self, ago: Duration) -> Result<()> {
        let before = now().saturating_sub_unsigned(ago.as_secs());
        let old: Vec<_> = (self.0.lock().rows.iter())
            .filter(|row| row.state == State::Done)
            // One from before the time was kept counts as old.
            .filter(|row| row.record.finished.is_none_or(|at| at <= before))
            .map(|row| row.record.id)
            .collect();
        for id in old {
            // One the user has just removed is gone already.
            if self.0.lock().known(id).is_ok() {
                self.remove(id)?;
            }
        }
        Ok(())
    }

    /// Moves a download to `index` in the list. Waiting ones start in list order.
    pub fn move_to(&self, id: DownloadId, index: usize) -> Result<()> {
        let mut inner = self.0.lock();
        inner.known(id)?;
        let from = inner
            .rows
            .iter()
            .position(|row| row.record.id == id)
            .context("That download is no longer in the list")?;
        let row = inner.rows.remove(from);
        // `index` counts the rows shown, and some may be on their way out.
        let at = inner
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| !row.removed())
            .map(|(at, _)| at)
            .nth(index)
            .unwrap_or(inner.rows.len());
        inner.rows.insert(at, row);
        let ids: Vec<_> = inner.rows.iter().map(|row| row.record.id).collect();
        inner.store.reorder(ids.into_iter())?;
        self.0.touch();
        Ok(())
    }

    /// Changes the limits. Running downloads keep the connections they have.
    pub fn set_options(&self, options: DownloadOptions) {
        let mut inner = self.0.lock();
        inner.speed.set(options.speed_limit);
        inner.client = client(&options, &inner.speed, &inner.sites);
        inner.options = options;
        self.0.start(&mut inner);
    }

    /// Whether anything is running.
    pub fn is_running(&self) -> bool {
        self.0
            .lock()
            .rows
            .iter()
            .any(|row| row.state == State::Running)
    }

    /// Stops every download so that the next start can continue it, and waits up to `patience`
    /// for them to save what they have. Nothing starts afterwards.
    pub fn close(&self, patience: Duration) {
        let until = Instant::now() + patience;
        let mut inner = self.0.lock();
        inner.closing = true;
        for row in &mut inner.rows {
            row.done = row.received().max(row.done);
            row.stop();
            if matches!(row.state, State::Waiting | State::Running) {
                row.state = State::Paused;
            }
        }
        self.0.changed.notify_all();
        self.0.touch();
        while inner.rows.iter().any(|row| row.run.is_some()) {
            let Some(left) = until.checked_duration_since(Instant::now()) else {
                return;
            };
            inner = self
                .0
                .changed
                .wait_timeout(inner, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn touch(&self) {
        self.generation.fetch_add(1, Relaxed);
    }

    /// Starts waiting downloads, in order, while there is room.
    fn start(self: &Arc<Self>, inner: &mut Inner) {
        self.touch();
        if inner.closing {
            return;
        }
        let running = |row: &Row| row.run.as_ref().is_some_and(|run| !run.stopping);
        let mut room = inner
            .options
            .at_once
            .max(1)
            .saturating_sub(inner.rows.iter().filter(|row| running(row)).count());
        for row in &mut inner.rows {
            if room == 0 {
                break;
            }
            // One whose last run is still ending holds its partial file: that run's end comes
            // back here.
            if row.state != State::Waiting || row.run.is_some() {
                continue;
            }
            let Ok(url) = parse_url(&row.record.url) else {
                row.fail("The link can't be read.".into());
                continue;
            };
            // One that can't be read must not turn into no check at all.
            let check = match row.record.checksum.as_deref().map(Check::load).transpose() {
                Ok(check) => check,
                Err(_) => {
                    row.fail("The checksum can't be read, so the file can't be checked.".into());
                    continue;
                }
            };
            let download = Arc::new(
                Download::new(Request {
                    url,
                    path: row.path(),
                    rename: !row.record.named && !row.record.placed,
                })
                .with_connections(row.record.streams),
            );
            let (shared, client, id) = (self.clone(), inner.client.clone(), row.record.id);
            let sign_in = inner.options.sign_in.clone();
            let thread = {
                let download = download.clone();
                std::thread::Builder::new()
                    .name("download".into())
                    .spawn(move || shared.run(id, &download, &client, check, sign_in))
            };
            match thread {
                Ok(_) => {
                    row.state = State::Running;
                    row.run = Some(Run {
                        download,
                        stopping: false,
                        copying: false,
                    });
                    room -= 1;
                }
                Err(e) => row.fail(format!("The download couldn't start: {e}.")),
            }
        }
        if !inner.watching
            && inner
                .rows
                .iter()
                .any(|row| matches!(row.state, State::NoSpace { .. }))
        {
            let shared = self.clone();
            inner.watching = std::thread::Builder::new()
                .name("downloads-space".into())
                .spawn(move || shared.watch_space())
                .is_ok();
        }
    }

    /// One download's thread.
    fn run(
        self: Arc<Self>,
        id: DownloadId,
        download: &Download,
        client: &Client,
        check: Option<Check>,
        sign_in: Option<SignIn>,
    ) {
        let place = Placing {
            shared: &self,
            id,
            no_space: Mutex::new(None),
        };
        let folder = download.request().path.parent().map(Path::to_owned);
        let result = catch_unwind(AssertUnwindSafe(|| {
            check_folder(folder.as_deref().unwrap_or(Path::new("/")))?;
            if let (Some(sign_in), Some(sites)) = (sign_in, &client.settings().sites) {
                let site = site(&download.request().url);
                let set = (sign_in.0)(site).and_then(|headers| sites.set(site, &headers));
                set.map_err(|e| {
                    Error::Invalid(format!("its saved sign-in header can't be used ({e})"))
                })?;
            }
            match check {
                Some(Check::Digest(digest)) => download.expect(digest),
                Some(Check::Beside) => download.expect(find_digest(client, download)?),
                None => {}
            }
            download.run_placed(client, &place)
        }))
        .unwrap_or_else(|_| Err(Error::Invalid("the download stopped unexpectedly".into())));
        let no_space = place
            .no_space
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);

        if result.is_ok() {
            // Its partial file is gone. An empty folder left here would do no harm.
            let _ = self.tidy(id);
        }
        let mut inner = self.lock();
        let Some(row) = inner.row(id) else { return };
        // A run that ended before its pieces were laid out has nothing to say about them.
        let last = download.progress().snapshot();
        if !last.streams.is_empty() || result.is_ok() {
            row.done = last.done;
        }
        if row.removed() {
            // Finished or not, the user cancelled it. A file that got its name first is theirs.
            drop(inner);
            self.discard(id);
            let mut inner = self.lock();
            if let Some(row) = inner.row(id) {
                row.run = None;
            }
            self.changed.notify_all();
            self.start(&mut inner);
            return;
        }
        match result {
            Ok(size) => {
                row.state = State::Done;
                row.record.saved = Saved::Done;
                row.record.finished = Some(now());
                row.record.total = Some(size);
                if let Some(name) = download.path().file_name() {
                    row.record.name = name.to_owned();
                }
            }
            // Paused, resumed again, or closing: the state already says which.
            Err(Error::Cancelled) if no_space.is_none() => {}
            Err(error) => {
                // A pause that came just before a failure stays a pause.
                if row.state == State::Running {
                    match no_space {
                        Some((needed, free, here)) => {
                            row.state = State::NoSpace { needed, free, here };
                        }
                        None => row.fail(sentence(&error, download.request())),
                    }
                }
            }
        }
        row.run = None;
        // If this can't be written the next start shows the download paused, and continues it.
        let _ = inner.save(id);
        self.changed.notify_all();
        self.start(&mut inner);
    }

    /// Deletes a removed download's partial file, then forgets the download.
    fn discard(&self, id: DownloadId) {
        let path = {
            let mut inner = self.lock();
            let Some(row) = inner.row(id) else { return };
            row.record.placed.then(|| row.path())
        };
        let gone = path.is_none_or(|path| {
            let apart = self.is_apart(id);
            xs_download::discard(&self.stage(id, &path)).is_ok()
                && (!apart || deliver::clean(&path, id.number()).is_ok() && self.tidy(id).is_ok())
        });
        let mut inner = self.lock();
        // Kept, hidden, when the partial file couldn't be deleted (its drive may be out): the
        // next start tries again.
        if gone && inner.store.delete(id).is_ok() {
            inner.rows.retain(|row| row.record.id != id);
        }
        self.touch();
    }

    /// Where the partial file of a download is, if it isn't beside its place.
    fn parts_of(&self, id: DownloadId) -> PathBuf {
        self.parts.join(id.0.to_string())
    }

    fn is_apart(&self, id: DownloadId) -> bool {
        self.parts_of(id).is_dir()
    }

    /// The path whose partial file is the one for `path`.
    fn stage(&self, id: DownloadId, path: &Path) -> PathBuf {
        if self.is_apart(id) {
            // Not its name, which can still change.
            self.parts_of(id).join("file")
        } else {
            path.to_path_buf()
        }
    }

    /// Takes away the folder of a partial file that is gone.
    fn tidy(&self, id: DownloadId) -> io::Result<()> {
        match std::fs::remove_dir(self.parts_of(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Reads how much an earlier run saved.
    fn find_partial(&self, id: DownloadId) {
        let Some(path) = self.lock().row(id).map(|row| row.path()) else {
            return;
        };
        let Some(saved) = xs_download::saved(&self.stage(id, &path)) else {
            return;
        };
        if let Some(row) = self.lock().row(id)
            && row.run.is_none()
            && row.state != State::Done
        {
            row.done = saved;
        }
        self.touch();
    }

    /// Looks now and then whether what didn't fit does now, until nothing is waiting for space.
    fn watch_space(self: Arc<Self>) {
        loop {
            let (blocked, free_space) = {
                let inner = self.lock();
                let recheck = inner.options.recheck;
                let mut inner = self
                    .changed
                    .wait_timeout_while(inner, recheck, |inner| !inner.closing)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
                let blocked: Vec<_> = inner
                    .rows
                    .iter()
                    .filter_map(|row| match row.state {
                        State::NoSpace { needed, here, .. } => {
                            let folder = if here {
                                self.parts.clone()
                            } else {
                                row.record.folder.clone()
                            };
                            Some((row.record.id, folder, needed))
                        }
                        _ => None,
                    })
                    .collect();
                if inner.closing || blocked.is_empty() {
                    inner.watching = false;
                    return;
                }
                (blocked, inner.options.free_space)
            };
            for (id, folder, needed) in blocked {
                let Ok(now) = free_space(&folder) else {
                    continue;
                };
                let mut inner = self.lock();
                let Some(row) = inner.row(id) else { continue };
                if let State::NoSpace { free, .. } = &mut row.state {
                    if fits(needed, now) {
                        row.state = State::Waiting;
                        self.start(&mut inner);
                    } else if *free != now {
                        *free = now;
                        self.touch();
                    }
                }
            }
        }
    }
}

impl Row {
    fn fail(&mut self, message: String) {
        self.state = State::Failed;
        self.record.saved = Saved::Failed;
        self.record.message = message;
    }
}

/// Chooses the name and checks the space for one download, on its own thread.
struct Placing<'a> {
    shared: &'a Arc<Shared>,
    id: DownloadId,
    /// What it needs and what is free, when it doesn't fit, and whether that is on this computer
    /// and not in its folder.
    no_space: Mutex<Option<(u64, u64, bool)>>,
}

impl Placing<'_> {
    /// Takes the first free name for `wanted`: `name.ext`, `name (1).ext` and so on. A name
    /// another download in the list has taken is not free, though its file isn't there yet.
    fn claim(&self, folder: &Path, wanted: &OsStr, first: usize) -> Result<OsString, Error> {
        let rules = Rules::of(folder);
        for number in first.. {
            let name = numbered(wanted, number);
            match folder.join(&name).symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(Error::Local(e)),
                Ok(_) => continue,
            }
            let mut inner = self.shared.lock();
            let taken = inner.rows.iter().any(|row| {
                row.record.id != self.id
                    && row.record.placed
                    && row.state != State::Done
                    && row.record.folder == folder
                    && rules.same(&row.record.name, &name)
            });
            if taken {
                continue;
            }
            let row = inner.row(self.id).ok_or(Error::Cancelled)?;
            row.record.name.clone_from(&name);
            row.record.placed = true;
            // Unwritten, a restart would only pick the name again.
            let _ = inner.save(self.id);
            self.shared.touch();
            return Ok(name);
        }
        unreachable!()
    }
}

impl Place for Placing<'_> {
    fn place(&self, offer: Offer) -> Result<PathBuf, Error> {
        let (folder, wanted) = offer
            .path
            .parent()
            .zip(offer.path.file_name())
            .ok_or_else(|| Error::Invalid("the file has no name".into()))?;
        let placed = self
            .shared
            .lock()
            .row(self.id)
            .ok_or(Error::Cancelled)?
            .record
            .placed;
        // A partial file keeps its name, even if another file has taken it since: that is settled
        // when this one is whole. Without one, a taken name is given up.
        let saved = placed
            .then(|| xs_download::saved(&self.shared.stage(self.id, offer.path)))
            .flatten();
        let name = if saved.is_some() {
            wanted.to_owned()
        } else {
            self.claim(folder, wanted, 0)?
        };
        let (free_space, can_stage) = {
            let mut inner = self.shared.lock();
            if let Some(row) = inner.row(self.id) {
                row.record.total = offer.total;
            }
            let _ = inner.save(self.id);
            (inner.options.free_space, inner.options.can_stage)
        };
        let path = folder.join(name);
        if saved.is_none()
            && !self.shared.is_apart(self.id)
            && !can_stage(&path).map_err(Error::Local)?
        {
            private_folder(&self.shared.parts).map_err(Error::Local)?;
            private_folder(&self.shared.parts_of(self.id)).map_err(Error::Local)?;
        }
        // A volume that can't say how much is free is not a reason to refuse.
        if let Some(total) = offer.total {
            let left = total.saturating_sub(saved.unwrap_or(0));
            let others: Vec<_> = (self.shared.lock().rows.iter())
                .filter(|row| row.record.id != self.id && row.state == State::Running)
                .filter_map(|row| {
                    let total = row.record.total?;
                    let left = total.saturating_sub(row.received());
                    Some((row.record.id, row.record.folder.clone(), total, left))
                })
                .collect();
            // What each download still writes, and where.
            let mut writes = Vec::new();
            for (id, folder, total, left) in others {
                if self.shared.is_apart(id) {
                    writes.push((self.shared.parts.clone(), left));
                    writes.push((folder, total));
                } else {
                    writes.push((folder, left));
                }
            }
            let targets = if self.shared.is_apart(self.id) {
                vec![(&*self.shared.parts, left, true), (folder, total, false)]
            } else {
                vec![(folder, left, false)]
            };
            for (folder, mut needed, here) in targets {
                let Ok(free) = free_space(folder) else {
                    continue;
                };
                let on = volume(folder);
                for (other, left) in &writes {
                    if volume(other) == on {
                        needed = needed.saturating_add(*left);
                    }
                }
                if !fits(needed, free) {
                    *self.no_space.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some((needed, free, here));
                    return Err(Error::Cancelled);
                }
            }
        }
        Ok(path)
    }

    fn taken(&self, path: &Path) -> Result<PathBuf, Error> {
        let (folder, name) = path
            .parent()
            .zip(path.file_name())
            .ok_or(Error::Cancelled)?;
        // The partial file stays under the name it was begun with. If the program ends right
        // here, the row names a file that isn't there, and the next run starts it again.
        Ok(folder.join(self.claim(folder, name, 1)?))
    }

    fn stage(&self, path: &Path) -> PathBuf {
        self.shared.stage(self.id, path)
    }

    fn publish(&self, staged: &Path, path: &Path) -> Result<PathBuf, Error> {
        if !self.shared.is_apart(self.id) {
            return deliver::rename(staged, path).map_err(Error::Local);
        }
        let run = |set: &dyn Fn(&mut Run)| {
            let mut inner = self.shared.lock();
            let run = inner.row(self.id).and_then(|row| row.run.as_mut());
            run.is_some_and(|run| {
                set(run);
                !run.stopping
            })
        };
        run(&|run| run.copying = true);
        self.shared.touch();
        let stop = || !run(&|_| {});
        let complete = |file: &std::fs::File| self.complete(file);
        deliver::copy(staged, path, self.id.number(), &complete, &stop).map_err(|e| {
            if stop() {
                Error::Cancelled
            } else {
                Error::Local(e)
            }
        })
    }

    fn complete(&self, file: &std::fs::File) {
        origin::usual_permissions(file);
        let url = self
            .shared
            .lock()
            .row(self.id)
            .map(|row| row.record.url.clone());
        if let Some(url) = url {
            origin::mark(file, &url);
        }
    }
}

/// Seconds since 1970.
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() as i64)
}

/// Which volume `folder` is on.
#[cfg(unix)]
fn volume(folder: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    folder.metadata().map(|meta| meta.dev()).ok()
}

#[cfg(windows)]
fn volume(folder: &Path) -> Option<u64> {
    let folder = xx_winapi::file_identity::real_path(folder).ok()?;
    xx_core::draft::identity(&folder)
        .map(|(volume, _)| volume)
        .ok()
}

/// Makes `folder` if it isn't there, for this user alone. On Windows it gets the access list of
/// the user's own data folder, where it is.
fn private_folder(folder: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(folder)
}

/// Whether `needed` bytes go into `free` with 1% to spare.
fn fits(needed: u64, free: u64) -> bool {
    needed.saturating_add(needed / 100) <= free
}

fn check_folder(folder: &Path) -> Result<(), Error> {
    let meta = folder.metadata().map_err(Error::Local)?;
    if !meta.is_dir() {
        return Err(Error::Local(io::ErrorKind::NotADirectory.into()));
    }
    // Windows answers this only when a file is made there, which comes next.
    #[cfg(unix)]
    rustix::fs::access(
        folder,
        rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK,
    )
    .map_err(|e| Error::Local(e.into()))?;
    Ok(())
}

/// Reads the digest from the `.sha256` file next to the link's (DL-02.6).
fn find_digest(client: &Client, download: &Download) -> Result<Checksum, Error> {
    let url = &download.request().url;
    let mut beside = url.clone();
    beside.set_path(&format!("{}.sha256", url.path()));
    beside.set_query(None);
    beside.set_fragment(None);
    let none = |why: &str| Error::Invalid(format!("{why}, so the file can't be checked"));
    let text = match client.read(&beside, 64 << 10, &download.control()) {
        Err(Error::Status(403 | 404 | 410)) => {
            return Err(none("there is no .sha256 file next to it"));
        }
        other => other?,
    };
    let name = xs_download::url_name(url).unwrap_or_default();
    digest_for(
        &String::from_utf8_lossy(&text),
        &String::from_utf8_lossy(&name),
    )
    .ok_or_else(|| none("its .sha256 file has no checksum for this file"))
}

/// The SHA-256 of `name` in a checksum file: `HEX  NAME`, `HEX *NAME` or `SHA256 (NAME) = HEX`
/// lines, or a single digest that names no file.
fn digest_for(text: &str, name: &str) -> Option<Checksum> {
    let mut nameless = Vec::new();
    for line in text.lines().map(str::trim) {
        let (digest, of) = match line.strip_prefix("SHA256 (") {
            Some(rest) => match rest.rsplit_once(") = ") {
                Some((of, digest)) => (digest, of),
                None => continue,
            },
            None => line.split_once([' ', '\t']).unwrap_or((line, "")),
        };
        let Ok(digest) = Checksum::parse(&format!("sha256:{digest}")) else {
            continue;
        };
        let of = of.trim_start();
        let of = of.strip_prefix('*').unwrap_or(of);
        if of.is_empty() {
            nameless.push(digest);
        } else if of.rsplit('/').next() == Some(name) {
            return Some(digest);
        }
    }
    match nameless.len() {
        1 => nameless.pop(),
        _ => None,
    }
}

const NAME_MAX: usize = 255;

/// `report.pdf`, or `report (2).pdf` for 2. A long name loses the end of its stem, not its
/// extension.
fn numbered(name: &OsStr, number: usize) -> OsString {
    if number == 0 {
        return name.to_owned();
    }
    let (stem, extension) = xx_core::names::split_extension(name);
    let mut tail = format!(" ({number})").into_bytes();
    if let Some(extension) = extension {
        tail.push(b'.');
        tail.extend_from_slice(extension.as_encoded_bytes());
    }
    let mut stem = stem.as_encoded_bytes();
    let room = NAME_MAX.saturating_sub(tail.len());
    if stem.len() > room {
        let mut cut = room;
        // Not in the middle of a character.
        while cut > 0 && stem[cut] & 0xc0 == 0x80 {
            cut -= 1;
        }
        stem = &stem[..cut];
    }
    xs_download::os_name([stem, &tail].concat())
}

/// Why a download failed, for the person who asked for it. Never has the link in it, which can
/// hold a key.
fn sentence(error: &Error, request: &Request) -> String {
    let host = request.url.host_str().unwrap_or("the server");
    let folder = request
        .path
        .parent()
        .and_then(Path::file_name)
        .unwrap_or(OsStr::new("/"))
        .to_string_lossy();
    match error {
        Error::Status(status @ (401 | 403)) => format!(
            "{host} refused the download ({status}). The link may have expired or need a sign-in."
        ),
        Error::Status(404) => format!("{host} has no file at this link (404)."),
        Error::Status(410) => format!("The file is no longer on {host} (410)."),
        Error::Status(429) => {
            format!("{host} says there were too many requests (429). Try again later.")
        }
        Error::Status(status @ 500..) => {
            format!("{host} had a problem ({status}). Try again later.")
        }
        Error::Status(status) => format!("{host} refused the download ({status})."),
        Error::Network(_) => {
            format!("The connection to {host} failed. Check the network and try again.")
        }
        Error::Certificate => {
            format!("The HTTPS certificate of {host} isn't trusted, so nothing was downloaded.")
        }
        Error::Invalid(message) => format!("The download from {host} can't be used: {message}."),
        Error::Mismatch(_) => format!(
            "The file from {host} doesn't match its checksum, so it wasn't kept. It may be damaged or another version."
        ),
        Error::Cancelled => "The download was stopped.".into(),
        Error::Local(e) => match e.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
                format!("There is no space left for the download in “{folder}”.")
            }
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
                format!("The folder “{folder}” is no longer there.")
            }
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                format!("You can't write to the folder “{folder}”.")
            }
            _ => format!("Saving to “{folder}” failed: {e}."),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_go_before_the_extension_and_long_names_fit() {
        let name = |name: &str, n| numbered(OsStr::new(name), n).into_string().unwrap();
        assert_eq!(name("report.pdf", 0), "report.pdf");
        assert_eq!(name("report.pdf", 1), "report (1).pdf");
        assert_eq!(name("source.tar.gz", 2), "source (2).tar.gz");
        assert_eq!(name("README", 1), "README (1)");
        let long = name(&format!("{}.zip", "é".repeat(125)), 10);
        assert!(
            long.len() <= NAME_MAX && long.ends_with("é (10).zip"),
            "{long}"
        );
    }

    #[test]
    fn digests_are_read_from_the_usual_checksum_files() {
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let found = |text: String| digest_for(&text, "x.iso").map(|found| found.to_string());
        let good = Some(format!("sha256:{a}"));
        assert_eq!(found(format!("{b}  y.iso\n{a}  x.iso\n")), good);
        assert_eq!(found(format!("{} *./x.iso\r\n", a.to_uppercase())), good);
        assert_eq!(found(format!("SHA256 (x.iso) = {a}")), good);
        assert_eq!(found(format!("{a}\n")), good);
        // Another file's, two that could be meant, or a page that isn't a checksum file.
        assert_eq!(found(format!("{b}  y.iso")), None);
        assert_eq!(found(format!("{a}\n{b}\n")), None);
        assert_eq!(found("<html>Not found</html>".into()), None);
    }

    #[test]
    fn one_percent_stays_free() {
        assert!(fits(1000, 1010) && !fits(1000, 1009));
        assert!(!fits(u64::MAX, u64::MAX - 1));
    }
}
