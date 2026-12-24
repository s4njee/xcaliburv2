//! Plasma's job tracker (`org.kde.JobViewServerV2`, polish backlog B5): file operations that run
//! longer than [`DELAY`] appear in the system tray's progress list, as KIO jobs do in Dolphin,
//! and the tray's pause, resume and cancel buttons reach the job.
//!
//! Each job gets a [`Tracker`]: a thread that takes the UI's progress [`Report`]s, opens a view
//! once the delay has passed (only when a job view server is already running, never by
//! activation), forwards updates at most every [`INTERVAL`], and finishes the view. A job that
//! Plasma didn't show (too short, no server, or plasmashell restarted under it) can instead end
//! in a desktop notification, which the UI asks for when no xxplorer window is focused.
//!
//! The view's requests come back as [`Request`]s on the channel given to [`Tracker::spawn`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use zbus::blocking::fdo::DBusProxy;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::{Flags, Type};
use zbus::names::OwnedUniqueName;
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::{MatchRule, Message};

use crate::notifications::{self, DESKTOP_ENTRY, Notice};

pub const SERVER: &str = "org.kde.JobViewServer";
pub const SERVER_PATH: &str = "/JobViewServer";
pub const SERVER_IFACE: &str = "org.kde.JobViewServerV2";
pub const VIEW_IFACE: &str = "org.kde.JobViewV3";

/// Jobs that finish sooner never reach the tray (KIO's threshold is similar).
pub const DELAY: Duration = Duration::from_secs(1);
/// Progress is forwarded at most this often; the UI reports far more frequently.
pub const INTERVAL: Duration = Duration::from_millis(200);

/// `requestView` capability bits.
const CANCELLABLE: i32 = 0x1;
const SUSPENDABLE: i32 = 0x2;
/// `terminate` error codes, as KJob numbers them.
const KILLED: u32 = 1;
const FAILED: u32 = 100;

/// What the tray shows for a running job. Every field is sent with each update.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JobState {
    /// "Copying", "Moving", "Creating archive", …
    pub title: String,
    /// The panel's status line.
    pub info: String,
    pub destination: Option<PathBuf>,
    pub percent: Option<u32>,
    /// (processed, total) bytes.
    pub bytes: Option<(u64, u64)>,
    /// (processed, total) top-level items.
    pub items: Option<(u64, u64)>,
    /// Bytes per second.
    pub speed: Option<u64>,
    pub suspended: bool,
}

impl JobState {
    /// The `update` properties Plasma reads (`libnotificationmanager`'s JobViewV3 keys).
    pub fn properties(&self) -> HashMap<&'static str, Value<'static>> {
        let mut map = HashMap::from([
            ("title", Value::from(self.title.clone())),
            ("infoMessage", Value::from(self.info.clone())),
            ("suspended", Value::from(self.suspended)),
        ]);
        if let Some(dest) = &self.destination {
            map.insert("descriptionLabel1", Value::from("To"));
            map.insert(
                "descriptionValue1",
                Value::from(dest.to_string_lossy().into_owned()),
            );
            // Percent-encoded, so names that aren't UTF-8 survive.
            if let Ok(url) = url::Url::from_file_path(dest) {
                map.insert("destUrl", Value::from(String::from(url)));
            }
        }
        if let Some(percent) = self.percent {
            map.insert("percent", Value::from(percent.min(100)));
        }
        if let Some((done, total)) = self.bytes {
            map.insert("processedBytes", Value::from(done));
            map.insert("totalBytes", Value::from(total));
        }
        if let Some((done, total)) = self.items {
            map.insert("processedItems", Value::from(done));
            map.insert("totalItems", Value::from(total));
        }
        if let Some(speed) = self.speed {
            map.insert("speed", Value::from(speed));
        }
        map
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Cancelled,
    /// Errors to look at in the operations panel.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Report {
    Progress(JobState),
    /// `notice` is shown as a desktop notification if Plasma isn't showing the job.
    Finished {
        outcome: Outcome,
        notice: Option<Notice>,
    },
}

/// What the tray asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Cancel,
    Suspend,
    Resume,
}

enum Input {
    Report(Report),
    Signal(Signal),
}

#[derive(Clone, Copy)]
enum Signal {
    Request(Request),
    /// Plasma lost the state (it restarted its model) and wants everything again.
    Update,
}

pub struct Tracker {
    tx: mpsc::Sender<Input>,
}

impl Tracker {
    /// Start tracking a job. `connect` runs on the tracker thread, once, when the bus is first
    /// needed; [`crate::session_bus`] in the app, a private bus in tests.
    pub fn spawn<C>(connect: C, delay: Duration, requests: async_channel::Sender<Request>) -> Self
    where
        C: FnOnce() -> Option<Connection> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let signals = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("xxplorer-jobview".into())
            .spawn(move || run(connect, delay, rx, signals, requests));
        if let Err(err) = spawned {
            tracing::warn!("job view thread: {err}");
        }
        Self { tx }
    }

    pub fn report(&self, report: Report) {
        let _ = self.tx.send(Input::Report(report));
    }
}

fn run<C>(
    connect: C,
    delay: Duration,
    rx: mpsc::Receiver<Input>,
    signals: mpsc::Sender<Input>,
    requests: async_channel::Sender<Request>,
) where
    C: FnOnce() -> Option<Connection>,
{
    let started = Instant::now();
    let mut latest = None::<JobState>;
    // Short jobs end here without touching the bus unless a notification is wanted.
    loop {
        let left = delay.saturating_sub(started.elapsed());
        if left.is_zero() {
            break;
        }
        match rx.recv_timeout(left) {
            Ok(Input::Report(Report::Progress(state))) => latest = Some(state),
            Ok(Input::Report(Report::Finished { notice, .. })) => {
                if let Some(notice) = notice
                    && let Some(conn) = connect()
                {
                    show(&conn, &notice);
                }
                return;
            }
            Ok(Input::Signal(_)) => {}
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
    let conn = connect();
    let mut view = conn.as_ref().and_then(|conn| {
        View::open(conn, latest.as_ref(), &signals)
            .inspect_err(|err| tracing::debug!("no job view: {err}"))
            .ok()
    });
    drop(signals);
    let mut pending = None::<JobState>;
    let mut sent = Instant::now();
    loop {
        let input = match &pending {
            Some(_) => rx.recv_timeout(INTERVAL.saturating_sub(sent.elapsed())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match input {
            Ok(Input::Report(Report::Progress(state))) => {
                if view.is_some() {
                    pending = Some(state.clone());
                }
                latest = Some(state);
            }
            Ok(Input::Report(Report::Finished { outcome, notice })) => {
                let shown = view.take().is_some_and(|view| {
                    if let Some(state) = pending.take() {
                        view.update(&state);
                    }
                    view.finish(&outcome)
                });
                if !shown && let (Some(conn), Some(notice)) = (&conn, notice) {
                    show(conn, &notice);
                }
                return;
            }
            Ok(Input::Signal(Signal::Request(request))) => {
                let _ = requests.try_send(request);
            }
            Ok(Input::Signal(Signal::Update)) => {
                pending = latest.clone().filter(|_| view.is_some());
                sent = Instant::now() - INTERVAL;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                // The UI dropped the job without an outcome: take it off the tray quietly.
                if let Some(view) = view {
                    view.finish(&Outcome::Cancelled);
                }
                return;
            }
        }
        if let Some(view) = &view
            && sent.elapsed() >= INTERVAL
            && let Some(state) = pending.take()
        {
            view.update(&state);
            sent = Instant::now();
        }
    }
}

fn show(conn: &Connection, notice: &Notice) {
    if let Err(err) = notifications::notify(conn, notice) {
        tracing::debug!("notification not shown: {err}");
    }
}

/// One job in the tray. Calls go to the server's unique name, so a restarted plasmashell is
/// noticed instead of talking to a fresh process that never created this view.
struct View {
    conn: Connection,
    owner: OwnedUniqueName,
    path: OwnedObjectPath,
    router: Arc<Router>,
}

impl View {
    fn open(
        conn: &Connection,
        state: Option<&JobState>,
        signals: &mpsc::Sender<Input>,
    ) -> zbus::Result<Self> {
        let owner = server_owner(conn)?;
        // Listen before the view exists so no early request is lost.
        let router = Router::for_connection(conn)?;
        let hints = HashMap::<&str, Value>::new();
        let reply = conn.call_method(
            Some(owner.as_str()),
            SERVER_PATH,
            Some(SERVER_IFACE),
            "requestView",
            &(DESKTOP_ENTRY, CANCELLABLE | SUSPENDABLE, hints),
        )?;
        let path: OwnedObjectPath = reply.body().deserialize()?;
        router.add(&path, &owner, signals.clone());
        let view = Self {
            conn: conn.clone(),
            owner,
            path,
            router,
        };
        if let Some(state) = state {
            view.update(state);
        }
        Ok(view)
    }

    /// Plasma's view methods are fire-and-forget (`NoReply`).
    fn call(&self, member: &'static str) -> zbus::Result<zbus::message::Builder<'_>> {
        Message::method_call(self.path.as_ref(), member)?
            .with_flags(Flags::NoReplyExpected)?
            .destination(self.owner.as_ref())?
            .interface(VIEW_IFACE)
    }

    fn update(&self, state: &JobState) {
        let sent = self
            .call("update")
            .and_then(|call| call.build(&(state.properties(),)))
            .and_then(|message| self.conn.send(&message));
        if let Err(err) = sent {
            tracing::debug!("job view update: {err}");
        }
    }

    /// End the view; false when the server that showed it is gone.
    fn finish(&self, outcome: &Outcome) -> bool {
        if server_owner(&self.conn).ok().as_ref() != Some(&self.owner) {
            return false;
        }
        let (code, message) = match outcome {
            Outcome::Done => (0, ""),
            Outcome::Cancelled => (KILLED, ""),
            Outcome::Failed(message) => (FAILED, message.as_str()),
        };
        self.call("terminate")
            .and_then(|call| call.build(&(code, message, HashMap::<&str, Value>::new())))
            .and_then(|message| self.conn.send(&message))
            .is_ok()
    }
}

impl Drop for View {
    fn drop(&mut self) {
        self.router.remove(&self.path);
    }
}

fn server_owner(conn: &Connection) -> zbus::Result<OwnedUniqueName> {
    let name = zbus::names::BusName::try_from(SERVER)?;
    Ok(DBusProxy::new(conn)?.get_name_owner(name)?)
}

/// One signal listener per connection for every view on it, so a finished job leaves no
/// thread blocked on its match rule.
#[derive(Default)]
struct Router {
    routes: Mutex<HashMap<String, (String, mpsc::Sender<Input>)>>,
}

impl Router {
    fn for_connection(conn: &Connection) -> zbus::Result<Arc<Self>> {
        static ROUTERS: LazyLock<Mutex<HashMap<String, Arc<Router>>>> =
            LazyLock::new(Default::default);
        // Unique names repeat across buses; the bus's GUID tells them apart.
        let key = format!(
            "{} {}",
            conn.server_guid(),
            conn.unique_name().map(|n| n.as_str()).unwrap_or_default()
        );
        let mut routers = ROUTERS.lock().unwrap();
        if let Some(router) = routers.get(&key) {
            return Ok(router.clone());
        }
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .interface(VIEW_IFACE)?
            .build();
        let messages = MessageIterator::for_match_rule(rule, conn, Some(64))?;
        let router = Arc::new(Router::default());
        let listener = router.clone();
        std::thread::Builder::new()
            .name("xxplorer-jobview-signals".into())
            .spawn(move || {
                for message in messages.flatten() {
                    listener.dispatch(&message);
                }
            })?;
        routers.insert(key, router.clone());
        Ok(router)
    }

    fn add(&self, path: &OwnedObjectPath, owner: &OwnedUniqueName, tx: mpsc::Sender<Input>) {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_string(), (owner.to_string(), tx));
    }

    fn remove(&self, path: &OwnedObjectPath) {
        self.routes.lock().unwrap().remove(path.as_str());
    }

    fn dispatch(&self, message: &Message) {
        let header = message.header();
        let (Some(path), Some(member), Some(sender)) =
            (header.path(), header.member(), header.sender())
        else {
            return;
        };
        let signal = match member.as_str() {
            "cancelRequested" => Signal::Request(Request::Cancel),
            "suspendRequested" => Signal::Request(Request::Suspend),
            "resumeRequested" => Signal::Request(Request::Resume),
            "updateRequested" => Signal::Update,
            _ => return,
        };
        let routes = self.routes.lock().unwrap();
        // Only the server that owns the view may steer it.
        if let Some((owner, tx)) = routes.get(path.as_str())
            && owner == sender.as_str()
        {
            let _ = tx.send(Input::Signal(signal));
        }
    }
}

// Their paths are not Windows'.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn properties_use_plasmas_keys() {
        let state = JobState {
            title: "Copying".into(),
            info: "Transferring item 1 of 2".into(),
            destination: Some(PathBuf::from("/tmp/a b")),
            percent: Some(140),
            bytes: Some((5, 10)),
            items: Some((1, 2)),
            speed: Some(7),
            suspended: true,
        };
        let map = state.properties();
        assert_eq!(map["title"], Value::from("Copying"));
        assert_eq!(map["percent"], Value::from(100u32), "clamped");
        assert_eq!(map["destUrl"], Value::from("file:///tmp/a%20b"));
        assert_eq!(map["totalBytes"], Value::from(10u64));
        assert_eq!(map["processedItems"], Value::from(1u64));
        assert_eq!(map["suspended"], Value::from(true));
        let empty = JobState::default().properties();
        assert!(!empty.contains_key("percent") && !empty.contains_key("destUrl"));
    }

    #[cfg(unix)]
    #[test]
    fn byte_names_keep_their_bytes_in_the_url() {
        use std::os::unix::ffi::OsStrExt;
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/bad-\xff"));
        let state = JobState {
            destination: Some(path),
            ..JobState::default()
        };
        assert_eq!(
            state.properties()["destUrl"],
            Value::from("file:///tmp/bad-%FF")
        );
    }
}
