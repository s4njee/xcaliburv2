//! Poll paired peers and their stats subscriptions without waiting in the fleet loop.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use x_hosts::{
    stats::HostSample,
    xsh::{JsonStream, MAX_SAMPLE},
};
use xdis_wire::XshPeer;

const INTERVAL: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(5);
const OUTPUT_LIMIT: u64 = 16 << 20;
const STALE: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct Peers {
    rows: BTreeMap<String, XshPeer>,
    started: Option<Instant>,
    pending: Option<Pending>,
    stats: BTreeMap<String, PeerStats>,
    stopping: Vec<JsonStream<HostSample>>,
}

#[derive(Deserialize)]
struct Row {
    name: String,
    #[serde(flatten)]
    status: XshPeer,
}

struct Pending {
    child: Child,
    output: File,
}

#[derive(Default)]
struct PeerStats {
    stream: Option<JsonStream<HostSample>>,
    sample: Option<(Instant, HostSample)>,
    retry_at: Option<Instant>,
}

impl PeerStats {
    fn refresh(&mut self, name: &str) -> Option<JsonStream<HostSample>> {
        if let Some(stream) = &mut self.stream {
            if stream.ended().is_none() {
                match stream.take() {
                    Some(Ok(sample)) => {
                        self.sample = Some((Instant::now(), sample));
                        return None;
                    }
                    Some(Err(_)) => {}
                    None => return None,
                }
            }
            self.sample = None;
            self.retry_at = Some(Instant::now() + INTERVAL);
            return self.stream.take();
        }
        if self.retry_at.is_none_or(|at| Instant::now() >= at) {
            match JsonStream::start(&["stats", "--", name], MAX_SAMPLE) {
                Ok(stream) => self.stream = Some(stream),
                Err(_) => self.retry_at = Some(Instant::now() + INTERVAL),
            }
        }
        None
    }
}

impl Pending {
    fn start() -> io::Result<Self> {
        let output = tempfile::tempfile()?;
        let child = Command::new("xsh")
            .args(["peers", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::from(output.try_clone()?))
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Self { child, output })
    }

    fn read(&mut self) -> io::Result<BTreeMap<String, XshPeer>> {
        if self.output.metadata()?.len() > OUTPUT_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "xsh peer list is too large",
            ));
        }
        self.output.seek(SeekFrom::Start(0))?;
        let rows: Vec<Row> = serde_json::from_reader((&self.output).take(OUTPUT_LIMIT))?;
        Ok(rows.into_iter().map(|row| (row.name, row.status)).collect())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Peers {
    pub fn get(&self, name: &str) -> Option<&XshPeer> {
        self.rows.get(name)
    }

    pub fn sample(&self, name: &str) -> Option<&HostSample> {
        self.stats
            .get(name)?
            .sample
            .as_ref()
            .filter(|(at, _)| at.elapsed() < STALE)
            .map(|(_, sample)| sample)
    }

    pub fn refresh<'a>(&mut self, remote_names: impl Iterator<Item = &'a str>) {
        self.poll_catalog();
        let mut old = std::mem::take(&mut self.stats);
        for name in remote_names.filter(|name| self.rows.contains_key(*name)) {
            let mut stats = old.remove(name).unwrap_or_default();
            if let Some(mut stream) = stats.refresh(name) {
                stream.request_stop();
                self.stopping.push(stream);
            }
            self.stats.insert(name.to_owned(), stats);
        }
        self.retire(old.into_values());
    }

    fn poll_catalog(&mut self) {
        if let Some(pending) = self.pending.as_mut() {
            self.rows = match pending.child.try_wait() {
                Ok(None) if self.started.is_some_and(|start| start.elapsed() < TIMEOUT) => return,
                Ok(Some(status)) if status.success() => pending.read().unwrap_or_default(),
                _ => BTreeMap::new(),
            };
            self.pending = None;
        }
        if self.started.is_none_or(|start| start.elapsed() >= INTERVAL) {
            self.started = Some(Instant::now());
            self.pending = Pending::start().ok();
            if self.pending.is_none() {
                self.rows.clear();
            }
        }
    }

    pub fn stop(&mut self) {
        self.pending = None;
        self.rows.clear();
        self.started = None;
        let old = std::mem::take(&mut self.stats);
        self.retire(old.into_values());
    }

    fn retire(&mut self, stats: impl Iterator<Item = PeerStats>) {
        self.stopping.retain_mut(|stream| !stream.ready_to_drop());
        for mut stream in stats.filter_map(|peer| peer.stream) {
            stream.request_stop();
            self.stopping.push(stream);
        }
    }
}

impl Drop for Peers {
    fn drop(&mut self) {
        self.stop();
    }
}
