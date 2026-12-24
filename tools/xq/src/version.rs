//! A client and a daemon of different versions (plan.md QI-5). The protocol only grows: fields a
//! daemon does not know are ignored, so a newer client must not send it a job that needs them.

use std::os::unix::net::UnixStream;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use x_term::exit;

use crate::paths::Paths;
use crate::proto::{self, PROTOCOL, Request, Response};

/// Why this process may not queue anything: the daemon is older, and jobs keep it.
static OLDER: OnceLock<Option<String>> = OnceLock::new();

/// Asks the daemon, if there is one, for its version, once. An older one that runs no job is told
/// to end, for one of this version to take its place.
pub(crate) fn meet(paths: &Paths) {
    if OLDER.get().is_none() {
        let _ = OLDER.set(older(paths).and_then(|theirs| replace(paths, &theirs)));
    }
}

/// Why the older daemon stays, if it does.
fn replace(paths: &Paths, theirs: &str) -> Option<String> {
    // Services start again with the next daemon; running jobs would be interrupted.
    if matches!(
        tell(paths, &Request::Shutdown { force: false }),
        Some(Response::Done { .. })
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            // Gone; or a new one that a service manager started.
            if UnixStream::connect(&paths.socket).is_err() || older(paths).is_none() {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Some(format!(
        "the daemon is an older xq ({theirs}) and still has jobs; once they have ended, xq \
         restarts it (or now: xq shutdown --force, which interrupts them)"
    ))
}

/// The daemon's version, if it is older than this client.
fn older(paths: &Paths) -> Option<String> {
    match tell(paths, &Request::Hello)? {
        Response::Hello { protocol, version } => (protocol < PROTOCOL).then_some(version),
        // From before there was a Hello.
        Response::Error { code, .. } if code == exit::PROTOCOL => Some("0.1.0".into()),
        _ => None,
    }
}

fn tell(paths: &Paths, request: &Request) -> Option<Response> {
    let mut stream = UnixStream::connect(&paths.socket).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    proto::send(&mut stream, request).ok()?;
    proto::receive(&mut stream).ok()
}

/// An older daemon would leave out what it does not know of a job. Looking, and ending jobs, it
/// can do.
pub(crate) fn may_send(request: &Request) -> Result<(), (String, i32)> {
    let queues = matches!(
        request,
        Request::Add { .. }
            | Request::AddBatch { .. }
            | Request::AddTimer { .. }
            | Request::Edit { .. }
            | Request::Start { .. }
            | Request::Up { .. }
    );
    match OLDER.get() {
        Some(Some(why)) if queues => Err((why.clone(), exit::REFUSED)),
        _ => Ok(()),
    }
}
