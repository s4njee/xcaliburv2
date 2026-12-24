//! Running a helper program (`ffprobe`, `pdfinfo`) with a deadline.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A stuck helper (a file on a hung mount) is killed after this.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Is `prog` on `PATH`? Looked up once per program.
pub(crate) fn installed(prog: &'static str) -> bool {
    static FOUND: OnceLock<Mutex<HashMap<&'static str, bool>>> = OnceLock::new();
    let mut found = FOUND
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *found.entry(prog).or_insert_with(|| {
        let file = format!("{prog}{}", std::env::consts::EXE_SUFFIX);
        std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(&file).is_file()))
    })
}

/// `prog args…`'s standard output, when it finishes in time. The helpers print a few lines,
/// well under a pipe's buffer, so waiting before reading can't block on a full pipe.
pub(crate) fn run(prog: &'static str, args: &[&OsStr]) -> Option<String> {
    if !installed(prog) {
        return None;
    }
    let mut command = Command::new(prog);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flashes up.
        command.creation_flags(0x0800_0000);
    }
    let mut child = xx_core::cloud::pass_on(&mut command).spawn().ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < TIMEOUT => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    Some(out)
}
