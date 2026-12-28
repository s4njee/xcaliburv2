//! Opt-in timings for the release measurement script.

use std::{
    io,
    path::PathBuf,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use serde_json::json;
use xxv_core::session::Measurement;

static RUN: OnceLock<Run> = OnceLock::new();

struct Run {
    started: Instant,
    viewer: PathBuf,
    frames: u64,
    list_reported: AtomicBool,
}

pub fn start(directory: PathBuf, frames: u64, started: Instant) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&directory)?;
    RUN.set(Run {
        started,
        viewer: directory.join("viewer.json"),
        frames,
        list_reported: AtomicBool::new(false),
    })
    .map_err(|_| io::Error::other("a measurement is already running"))
}

pub fn viewer() -> Option<Measurement<'static>> {
    RUN.get().map(|run| Measurement {
        frames: run.frames,
        report: &run.viewer,
    })
}

pub fn list_pending() -> bool {
    RUN.get()
        .is_some_and(|run| !run.list_reported.load(Ordering::Relaxed))
}

pub fn machine_list(count: usize) {
    if let Some(run) = RUN.get()
        && !run.list_reported.swap(true, Ordering::Relaxed)
    {
        println!(
            "{}",
            json!({
                "event": "machine_list",
                "saved_machines": count,
                "startup_ms": millis(run.started),
            })
        );
    }
}

pub fn first_frame(started: Instant, width: u32, height: u32) {
    println!(
        "{}",
        json!({
            "event": "first_frame",
            "connect_ms": millis(started),
            "width": width,
            "height": height,
        })
    );
}

fn millis(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.
}
