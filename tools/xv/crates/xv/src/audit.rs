//! `xv server log` (BL-311): who connected to this computer, when, from where, and what they did.
//!
//! `sessions.jsonl` in the server's folder gets a line when a session starts, when it does
//! something new, and when it ends. The last line with an id is the one that counts, so a server
//! that is killed still leaves what it knew. Entries are kept for [`KEEP_DAYS`].

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use streetlight_proto::transfer::{Direction, Phase};
use xv_server::desktop::{Service, SessionEnd, SessionFiles};
use xv_server::guard::{Activity, Guard, Used};

use crate::config::{Paths, write_private};
use crate::hosts::{ago, short_fingerprint};

const KEEP_DAYS: u64 = 90;
/// Changing the stream's size ends it and starts another within a moment; that is one session.
const RESTART: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileEntry {
    #[serde(skip)]
    id: String,
    /// "received" by this computer or "sent" from it.
    pub direction: String,
    pub name: String,
    pub bytes: u64,
    pub outcome: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    id: String,
    pub device: String,
    pub fingerprint: String,
    /// Let in for one connection, not a paired device.
    pub guest: bool,
    pub address: String,
    /// Unix seconds.
    pub started: u64,
    pub seconds: u64,
    /// Why it ended; none while it runs.
    pub ended: Option<String>,
    /// What it could do, by the names `xv server allow` takes.
    pub allowed: BTreeSet<String>,
    /// What it did.
    pub used: BTreeSet<String>,
    pub files: Vec<FileEntry>,
    /// Others who watched the same stream.
    pub watchers: BTreeSet<String>,
    /// Web addresses it opened here (BL-307).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<String>,
}

/// What a tick found, for hooks (BL-305).
pub(crate) enum Change {
    Connected(Entry),
    Control(Entry),
    Left(Entry),
}

struct Open {
    entry: Entry,
    clock: Instant,
    used: Used,
    replaced: Option<Instant>,
    files: Option<Arc<SessionFiles>>,
}

pub(crate) struct Log {
    file: PathBuf,
    open: Option<Open>,
    count: u32,
    pruned: Instant,
}

impl Log {
    pub fn new(server_dir: &Path) -> Self {
        let log = Self {
            file: file(server_dir),
            open: None,
            count: 0,
            pruned: Instant::now(),
        };
        log.prune();
        log
    }

    fn prune(&self) {
        if let Err(error) = prune(&self.file, now()) {
            tracing::warn!(%error, "could not remove old entries from the session log");
        }
    }

    /// Notes what happened since the last call. `address` puts a peer in words.
    pub fn tick(
        &mut self,
        service: &Service,
        guard: &Guard,
        address: impl Fn(std::net::SocketAddr) -> String,
    ) -> Vec<Change> {
        let mut changes = Vec::new();
        for activity in guard.take_activity() {
            match activity {
                Activity::Started {
                    peer,
                    viewer,
                    format,
                } => {
                    if let Some(open) = &mut self.open
                        && open.replaced.take().is_some()
                        && open.entry.fingerprint == viewer
                    {
                        open.files = None;
                        streamed(&mut open.entry.used, format.as_ref());
                        continue;
                    }
                    self.close("another viewer took over", &mut changes);
                    let status = service.status();
                    let paired = status.devices.iter().find(|d| d.fingerprint == viewer);
                    let mut used = BTreeSet::new();
                    streamed(&mut used, format.as_ref());
                    self.count += 1;
                    let started = now();
                    let entry = Entry {
                        id: format!("{started}-{}-{}", std::process::id(), self.count),
                        device: paired
                            .map(|d| d.name.clone())
                            .or(status.client)
                            .unwrap_or_else(|| "unknown".into()),
                        guest: paired.is_none(),
                        address: address(peer),
                        started,
                        seconds: 0,
                        ended: None,
                        allowed: paired.map_or_else(
                            || {
                                status
                                    .access
                                    .map(crate::perms::names)
                                    .unwrap_or_default()
                                    .into_iter()
                                    .collect()
                            },
                            |d| crate::serve::device_permissions(d).into_iter().collect(),
                        ),
                        fingerprint: viewer,
                        used,
                        files: Vec::new(),
                        watchers: BTreeSet::new(),
                        links: Vec::new(),
                    };
                    self.write(&entry);
                    changes.push(Change::Connected(entry.clone()));
                    self.open = Some(Open {
                        entry,
                        clock: Instant::now(),
                        used: Used::default(),
                        replaced: None,
                        files: None,
                    });
                }
                Activity::Ended { reason, used } => {
                    self.look(used, &mut changes);
                    if reason == SessionEnd::Replaced {
                        if let Some(open) = &mut self.open {
                            open.replaced = Some(Instant::now());
                        }
                    } else {
                        self.close(reason_text(reason), &mut changes);
                    }
                }
            }
        }
        let restarting = self.open.as_ref().and_then(|open| open.replaced);
        if restarting.is_some_and(|since| since.elapsed() >= RESTART) {
            self.close("another viewer took over", &mut changes);
        } else if restarting.is_none()
            && let Some(open) = &mut self.open
        {
            let status = service.status();
            if status.client_fingerprint.as_ref() == Some(&open.entry.fingerprint) {
                open.files = status.files_room.and_then(|id| service.session_files(&id));
                open.entry.watchers.extend(status.watchers);
            }
            self.look(guard.used(), &mut changes);
        }
        if self.pruned.elapsed() >= Duration::from_secs(24 * 3600) {
            self.pruned = Instant::now();
            self.prune();
        }
        changes
    }

    /// The server is stopping: ends what is still open.
    pub fn stop(&mut self, guard: &Guard) -> Vec<Change> {
        let mut changes = Vec::new();
        for activity in guard.take_activity() {
            if let Activity::Ended { used, .. } = activity {
                self.look(used, &mut changes);
            }
        }
        self.close(reason_text(SessionEnd::Shutdown), &mut changes);
        changes
    }

    /// The open session's viewer opened these links here.
    pub fn opened(&mut self, links: Vec<String>) {
        let Some(open) = &mut self.open else { return };
        open.entry.links.extend(links);
        open.entry.seconds = open.clock.elapsed().as_secs();
        let entry = open.entry.clone();
        self.write(&entry);
    }

    /// Adds what the open session has done, and writes it down if that is news.
    fn look(&mut self, used: Used, changes: &mut Vec<Change>) {
        let Some(open) = &mut self.open else { return };
        let before = open.entry.clone();
        let controlled = open.used.has(Used::CONTROL);
        open.used = open.used.and(used);
        for (flag, name) in [
            (Used::CONTROL, "control"),
            (Used::GAMEPAD, "gamepad"),
            (Used::CLIPBOARD_READ, "clipboard read"),
            (Used::CLIPBOARD_WRITE, "clipboard write"),
            (Used::APPS, "apps"),
            (Used::MICROPHONE, "microphone"),
        ] {
            if open.used.has(flag) {
                open.entry.used.insert(name.into());
            }
        }
        if let Some(files) = &open.files {
            for (direction, words) in [
                (Direction::ToHost, "received"),
                (Direction::ToViewer, "sent"),
            ] {
                let Some(transfer) = files.status(direction) else {
                    continue;
                };
                let outcome = match &transfer.phase {
                    Phase::Pending => "offered".into(),
                    Phase::Ready if transfer.done == 0 => "offered".into(),
                    Phase::Ready if transfer.done < transfer.total => "unfinished".into(),
                    Phase::Ready => "all data sent, not confirmed".into(),
                    Phase::Complete => "complete".into(),
                    Phase::Failed(why) => format!("failed: {why:?}"),
                };
                match open.entry.files.iter_mut().find(|f| f.id == transfer.id) {
                    Some(file) => file.outcome = outcome,
                    None => open.entry.files.push(FileEntry {
                        id: transfer.id,
                        direction: words.into(),
                        name: transfer.manifest.name,
                        bytes: transfer.total,
                        outcome,
                    }),
                }
            }
        }
        if open.entry == before {
            return;
        }
        open.entry.seconds = open.clock.elapsed().as_secs();
        let entry = open.entry.clone();
        self.write(&entry);
        if !controlled && used.has(Used::CONTROL) {
            changes.push(Change::Control(entry));
        }
    }

    fn close(&mut self, why: &str, changes: &mut Vec<Change>) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        open.entry.seconds = open.clock.elapsed().as_secs();
        open.entry.ended = Some(why.into());
        self.write(&open.entry);
        changes.push(Change::Left(open.entry));
    }

    fn write(&self, entry: &Entry) {
        let result = serde_json::to_vec(entry)
            .map_err(std::io::Error::from)
            .and_then(|mut line| {
                line.push(b'\n');
                crate::sessions::append_private(&self.file, &line)
            });
        if let Err(error) = result {
            tracing::warn!(%error, "could not write the session log");
        }
    }
}

/// What a stream itself uses.
fn streamed(used: &mut BTreeSet<String>, format: Option<&xv_server::desktop::StreamFormat>) {
    let Some(format) = format else { return };
    used.insert("view".into());
    if format.audio {
        used.insert("audio".into());
    }
    if format.curtain.is_some() {
        used.insert("curtain".into());
    }
}

fn reason_text(reason: SessionEnd) -> &'static str {
    match reason {
        SessionEnd::Stopped | SessionEnd::Disconnected => "the viewer left",
        SessionEnd::Lost => "the connection was lost",
        SessionEnd::Replaced => "another viewer took over",
        SessionEnd::Shutdown => "the server stopped",
    }
}

pub fn file(server_dir: &Path) -> PathBuf {
    server_dir.join("sessions.jsonl")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Every session on record, oldest first. A line cut short by a crash is left out.
fn load(file: &Path) -> std::io::Result<Vec<Entry>> {
    let text = match std::fs::read(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut entries: Vec<Entry> = Vec::new();
    let mut places: HashMap<String, usize> = HashMap::new();
    for entry in text
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Entry>(line).ok())
    {
        match places.get(&entry.id) {
            Some(&at) => entries[at] = entry,
            None => {
                places.insert(entry.id.clone(), entries.len());
                entries.push(entry);
            }
        }
    }
    Ok(entries)
}

/// Rewrites the log with one line per session, without the ones past their time.
fn prune(file: &Path, now: u64) -> std::io::Result<()> {
    let mut entries = load(file)?;
    if entries.is_empty() {
        return Ok(());
    }
    let oldest = now.saturating_sub(KEEP_DAYS * 24 * 3600);
    entries.retain(|e| e.started >= oldest);
    let mut text = Vec::new();
    for entry in entries {
        serde_json::to_writer(&mut text, &entry)?;
        text.push(b'\n');
    }
    write_private(file, &text)
}

/// `xv server log [DEVICE]`, newest last.
pub fn show(paths: &Paths, device: Option<&str>, json: bool) -> Result<()> {
    let dir = paths.server_dir();
    let file = file(&dir);
    let mut entries = load(&file).with_context(|| format!("cannot read {}", file.display()))?;
    let running = matches!(
        xv_ctl::call(&dir, &xv_ctl::Request::Status),
        Ok(xv_ctl::Reply::Status(status)) if status.viewer.is_some()
    );
    let last = entries.len().saturating_sub(1);
    for (at, entry) in entries.iter_mut().enumerate() {
        if entry.ended.is_none() && !(running && at == last) {
            entry.ended = Some("the server stopped without recording the end".into());
        } else if entry.ended.is_none() {
            entry.seconds = now().saturating_sub(entry.started);
        }
    }
    if let Some(device) = device {
        let wanted = device.to_lowercase();
        entries.retain(|e| {
            e.device.to_lowercase() == wanted
                || (wanted.len() >= 4 && e.fingerprint.starts_with(&wanted))
                || short_fingerprint(&e.fingerprint) == wanted
        });
    }
    if json {
        for entry in &entries {
            println!("{}", serde_json::to_string(entry)?);
        }
        return Ok(());
    }
    if entries.is_empty() {
        eprintln!("No sessions in the last {KEEP_DAYS} days.");
    }
    for entry in &entries {
        print!("{}", text(entry));
    }
    Ok(())
}

/// Names come from the other side: nothing in them may move the cursor or colour the terminal.
fn plain(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).collect()
}

fn text(e: &Entry) -> String {
    let list = |set: &BTreeSet<String>| {
        if set.is_empty() {
            "nothing".into()
        } else {
            plain(&set.iter().cloned().collect::<Vec<_>>().join(", "))
        }
    };
    let mut out = format!(
        "{}  \"{}\"{} ({}) from {}\n    {}, {}\n    used: {}. Allowed: {}\n",
        ago(e.started),
        plain(&e.device),
        if e.guest { ", a guest" } else { "" },
        short_fingerprint(&e.fingerprint),
        e.address,
        crate::sessions::length(e.seconds as f64),
        e.ended.as_deref().unwrap_or("connected now"),
        list(&e.used),
        list(&e.allowed),
    );
    if !e.watchers.is_empty() {
        out.push_str(&format!("    watched by: {}\n", list(&e.watchers)));
    }
    for link in &e.links {
        out.push_str(&format!("    opened {}\n", plain(link)));
    }
    for f in &e.files {
        out.push_str(&format!(
            "    {} \"{}\", {} bytes: {}\n",
            f.direction,
            plain(&f.name),
            f.bytes,
            f.outcome
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, started: u64) -> Entry {
        Entry {
            id: id.into(),
            device: "lap\u{1b}[31mtop".into(),
            fingerprint: "7f3a91c2".repeat(8),
            guest: false,
            address: "192.168.1.7".into(),
            started,
            seconds: 5,
            ended: None,
            allowed: BTreeSet::from(["view".into(), "control".into()]),
            used: BTreeSet::from(["view".into()]),
            files: vec![FileEntry {
                id: String::new(),
                direction: "received".into(),
                name: "a\nb".into(),
                bytes: 7,
                outcome: "complete".into(),
            }],
            watchers: BTreeSet::new(),
            links: vec!["https://example.com".into()],
        }
    }

    #[test]
    fn the_last_line_counts_and_old_sessions_go() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::new(dir.path());
        let day = 24 * 3600;
        let now = 1_000 * day;
        log.write(&entry("old", now - 91 * day));
        log.write(&entry("new", now - 89 * day));
        let mut ended = entry("new", now - 89 * day);
        ended.ended = Some("the viewer left".into());
        log.write(&ended);
        crate::sessions::append_private(&log.file, b"{\"id\":\"cut sh").unwrap();
        assert_eq!(load(&log.file).unwrap().len(), 2);
        prune(&log.file, now).unwrap();
        let kept = load(&log.file).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].ended.as_deref(), Some("the viewer left"));
        assert_eq!(
            std::fs::read_to_string(&log.file).unwrap().lines().count(),
            1
        );
        log.close("nothing is open", &mut Vec::new());
    }

    #[test]
    fn names_from_the_other_side_cannot_drive_the_terminal() {
        let shown = text(&entry("a", 1));
        assert!(!shown.contains('\u{1b}'), "{shown}");
        assert!(shown.contains("received \"ab\", 7 bytes: complete"));
        assert!(shown.contains("opened https://example.com"));
    }
}
