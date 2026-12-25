//! One xxplorer (and one xxdu) per sign-in on Windows: what the session bus does elsewhere. The
//! first one listens on a pipe only its own sign-in can open; a second hands over what it was
//! asked to do and ends. `Locations` is answered too, for tests and scripts.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use async_channel::Sender;
use serde::{Deserialize, Serialize};
use xx_core::path_codec;
use xx_core::windows_path::validate_persisted_path;
pub use xx_winapi::instance_pipe::Service;
use xx_winapi::instance_pipe::{Endpoint, Listener};

use crate::dbus::{DiskUsageOverrides, DiskUsageScan, LocationsSnapshot, OpenTarget, Request};

const VERSION: u8 = 2;
const TIMEOUT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(100);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Call {
    version: u8,
    ask: Vec<Ask>,
}

/// Paths are encoded, so that any name Windows allows arrives as it was.
#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Ask {
    Open {
        paths: Vec<String>,
        select: bool,
        target: Target,
    },
    Connect {
        address: String,
    },
    Download {
        links: Vec<String>,
        folder: Option<String>,
    },
    DiskUsage {
        path: String,
        apparent: bool,
        one_filesystem: Option<bool>,
        exclude: Vec<String>,
    },
    Locations {},
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Target {
    Current,
    Tab,
    Window,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Answer {
    Accepted {},
    Locations { lines: Vec<String> },
    Refused { why: String },
}

fn invalid(why: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

fn encode(path: &Path) -> io::Result<String> {
    validate_persisted_path(path)?;
    path_codec::encode_text(path.as_os_str()).map_err(io::Error::other)
}

/// Whoever sent it, it names a place on a drive or share, not a device or stream.
fn decode(text: &str) -> io::Result<PathBuf> {
    let path = PathBuf::from(path_codec::decode_text(text).map_err(invalid)?);
    validate_persisted_path(&path)?;
    Ok(path)
}

impl Ask {
    fn from_request(request: &Request) -> io::Result<Self> {
        Ok(match request {
            Request::Open {
                paths,
                select,
                target,
                ..
            } => Self::Open {
                paths: paths.iter().map(|p| encode(p)).collect::<io::Result<_>>()?,
                select: *select,
                target: match target {
                    OpenTarget::Current => Target::Current,
                    OpenTarget::Tab => Target::Tab,
                    OpenTarget::Window => Target::Window,
                },
            },
            Request::Connect { address, .. } => Self::Connect {
                address: address.clone(),
            },
            Request::Download { links, folder, .. } => Self::Download {
                links: links.clone(),
                folder: folder.as_deref().map(encode).transpose()?,
            },
            Request::Properties { .. } => return Err(invalid("Properties aren't handed over")),
        })
    }

    fn into_request(self) -> io::Result<Request> {
        Ok(match self {
            Self::Open {
                paths,
                select,
                target,
            } => Request::Open {
                paths: paths.iter().map(|p| decode(p)).collect::<io::Result<_>>()?,
                select,
                target: match target {
                    Target::Current => OpenTarget::Current,
                    Target::Tab => OpenTarget::Tab,
                    Target::Window => OpenTarget::Window,
                },
                activation_token: None,
            },
            Self::Connect { address } if crate::dbus::is_server_address(&address) => {
                Request::Connect {
                    address,
                    activation_token: None,
                }
            }
            Self::Download { links, folder } => Request::Download {
                links,
                folder: folder.as_deref().map(decode).transpose()?,
                activation_token: None,
            },
            _ => return Err(invalid("Not something xxplorer does")),
        })
    }

    fn into_scan(self) -> io::Result<DiskUsageScan> {
        let Self::DiskUsage {
            path,
            apparent,
            one_filesystem,
            exclude,
        } = self
        else {
            return Err(invalid("Not something xxdu does"));
        };
        Ok(DiskUsageScan {
            path: decode(&path)?,
            overrides: DiskUsageOverrides {
                apparent,
                one_filesystem,
                exclude,
            },
        })
    }
}

/// The first instance's side; dropping it lets another process be the first.
pub struct Running {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Which pipe: this sign-in's, or one of its own for a test.
pub struct Instance(Endpoint);

impl Instance {
    pub fn xxplorer() -> io::Result<Self> {
        Self::of(Service::Browser)
    }

    pub fn xxdu() -> io::Result<Self> {
        Self::of(Service::DiskUsage)
    }

    fn of(service: Service) -> io::Result<Self> {
        match std::env::var("XXPLORER_WINDOWS_TEST_PIPE") {
            Ok(key) => Endpoint::isolated(service, key.parse().map_err(invalid)?),
            Err(_) => Endpoint::current(service),
        }
        .map(Self)
    }

    pub fn for_test(service: Service, key: u64) -> io::Result<Self> {
        Endpoint::isolated(service, key).map(Self)
    }

    /// Be the first xxplorer, sending what later ones are asked to `tx`; or `None`, with
    /// `requests` handed to the one that is running.
    pub fn launch(
        &self,
        requests: &[&Request],
        tx: Sender<Request>,
        locations: LocationsSnapshot,
    ) -> io::Result<Option<Running>> {
        let ask = (requests.iter())
            .map(|request| Ask::from_request(request))
            .collect::<io::Result<_>>()?;
        self.start(ask, locations, move |ask| {
            tx.try_send(ask.into_request()?).map_err(io::Error::other)
        })
    }

    /// [`Self::launch`] for xxdu.
    pub fn launch_disk_usage(
        &self,
        path: &Path,
        overrides: &DiskUsageOverrides,
        tx: Sender<DiskUsageScan>,
        locations: LocationsSnapshot,
    ) -> io::Result<Option<Running>> {
        let ask = Ask::DiskUsage {
            path: encode(path)?,
            apparent: overrides.apparent,
            one_filesystem: overrides.one_filesystem,
            exclude: overrides.exclude.clone(),
        };
        self.start(vec![ask], locations, move |ask| {
            tx.try_send(ask.into_scan()?).map_err(io::Error::other)
        })
    }

    /// What each window of the running one shows ([`LocationsSnapshot`]).
    pub fn locations(&self) -> io::Result<Vec<String>> {
        match self.call(vec![Ask::Locations {}], false)? {
            Answer::Locations { lines } => Ok(lines),
            _ => Err(invalid("Unexpected answer")),
        }
    }

    fn start(
        &self,
        ask: Vec<Ask>,
        locations: LocationsSnapshot,
        deliver: impl Fn(Ask) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Option<Running>> {
        let Some(listener) = self.0.reserve()? else {
            return match self.call(ask, true)? {
                Answer::Accepted {} => Ok(None),
                _ => Err(invalid("Unexpected answer")),
            };
        };
        Running::start(listener, locations, deliver).map(Some)
    }

    fn call(&self, ask: Vec<Ask>, foreground: bool) -> io::Result<Answer> {
        let call = Call {
            version: VERSION,
            ask,
        };
        let sent = serde_json::to_vec(&call).map_err(invalid)?;
        let answer = self.0.request(&sent, TIMEOUT, foreground)?;
        match serde_json::from_slice(&answer).map_err(invalid)? {
            Answer::Refused { why } => Err(io::Error::other(why)),
            answer => Ok(answer),
        }
    }
}

impl Running {
    fn start(
        mut listener: Listener,
        locations: LocationsSnapshot,
        deliver: impl Fn(Ask) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let worker = thread::Builder::new()
            .name("single-instance".into())
            .spawn(move || {
                while !done.load(Ordering::Acquire) {
                    let _ = listener.serve_next(POLL, TIMEOUT, |sent| {
                        let answer = answer(sent, &locations, &deliver)
                            .unwrap_or_else(|e| Answer::Refused { why: e.to_string() });
                        serde_json::to_vec(&answer).map_err(invalid)
                    });
                }
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

fn answer(
    sent: &[u8],
    locations: &LocationsSnapshot,
    deliver: &impl Fn(Ask) -> io::Result<()>,
) -> io::Result<Answer> {
    let call: Call = serde_json::from_slice(sent).map_err(invalid)?;
    if call.version != VERSION {
        return Err(invalid("Another version of xxplorer is running"));
    }
    for ask in call.ask {
        if matches!(ask, Ask::Locations {}) {
            let lines = locations.lock().unwrap_or_else(|e| e.into_inner()).clone();
            return Ok(Answer::Locations { lines });
        }
        deliver(ask)?;
    }
    Ok(Answer::Accepted {})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    fn key() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
    }

    #[test]
    fn a_second_start_hands_everything_over() {
        let pipe = Instance::for_test(Service::Browser, key()).unwrap();
        let odd = PathBuf::from(r"\\?\C:\folder").join(OsString::from_wide(&[0xd800, 46, 32]));
        let requests = [
            Request::Open {
                paths: vec![odd, r"C:\Users".into()],
                select: true,
                target: OpenTarget::Tab,
                activation_token: None,
            },
            Request::Connect {
                address: "smb://nas/share".into(),
                activation_token: None,
            },
            Request::Download {
                links: vec!["https://example.org/a.iso".into()],
                folder: Some(r"D:\in".into()),
                activation_token: None,
            },
        ];
        let sent: Vec<&Request> = requests.iter().collect();
        let (tx, rx) = async_channel::unbounded();
        let lines: LocationsSnapshot = Arc::default();
        let first = pipe.launch(&sent, tx.clone(), lines.clone()).unwrap();
        assert!(first.is_some() && rx.is_empty());
        assert!(
            pipe.launch(&sent, tx.clone(), Arc::default())
                .unwrap()
                .is_none()
        );
        for request in &requests {
            assert_eq!(rx.try_recv().as_ref(), Ok(request));
        }
        lines.lock().unwrap().push("C:\\\t3".into());
        assert_eq!(pipe.locations().unwrap(), ["C:\\\t3"]);
        // Its place is free once it ends.
        drop(first);
        assert!(pipe.launch(&sent, tx, lines).unwrap().is_some());
    }

    #[test]
    fn nothing_odd_is_done_for_another_process() {
        let ask = |json: serde_json::Value| {
            let sent = serde_json::to_vec(&json).unwrap();
            answer(&sent, &Arc::default(), &|ask| ask.into_request().map(drop))
        };
        let open = |path: &str| {
            let path = path_codec::encode_text(path.as_ref()).unwrap();
            ask(serde_json::json!({"version": 2, "ask": [
                {"kind": "open", "paths": [path], "select": false, "target": "tab"}
            ]}))
        };
        assert!(open(r"C:\a").is_ok());
        assert!(open("a").is_err() && open(r"\\.\PhysicalDrive0").is_err());
        assert!(open(r"C:\a:stream").is_err() && open(r"C:\a\..\b").is_err());
        for wrong in [
            serde_json::json!({"version": 1, "ask": []}),
            serde_json::json!({"version": 2, "ask": [{"kind": "delete"}]}),
            serde_json::json!({"version": 2, "ask": [{"kind": "connect", "address": "C:\\"}]}),
        ] {
            assert!(ask(wrong).is_err());
        }
    }

    #[test]
    fn xxdu_has_a_pipe_of_its_own() {
        let key = key();
        let pipe = Instance::for_test(Service::DiskUsage, key).unwrap();
        let (other, _) = async_channel::unbounded();
        let _xxplorer = Instance::for_test(Service::Browser, key)
            .unwrap()
            .launch(&[], other, Arc::default())
            .unwrap()
            .unwrap();
        let overrides = DiskUsageOverrides {
            apparent: true,
            one_filesystem: Some(false),
            exclude: vec!["*.tmp".into()],
        };
        let (tx, rx) = async_channel::unbounded();
        let launch = |tx| pipe.launch_disk_usage(r"C:\".as_ref(), &overrides, tx, Arc::default());
        let first = launch(tx.clone()).unwrap();
        assert!(first.is_some());
        assert!(launch(tx).unwrap().is_none());
        let scan = rx.try_recv().unwrap();
        assert_eq!(scan.path, Path::new(r"C:\"));
        assert_eq!(scan.overrides, overrides);
    }
}
