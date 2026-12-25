//! The log file and crash reports (XXPLORER-N3), kept on this computer and never sent.
//!
//! Warnings go to `xxplorer.log`, which starts over at [`MAX_LOG`] bytes with the last
//! [`OLD_LOGS`] kept beside it. A panic writes `crash-<time>-<pid>-<n>.txt` with its message and
//! backtrace. A signal (a crash in a system library, say) is left to the system's own reports.
//! On Windows it leaves `crash-<start>-<pid>.dmp` too, for a debugger ([`dump_faults`]).
//! Both name files the user worked with, so nobody else may read them. On Windows that is what
//! the user's own folder already sees to.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

const LOG: &str = "xxplorer.log";
const MAX_LOG: u64 = 1024 * 1024;
const OLD_LOGS: u32 = 2;
const MAX_REPORTS: usize = 10;

/// `~/Library/Logs/xxplorer` on a Mac, `~/.local/state/xxplorer/logs` on Linux. A set
/// `XDG_STATE_HOME` counts on both, as it does for everything else kept there.
pub fn folder() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME").is_some_and(|set| !set.is_empty());
    if cfg!(target_os = "macos") && !state {
        crate::paths::home().join("Library/Logs/xxplorer")
    } else {
        crate::paths::state_home().join("xxplorer/logs")
    }
}

/// What the log and the old ones beside it say, oldest first.
pub fn read_all(folder: &Path) -> String {
    let names = (1..=OLD_LOGS).rev().map(|n| format!("{LOG}.{n}"));
    (names.chain([LOG.to_owned()]))
        .filter_map(|name| fs::read(folder.join(name)).ok())
        .map(|text| String::from_utf8_lossy(&text).into_owned())
        .collect()
}

/// Save `text` as `path`, readable by nobody else.
pub fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let mut file = private().write(true).truncate(true).open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// How many crash reports are kept in `folder`.
pub fn crash_reports(folder: &Path) -> usize {
    reports(folder).len()
}

pub fn make_folder(folder: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(folder)
}

fn private() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.create(true);
    #[cfg(unix)]
    options.mode(0o600);
    options
}

/// Writes the log. Clones share the file, which is made when there is something to write.
/// Failing to log is never an error: a full disk must not stop the app.
#[derive(Clone)]
pub struct LogFile(Arc<Mutex<State>>);

struct State {
    folder: PathBuf,
    open: Option<(File, u64)>,
    max: u64,
}

impl LogFile {
    pub fn new(folder: PathBuf) -> Self {
        Self::with_limit(folder, MAX_LOG)
    }

    fn with_limit(folder: PathBuf, max: u64) -> Self {
        Self(Arc::new(Mutex::new(State {
            folder,
            open: None,
            max,
        })))
    }
}

impl State {
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        let path = self.folder.join(LOG);
        if self.open.is_none() {
            make_folder(&self.folder)?;
            let file = private().append(true).open(&path)?;
            let size = file.metadata()?.len();
            self.open = Some((file, size));
        }
        if let Some((_, size)) = self.open
            && size > 0
            && size + line.len() as u64 > self.max
        {
            self.open = None;
            let old = |n: u32| self.folder.join(format!("{LOG}.{n}"));
            for n in (1..OLD_LOGS).rev() {
                let _ = fs::rename(old(n), old(n + 1));
            }
            fs::rename(&path, old(1))?;
            self.open = Some((private().append(true).open(&path)?, 0));
        }
        if let Some((file, size)) = &mut self.open {
            file.write_all(line)?;
            *size += line.len() as u64;
        }
        Ok(())
    }
}

impl Write for LogFile {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state.append(line).is_err() {
            state.open = None;
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// From now on a panic also writes a report to `folder`. `about` is the app's version and commit.
pub fn report_panics(folder: PathBuf, about: String) {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        // First what always happened, in case writing the report goes wrong.
        before(panic);
        if let Ok(path) = write_report(&folder, &about, panic) {
            let _ = writeln!(io::stderr(), "Crash report: {}", path.display());
        }
    }));
}

/// From now on a fault outside Rust's own checks leaves a dump in `folder` (WIN-K04). It has the
/// time the app started in its name.
#[cfg(windows)]
pub fn dump_faults(folder: &Path) -> io::Result<()> {
    make_folder(folder)?;
    drop_old_reports(folder);
    xx_winapi::crash::dump_faults_to(&folder.join(format!(
        "crash-{}-{}.dmp",
        jiff::Zoned::now().strftime("%Y%m%d-%H%M%S"),
        std::process::id()
    )))
}

fn write_report(folder: &Path, about: &str, panic: &PanicHookInfo<'_>) -> io::Result<PathBuf> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    // The same fault over and over would push out the reports of others.
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    if count as usize >= MAX_REPORTS / 2 {
        return Err(io::ErrorKind::QuotaExceeded.into());
    }
    let now = jiff::Zoned::now();
    let message = panic.payload_as_str().unwrap_or("no message");
    let place = panic
        .location()
        .map_or_else(|| "unknown".into(), ToString::to_string);
    let thread = std::thread::current();
    let report = format!(
        "{about}\n{} {}\n{}\n\nThread “{}” panicked at {place}:\n{message}\n\n{}\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
        now.strftime("%Y-%m-%d %H:%M:%S %:z"),
        thread.name().unwrap_or("unnamed"),
        std::backtrace::Backtrace::force_capture(),
    );
    make_folder(folder)?;
    let path = folder.join(format!(
        "crash-{}-{}-{count}.txt",
        now.strftime("%Y%m%d-%H%M%S"),
        std::process::id()
    ));
    let mut file = private().write(true).create_new(true).open(&path)?;
    file.write_all(report.as_bytes())?;
    file.sync_all()?;
    drop_old_reports(folder);
    Ok(path)
}

fn reports(folder: &Path) -> Vec<PathBuf> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.starts_with("crash-") && (name.ends_with(".txt") || name.ends_with(".dmp"))
                })
        })
        .collect()
}

/// Keep the newest [`MAX_REPORTS`]. Their names sort by time.
fn drop_old_reports(folder: &Path) {
    let mut reports = reports(folder);
    reports.sort();
    let extra = reports.len().saturating_sub(MAX_REPORTS);
    for path in &reports[..extra] {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_log_starts_over_and_keeps_two_old_ones() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("state/logs");
        let mut log = LogFile::with_limit(folder.clone(), 20);
        assert!(!folder.exists(), "nothing to write yet");
        for n in 0..9 {
            log.clone()
                .write_all(format!("line {n:03}\n").as_bytes())
                .unwrap();
        }
        assert_eq!(
            names(&folder),
            ["xxplorer.log", "xxplorer.log.1", "xxplorer.log.2"]
        );
        let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap();
        assert_eq!(read("xxplorer.log"), "line 008\n");
        assert_eq!(read("xxplorer.log.1"), "line 006\nline 007\n");
        assert_eq!(read("xxplorer.log.2"), "line 004\nline 005\n");
        // The next start goes on in the same file.
        log = LogFile::with_limit(folder.clone(), 20);
        log.write_all(b"again\n").unwrap();
        assert_eq!(read("xxplorer.log"), "line 008\nagain\n");
        let all = read_all(&folder);
        assert!(all.starts_with("line 004\n") && all.ends_with("again\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&folder), 0o700);
            assert_eq!(mode(&folder.join("xxplorer.log")), 0o600);
        }
    }

    #[test]
    fn a_log_that_cannot_be_written_is_no_error() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("file"), "").unwrap();
        let mut log = LogFile::new(root.path().join("file/logs"));
        log.write_all(b"lost\n").unwrap();
    }

    #[test]
    fn only_the_newest_reports_are_kept() {
        let root = tempfile::tempdir().unwrap();
        for n in 0..MAX_REPORTS + 3 {
            fs::write(
                root.path()
                    .join(format!("crash-20270101-0000{n:02}-1-0.txt")),
                "",
            )
            .unwrap();
        }
        fs::write(root.path().join("crash-20261231-000000-1.dmp"), "").unwrap();
        fs::write(root.path().join("crash-notes.md"), "mine").unwrap();
        drop_old_reports(root.path());
        let left = names(root.path());
        assert_eq!(left.len(), MAX_REPORTS + 1);
        assert_eq!(left[0], "crash-20270101-000003-1-0.txt");
    }

    /// Run by the test below in a process of its own, because the panic hook is for all threads.
    #[test]
    #[ignore = "run by a_panic_leaves_a_report"]
    fn panics() {
        let folder = std::env::var_os("XX_TEST_LOGS").unwrap();
        report_panics(folder.into(), "xxplorer 1.2.3 (abc1234)".into());
        for n in 0..20 {
            let _ = std::panic::catch_unwind(|| panic!("fault {n}"));
        }
        std::thread::Builder::new()
            .name("worker".into())
            .spawn(|| panic!("in a thread"))
            .unwrap()
            .join()
            .unwrap_err();
    }

    #[test]
    fn a_panic_leaves_a_report() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("logs");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "logs::tests::panics", "--ignored"])
            .env("XX_TEST_LOGS", &folder)
            .output()
            .unwrap()
            .status;
        assert!(status.success());
        let reports = names(&folder);
        assert_eq!(
            reports.len(),
            MAX_REPORTS / 2,
            "not one for each: {reports:?}"
        );
        let first = fs::read_to_string(folder.join(&reports[0])).unwrap();
        assert!(first.starts_with("xxplorer 1.2.3 (abc1234)\n"), "{first}");
        assert!(first.contains("fault 0"), "{first}");
        assert!(first.contains("logs.rs:"), "{first}");
        assert!(
            first.contains("logs::tests::panics"),
            "no backtrace: {first}"
        );
    }
}
