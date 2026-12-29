//! Frame cadence in a test build on a real Windows desktop (T-SMB-01).

use std::fs::File;
use std::io::{self, Write};
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant, SystemTime};

use gpui::{App, Window};

const LIMIT: Duration = Duration::from_secs(45);

struct Probe {
    wall_start: SystemTime,
    start: Instant,
    samples: Sender<(u128, bool)>,
}

pub(crate) fn start(cx: &mut App) -> io::Result<()> {
    let Some(path) = std::env::var_os("XXPLORER_WINDOWS_TEST_FRAMES") else {
        return Ok(());
    };
    let Some(handle) = cx.windows().first().copied() else {
        return Ok(());
    };
    let (samples, incoming) = mpsc::channel();
    std::thread::Builder::new()
        .name("xx-frame-report".into())
        .spawn(move || {
            let write = || -> io::Result<()> {
                let mut file = File::create_new(path)?;
                for (micros, active) in incoming {
                    writeln!(file, "{micros}\t{}", u8::from(active))?;
                }
                Ok(())
            };
            if let Err(error) = write() {
                tracing::warn!("Windows frame probe: {error}");
            }
        })?;
    let _ = handle.update(cx, |_, window, _| {
        Probe {
            wall_start: SystemTime::now(),
            start: Instant::now(),
            samples,
        }
        .next(window);
    });
    Ok(())
}

impl Probe {
    fn next(self, window: &mut Window) {
        window.on_next_frame(move |window, _| {
            let elapsed = self.start.elapsed();
            let micros = (self.wall_start + elapsed)
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_micros();
            if self
                .samples
                .send((micros, window.is_window_active()))
                .is_ok()
                && elapsed < LIMIT
            {
                // Force a draw between consecutive observations, even when there is no input.
                window.refresh();
                self.next(window);
            }
        });
    }
}
