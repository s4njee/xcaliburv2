//! xq remains authoritative for queue membership, order, and slots.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TrySendError, sync_channel};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use xdis_store::{JobRow, Store};
use xq::ledger::{Group, Job};
use xq::paths::Paths;
use xq::proto::{self, Request, Response};

const REFRESH: Duration = Duration::from_secs(2);
const IO_LIMIT: Duration = Duration::from_secs(2);

pub struct Queue {
    paths: Paths,
    start: bool,
}

pub struct Snapshot {
    pub socket: PathBuf,
    requested: BTreeSet<i64>,
    jobs: BTreeMap<i64, Job>,
    pub groups: BTreeMap<String, Group>,
    pub live_groups: Option<BTreeSet<String>>,
}

impl Snapshot {
    pub fn covers(&self, job: &JobRow) -> bool {
        job.xq_socket.as_ref().is_none_or(|p| *p == self.socket)
            && job.xq_id.is_some_and(|id| self.requested.contains(&id))
    }

    pub fn job(&self, job: &JobRow) -> Option<&Job> {
        self.covers(job).then_some(())?;
        self.jobs.get(&job.xq_id?)
    }
}

#[derive(Serialize, Deserialize)]
struct Submission {
    socket: Vec<u8>,
    request: Request,
}

impl Queue {
    pub fn new(start: bool) -> Result<Self> {
        let mut paths = Paths::new().map_err(anyhow::Error::msg)?;
        paths.socket = std::path::absolute(paths.socket)?;
        paths.state = std::path::absolute(paths.state)?;
        Ok(Self { paths, start })
    }

    pub fn socket(&self) -> &std::path::Path {
        &self.paths.socket
    }

    fn connect(&self) -> Result<UnixStream> {
        let stream = if self.start {
            xq::connect_with(&self.paths, || {
                Ok(std::env::var_os("XCAL_XDIS2_XQ")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("xq")))
            })
            .map_err(|(error, _)| anyhow::anyhow!(error))?
        } else {
            UnixStream::connect(&self.paths.socket)?
        };
        stream.set_read_timeout(Some(IO_LIMIT))?;
        stream.set_write_timeout(Some(IO_LIMIT))?;
        Ok(stream)
    }

    fn exchange(&self, request: &Request) -> Result<Response> {
        let mut stream = self.connect()?;
        proto::send(&mut stream, request)?;
        Ok(proto::receive(&mut stream)?)
    }

    pub fn request(&self, request: &Request) -> Result<Response> {
        match self.exchange(request).context("contact xq")? {
            Response::Error { message, .. } => bail!("xq: {message}"),
            answer => Ok(answer),
        }
    }

    pub fn job_id(&self, job: &JobRow) -> Result<i64> {
        if job
            .xq_socket
            .as_ref()
            .is_some_and(|path| *path != self.paths.socket)
        {
            bail!("job {} belongs to a different xq socket", job.id);
        }
        job.xq_id
            .with_context(|| format!("job {} is not queued in xq", job.id))
    }

    pub fn snapshot(&self, store: &Store, history: bool) -> Result<Snapshot> {
        let ids = store.xq_ids(&self.paths.socket, history)?;
        let requested = ids.iter().copied().collect();
        let Response::Queue {
            jobs,
            groups,
            live_groups,
            ..
        } = self.request(&Request::List {
            since_ms: None,
            all: false,
            ids: Some(ids),
        })?
        else {
            bail!("xq did not return its queue");
        };
        Ok(Snapshot {
            socket: self.paths.socket.clone(),
            requested,
            jobs: jobs.into_iter().map(|job| (job.id, job)).collect(),
            groups: groups.into_iter().map(|g| (g.name.clone(), g)).collect(),
            live_groups: live_groups.map(|groups| groups.into_iter().collect()),
        })
    }

    pub fn encode_submission(&self, request: Request) -> Result<String> {
        Ok(serde_json::to_string(&Submission {
            socket: self.paths.socket.as_os_str().as_bytes().to_vec(),
            request,
        })?)
    }

    pub fn deliver(&self, store: &mut Store, key: &str, request: &str) -> Result<()> {
        let Submission {
            socket,
            mut request,
        } = serde_json::from_str(request)?;
        if socket != self.paths.socket.as_os_str().as_bytes() {
            bail!("submission {key} belongs to a different xq socket");
        }
        let Request::Submit { jobs, .. } = &mut request else {
            bail!("unexpected request in pending submission {key}");
        };
        let env = xq::job_environment();
        for job in jobs {
            job.env.clone_from(&env);
        }
        // A lost acknowledgement can be retried with the same key. Roll back only after
        // xq explicitly rejects the batch before it has committed.
        match self.exchange(&request).context("submit jobs to xq")? {
            Response::Submitted { ids } => {
                store.finish_submission(key, &self.paths.socket, Some(&ids))?
            }
            Response::Error { message, .. } => {
                store.finish_submission(key, &self.paths.socket, None)?;
                bail!("xq: {message}");
            }
            _ => bail!("xq did not acknowledge submission {key}"),
        }
        Ok(())
    }

    fn events(&self) -> Result<BufReader<UnixStream>> {
        let mut stream = self.connect()?;
        proto::send(&mut stream, &Request::Events)?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if !matches!(serde_json::from_str(&line)?, Response::Done { .. }) {
            bail!("xq did not open its event stream");
        }
        reader.get_ref().set_read_timeout(Some(REFRESH))?;
        Ok(reader)
    }
}

/// The coordinator never waits on xq. Events wake this thread immediately and periodic reads
/// cover group changes and removals that do not have a job event.
pub fn watch(database: PathBuf) -> Receiver<Option<Snapshot>> {
    let (send, receive) = sync_channel(2);
    std::thread::spawn(move || {
        let Ok(queue) = Queue::new(false) else {
            return;
        };
        let mut events = None;
        let mut event_line = String::new();
        let Ok(mut store) = Store::open(&database) else {
            return;
        };
        loop {
            if events.is_none() {
                events = queue.events().ok();
            }
            if events.is_some()
                && let Ok(submissions) = store.submissions()
            {
                for (key, request) in submissions {
                    if let Err(error) = queue.deliver(&mut store, &key, &request) {
                        eprintln!("xdis2: pending queue submission {key}: {error:#}");
                    }
                }
            }
            let snapshot = queue.snapshot(&store, false).ok();
            if let Err(TrySendError::Disconnected(_)) = send.try_send(snapshot) {
                break;
            }
            let Some(stream) = &mut events else {
                std::thread::sleep(REFRESH);
                continue;
            };
            // Coalesce bursts to avoid making a full list request for each added job.
            match stream.read_line(&mut event_line) {
                Ok(0) => {
                    events = None;
                    event_line.clear();
                }
                Ok(_) => {
                    event_line.clear();
                    std::thread::sleep(Duration::from_millis(50));
                    let buffered = stream.buffer().iter().rposition(|b| *b == b'\n');
                    if let Some(end) = buffered {
                        stream.consume(end + 1);
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) => {}
                Err(_) => {
                    events = None;
                    event_line.clear();
                }
            }
        }
    });
    receive
}
