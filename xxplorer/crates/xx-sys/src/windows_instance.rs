//! WIN-S01 versioned activation and Locations on a per-logon local pipe.

use async_channel::{Receiver, Sender, TrySendError};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use xx_core::{path_codec, windows_path::validate_persisted_path};
use xx_winapi::instance_pipe::{Endpoint, Listener};

pub use xx_winapi::instance_pipe::Service;

const VERSION: u8 = 1;
const WINDOW_LIMIT: usize = 128;
const PATH_LIMIT: usize = 64;
const MAX_TOKEN_BYTES: usize = xx_winapi::instance_pipe::MAX_FRAME - 16 * 1024;
pub const MAX_REPORTED_SELECTION: usize = PATH_LIMIT;
const TIMEOUT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenTarget {
    Current,
    Tab,
    Window,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenRequest {
    pub target: OpenTarget,
    pub paths: Vec<PathBuf>,
    pub select: bool,
    pub disk_usage: Option<DiskUsageStartup>,
}

/// Options that must survive forwarding an xxdu launch to the current process.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiskUsageStartup {
    pub import: bool,
    pub apparent: bool,
    pub one_filesystem: Option<bool>,
    pub exclude: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskUsageState {
    Scanning,
    Done,
    Cancelled,
    Cached,
    Imported,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiskUsageLocation {
    pub state: DiskUsageState,
    pub allocated: u64,
    pub apparent: bool,
    pub tiles: usize,
    pub zoom: PathBuf,
}

/// One visible pane from the view layer. Paths are encoded only when a client queries them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Location {
    pub window: u64,
    pub pane: u8,
    pub folder: PathBuf,
    pub items: usize,
    pub loading: bool,
    pub selected: Vec<PathBuf>,
    pub disk_usage: Option<DiskUsageLocation>,
}

#[derive(Clone, Default)]
pub struct Locations(Arc<Mutex<BTreeMap<u64, Vec<Location>>>>);

impl Locations {
    /// Replace all reported panes for one window in one publication.
    pub fn publish(&self, window: u64, mut panes: Vec<Location>) {
        for location in &mut panes {
            location.window = window;
        }
        let mut stored = self.0.lock().unwrap_or_else(|e| e.into_inner());
        stored.insert(window, panes);
    }

    pub fn remove(&self, window: u64) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&window);
    }

    fn report(&self) -> io::Result<Vec<WireLocation>> {
        let stored = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut panes = Vec::new();
        let mut token_bytes = 0;
        for value in stored.values().flatten() {
            if panes.len() == WINDOW_LIMIT {
                return Err(invalid("Too many activation panes to report"));
            }
            let pane = WireLocation::from_native(value)?;
            token_bytes += pane.folder.len()
                + pane.selected.iter().map(String::len).sum::<usize>()
                + pane.disk_usage.as_ref().map_or(0, |du| du.zoom.len());
            if token_bytes > MAX_TOKEN_BYTES {
                return Err(invalid(
                    "Locations snapshot exceeds the activation frame limit",
                ));
            }
            panes.push(pane);
        }
        Ok(panes)
    }
}

pub struct Instance {
    endpoint: Endpoint,
    service: Service,
}

pub enum Launch {
    Primary(Primary),
    Forwarded,
}

pub struct Primary {
    receiver: Receiver<OpenRequest>,
    locations: Locations,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Instance {
    pub fn current(service: Service) -> io::Result<Self> {
        Ok(Self {
            endpoint: Endpoint::current(service)?,
            service,
        })
    }

    pub fn isolated(service: Service, key: u64) -> io::Result<Self> {
        Ok(Self {
            endpoint: Endpoint::isolated(service, key)?,
            service,
        })
    }

    /// Atomically claim the pipe name or forward to the live instance. Access or protocol
    /// failures are returned to the caller, never treated as permission to launch a duplicate.
    pub fn launch(&self, request: &OpenRequest) -> io::Result<Launch> {
        check_startup(self.service, request)?;
        let wire = WireOpen::from_native(request)?;
        let listener = match self.endpoint.reserve()? {
            Some(listener) => listener,
            None => match self.exchange(WireRequest::Open(wire), true)? {
                WireResponse::Accepted => return Ok(Launch::Forwarded),
                _ => return Err(invalid("Unexpected reply to activation")),
            },
        };
        Ok(Launch::Primary(Primary::start(listener, self.service)?))
    }

    pub fn locations(&self) -> io::Result<Vec<Location>> {
        match self.exchange(WireRequest::Locations, false)? {
            WireResponse::Locations { panes } if panes.len() <= WINDOW_LIMIT => {
                panes.into_iter().map(WireLocation::into_native).collect()
            }
            _ => Err(invalid("Unexpected Locations reply")),
        }
    }

    fn exchange(&self, command: WireRequest, foreground: bool) -> io::Result<WireResponse> {
        let data = serde_json::to_vec(&Request {
            version: VERSION,
            command,
        })
        .map_err(invalid_json)?;
        let answer = self.endpoint.request(&data, TIMEOUT, foreground)?;
        let response: Response = serde_json::from_slice(&answer).map_err(invalid_json)?;
        if response.version != VERSION {
            return Err(invalid("Unknown activation reply version"));
        }
        match response.reply {
            WireResponse::Rejected { reason } => Err(io::Error::other(reason)),
            reply => Ok(reply),
        }
    }
}

impl Primary {
    fn start(mut listener: Listener, service: Service) -> io::Result<Self> {
        let (sender, receiver) = async_channel::bounded(32);
        let locations = Locations::default();
        let snapshot = locations.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let worker = thread::Builder::new()
            .name("windows-activation".into())
            .spawn(move || {
                while !done.load(Ordering::Acquire) {
                    let _ = listener.serve_next(POLL, TIMEOUT, |request| {
                        serve(request, &sender, &snapshot, service)
                    });
                }
            })?;
        Ok(Self {
            receiver,
            locations,
            stop,
            worker: Some(worker),
        })
    }

    pub fn requests(&self) -> Receiver<OpenRequest> {
        self.receiver.clone()
    }
    pub fn locations(&self) -> Locations {
        self.locations.clone()
    }
}

impl Drop for Primary {
    fn drop(&mut self) {
        self.receiver.close();
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn serve(
    data: &[u8],
    open: &Sender<OpenRequest>,
    snapshot: &Locations,
    service: Service,
) -> io::Result<Vec<u8>> {
    let reply = match dispatch(data, open, snapshot, service) {
        Ok(reply) => reply,
        Err(error) => WireResponse::Rejected {
            reason: error.to_string(),
        },
    };
    let bytes = serde_json::to_vec(&Response {
        version: VERSION,
        reply,
    })
    .map_err(invalid_json)?;
    if bytes.len() <= xx_winapi::instance_pipe::MAX_FRAME {
        Ok(bytes)
    } else {
        serde_json::to_vec(&Response {
            version: VERSION,
            reply: WireResponse::Rejected {
                reason: "Locations snapshot exceeds the activation frame limit".into(),
            },
        })
        .map_err(invalid_json)
    }
}

fn dispatch(
    data: &[u8],
    open: &Sender<OpenRequest>,
    snapshot: &Locations,
    service: Service,
) -> io::Result<WireResponse> {
    let request: Request = serde_json::from_slice(data).map_err(invalid_json)?;
    if request.version != VERSION {
        return Err(invalid("Unknown activation request version"));
    }
    match request.command {
        WireRequest::Open(request) => {
            let request = request.into_native()?;
            check_startup(service, &request)?;
            open.try_send(request).map_err(|error| match error {
                TrySendError::Full(_) => {
                    io::Error::new(io::ErrorKind::WouldBlock, "Activation queue is full")
                }
                TrySendError::Closed(_) => {
                    io::Error::new(io::ErrorKind::BrokenPipe, "Activation is closing")
                }
            })?;
            Ok(WireResponse::Accepted)
        }
        WireRequest::Locations => Ok(WireResponse::Locations {
            panes: snapshot.report()?,
        }),
    }
}

fn check_startup(service: Service, request: &OpenRequest) -> io::Result<()> {
    if let Some(du) = &request.disk_usage
        && (service != Service::DiskUsage
            || request.paths.len() != 1
            || request.target != OpenTarget::Window
            || request.select
            || du.exclude.len() > 128
            || du.exclude.iter().any(|pattern| pattern.len() > 4096))
    {
        return Err(invalid("Invalid Disk Usage activation"));
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u8,
    command: WireRequest,
}

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "kind",
    content = "body",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum WireRequest {
    Open(WireOpen),
    Locations,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Response {
    version: u8,
    reply: WireResponse,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum WireResponse {
    Accepted,
    Locations { panes: Vec<WireLocation> },
    Rejected { reason: String },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WireOpen {
    target: OpenTarget,
    paths: Vec<String>,
    select: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    disk_usage: Option<DiskUsageStartup>,
}

impl WireOpen {
    fn from_native(value: &OpenRequest) -> io::Result<Self> {
        if value.paths.is_empty() {
            return Err(invalid("Activation requires at least one path"));
        }
        Ok(Self {
            target: value.target,
            paths: encode_paths(&value.paths)?,
            select: value.select,
            disk_usage: value.disk_usage.clone(),
        })
    }

    fn into_native(self) -> io::Result<OpenRequest> {
        if self.paths.is_empty() {
            return Err(invalid("Activation requires at least one path"));
        }
        Ok(OpenRequest {
            target: self.target,
            paths: decode_paths(&self.paths)?,
            select: self.select,
            disk_usage: self.disk_usage,
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WireLocation {
    window: u64,
    pane: u8,
    folder: String,
    items: usize,
    loading: bool,
    selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    disk_usage: Option<WireDiskUsageLocation>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WireDiskUsageLocation {
    state: DiskUsageState,
    allocated: u64,
    apparent: bool,
    tiles: usize,
    zoom: String,
}

impl WireLocation {
    fn from_native(value: &Location) -> io::Result<Self> {
        let imported = value
            .disk_usage
            .as_ref()
            .is_some_and(|du| du.state == DiskUsageState::Imported);
        if value.selected.len() > PATH_LIMIT {
            return Err(invalid("Too many selected items to report"));
        }
        let encode = |path: &Path| {
            // An imported report can describe another machine or platform. Its
            // paths are display data only, never valid Open request arguments.
            if imported {
                path_codec::encode_text(path.as_os_str()).map_err(io::Error::other)
            } else {
                encode(path)
            }
        };
        Ok(Self {
            window: value.window,
            pane: value.pane,
            folder: encode(&value.folder)?,
            items: value.items,
            loading: value.loading,
            selected: value
                .selected
                .iter()
                .map(|path| encode(path))
                .collect::<io::Result<_>>()?,
            disk_usage: value
                .disk_usage
                .as_ref()
                .map(|du| {
                    Ok::<_, io::Error>(WireDiskUsageLocation {
                        state: du.state,
                        allocated: du.allocated,
                        apparent: du.apparent,
                        tiles: du.tiles,
                        zoom: encode(&du.zoom)?,
                    })
                })
                .transpose()?,
        })
    }

    fn into_native(self) -> io::Result<Location> {
        let imported = self
            .disk_usage
            .as_ref()
            .is_some_and(|du| du.state == DiskUsageState::Imported);
        if self.selected.len() > PATH_LIMIT {
            return Err(invalid("Too many selected items reported"));
        }
        let decode = |token: &str| {
            if imported {
                path_codec::decode_text(token)
                    .map(PathBuf::from)
                    .map_err(io::Error::other)
            } else {
                decode(token)
            }
        };
        Ok(Location {
            window: self.window,
            pane: self.pane,
            folder: decode(&self.folder)?,
            items: self.items,
            loading: self.loading,
            selected: self
                .selected
                .iter()
                .map(|token| decode(token))
                .collect::<io::Result<_>>()?,
            disk_usage: self
                .disk_usage
                .map(|du| {
                    Ok::<_, io::Error>(DiskUsageLocation {
                        state: du.state,
                        allocated: du.allocated,
                        apparent: du.apparent,
                        tiles: du.tiles,
                        zoom: decode(&du.zoom)?,
                    })
                })
                .transpose()?,
        })
    }
}

fn encode_paths(paths: &[PathBuf]) -> io::Result<Vec<String>> {
    if paths.len() > PATH_LIMIT {
        return Err(invalid("Too many paths in activation message"));
    }
    let mut size = 0;
    paths
        .iter()
        .map(|p| {
            let token = encode(p)?;
            size += token.len();
            if size > MAX_TOKEN_BYTES {
                Err(invalid("Paths exceed the activation frame limit"))
            } else {
                Ok(token)
            }
        })
        .collect()
}

fn decode_paths(paths: &[String]) -> io::Result<Vec<PathBuf>> {
    if paths.len() > PATH_LIMIT {
        return Err(invalid("Too many paths in activation message"));
    }
    paths.iter().map(|p| decode(p)).collect()
}

fn encode(path: &Path) -> io::Result<String> {
    validate_persisted_path(path)?;
    path_codec::encode_text(path.as_os_str()).map_err(io::Error::other)
}

fn decode(token: &str) -> io::Result<PathBuf> {
    let path = PathBuf::from(path_codec::decode_text(token).map_err(io::Error::other)?);
    validate_persisted_path(&path)?;
    Ok(path)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn invalid_json(error: serde_json::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}
