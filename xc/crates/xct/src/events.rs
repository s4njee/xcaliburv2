//! `--progress=json`: the suite's NDJSON events on stderr (plan.md §5.2, `docs/events.md`).
//!
//! xct keeps GNU tar's diagnostics, printed from many places; in JSON mode they reach a pipe in
//! place of stderr, and each line becomes a `warning` event. Progress comes from the record
//! counter (`checkpoint.rs`). A failed run ends with an `error` event carrying the first
//! diagnostic, then every run with `done`.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::fd::{FromRawFd, RawFd};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

use x_term::event::{Events, Kind, Value};

struct State {
    events: Events<File>,
    /// The first diagnostic line, for the `error` event of a failed run.
    first: Option<String>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
/// The real stderr, and the thread turning the pipe's lines into events.
static READER: Mutex<Option<(RawFd, JoinHandle<()>)>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.get().map(|state| {
        f(&mut state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()))
    })
}

/// Start the events: the `start` event, naming the operation, and stderr's text through the pipe.
pub(crate) fn start(command: &str) -> std::io::Result<()> {
    // SAFETY: plain descriptor calls; every descriptor used is checked, and each File owns one.
    unsafe {
        let original = libc::dup(2);
        if original < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut fds = [0; 2];
        if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) != 0 || libc::dup2(fds[1], 2) < 0 {
            libc::close(original);
            return Err(std::io::Error::last_os_error());
        }
        libc::close(fds[1]);
        let copy = libc::fcntl(original, libc::F_DUPFD_CLOEXEC, 3);
        if copy < 0 {
            libc::dup2(original, 2);
            libc::close(original);
            return Err(std::io::Error::last_os_error());
        }
        let out = File::from_raw_fd(copy);
        let mut events = Events::new(out, "xct", env!("CARGO_PKG_VERSION"), None);
        let _ = events.start(&[("command", command.into())]);
        let _ = STATE.set(Mutex::new(State {
            events,
            first: None,
        }));
        let pipe = File::from_raw_fd(fds[0]);
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(pipe).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line).into_owned();
                let message = line.strip_prefix("xct: ").unwrap_or(&line).to_owned();
                with(|state| {
                    let _ = state.events.warning(&message, &[]);
                    if message != "Exiting with failure status due to previous errors" {
                        state.first.get_or_insert(message);
                    }
                });
            }
        });
        *READER.lock().unwrap() = Some((original, reader));
    }
    Ok(())
}

/// A `progress` event.
pub(crate) fn progress(fields: &[(&str, Value)]) {
    with(|state| {
        let _ = state.events.emit(Kind::Progress, fields);
    });
}

/// End the events: give stderr back, an `error` event if `code` is a failure, and `done`.
pub(crate) fn finish(code: i32) {
    if let Some((original, reader)) = READER.lock().unwrap().take() {
        // SAFETY: `original` is the stderr saved by `start`; this closes the pipe's last end.
        unsafe {
            libc::dup2(original, 2);
            libc::close(original);
        }
        let _ = reader.join();
    }
    with(|state| {
        if code != 0 {
            let name = match code {
                1 => "partial",
                2 => "fatal",
                _ => "error",
            };
            let message = state
                .first
                .clone()
                .unwrap_or_else(|| format!("exit status {code}"));
            let _ = state.events.error(name, &message, &[]);
        }
        let _ = state.events.done(code, &[("success", (code == 0).into())]);
    });
}
