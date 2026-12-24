//! Job output (XQ-2): stdout and stderr together, in `logs/<id>.log`, capped with the tail kept.
//!
//! The writer keeps at most half the cap in `<id>.log`. When that is full (or, with `[log]
//! rotate`, old) it becomes `<id>.log.1`, and a new `<id>.log` starts. Reading joins `.1` and the
//! current file, so between half the cap and the whole cap of the latest output is always there.
//! The part `.1` replaces is gone, which `<id>.log.dropped` records, unless `[log] keep` says to
//! keep some: then it is compressed as `<id>.log.2.zst`, `.3.zst` and so on.
//!
//! Beside each part an index, `<id>.idx`, says when each run of bytes was written and to which
//! stream (QD-10), in records of 16 bytes: the time in ms (its top bit set for stderr), then where
//! the run starts in the part. The log itself stays the bytes the job wrote.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The default cap on one job's kept output: 16 MiB. `XCAL_XQ_LOG_MAX` sets another (bytes, or
/// with K, M or G).
pub const DEFAULT_MAX: u64 = 16 << 20;

/// How much output is kept, and in how many parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    pub max: u64,
    /// Compressed parts beside the two that `max` covers.
    pub keep: u32,
    /// A part older than this ends, however small.
    pub rotate_ms: Option<i64>,
}

impl Rules {
    /// xq.toml's `[log]`; `XCAL_XQ_LOG_MAX` goes before its `max`.
    pub fn new(config: &crate::config::LogConfig) -> Rules {
        Rules {
            max: x_config::var_string("xq", "log_max", &[])
                .and_then(|text| crate::spec::size(&text))
                .or_else(|| crate::spec::size(config.max.as_deref()?))
                .unwrap_or(DEFAULT_MAX)
                .max(2),
            keep: config.keep,
            rotate_ms: config.rotate_ms(),
        }
    }
}

impl Default for Rules {
    fn default() -> Rules {
        Rules::new(&crate::config::LogConfig::default())
    }
}

pub fn older(path: &Path) -> PathBuf {
    path.with_extension("log.1")
}

fn index(path: &Path) -> PathBuf {
    path.with_extension("idx")
}

fn older_index(path: &Path) -> PathBuf {
    path.with_extension("idx.1")
}

/// Compressed part `n` (from 2), and its index.
fn packed(path: &Path, n: u32) -> (PathBuf, PathBuf) {
    (
        path.with_extension(format!("log.{n}.zst")),
        path.with_extension(format!("idx.{n}")),
    )
}

/// There while the parts are being renamed: a reader waits for that to be over.
fn turning(path: &Path) -> PathBuf {
    path.with_extension("log.turning")
}

fn dropped(path: &Path) -> PathBuf {
    path.with_extension("log.dropped")
}

/// Which of a job's outputs bytes came from. Only a service's are told apart: a job writes both
/// to one pipe, so that they stay in the order it wrote them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Stream {
    #[default]
    Out,
    Err,
}

const ERR: u64 = 1 << 63;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub struct LogWriter {
    path: PathBuf,
    file: File,
    index: File,
    rules: Rules,
    /// When the current part started.
    began_ms: i64,
    /// The last record: its time and stream.
    last: Option<(i64, Stream)>,
}

impl LogWriter {
    /// Appends to the log at `path`.
    pub fn open(path: &Path, rules: &Rules) -> io::Result<LogWriter> {
        if let Some(dir) = path.parent() {
            private_dir(dir)?;
        }
        let began_ms = first_time(&index(path)).unwrap_or_else(now_ms);
        Ok(LogWriter {
            file: private_append(path)?,
            index: private_append(&index(path))?,
            path: path.to_path_buf(),
            rules: rules.clone(),
            began_ms,
            last: None,
        })
    }

    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.write_from(Stream::Out, bytes)
    }

    pub fn write_from(&mut self, stream: Stream, mut bytes: &[u8]) -> io::Result<()> {
        let half = (self.rules.max / 2).max(1);
        let now = now_ms();
        while !bytes.is_empty() {
            // Asked each time: xq's own notes come through writers of their own.
            let mut written = self.file.metadata()?.len();
            let old = self
                .rules
                .rotate_ms
                .is_some_and(|age| written > 0 && now - self.began_ms >= age);
            if written >= half || old {
                self.rotate()?;
                written = 0;
            }
            // Records a few ms apart say nothing more; a new stream or a new part does.
            if self
                .last
                .is_none_or(|(ms, last)| last != stream || now - ms >= 5)
            {
                let ms = now as u64 | if stream == Stream::Err { ERR } else { 0 };
                let record = [ms.to_le_bytes(), written.to_le_bytes()].concat();
                self.index.write_all(&record)?;
                self.last = Some((now, stream));
            }
            let room = (half - written) as usize;
            let (now, rest) = bytes.split_at(room.min(bytes.len()));
            self.file.write_all(now)?;
            bytes = rest;
        }
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        let (older, older_index) = (older(&self.path), older_index(&self.path));
        let keep = self.rules.keep;
        let replaces = older.exists();
        // The slow part, before anything that a reader sees changes.
        let new = self.path.with_extension("log.zst.new");
        if replaces && keep > 0 {
            let _ = fs::remove_file(&new);
            let mut out = private_append(&new)?;
            zstd::stream::copy_encode(File::open(&older)?, &mut out, 3)?;
        }
        let turning = turning(&self.path);
        private_append(&turning)?;
        let turned = self.turn(replaces, &new, &older, &older_index);
        let _ = fs::remove_file(turning);
        turned?;
        self.began_ms = now_ms();
        self.last = None;
        Ok(())
    }

    /// Gives each part its next name, and starts a new one.
    fn turn(
        &mut self,
        replaces: bool,
        new: &Path,
        older: &Path,
        older_index: &Path,
    ) -> io::Result<()> {
        let keep = self.rules.keep;
        if replaces {
            if keep == 0 || packed(&self.path, keep + 1).0.exists() {
                File::create(dropped(&self.path))?;
            }
            for n in (2..=keep).rev() {
                let (from, to) = (packed(&self.path, n), packed(&self.path, n + 1));
                let _ = fs::rename(from.0, to.0);
                let _ = fs::rename(from.1, to.1);
            }
            if keep > 0 {
                let (log, idx) = packed(&self.path, 2);
                fs::rename(new, log)?;
                let _ = fs::rename(older_index, idx);
            }
        }
        fs::rename(&self.path, older)?;
        let _ = fs::rename(index(&self.path), older_index);
        self.file = private_append(&self.path)?;
        self.index = private_append(&index(&self.path))?;
        Ok(())
    }
}

/// A folder only its owner can read (QI-2): job output often holds what the job saw.
pub fn private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let meta = fs::metadata(dir)?;
    if meta.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Opens `path` to append to, created readable by its owner only.
pub fn private_append(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

/// A run of a job's output. `ms`: when it was written, but for output from before xq kept times.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub ms: Option<i64>,
    pub stream: Stream,
    pub bytes: Vec<u8>,
}

type Entry = (i64, Stream, u64);

fn entries(bytes: &[u8]) -> Vec<Entry> {
    let word = |b: &[u8]| u64::from_le_bytes(b.try_into().unwrap_or_default());
    bytes
        .as_chunks::<16>()
        .0
        .iter()
        .map(|record| {
            let ms = word(&record[..8]);
            let stream = if ms & ERR != 0 {
                Stream::Err
            } else {
                Stream::Out
            };
            ((ms & !ERR) as i64, stream, word(&record[8..]))
        })
        .collect()
}

fn first_time(index: &Path) -> Option<i64> {
    let mut record = [0u8; 16];
    File::open(index).ok()?.read_exact(&mut record).ok()?;
    entries(&record).first().map(|e| e.0)
}

/// Cuts `bytes`, which start at `at` in their part, where the index says.
fn cut(bytes: &[u8], at: u64, index: &[Entry]) -> Vec<Record> {
    let end = at + bytes.len() as u64;
    let mut out = Vec::new();
    let mut from = at;
    // The run that `at` is in began before it.
    let mut run = index.iter().rev().find(|e| e.2 <= at).copied();
    let later = index.iter().filter(|e| e.2 > at && e.2 < end).copied();
    for next in later.map(Some).chain([None]) {
        let to = next.map_or(end, |e| e.2);
        if to > from {
            out.push(Record {
                ms: run.map(|r| r.0),
                stream: run.map_or(Stream::Out, |r| r.1),
                bytes: bytes[(from - at) as usize..(to - at) as usize].to_vec(),
            });
            from = to;
        }
        run = next;
    }
    out
}

/// A part before the current one, open: what it is called may change while it is read.
struct Part {
    log: File,
    index: Option<File>,
    packed: bool,
}

impl Part {
    fn bytes(&mut self) -> io::Result<Vec<u8>> {
        if self.packed {
            return zstd::stream::decode_all(&self.log);
        }
        let mut bytes = Vec::new();
        self.log.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn records(&mut self) -> io::Result<Vec<Record>> {
        let mut index = Vec::new();
        if let Some(file) = &mut self.index {
            file.read_to_end(&mut index)?;
        }
        Ok(cut(&self.bytes()?, 0, &entries(&index)))
    }
}

fn open(path: &Path) -> io::Result<Option<File>> {
    match File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The parts before the current one, oldest first.
fn past_parts(path: &Path) -> io::Result<Vec<Part>> {
    let mut out = Vec::new();
    for n in 2.. {
        let (log, index) = packed(path, n);
        let Some(log) = open(&log)? else {
            break;
        };
        out.push(Part {
            log,
            index: open(&index)?,
            packed: true,
        });
    }
    out.reverse();
    if let Some(log) = open(&older(path))? {
        out.push(Part {
            log,
            index: open(&older_index(path))?,
            packed: false,
        });
    }
    Ok(out)
}

/// Opens all parts as they were at one moment, the current one to be followed.
fn open_parts(path: &Path) -> io::Result<(Vec<Part>, Follow)> {
    open_parts_with(path, || {})
}

/// `opened` is called each time the current part is open and the ones before it are not yet: tests
/// rotate the log there.
fn open_parts_with(path: &Path, mut opened: impl FnMut()) -> io::Result<(Vec<Part>, Follow)> {
    let turning = turning(path);
    let mut tries = 0;
    loop {
        let before = turning.exists();
        let follow = Follow::new(path)?;
        opened();
        let past = past_parts(path);
        let during = before || turning.exists();
        tries += 1;
        // Bounded: a daemon that was killed in the middle leaves the sign there.
        if tries < 100 && (during || follow.moved() || past.is_err()) {
            if during {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            continue;
        }
        return Ok((past?, follow));
    }
}

/// What is kept of a job's output, with a line saying when earlier output was dropped.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    Ok(read_and_follow(path)?.0)
}

/// The same, with times and streams.
pub fn records(path: &Path) -> io::Result<Vec<Record>> {
    Ok(records_and_follow(path)?.0)
}

/// What is kept, as [`records`] gives it, and what is written from there on.
pub fn records_and_follow(path: &Path) -> io::Result<(Vec<Record>, Follow)> {
    let (past, mut follow) = open_parts(path)?;
    let mut out = Vec::new();
    for mut part in past {
        out.extend(part.records()?);
    }
    out.extend(follow.rest()?);
    Ok((out, follow))
}

/// What is kept, as [`read`] gives it, and what is written from there on.
pub fn read_and_follow(path: &Path) -> io::Result<(Vec<u8>, Follow)> {
    let (past, mut follow) = open_parts(path)?;
    let mut out = Vec::new();
    if dropped(path).exists() {
        out.extend_from_slice(b"[xq: earlier output was not kept]\n");
    }
    for mut part in past {
        out.append(&mut part.bytes()?);
    }
    out.extend(follow.rest()?.into_iter().flat_map(|r| r.bytes));
    Ok((out, follow))
}

/// Puts records together into lines, each with the time and stream of its first byte. A line that
/// is not finished waits for the rest.
#[derive(Default)]
pub struct Lines {
    open: [Option<Record>; 2],
}

impl Lines {
    pub fn add(&mut self, records: Vec<Record>) -> Vec<Record> {
        let mut out = Vec::new();
        for record in records {
            let slot = &mut self.open[(record.stream == Stream::Err) as usize];
            for piece in record.bytes.split_inclusive(|b| *b == b'\n') {
                let line = slot.get_or_insert_with(|| Record {
                    bytes: Vec::new(),
                    ..record
                });
                line.bytes.extend_from_slice(piece);
                if piece.ends_with(b"\n") {
                    out.extend(slot.take());
                }
            }
        }
        out
    }

    /// The unfinished lines.
    pub fn rest(&mut self) -> Vec<Record> {
        self.open.iter_mut().filter_map(Option::take).collect()
    }
}

/// The last `n` lines of `bytes`.
pub fn tail(bytes: &[u8], n: usize) -> &[u8] {
    let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    match body
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, b)| **b == b'\n')
        .nth(n.saturating_sub(1))
    {
        Some((at, _)) if n > 0 => &bytes[at + 1..],
        _ if n == 0 => &bytes[bytes.len()..],
        _ => bytes,
    }
}

/// Removes a job's log files.
pub fn remove(path: &Path) {
    for p in [
        path.to_path_buf(),
        older(path),
        dropped(path),
        turning(path),
        path.with_extension("log.zst.new"),
        index(path),
        older_index(path),
        crate::input::of(path),
        path.with_extension("at"),
    ] {
        let _ = fs::remove_file(p);
    }
    for n in 2.. {
        let (log, idx) = packed(path, n);
        let _ = fs::remove_file(idx);
        if fs::remove_file(log).is_err() {
            break;
        }
    }
}

/// Reads what is added to a log as it grows, across rotations (`xq log -f`).
pub struct Follow {
    path: PathBuf,
    file: Option<File>,
    index: Option<File>,
    ino: u64,
    at: u64,
}

impl Follow {
    /// Starts at the beginning of the log's current part.
    fn new(path: &Path) -> io::Result<Follow> {
        // One that cannot be read is no empty log.
        open(path)?;
        let mut follow = Follow {
            path: path.to_path_buf(),
            file: None,
            index: None,
            ino: 0,
            at: 0,
        };
        follow.reopen();
        Ok(follow)
    }

    /// Whether the log has begun another part since the last look.
    fn rotated(&self) -> bool {
        let now = self.current();
        now != self.ino && now != 0
    }

    /// Whether the part that is open here is no longer the log's current one. Between two parts
    /// there is none for a moment.
    fn moved(&self) -> bool {
        self.current() != self.ino
    }

    /// The current part's inode, or 0.
    fn current(&self) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&self.path).map_or(0, |m| m.ino())
    }

    fn reopen(&mut self) {
        use std::os::unix::fs::MetadataExt;
        self.file = File::open(&self.path).ok();
        self.index = File::open(index(&self.path)).ok();
        self.ino = self
            .file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map_or(0, |m| m.ino());
        self.at = 0;
    }

    /// What was written since the last call.
    pub fn more(&mut self) -> io::Result<Vec<u8>> {
        let records = self.records()?;
        Ok(records.into_iter().flat_map(|r| r.bytes).collect())
    }

    /// The same, with times and streams.
    pub fn records(&mut self) -> io::Result<Vec<Record>> {
        let mut out = self.rest()?;
        // Rotated: the rest of the old file was read above, through its open handle.
        if self.rotated() {
            // It may have grown between the two.
            out.extend(self.rest()?);
            self.reopen();
            out.extend(self.rest()?);
        }
        Ok(out)
    }

    fn rest(&mut self) -> io::Result<Vec<Record>> {
        let mut bytes = Vec::new();
        let Some(file) = &mut self.file else {
            return Ok(Vec::new());
        };
        file.seek(SeekFrom::Start(self.at))?;
        file.read_to_end(&mut bytes)?;
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        let mut index = Vec::new();
        if let Some(file) = &mut self.index {
            file.seek(SeekFrom::Start(0))?;
            file.read_to_end(&mut index)?;
        }
        let records = cut(&bytes, self.at, &entries(&index));
        self.at += bytes.len() as u64;
        Ok(records)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(max: u64) -> Rules {
        Rules {
            max,
            keep: 0,
            rotate_ms: None,
        }
    }

    #[test]
    fn older_parts_are_compressed_and_every_line_has_its_time_and_stream() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("3.log");
        let rules = Rules {
            keep: 2,
            ..rules(40)
        };
        let before = now_ms();
        let mut log = LogWriter::open(&path, &rules).unwrap();
        for n in 0..14 {
            let (stream, word) = if n % 2 == 0 {
                (Stream::Out, "out")
            } else {
                (Stream::Err, "err")
            };
            log.write_from(stream, format!("{word} {n:03}\n").as_bytes())
                .unwrap();
        }
        assert!(packed(&path, 3).0.exists() && !packed(&path, 4).0.exists());
        let kept = String::from_utf8(read(&path).unwrap()).unwrap();
        assert!(
            kept.starts_with("[xq: earlier output was not kept]\n") && kept.ends_with("err 013\n")
        );
        // Four parts of 20 bytes, the last not full.
        assert!(kept.contains("out 008\n"), "{kept}");

        let mut lines = Lines::default();
        let mut all = lines.add(records(&path).unwrap());
        assert!(lines.rest().is_empty());
        all.remove(0); // Its start is in a part that is gone.
        for line in &all {
            let text = String::from_utf8(line.bytes.clone()).unwrap();
            let stream = if text.starts_with("out") {
                Stream::Out
            } else {
                Stream::Err
            };
            assert_eq!(line.stream, stream, "{text}");
            assert!((before..=now_ms()).contains(&line.ms.unwrap()));
        }
        assert!(all.len() >= 7, "{}", all.len());
        remove(&path);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn an_old_part_ends_however_small() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("4.log");
        let rules = Rules {
            rotate_ms: Some(30),
            ..rules(1000)
        };
        LogWriter::open(&path, &rules)
            .unwrap()
            .write(b"a\n")
            .unwrap();
        assert!(!older(&path).exists());
        std::thread::sleep(std::time::Duration::from_millis(40));
        LogWriter::open(&path, &rules)
            .unwrap()
            .write(b"b\n")
            .unwrap();
        assert_eq!(fs::read(older(&path)).unwrap(), b"a\n");
        assert_eq!(read(&path).unwrap(), b"a\nb\n");
    }

    #[test]
    fn the_log_keeps_its_tail_within_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/7.log");
        let mut log = LogWriter::open(&path, &rules(100)).unwrap();
        log.write(&[b'a'; 30]).unwrap();
        assert_eq!(read(&path).unwrap(), [b'a'; 30]);
        log.write(&[b'b'; 40]).unwrap();
        // 50 in .1 (30 a, 20 b), 20 b in the current file.
        assert_eq!(
            read(&path).unwrap(),
            [&[b'a'; 30][..], &[b'b'; 40]].concat()
        );
        log.write(&[b'c'; 60]).unwrap();
        let kept = read(&path).unwrap();
        assert!(
            kept.starts_with(b"[xq: earlier output was not kept]\n"),
            "{}",
            String::from_utf8_lossy(&kept)
        );
        assert!(kept.ends_with(&[b'c'; 60]));
        let body = &kept[b"[xq: earlier output was not kept]\n".len()..];
        assert!(body.len() <= 100 && body.len() >= 50, "{}", body.len());

        // A new writer (the daemon restarted) appends.
        drop(log);
        let mut log = LogWriter::open(&path, &rules(100)).unwrap();
        log.write(b"d").unwrap();
        assert!(read(&path).unwrap().ends_with(b"cd"));
        remove(&path);
        assert!(read(&path).unwrap().is_empty());
    }

    #[test]
    fn following_reads_across_a_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1.log");
        let mut log = LogWriter::open(&path, &rules(20)).unwrap();
        log.write(b"before\n").unwrap();
        let (kept, mut follow) = read_and_follow(&path).unwrap();
        assert_eq!(kept, b"before\n");
        log.write(b"one\n").unwrap();
        assert_eq!(follow.more().unwrap(), b"one\n");
        log.write(b"two and more\n").unwrap();
        assert_eq!(follow.more().unwrap(), b"two and more\n");
        assert!(follow.more().unwrap().is_empty());
    }

    #[test]
    fn what_is_written_while_following_starts_comes_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1.log");
        let writer = {
            let path = path.clone();
            std::thread::spawn(move || {
                // Rotates once, so that all of it is kept.
                let mut log = LogWriter::open(&path, &rules(120_000)).unwrap();
                for n in 0..20_000 {
                    log.write(format!("{n}\n").as_bytes()).unwrap();
                }
            })
        };
        while !writer.is_finished() {
            let (mut text, mut follow) = read_and_follow(&path).unwrap();
            text.extend(follow.more().unwrap());
            let text = String::from_utf8(text).unwrap();
            // Whole lines only: the first and the last may be cut.
            let lines: Vec<&str> = text.split('\n').collect();
            let numbers: Vec<u32> = lines[..lines.len() - 1]
                .iter()
                .skip(2)
                .map(|line| line.parse().unwrap())
                .collect();
            assert!(numbers.windows(2).all(|w| w[1] == w[0] + 1), "{numbers:?}");
        }
        writer.join().unwrap();
    }

    #[test]
    fn a_rotation_while_a_log_is_opened_gives_nothing_twice_and_loses_nothing() {
        // The writer renames the full part, then starts a new one: a reader may see only the first.
        for finished in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("1.log");
            fs::write(&path, "1\n2\n").unwrap();
            let mut rotations = 0;
            let (past, mut follow) = open_parts_with(&path, || {
                rotations += 1;
                if rotations == 1 {
                    fs::rename(&path, older(&path)).unwrap();
                    if finished {
                        fs::write(&path, "3\n").unwrap();
                    }
                }
            })
            .unwrap();
            let mut text = Vec::new();
            for mut part in past {
                text.extend(part.bytes().unwrap());
            }
            if !finished {
                fs::write(&path, "3\n").unwrap();
            }
            text.extend(follow.more().unwrap());
            assert_eq!(String::from_utf8(text).unwrap(), "1\n2\n3\n", "{finished}");
        }
    }

    #[test]
    fn a_log_that_rotates_often_is_read_whole() {
        for keep in [0, 3] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("1.log");
            let writer = {
                let path = path.clone();
                std::thread::spawn(move || {
                    let rules = Rules {
                        keep,
                        ..rules(20_000)
                    };
                    let mut log = LogWriter::open(&path, &rules).unwrap();
                    for n in 0..100_000 {
                        log.write(format!("{n}\n").as_bytes()).unwrap();
                    }
                })
            };
            while !writer.is_finished() {
                let text = String::from_utf8(read(&path).unwrap()).unwrap();
                // Whole lines only: the first and the last may be cut.
                let lines: Vec<&str> = text.split('\n').collect();
                let numbers: Vec<u32> = lines[..lines.len() - 1]
                    .iter()
                    .skip(2)
                    .map(|line| line.parse().unwrap())
                    .collect();
                let broken = numbers.windows(2).find(|w| w[1] != w[0] + 1);
                assert_eq!(broken, None, "keep {keep}");
            }
            writer.join().unwrap();
        }
    }
}
