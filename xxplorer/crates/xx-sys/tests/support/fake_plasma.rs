//! A stand-in for plasmashell's job tracker (`org.kde.JobViewServerV2` handing out
//! `org.kde.JobViewV3` views) and notification server, for private buses only. Every call is
//! logged as one line; `script` makes each new view emit its request signals on a timer, as
//! the tray's buttons would. Used by `tests/jobview_fake.rs` and `examples/fake_plasma.rs`.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{ObjectServer, interface};

pub type Log = Arc<Mutex<Vec<String>>>;

#[derive(Clone, Default)]
pub struct Options {
    pub jobs: bool,
    pub notifications: bool,
    /// Immediately press the first button on a desktop notification.
    pub invoke_notification_action: bool,
    /// Signals each new view emits: (delay after the view is created, signal name).
    pub script: Vec<(Duration, String)>,
    /// Also append every line here (for shell scripts).
    pub log_file: Option<PathBuf>,
}

pub struct FakePlasma {
    pub conn: Connection,
    pub log: Log,
}

impl FakePlasma {
    pub fn lines(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    pub fn count(&self, prefix: &str) -> usize {
        self.lines()
            .iter()
            .filter(|l| l.starts_with(prefix))
            .count()
    }
}

#[derive(Clone)]
struct Recorder {
    log: Log,
    file: Option<PathBuf>,
}

impl Recorder {
    fn record(&self, line: String) {
        if let Some(path) = &self.file
            && let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
        {
            let _ = writeln!(file, "{line}");
        }
        self.log.lock().unwrap().push(line);
    }
}

pub fn start(builder: Builder<'_>, options: Options) -> zbus::Result<FakePlasma> {
    let log = Log::default();
    let recorder = Recorder {
        log: log.clone(),
        file: options.log_file.clone(),
    };
    let mut builder = builder;
    if options.jobs {
        builder = builder.name("org.kde.JobViewServer")?.serve_at(
            "/JobViewServer",
            Server {
                recorder: recorder.clone(),
                next: Arc::new(AtomicU32::new(1)),
                script: options.script.clone(),
            },
        )?;
    }
    if options.notifications {
        builder = builder.name("org.freedesktop.Notifications")?.serve_at(
            "/org/freedesktop/Notifications",
            Notifications {
                recorder,
                next: AtomicU32::new(1),
                invoke_action: options.invoke_notification_action,
            },
        )?;
    }
    Ok(FakePlasma {
        conn: builder.build()?,
        log,
    })
}

struct Server {
    recorder: Recorder,
    next: Arc<AtomicU32>,
    script: Vec<(Duration, String)>,
}

#[interface(name = "org.kde.JobViewServerV2")]
impl Server {
    #[zbus(name = "requestView")]
    async fn request_view(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(connection)] conn: &zbus::Connection,
        desktop_entry: String,
        capabilities: i32,
        _hints: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let path = format!("/org/kde/notificationmanager/jobs/JobView_{n}");
        server
            .at(
                path.as_str(),
                View {
                    recorder: self.recorder.clone(),
                    path: path.clone(),
                },
            )
            .await?;
        self.recorder
            .record(format!("requestView {path} {desktop_entry} {capabilities}"));
        if !self.script.is_empty() {
            let conn = Connection::from(conn.clone());
            let script = self.script.clone();
            let recorder = self.recorder.clone();
            let at = path.clone();
            std::thread::spawn(move || {
                for (delay, signal) in script {
                    std::thread::sleep(delay);
                    let sent = conn.emit_signal(
                        None::<&str>,
                        at.as_str(),
                        "org.kde.JobViewV3",
                        signal.as_str(),
                        &(),
                    );
                    recorder.record(format!("emit {at} {signal} {}", sent.is_ok()));
                }
            });
        }
        OwnedObjectPath::try_from(path).map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }
}

struct View {
    recorder: Recorder,
    path: String,
}

#[interface(name = "org.kde.JobViewV3")]
impl View {
    #[zbus(name = "update")]
    fn update(&self, properties: HashMap<String, OwnedValue>) {
        let sorted: BTreeMap<_, _> = properties.iter().collect();
        let fields: Vec<String> = sorted
            .iter()
            .map(|(k, v)| {
                let v: &zbus::zvariant::Value<'_> = v;
                format!("{k}={v}")
            })
            .collect();
        self.recorder
            .record(format!("update {} {}", self.path, fields.join(" ")));
    }

    #[zbus(name = "terminate")]
    fn terminate(&self, code: u32, message: String, _hints: HashMap<String, OwnedValue>) {
        self.recorder
            .record(format!("terminate {} {code} {message}", self.path));
    }
}

struct Notifications {
    recorder: Recorder,
    next: AtomicU32,
    invoke_action: bool,
}

#[interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[zbus(name = "GetCapabilities")]
    fn get_capabilities(&self) -> Vec<String> {
        vec!["body".into(), "body-markup".into()]
    }

    #[zbus(name = "Notify")]
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        app_name: String,
        _replaces: u32,
        icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        _timeout: i32,
    ) -> u32 {
        let entry = hints
            .get("desktop-entry")
            .and_then(|v| String::try_from(v.clone()).ok())
            .unwrap_or_default();
        self.recorder.record(format!(
            "notify {summary} | {body} | {icon} | {app_name} | {entry}"
        ));
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        if !actions.is_empty() {
            self.recorder
                .record(format!("actions {id} {}", actions.join(" | ")));
        }
        if self.invoke_action
            && let Some(action) = actions.first()
        {
            let _ = emitter
                .emit(
                    "org.freedesktop.Notifications",
                    "ActionInvoked",
                    &(id, action.as_str()),
                )
                .await;
        }
        id
    }
}
