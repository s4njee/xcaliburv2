//! Job output (XQ-2): stdout and stderr together, in `logs/<id>.log`, capped with the tail kept.
//!
//! The writer keeps at most half the cap in `<id>.log`. When that is full it becomes
//! `<id>.log.1` (replacing the one before, whose loss `<id>.log.dropped` records) and a new
//! `<id>.log` starts. Reading joins `.1` and the current file, so between half the cap and the
//! whole cap of the latest output is always there.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The default cap on one job's kept output: 16 MiB. `XCAL_XQ_LOG_MAX` sets another (bytes, or
/// with K, M or G).
pub const DEFAULT_MAX: u64 = 16 << 20;

pub fn max() -> u64 {
    x_config::var_string("xq", "log_max", &[])
        .and_then(|text| parse_size(&text))
        .unwrap_or(DEFAULT_MAX)
        .max(2)
}

fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let (digits, unit) = match text.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((at, _)) => text.split_at(at),
        None => (text, ""),
    };
    let n: u64 = digits.parse().ok()?;
    let shift = match unit
        .trim()
        .to_ascii_uppercase()
        .trim_end_matches("IB")
        .trim_end_matches('B')
    {
        "" => 0,
        "K" => 10,
        "M" => 20,
        "G" => 30,
        _ => return None,
    };
    n.checked_mul(1 << shift)
}

pub fn older(path: &Path) -> PathBuf {
    path.with_extension("log.1")
}

fn dropped(path: &Path) -> PathBuf {
    path.with_extension("log.dropped")
}

pub struct LogWriter {
    path: PathBuf,
    file: File,
    written: u64,
    half: u64,
}

impl LogWriter {
    /// Appends to the log at `path`, keeping about `max` bytes.
    pub fn open(path: &Path, max: u64) -> io::Result<LogWriter> {
        if let Some(dir) = path.parent() {
            private_dir(dir)?;
        }
        let file = private_append(path)?;
        let written = file.metadata()?.len();
        Ok(LogWriter {
            path: path.to_path_buf(),
            file,
            written,
            half: (max / 2).max(1),
        })
    }

    pub fn write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            if self.written >= self.half {
                self.rotate()?;
            }
            let room = (self.half - self.written) as usize;
            let (now, rest) = bytes.split_at(room.min(bytes.len()));
            self.file.write_all(now)?;
            self.written += now.len() as u64;
            bytes = rest;
        }
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        let older = older(&self.path);
        if older.exists() {
            File::create(dropped(&self.path))?;
        }
        fs::rename(&self.path, &older)?;
        self.file = private_append(&self.path)?;
        self.written = 0;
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

/// What is kept of a job's output, with a line saying when earlier output was dropped.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    if dropped(path).exists() {
        out.extend_from_slice(b"[xq: earlier output was not kept]\n");
    }
    if let Ok(mut older) = File::open(older(path)) {
        older.read_to_end(&mut out)?;
    }
    match File::open(path) {
        Ok(mut file) => {
            file.read_to_end(&mut out)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(out)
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
    for p in [path.to_path_buf(), older(path), dropped(path)] {
        let _ = fs::remove_file(p);
    }
}

/// Reads what is added to a log as it grows, across rotations (`xq log -f`).
pub struct Follow {
    path: PathBuf,
    file: Option<File>,
    ino: u64,
    at: u64,
}

impl Follow {
    /// Starts at the current end of the log.
    pub fn from_end(path: &Path) -> Follow {
        let mut follow = Follow {
            path: path.to_path_buf(),
            file: None,
            ino: 0,
            at: 0,
        };
        follow.reopen();
        if let Some(file) = &follow.file {
            follow.at = file.metadata().map(|m| m.len()).unwrap_or(0);
        }
        follow
    }

    fn reopen(&mut self) {
        use std::os::unix::fs::MetadataExt;
        self.file = File::open(&self.path).ok();
        self.ino = self
            .file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map_or(0, |m| m.ino());
        self.at = 0;
    }

    /// What was written since the last call.
    pub fn more(&mut self) -> io::Result<Vec<u8>> {
        use std::os::unix::fs::MetadataExt;
        let mut out = Vec::new();
        if let Some(file) = &mut self.file {
            file.seek(SeekFrom::Start(self.at))?;
            self.at += file.read_to_end(&mut out)? as u64;
        }
        // Rotated: the rest of the old file was read above, through its open handle.
        let now = fs::metadata(&self.path).map(|m| m.ino()).unwrap_or(0);
        if now != self.ino && now != 0 {
            self.reopen();
            if let Some(file) = &mut self.file {
                self.at = file.read_to_end(&mut out)? as u64;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_keeps_its_tail_within_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/7.log");
        let mut log = LogWriter::open(&path, 100).unwrap();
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
        let mut log = LogWriter::open(&path, 100).unwrap();
        log.write(b"d").unwrap();
        assert!(read(&path).unwrap().ends_with(b"cd"));
        remove(&path);
        assert!(read(&path).unwrap().is_empty());
    }

    #[test]
    fn following_reads_across_a_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("1.log");
        let mut log = LogWriter::open(&path, 20).unwrap();
        log.write(b"before\n").unwrap();
        let mut follow = Follow::from_end(&path);
        log.write(b"one\n").unwrap();
        assert_eq!(follow.more().unwrap(), b"one\n");
        log.write(b"two and more\n").unwrap();
        assert_eq!(follow.more().unwrap(), b"two and more\n");
        assert!(follow.more().unwrap().is_empty());
    }

    #[test]
    fn tails_and_sizes() {
        assert_eq!(tail(b"a\nb\nc\n", 2), b"b\nc\n");
        assert_eq!(tail(b"a\nb\nc", 2), b"b\nc");
        assert_eq!(tail(b"a\nb\n", 5), b"a\nb\n");
        assert_eq!(tail(b"a\nb\n", 0), b"");
        assert_eq!(parse_size("4M"), Some(4 << 20));
        assert_eq!(parse_size("512 KiB"), Some(512 << 10));
        assert_eq!(parse_size("100"), Some(100));
        assert_eq!(parse_size("3X"), None);
    }
}
