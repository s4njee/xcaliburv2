// JobView protocol ported from xxplorer crates/xx-sys/src/jobview.rs @ c53afb29f2a7d11389812b5275e2858875dc9576.
// xxtract uses an async worker per tracked job, supports cancellation only,
// and adds an explicit destination action to completion notifications.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use async_channel::{Receiver, Sender};
use async_io::Timer;
use futures_lite::{StreamExt, future::race};
use xt_core::jobs::ProgressCounts;
use zbus::{
    Connection, MatchRule, Message, MessageStream,
    fdo::DBusProxy,
    message::{Flags, Type},
    names::OwnedUniqueName,
    zvariant::{OwnedObjectPath, Value},
};

const JOB_SERVER: &str = "org.kde.JobViewServer";
const JOB_SERVER_PATH: &str = "/JobViewServer";
const JOB_SERVER_IFACE: &str = "org.kde.JobViewServerV2";
const JOB_IFACE: &str = "org.kde.JobViewV3";
const NOTICE_BUS: &str = "org.freedesktop.Notifications";
const NOTICE_PATH: &str = "/org/freedesktop/Notifications";
const OPEN_ACTION: &str = "show-folder";
const DELAY: Duration = Duration::from_secs(1);
const INTERVAL: Duration = Duration::from_millis(200);
const CALL_TIMEOUT: Duration = Duration::from_secs(2);
type Properties = HashMap<&'static str, Value<'static>>;

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Progress {
    pub(crate) info: String,
    pub(crate) counts: ProgressCounts,
    pub(crate) speed: Option<u64>,
}

impl Progress {
    fn properties(&self, title: &str, target: &Path) -> Properties {
        let mut map = HashMap::from([
            ("title", Value::from(title.to_owned())),
            ("infoMessage", Value::from(self.info.clone())),
            ("descriptionLabel1", Value::from("To")),
            (
                "descriptionValue1",
                Value::from(crate::extract_ui::display_path(target)),
            ),
            ("processedBytes", Value::from(self.counts.bytes_done)),
            ("processedItems", Value::from(self.counts.entries_done)),
        ]);
        if let Ok(uri) = url::Url::from_file_path(target) {
            map.insert("destUrl", Value::from(String::from(uri)));
        }
        if let Some(total) = self.counts.bytes_total {
            map.insert("totalBytes", Value::from(total));
        }
        if let Some(percent) = self.counts.percent() {
            map.insert("percent", Value::from(percent));
        }
        if let Some(total) = self.counts.entries_total {
            map.insert("totalItems", Value::from(total));
        }
        if let Some(speed) = self.speed {
            map.insert("speed", Value::from(speed));
        }
        map
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Done,
    Partial,
    Cancelled,
    Failed,
    Continued,
}

impl Outcome {
    fn summary(self, operation: crate::job_ui::JobOperation) -> String {
        match self {
            Self::Done => format!("{} complete", operation.noun()),
            Self::Partial => format!("{} completed with errors", operation.noun()),
            Self::Cancelled => format!("{} cancelled", operation.noun()),
            Self::Failed => format!("{} failed", operation.noun()),
            Self::Continued => String::new(),
        }
    }

    fn job_error(self) -> (u32, &'static str) {
        match self {
            Self::Done | Self::Partial | Self::Continued => (0, ""),
            Self::Cancelled => (1, ""),
            Self::Failed => (100, "The archive job failed. See xxtract for details."),
        }
    }
}

pub(crate) enum Action {
    Cancel,
    OpenFolder(PathBuf),
}

enum Report {
    Progress(Progress),
    Finished(Outcome),
}

pub(crate) struct Tracker {
    reports: Sender<Report>,
    submitted: Arc<AtomicBool>,
    last_report: Option<Instant>,
    last_progress: Option<Progress>,
}

impl Tracker {
    pub(crate) fn spawn(
        operation: crate::job_ui::JobOperation,
        name: String,
        destination: PathBuf,
        executor: &gpui::BackgroundExecutor,
    ) -> (Self, Receiver<Action>) {
        let (reports, input) = async_channel::unbounded();
        let (actions, output) = async_channel::unbounded();
        let submitted = Arc::new(AtomicBool::new(false));
        let worker_flag = submitted.clone();
        executor
            .spawn(async move {
                Worker {
                    operation,
                    name,
                    destination,
                    reports: input,
                    actions,
                    submitted: worker_flag,
                }
                .run(DELAY)
                .await;
            })
            .detach();
        (
            Self {
                reports,
                submitted,
                last_report: None,
                last_progress: None,
            },
            output,
        )
    }

    pub(crate) fn progress(&mut self, update: impl FnOnce() -> Progress) {
        let now = Instant::now();
        if self
            .last_report
            .is_none_or(|previous| now.duration_since(previous) >= INTERVAL)
        {
            self.last_report = Some(now);
            let progress = update();
            if self.last_progress.as_ref() != Some(&progress) {
                self.last_progress = Some(progress.clone());
                let _ = self.reports.try_send(Report::Progress(progress));
            }
        }
    }

    pub(crate) fn finish(&self, outcome: Outcome) {
        let _ = self.reports.try_send(Report::Finished(outcome));
    }

    pub(crate) fn finishing(&self) -> bool {
        !self.submitted.load(Ordering::Acquire)
    }
}

struct Worker {
    operation: crate::job_ui::JobOperation,
    name: String,
    destination: PathBuf,
    reports: Receiver<Report>,
    actions: Sender<Action>,
    submitted: Arc<AtomicBool>,
}

impl Worker {
    async fn run(self, delay: Duration) {
        let mut latest = Progress::default();
        let deadline = Instant::now() + delay;
        loop {
            let received = race(async { Some(self.reports.recv().await) }, async {
                Timer::at(deadline).await;
                None
            })
            .await;
            match received {
                Some(Ok(Report::Progress(progress))) => latest = progress,
                Some(Ok(Report::Finished(outcome))) => {
                    let connection = session().await;
                    self.finish(connection.as_ref(), None, outcome).await;
                    return;
                }
                Some(Err(_)) => return,
                None => break,
            }
        }

        let connection = session().await;
        let mut view = match &connection {
            Some(connection) => View::open(connection, self.properties(&latest)).await.ok(),
            None => None,
        };
        loop {
            enum Input {
                Report(Result<Report, async_channel::RecvError>),
                Signal(Option<zbus::Result<Message>>),
            }
            let next = if let Some(view) = &mut view {
                race(async { Input::Report(self.reports.recv().await) }, async {
                    Input::Signal(view.signals.next().await)
                })
                .await
            } else {
                Input::Report(self.reports.recv().await)
            };
            match next {
                Input::Report(Ok(Report::Progress(progress))) => {
                    latest = progress;
                    if let Some(view) = &view {
                        view.send_update(self.properties(&latest)).await;
                    }
                }
                Input::Report(Ok(Report::Finished(outcome))) => {
                    self.finish(connection.as_ref(), view, outcome).await;
                    return;
                }
                Input::Report(Err(_)) => {
                    if let Some(view) = view {
                        view.terminate(Outcome::Cancelled).await;
                    }
                    return;
                }
                Input::Signal(Some(Ok(message))) => {
                    let Some(view) = &view else { continue };
                    match view_signal(&message, view.owner.as_str(), view.path.as_str()) {
                        Some(ViewSignal::Cancel) => {
                            let _ = self.actions.try_send(Action::Cancel);
                        }
                        Some(ViewSignal::Update) => {
                            view.send_update(self.properties(&latest)).await
                        }
                        None => {}
                    }
                }
                Input::Signal(Some(Err(_))) => {}
                Input::Signal(None) => view = None,
            }
        }
    }

    fn properties(&self, progress: &Progress) -> Properties {
        progress.properties(
            &format!("{} {}", self.operation.verb(), self.name),
            &self.destination,
        )
    }

    async fn finish(
        &self,
        connection: Option<&Connection>,
        view: Option<View<'_>>,
        outcome: Outcome,
    ) {
        let shown = if let Some(view) = view {
            view.terminate(outcome).await
        } else {
            false
        };
        // A failed Plasma job already produces an error notification.
        // Successful/partial jobs use a transient view and our own action.
        let notice = if !matches!(outcome, Outcome::Cancelled | Outcome::Continued)
            && !(outcome == Outcome::Failed && shown)
        {
            if let Some(connection) = connection {
                let action = matches!(outcome, Outcome::Done | Outcome::Partial)
                    .then_some(&self.destination);
                Notification::show(
                    connection,
                    &outcome.summary(self.operation),
                    &self.name,
                    action.is_some(),
                )
                .await
                .ok()
                .flatten()
                .zip(action)
            } else {
                None
            }
        } else {
            None
        };
        self.submitted.store(true, Ordering::Release);
        if let Some((notice, destination)) = notice
            && notice.open_requested().await
        {
            let _ = self
                .actions
                .try_send(Action::OpenFolder(destination.clone()));
        }
    }
}

async fn session() -> Option<Connection> {
    if cfg!(target_os = "macos") {
        return None;
    }
    let builder = zbus::connection::Builder::session()
        .ok()?
        .method_timeout(CALL_TIMEOUT);
    race(async { builder.build().await.ok() }, async {
        Timer::after(CALL_TIMEOUT).await;
        None
    })
    .await
}

async fn owner(connection: &Connection, name: &str) -> zbus::Result<OwnedUniqueName> {
    let name = zbus::names::BusName::try_from(name)?;
    Ok(DBusProxy::new(connection)
        .await?
        .get_name_owner(name)
        .await?)
}

struct View<'a> {
    connection: &'a Connection,
    owner: OwnedUniqueName,
    path: OwnedObjectPath,
    signals: MessageStream,
}

impl<'a> View<'a> {
    async fn open(connection: &'a Connection, mut initial: Properties) -> zbus::Result<Self> {
        let owner = owner(connection, JOB_SERVER).await?;
        // Listen before requesting the view, and accept signals only from
        // that same bus owner and the returned object path.
        let signals = signals(connection, &owner, JOB_IFACE, None).await?;
        initial.insert("immediate", Value::from(true));
        initial.insert("transient", Value::from(true));
        let reply = connection
            .call_method(
                Some(owner.as_str()),
                JOB_SERVER_PATH,
                Some(JOB_SERVER_IFACE),
                "requestView",
                &(crate::APP_ID, 1i32, &initial),
            )
            .await?;
        let path: OwnedObjectPath = reply.body().deserialize()?;
        let view = Self {
            connection,
            owner,
            path,
            signals,
        };
        view.send_update(initial).await;
        Ok(view)
    }

    fn call(&self, member: &'static str) -> zbus::Result<zbus::message::Builder<'_>> {
        Message::method_call(self.path.as_ref(), member)?
            .with_flags(Flags::NoReplyExpected)?
            .destination(self.owner.as_ref())?
            .interface(JOB_IFACE)
    }

    async fn send_update(&self, properties: Properties) {
        if let Ok(message) = self
            .call("update")
            .and_then(|builder| builder.build(&(properties,)))
        {
            let _ = self.connection.send(&message).await;
        }
    }

    async fn terminate(self, outcome: Outcome) -> bool {
        if owner(self.connection, JOB_SERVER).await.as_ref().ok() != Some(&self.owner) {
            return false;
        }
        let (code, text) = outcome.job_error();
        let Ok(message) = self
            .call("terminate")
            .and_then(|builder| builder.build(&(code, text, Properties::new())))
        else {
            return false;
        };
        self.connection.send(&message).await.is_ok()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ViewSignal {
    Cancel,
    Update,
}

fn view_signal(message: &Message, owner: &str, path: &str) -> Option<ViewSignal> {
    let header = message.header();
    if header.path()?.as_str() != path || header.sender()?.as_str() != owner {
        return None;
    }
    match header.member()?.as_str() {
        "cancelRequested" => Some(ViewSignal::Cancel),
        "updateRequested" => Some(ViewSignal::Update),
        _ => None,
    }
}

async fn signals(
    connection: &Connection,
    owner: &OwnedUniqueName,
    interface: &str,
    path: Option<&str>,
) -> zbus::Result<MessageStream> {
    let mut rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(owner.as_str())?
        .interface(interface)?;
    if let Some(path) = path {
        rule = rule.path(path)?;
    }
    MessageStream::for_match_rule(rule.build(), connection, Some(32)).await
}

struct Notification {
    id: u32,
    events: MessageStream,
}

impl Notification {
    async fn show(
        connection: &Connection,
        summary: &str,
        body: &str,
        open: bool,
    ) -> zbus::Result<Option<Self>> {
        let capabilities = connection
            .call_method(
                Some(NOTICE_BUS),
                NOTICE_PATH,
                Some(NOTICE_BUS),
                "GetCapabilities",
                &(),
            )
            .await?;
        let caps: Vec<String> = capabilities.body().deserialize()?;
        let owner = owner(connection, NOTICE_BUS).await?;
        let open = open && caps.iter().any(|cap| cap == "actions");
        let events = if open {
            Some(signals(connection, &owner, NOTICE_BUS, Some(NOTICE_PATH)).await?)
        } else {
            None
        };
        let body = if caps.iter().any(|cap| cap == "body-markup") {
            escape(body)
        } else {
            body.to_owned()
        };
        let actions: &[&str] = if open {
            &[OPEN_ACTION, "Show in folder"]
        } else {
            &[]
        };
        let hints = HashMap::from([("desktop-entry", Value::from(crate::APP_ID))]);
        let reply = connection
            .call_method(
                Some(owner.as_str()),
                NOTICE_PATH,
                Some(NOTICE_BUS),
                "Notify",
                &(
                    "xxtract",
                    0u32,
                    "package-x-generic",
                    summary,
                    body.as_str(),
                    actions,
                    hints,
                    -1i32,
                ),
            )
            .await?;
        let id: u32 = reply.body().deserialize()?;
        Ok(events.map(|events| Self { id, events }))
    }

    async fn open_requested(mut self) -> bool {
        while let Some(Ok(event)) = self.events.next().await {
            let header = event.header();
            let Some(member) = header.member() else {
                continue;
            };
            match member.as_str() {
                "ActionInvoked" => {
                    if let Ok((id, action)) = event.body().deserialize::<(u32, String)>()
                        && id == self.id
                        && action == OPEN_ACTION
                    {
                        return true;
                    }
                }
                "NotificationClosed" => {
                    if let Ok((id, _)) = event.body().deserialize::<(u32, u32)>()
                        && id == self.id
                    {
                        return false;
                    }
                }
                _ => {}
            }
        }
        false
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    #[test]
    fn plasma_progress_preserves_byte_paths_and_unknown_totals() {
        let path = Path::new(OsStr::from_bytes(b"/tmp/archive-\xff"));
        let progress = Progress {
            counts: ProgressCounts {
                bytes_done: 4,
                entries_done: 12,
                entries_total: Some(25),
                ..Default::default()
            },
            ..Default::default()
        };
        let map = progress.properties("Extracting bundle", path);
        assert_eq!(map["destUrl"], Value::from("file:///tmp/archive-%FF"));
        assert_eq!(map["processedBytes"], Value::from(4u64));
        assert_eq!(map["totalItems"], Value::from(25u64));
        assert_eq!(map["percent"], Value::from(48u32));
        assert!(!map.contains_key("totalBytes"));
        assert!(!map.contains_key("speed"));
        let progress = Progress {
            counts: ProgressCounts {
                bytes_done: 17,
                bytes_total: Some(7),
                ..progress.counts
            },
            ..progress
        };
        assert_eq!(
            progress.properties("Title", path)["percent"],
            Value::from(100u32)
        );
        assert_eq!(escape("a<&>b"), "a&lt;&amp;&gt;b");
        assert!(
            !Progress::default()
                .properties("Unknown", path)
                .contains_key("percent")
        );
    }

    #[test]
    fn only_the_owner_of_this_view_can_cancel_it() {
        let cancel = |sender, path| {
            Message::signal(path, JOB_IFACE, "cancelRequested")
                .unwrap()
                .sender(sender)
                .unwrap()
                .build(&())
                .unwrap()
        };
        let own_path = "/jobs/one";
        let owner = ":1.10";
        assert_eq!(
            view_signal(&cancel(owner, own_path), owner, own_path),
            Some(ViewSignal::Cancel)
        );
        assert_eq!(
            view_signal(&cancel(owner, "/jobs/two"), owner, own_path),
            None
        );
        assert_eq!(
            view_signal(&cancel(":1.11", own_path), owner, own_path),
            None
        );
    }
}
