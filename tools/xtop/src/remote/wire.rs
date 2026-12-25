//! What `xtop --sample full` writes, a JSON object a line, and how the xtop that started it puts
//! the snapshots together again.
//!
//! A busy machine has thousands of processes and most of them do nothing. A process's name,
//! owner, command and path are sent once and its readings when they change.

use std::{
    collections::HashMap,
    time::{Duration, Instant, SystemTime},
};

use serde::{Deserialize, Serialize};

use crate::model::{Process, ProcessId, Snapshot, safe_text};

/// Raised when a reader could not make sense of an older or newer writer.
const VERSION: u32 = 1;

/// The longest line a reader takes: the first one, with every process's command.
pub const MAX_FRAME: u64 = 64 << 20;

/// The longest command that is sent whole.
const MAX_COMMAND: usize = 4096;

#[derive(Serialize, Deserialize)]
struct Frame {
    v: u32,
    /// The user the sampler runs as, for "my processes".
    uid: Option<u32>,
    /// Milliseconds since the sampler started.
    at: u64,
    snapshot: Snapshot,
    new: Vec<Info>,
    rows: Vec<Row>,
    gone: Vec<ProcessId>,
}

#[derive(Deserialize)]
struct Version {
    v: u32,
}

/// What rarely changes about a process.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Info {
    id: ProcessId,
    name: String,
    owner: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    uid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    /// Its age when this was sent. The reader counts on from there.
    #[serde(skip_serializing_if = "Option::is_none")]
    elapsed: Option<u64>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Row {
    id: ProcessId,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rss: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    threads: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disk: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nice: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gpu: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gpu_memory: Option<u64>,
}

pub struct Encoder {
    uid: Option<u32>,
    started: Instant,
    sent: HashMap<ProcessId, (Info, Row)>,
}

impl Encoder {
    pub fn new(uid: Option<u32>) -> Self {
        Self {
            uid,
            started: Instant::now(),
            sent: HashMap::new(),
        }
    }

    /// The next line, without its newline.
    pub fn encode(&mut self, snapshot: Snapshot) -> serde_json::Result<Vec<u8>> {
        self.encode_at(snapshot, self.started.elapsed())
    }

    fn encode_at(&mut self, mut snapshot: Snapshot, at: Duration) -> serde_json::Result<Vec<u8>> {
        let processes = std::mem::take(&mut snapshot.processes);
        let mut before = std::mem::take(&mut self.sent);
        self.sent.reserve(processes.len());
        let (mut new, mut rows) = (Vec::new(), Vec::new());
        for process in processes {
            let (mut info, row) = split(process);
            let old = before.remove(&info.id);
            if let Some((old, _)) = &old {
                info.elapsed = old.elapsed;
            }
            if old.as_ref().is_none_or(|(old, _)| *old != info) {
                new.push(info.clone());
            }
            if old.is_none_or(|(_, old)| old != row) {
                rows.push(row.clone());
            }
            self.sent.insert(info.id, (info, row));
        }
        serde_json::to_vec(&Frame {
            v: VERSION,
            uid: self.uid,
            at: at.as_millis() as u64,
            snapshot,
            new,
            rows,
            gone: before.into_keys().collect(),
        })
    }
}

fn split(process: Process) -> (Info, Row) {
    // More digits than the table shows would make every row new every time.
    let round = |value: Option<f64>, steps: f64| value.map(|v| (v * steps).round() / steps);
    let id = process.id;
    let command = process.command.map(|mut command| {
        if command.len() > MAX_COMMAND {
            command.truncate(command.floor_char_boundary(MAX_COMMAND));
            command.push('…');
        }
        command
    });
    (
        Info {
            id,
            name: process.name,
            owner: process.owner,
            uid: process.uid,
            parent: process.parent,
            command,
            path: process.path,
            elapsed: process.elapsed,
        },
        Row {
            id,
            status: process.status,
            cpu: round(process.cpu, 10.0),
            rss: process.rss_mib,
            threads: process.threads,
            disk: round(process.disk_mib, 100.0),
            nice: process.nice,
            gpu: round(process.gpu, 10.0),
            gpu_memory: process.gpu_memory,
        },
    )
}

/// Another machine, as of one line.
pub struct Update {
    pub snapshot: Snapshot,
    pub uid: Option<u32>,
}

struct Known {
    process: Process,
    /// When its age was sent.
    at: u64,
}

#[derive(Default)]
pub struct Decoder {
    known: HashMap<ProcessId, Known>,
}

impl Decoder {
    /// Every line has to pass through here, in order, shown or not.
    pub fn decode(&mut self, line: &[u8]) -> Result<Update, String> {
        let frame: Frame = match serde_json::from_slice(line) {
            Ok(frame) => frame,
            Err(error) => {
                return Err(match serde_json::from_slice::<Version>(line) {
                    Ok(Version { v }) if v != VERSION => other_version(v),
                    _ => format!("the sampler sent something else than samples: {error}"),
                });
            }
        };
        if frame.v != VERSION {
            return Err(other_version(frame.v));
        }
        for id in &frame.gone {
            self.known.remove(id);
        }
        for info in frame.new {
            let known = self.known.entry(info.id).or_insert_with(|| Known {
                process: Process::default(),
                at: frame.at,
            });
            known.at = frame.at;
            // Names and commands come from another machine, and end up on this terminal.
            known.process = Process {
                id: info.id,
                name: safe_text(&info.name),
                owner: safe_text(&info.owner),
                uid: info.uid,
                parent: info.parent,
                command: info.command.as_deref().map(safe_text),
                path: info.path.as_deref().map(safe_text),
                elapsed: info.elapsed,
                ..std::mem::take(&mut known.process)
            };
        }
        for row in frame.rows {
            if let Some(Known { process, .. }) = self.known.get_mut(&row.id) {
                process.status = safe_text(&row.status);
                process.cpu = row.cpu;
                process.rss_mib = row.rss;
                process.threads = row.threads;
                process.disk_mib = row.disk;
                process.nice = row.nice;
                process.gpu = row.gpu;
                process.gpu_memory = row.gpu_memory;
            }
        }
        let mut snapshot = frame.snapshot;
        clean(&mut snapshot);
        snapshot.captured = Some(SystemTime::now());
        snapshot.at = Duration::from_millis(frame.at);
        snapshot.processes = self
            .known
            .values()
            .map(|known| {
                let process = &known.process;
                Process {
                    elapsed: process
                        .elapsed
                        .map(|seconds| seconds + frame.at.saturating_sub(known.at) / 1000),
                    ..process.clone()
                }
            })
            .collect();
        Ok(Update {
            snapshot,
            uid: frame.uid,
        })
    }
}

fn other_version(v: u32) -> String {
    format!(
        "its xtop sends samples of version {v}, and this one reads {VERSION}; install the same xtop on both"
    )
}

/// Nothing another machine says may reach the terminal as anything but text.
fn clean(snapshot: &mut Snapshot) {
    let text = |value: &mut String| *value = safe_text(value);
    text(&mut snapshot.status);
    for (stage, _) in &mut snapshot.stages {
        text(stage);
    }
    if let Some(status) = &mut snapshot.mount_status {
        text(status);
    }
    text(&mut snapshot.system.hostname);
    text(&mut snapshot.system.sensor_status);
    if let Some((_, state)) = &mut snapshot.system.battery {
        text(state);
    }
    if let Some(pressure) = &mut snapshot.memory_stats.pressure {
        text(pressure);
    }
    for drive in &mut snapshot.drives {
        for value in [
            &mut drive.id,
            &mut drive.name,
            &mut drive.model,
            &mut drive.bus,
        ]
        .into_iter()
        .chain(&mut drive.pool)
        .chain(&mut drive.holds)
        {
            text(value);
        }
    }
    if let Some(users) = &mut snapshot.drive_users {
        text(&mut users.target);
        users.notes.iter_mut().for_each(text);
        for file in &mut users.files {
            text(&mut file.path);
        }
        for group in &mut users.groups {
            text(&mut group.name);
            for user in &mut group.processes {
                text(&mut user.name);
            }
        }
    }
    for mount in &mut snapshot.mounts {
        text(&mut mount.name);
        text(&mut mount.device);
    }
    for gpu in snapshot.gpus.iter_mut().chain([&mut snapshot.gpu]) {
        text(&mut gpu.name);
        text(&mut gpu.status);
        text(&mut gpu.device_key);
    }
    for io in (snapshot.disks.iter_mut())
        .chain(&mut snapshot.interfaces)
        .chain([&mut snapshot.disk_stats, &mut snapshot.network_stats])
    {
        text(&mut io.label);
        text(&mut io.status);
        if let Some(address) = &mut io.address {
            text(address);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Snapshot {
        Snapshot::fixture()
    }

    fn find(update: &Update, pid: u32) -> &Process {
        let mut all = update.snapshot.processes.iter();
        all.find(|p| p.id.pid == pid).unwrap()
    }

    #[test]
    fn a_snapshot_arrives_as_it_was() {
        let before = sample();
        let mut encoder = Encoder::new(Some(501));
        let line = encoder.encode(before.clone()).unwrap();
        let after = Decoder::default().decode(&line).unwrap();
        assert_eq!(after.uid, Some(501));
        assert!(after.snapshot.captured.is_some() && !after.snapshot.fixture);
        let mut now = after.snapshot.clone();
        now.processes.sort_by_key(|p| p.id.pid);
        let mut then = before.clone();
        then.processes.sort_by_key(|p| p.id.pid);
        assert_eq!(
            format!("{:?}", now.processes),
            format!("{:?}", then.processes)
        );
        (now.processes, then.processes) = Default::default();
        (now.captured, then.captured) = Default::default();
        then.fixture = false;
        now.at = then.at;
        assert_eq!(format!("{now:?}"), format!("{then:?}"));
    }

    #[test]
    fn only_what_changed_is_sent_and_ages_go_on() {
        let mut encoder = Encoder::new(None);
        let mut decoder = Decoder::default();
        let second = Duration::from_secs;
        let first = encoder.encode_at(sample(), second(0)).unwrap();
        decoder.decode(&first).unwrap();

        let mut next = sample();
        next.processes.retain(|p| p.id.pid != 9042);
        for process in &mut next.processes {
            process.elapsed = process.elapsed.map(|s| s + 2);
        }
        let busy = next.processes.iter_mut().find(|p| p.id.pid == 4281);
        busy.unwrap().cpu = Some(12.34);
        let line = encoder.encode_at(next, second(2)).unwrap();
        let frame: Frame = serde_json::from_slice(&line).unwrap();
        assert_eq!((frame.new.len(), frame.rows.len()), (0, 1));
        assert_eq!(frame.gone.len(), 1);

        let update = decoder.decode(&line).unwrap();
        assert!(update.snapshot.processes.iter().all(|p| p.id.pid != 9042));
        let busy = find(&update, 4281);
        assert_eq!(
            (busy.cpu, busy.elapsed, busy.name.as_str()),
            (Some(12.3), Some(3602), "cargo")
        );
        assert_eq!(update.snapshot.at, second(2));
    }

    #[test]
    fn another_machine_cannot_write_to_the_terminal() {
        let mut bad = sample();
        bad.system.hostname = "\x1b]0;owned\x07box".into();
        bad.interfaces[0].label = "e\x1b[2Jn0".into();
        bad.processes[0].command = Some("\x1b[31mred\nline".into());
        bad.drives[0].holds = vec!["\x1b[2J/".into()];
        bad.drive_users.as_mut().unwrap().groups[0].processes[0].name = "\x1b[2Jcp".into();
        let pid = bad.processes[0].id.pid;
        let line = Encoder::new(None).encode(bad).unwrap();
        let update = Decoder::default().decode(&line).unwrap();
        assert_eq!(update.snapshot.system.hostname, "box");
        assert_eq!(update.snapshot.drives[0].holds, ["/"]);
        let users = update.snapshot.drive_users.as_ref().unwrap();
        assert_eq!(users.groups[0].processes[0].name, "cp");
        assert_eq!(update.snapshot.interfaces[0].label, "en0");
        assert_eq!(find(&update, pid).command.as_deref(), Some("red line"));
    }

    #[test]
    fn another_version_says_so() {
        let error = |line: &str| {
            let result = Decoder::default().decode(line.as_bytes());
            result.err().expect("an error")
        };
        assert!(error(r#"{"v":2,"other":1}"#).contains("version 2"));
        assert!(error("Welcome to apollo").contains("something else"));
    }

    #[test]
    fn a_long_command_is_cut_between_characters() {
        let mut long = sample();
        long.processes[0].command = Some(format!("x{}", "é".repeat(5000)));
        let pid = long.processes[0].id.pid;
        let line = Encoder::new(None).encode(long).unwrap();
        let update = Decoder::default().decode(&line).unwrap();
        let command = find(&update, pid).command.as_deref().unwrap();
        assert!(command.ends_with("é…") && command.len() <= MAX_COMMAND + 3);
    }
}
