//! A record of each viewing session: `xv last` shows how one went (P11.2), and `xv note` writes
//! down what was wrong with it (C4.4).
//!
//! Records are JSON files in `viewer/sessions/HOST/`, one per session, for the last [`KEEP`]
//! sessions with each host. A running session's is rewritten every few seconds, so a note taken
//! during it has numbers, and a viewer that crashes still leaves some. Notes are lines of JSON in
//! `notes.jsonl`. Both stay on this computer, readable only by this user.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use xv_viewer::core::StreamInfo;
use xv_viewer::{Link, LinkState, LinkUse, Percentiles, Window};

use crate::config::{Paths, create_private_dir, write_private};
use crate::exit::{Code, fail};
use crate::hosts::{Hosts, ago};

/// Sessions kept for each host.
const KEEP: usize = 20;
const SAVE_EVERY: Duration = Duration::from_secs(10);
/// A record that says "running" but is older than this belongs to a viewer that crashed.
const STALE_SECS: u64 = 30;
/// A note is about a session that is running or ended less than this long ago.
const NOTE_REACH_SECS: u64 = 3600;

/// One viewing session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub host: String,
    pub fingerprint: String,
    /// The route it started on, in words.
    pub path: String,
    pub app: Option<String>,
    pub mode: String,
    pub view_only: bool,
    #[serde(default)]
    pub permissions: Option<streetlight_proto::control::Permissions>,
    /// Unix seconds.
    pub started: u64,
    pub seconds: f64,
    /// Why it ended; none while it runs.
    pub ended: Option<String>,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub link: LinkUse,
    /// Missing for a session that showed no window.
    pub window: Option<Window>,
}

impl Record {
    fn updated(&self) -> u64 {
        self.started + self.seconds as u64
    }

    fn state(&self, now: u64) -> String {
        match &self.ended {
            Some(why) => why.clone(),
            None if now.saturating_sub(self.updated()) <= STALE_SECS => "still running".into(),
            None => "the viewer stopped without closing the session".into(),
        }
    }
}

/// Writes one session's record while it runs and when it ends. A record that cannot be written
/// never disturbs the session.
pub(crate) struct Recorder {
    file: PathBuf,
    clock: Instant,
    record: Record,
}

impl Recorder {
    pub fn start(
        plan: &crate::reconnect::Plan,
        info: &StreamInfo,
        path: &str,
        opts: &crate::view::Options,
    ) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let id: String = plan.fingerprint.chars().take(16).collect();
        // Fixed width, so names sort by time.
        let name = format!("{:014}-{}.json", now.as_millis(), std::process::id());
        Self {
            file: folder(&plan.viewer_dir).join(id).join(name),
            clock: Instant::now(),
            record: Record {
                host: plan.label.clone(),
                fingerprint: plan.fingerprint.clone(),
                path: path.into(),
                app: opts.app.clone(),
                mode: opts.mode.name().into(),
                view_only: opts.view_only,
                permissions: None,
                started: now.as_secs(),
                seconds: 0.0,
                ended: None,
                codec: crate::view::codec_name(info.codec).into(),
                width: info.width,
                height: info.height,
                fps: info.fps,
                link: LinkUse::default(),
                window: None,
            },
        }
    }

    /// Saves the record every few seconds until `done`.
    pub fn follow(mut self, link: &Link, done: &AtomicBool) -> Self {
        self.save(link);
        if let Some(dir) = self.file.parent()
            && let Err(error) = prune(dir)
        {
            tracing::debug!(%error, "old session records");
        }
        let mut last = Instant::now();
        while !done.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
            if last.elapsed() >= SAVE_EVERY {
                last = Instant::now();
                self.save(link);
            }
        }
        self
    }

    /// Writes the last record, and says why the session ended.
    pub fn finish(mut self, link: &Link) -> String {
        let why = match link.state() {
            LinkState::Down(why) => why,
            LinkState::Reconnecting(why) => format!("closed while reconnecting ({why})"),
            LinkState::Up => "closed by the viewer".into(),
        };
        self.record.ended = Some(why.clone());
        self.save(link);
        why
    }

    fn save(&mut self, link: &Link) {
        let info = link.info();
        (self.record.width, self.record.height, self.record.fps) =
            (info.width, info.height, info.fps);
        self.record.codec = crate::view::codec_name(info.codec).into();
        if matches!(link.state(), LinkState::Up)
            && let Some(permissions) = link.client().permissions()
        {
            self.record.permissions = Some(permissions);
        }
        self.record.seconds = self.clock.elapsed().as_secs_f64();
        (self.record.link, self.record.window) = link.summary();
        if let Err(error) = self.write() {
            tracing::debug!(%error, "session record");
        }
    }

    fn write(&self) -> std::io::Result<()> {
        let dir = self.file.parent().expect("the record is in a folder");
        create_private_dir(dir)?;
        write_private(&self.file, &serde_json::to_vec_pretty(&self.record)?)
    }
}

fn folder(viewer_dir: &Path) -> PathBuf {
    viewer_dir.join("sessions")
}

fn json_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    Ok(files)
}

fn prune(dir: &Path) -> std::io::Result<()> {
    let files = json_files(dir)?;
    for old in &files[..files.len().saturating_sub(KEEP)] {
        std::fs::remove_file(old)?;
    }
    Ok(())
}

/// Every record, newest first. Files that cannot be read are left out.
fn load(viewer_dir: &Path) -> Vec<Record> {
    let mut found: Vec<(PathBuf, Record)> = std::fs::read_dir(folder(viewer_dir))
        .into_iter()
        .flatten()
        .filter_map(|host| json_files(&host.ok()?.path()).ok())
        .flatten()
        .filter_map(|file| {
            let record = serde_json::from_slice(&std::fs::read(&file).ok()?).ok()?;
            Some((file, record))
        })
        .collect();
    found.sort_by(|(a, _), (b, _)| b.file_name().cmp(&a.file_name()));
    found.into_iter().map(|(_, record)| record).collect()
}

/// `xv last [HOST]`.
pub fn last(paths: &Paths, host: Option<&str>, list: bool, json: bool) -> Result<()> {
    let viewer_dir = paths.viewer_dir();
    let mut records = load(&viewer_dir);
    if let Some(host) = host {
        // A host may have been renamed since: go by its identity where it is saved.
        let saved = Hosts::load(&viewer_dir).find(host)?;
        records.retain(|r| {
            r.host.eq_ignore_ascii_case(host)
                || saved
                    .as_ref()
                    .is_some_and(|s| s.fingerprint == r.fingerprint)
        });
    }
    let Some(newest) = records.first() else {
        return Err(fail(
            Code::Usage,
            match host {
                Some(host) => format!("no session with \"{host}\" is on record"),
                None => "no session is on record yet; `xv HOST` makes one".into(),
            },
        ));
    };
    let now = now();
    if list {
        for record in &records {
            if json {
                println!("{}", serde_json::to_string(record)?);
            } else {
                println!("{}", line(record, now));
            }
        }
    } else if json {
        println!("{}", serde_json::to_string_pretty(newest)?);
    } else {
        print!("{}", report(newest, now));
    }
    Ok(())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn length(seconds: f64) -> String {
    match seconds.round() as u64 {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min {} s", s / 60, s % 60),
        s => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

fn line(r: &Record, now: u64) -> String {
    let worst = r
        .window
        .as_ref()
        .and_then(|w| w.worst_stalls.first())
        .map_or("no stalls".into(), |s| {
            format!("worst stall {:.0} ms", s.duration_ms)
        });
    format!(
        "{:12}  {:16}  {:12}  {:9}  {:.1} Mbit/s, {worst}, {}",
        ago(r.started),
        r.host,
        length(r.seconds),
        r.codec,
        r.link.average_mbps,
        r.state(now)
    )
}

fn cause(name: &str) -> &str {
    match name {
        "network_loss" => "packets lost on the network",
        "waiting_for_keyframe" => "waiting for a keyframe after a loss",
        "decode_stall" => "decoding on this computer",
        "present_stall" => "drawing on this computer",
        other => other,
    }
}

fn report(r: &Record, now: u64) -> String {
    let mut out = String::new();
    let mut row = |name: &str, value: String| {
        let _ = writeln!(out, "  {name:16} {value}");
    };
    let times = |p: &Percentiles| {
        format!(
            "{:.1} ms typical, {:.1} ms p95, {:.1} ms p99",
            p.p50, p.p95, p.p99
        )
    };
    row(
        "session",
        format!(
            "{}, {}, {} mode{}",
            ago(r.started),
            length(r.seconds),
            r.mode,
            if r.view_only { ", view only" } else { "" }
        ),
    );
    row("ended", r.state(now));
    if let Some(app) = &r.app {
        row("app", app.clone());
    }
    row("path", r.path.clone());
    row(
        "stream",
        format!(
            "{} {}×{} at up to {} fps, {:.1} Mbit/s on average",
            r.codec, r.width, r.height, r.fps, r.link.average_mbps
        ),
    );
    if let Some(p) = &r.link.round_trip_ms {
        row("round trip", times(p));
    }
    if let Some(w) = &r.window {
        for (name, value) in [
            ("frame interval", &w.frame_interval_ms),
            ("decode", &w.decode_ms),
            ("arrival to shown", &w.receive_to_present_ms),
            ("screen to screen", &w.capture_to_present_ms),
        ] {
            if let Some(p) = value {
                row(name, times(p));
            }
        }
    }
    let l = &r.link;
    row(
        "frames",
        format!(
            "{} received{}, {} lost, {} repaired, {} decode errors",
            l.frames_received,
            r.window
                .as_ref()
                .map_or(String::new(), |w| format!(", {} shown", w.frames_shown)),
            l.frames_lost,
            l.frames_recovered,
            l.decode_errors
        ),
    );
    row(
        "interruptions",
        format!(
            "{} reconnections, {} audio gaps",
            l.reconnects, l.audio_underruns
        ),
    );
    if let Some(w) = &r.window {
        row(
            "stalls",
            if w.stalls == 0 {
                "none over 50 ms that this computer could see a cause for".into()
            } else {
                format!("{} over 50 ms; the longest:", w.stalls)
            },
        );
        for stall in &w.worst_stalls {
            row(
                "",
                format!(
                    "{:.0} ms at {}: {}",
                    stall.duration_ms,
                    length(stall.at_s),
                    cause(&stall.cause)
                ),
            );
        }
    }
    format!("{}\n{out}", r.host)
}

#[derive(Debug, Serialize, Deserialize)]
struct Note {
    /// Unix seconds.
    time: u64,
    text: String,
    session: Option<Record>,
}

fn notes_file(paths: &Paths) -> PathBuf {
    paths.root.join("notes.jsonl")
}

/// `xv note TEXT`, and `xv note` to read them.
pub fn note(paths: &Paths, text: &str, json: bool, quiet: bool) -> Result<()> {
    let text = text.trim();
    let file = notes_file(paths);
    if text.is_empty() {
        return show_notes(&file, json);
    }
    let now = now();
    let session = load(&paths.viewer_dir())
        .into_iter()
        .max_by_key(Record::updated)
        .filter(|r| now.saturating_sub(r.updated()) <= NOTE_REACH_SECS);
    let said = match &session {
        Some(r) => format!(
            "noted, with the report of the session with {} ({})",
            r.host,
            r.state(now)
        ),
        None => "noted; no session in the last hour to attach".into(),
    };
    let mut entry = serde_json::to_vec(&Note {
        time: now,
        text: text.into(),
        session,
    })?;
    entry.push(b'\n');
    create_private_dir(&paths.root)?;
    append_private(&file, &entry).with_context(|| format!("cannot write {}", file.display()))?;
    if !quiet {
        eprintln!("{said}");
    }
    Ok(())
}

/// Adds whole lines to a file only this user can read. One write, so two writers do not mix.
pub(crate) fn append_private(path: &Path, lines: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(lines)
}

fn show_notes(file: &Path, json: bool) -> Result<()> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", file.display())),
    };
    if text.trim().is_empty() {
        eprintln!("No notes yet. `xv note \"TEXT\"` adds one.");
        return Ok(());
    }
    if json {
        print!("{text}");
        return Ok(());
    }
    let now = now();
    for note in text
        .lines()
        .filter_map(|l| serde_json::from_str::<Note>(l).ok())
    {
        println!("{:12}  {}", ago(note.time), note.text);
        if let Some(session) = &note.session {
            println!("              {}", line(session, now).trim_start());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use xv_viewer::Stall;

    fn record(host: &str, fingerprint: &str, started: u64, ended: Option<&str>) -> Record {
        Record {
            host: host.into(),
            fingerprint: fingerprint.into(),
            path: "192.168.1.84:47810, via en0, wired, 0.4 ms".into(),
            app: None,
            mode: "work".into(),
            view_only: false,
            permissions: None,
            started,
            seconds: 65.0,
            ended: ended.map(Into::into),
            codec: "HEVC".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            link: LinkUse {
                average_mbps: 8.25,
                ..LinkUse::default()
            },
            window: Some(Window {
                frames_shown: 3600,
                stalls: 1,
                worst_stalls: vec![Stall {
                    at_s: 12.0,
                    duration_ms: 210.4,
                    cause: "network_loss".into(),
                }],
                ..Window::default()
            }),
        }
    }

    #[test]
    fn the_report_names_the_worst_stall_and_a_viewer_that_vanished() {
        let text = report(
            &record("desk", "aa", 1000, Some("closed by the viewer")),
            1100,
        );
        assert!(text.starts_with("desk\n"), "{text}");
        assert!(
            text.contains("210 ms at 12 s: packets lost on the network"),
            "{text}"
        );
        assert!(
            text.contains("HEVC 1920×1080 at up to 60 fps, 8.2 Mbit/s"),
            "{text}"
        );
        let open = record("desk", "aa", 1000, None);
        assert_eq!(open.state(1070), "still running");
        assert!(open.state(5000).contains("without closing"));
    }

    #[test]
    fn lengths_are_rounded() {
        for (seconds, text) in [
            (0.4, "0 s"),
            (0.964, "1 s"),
            (1.4, "1 s"),
            (59.7, "1 min 0 s"),
            (3599.8, "1 h 0 min"),
        ] {
            assert_eq!(length(seconds), text);
        }
    }

    #[test]
    fn records_are_kept_per_host_and_come_back_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        for (host, count) in [("aa", KEEP + 3), ("bb", 1)] {
            let folder = folder(dir.path()).join(host);
            create_private_dir(&folder).unwrap();
            for n in 0..count {
                let started = 1000 + n as u64;
                let file = folder.join(format!("{:014}-1.json", started * 1000));
                let record = record(host, host, started, Some("x"));
                write_private(&file, &serde_json::to_vec(&record).unwrap()).unwrap();
            }
            prune(&folder).unwrap();
        }
        std::fs::write(folder(dir.path()).join("bb/broken.json"), "{").unwrap();
        let all = load(dir.path());
        assert_eq!(all.len(), KEEP + 1);
        assert_eq!(all[0].started, 1000 + KEEP as u64 + 2);
        assert_eq!(all.last().unwrap().host, "bb");
    }

    #[test]
    fn a_note_takes_the_latest_session_and_adds_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::resolve(Some(dir.path().join("xv"))).unwrap();
        note(&paths, "before any session", false, true).unwrap();
        let folder = folder(&paths.viewer_dir()).join("aa");
        create_private_dir(&folder).unwrap();
        let recent = record("desk", "aa", now() - 65, None);
        write_private(
            &folder.join("1.json"),
            &serde_json::to_vec(&recent).unwrap(),
        )
        .unwrap();
        note(&paths, "  typing lagged ", false, true).unwrap();
        let text = std::fs::read_to_string(notes_file(&paths)).unwrap();
        let notes: Vec<Note> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(notes.len(), 2);
        assert!(notes[0].session.is_none());
        assert_eq!(notes[1].text, "typing lagged");
        assert_eq!(notes[1].session.as_ref().unwrap().host, "desk");
    }
}
