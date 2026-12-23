//! The write itself, on the job's own thread, and the words for how it went. The drive is
//! checked, opened and written by [`xx_sys::imager::flash`].

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use xx_core::format_size;
use xx_image::engine::Error;
use xx_image::{Phase, Progress, Report};
use xx_ops::JobControl;
use xx_sys::imager::Failed;

use super::meter::Meter;
use crate::operations::FlashRequest;

/// What the view hears of its job.
pub(crate) enum Event {
    Progress(Progress),
    Ended(End),
}

/// How a write ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Written {
        report: Report,
        /// With "Eject when done": whether the drive let go, else what kept it.
        ejected: Option<Result<(), String>>,
    },
    Cancelled {
        written: u64,
    },
    Failed(Failure),
}

/// A failed write in words: a title, what it means, and the figures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub title: String,
    pub body: String,
    pub detail: String,
}

const PARTLY: &str = "The drive was only partly written. It won't work until it is written \
                      again or formatted.";

pub(super) fn failure(failed: &Failed) -> Failure {
    let failure = |title: String, body: &str, detail: String| Failure {
        title,
        body: body.into(),
        detail,
    };
    let bytes = |offset: &u64| format!("at byte {}", xx_core::format_count(*offset));
    match failed {
        Failed::Untouched(why) => failure(
            "Nothing was written".into(),
            "The drive is as it was.",
            why.clone(),
        ),
        Failed::Write(Error::Cancelled { written }) => {
            failure("Cancelled".into(), PARTLY, bytes(written))
        }
        Failed::Write(Error::Image { offset, error }) => failure(
            "The image couldn't be read".into(),
            &format!("It may be damaged: download it again. {PARTLY}"),
            format!("{error}, {}", bytes(offset)),
        ),
        Failed::Write(Error::Write { offset, error }) => failure(
            format!("Writing failed at {}", format_size(*offset)),
            &format!("The drive may have been unplugged, or it may be failing. {PARTLY}"),
            format!("{error}, {}", bytes(offset)),
        ),
        Failed::Write(Error::TooLarge { written }) => failure(
            "The image is larger than the drive".into(),
            PARTLY,
            format!("The drive was full {}", bytes(written)),
        ),
        Failed::Write(Error::ReadBack { offset, error }) => failure(
            format!("Reading the drive back failed at {}", format_size(*offset)),
            "The image was written but couldn't be checked. The drive may be failing.",
            format!("{error}, {}", bytes(offset)),
        ),
        Failed::Write(Error::Mismatch { offset }) => failure(
            format!(
                "The drive returned different data at {}",
                format_size(*offset)
            ),
            "What was read back doesn't match the image from that point on. The drive may be \
             failing, or not as large as it claims. Try another drive.",
            format!("First bad block {}", bytes(offset)),
        ),
    }
}

/// "462 MB of 754 MB · 38.4 MB/s · 8s left", with what is known.
pub(super) fn progress_text(progress: &Progress, meter: &Meter, now: Instant) -> String {
    let mut text = match progress.total {
        Some(total) => format!(
            "{} of {}",
            format_size(progress.done),
            format_size(total.max(progress.done))
        ),
        None => format_size(progress.done),
    };
    if let Some(speed) = meter.speed(now) {
        text.push_str(&format!(" · {}/s", format_size(speed)));
    }
    if let Some(left) = progress.total.and_then(|total| meter.left(total, now)) {
        text.push_str(&format!(" · {} left", duration(left)));
    }
    text
}

pub(super) fn duration(time: Duration) -> String {
    let seconds = time.as_secs_f64().ceil() as u64;
    if seconds < 60 {
        format!("{seconds} s")
    } else {
        format!("{} min {} s", seconds / 60, seconds % 60)
    }
}

pub(super) fn image_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Run one confirmed write on this thread. `card` takes the job card's text and progress.
pub(crate) fn run(
    request: FlashRequest,
    control: &JobControl,
    card: impl Fn(String, Option<f32>) + Sync,
) -> anyhow::Result<()> {
    let FlashRequest {
        job,
        name,
        device,
        eject,
        events,
    } = request;
    let image = image_name(&job.image.path);
    card(format!("Opening {name}"), None);
    let cancel = AtomicBool::new(control.is_cancelled());
    // The engine reports from this thread and from the reader's; one at a time is enough.
    let state = std::sync::Mutex::new((Meter::default(), None::<(Instant, Phase)>));
    let result = xx_sys::imager::flash(&job, &cancel, &|progress| {
        // Pausing holds the write here, between two blocks.
        if control.check().is_err() {
            cancel.store(true, Ordering::Relaxed);
            return;
        }
        let now = Instant::now();
        let Ok(mut state) = state.lock() else { return };
        let (meter, last) = &mut *state;
        if last.is_some_and(|(_, phase)| phase != progress.phase) {
            *meter = Meter::default();
        }
        meter.record(now, progress.done);
        if last.is_some_and(|(at, phase)| {
            phase == progress.phase && now.duration_since(at) < Duration::from_millis(100)
        }) {
            return;
        }
        *last = Some((now, progress.phase));
        let what = match progress.phase {
            Phase::Writing => "Writing to",
            Phase::Syncing => "Finishing",
            Phase::Verifying => "Verifying",
        };
        let fraction = progress
            .total
            .filter(|total| *total > 0)
            .map(|total| (progress.done as f32 / total as f32).min(1.));
        card(
            format!("{what} {name} · {}", progress_text(&progress, meter, now)),
            fraction,
        );
        let _ = events.try_send(Event::Progress(progress));
    });
    let end = match result {
        Ok(report) => {
            let ejected = eject.then(|| {
                card(format!("Ejecting {name}"), Some(1.));
                let disk = image_name(&device);
                xx_sys::drives::eject(&disk, None).map_err(|e| e.to_string())
            });
            card(written_text(&image, &name, &report, &ejected), Some(1.));
            End::Written { report, ejected }
        }
        Err(Failed::Write(Error::Cancelled { written })) => End::Cancelled { written },
        Err(failed) => End::Failed(failure(&failed)),
    };
    let _ = events.try_send(Event::Ended(end.clone()));
    match end {
        End::Written { .. } => Ok(()),
        End::Cancelled { written: 0 } => anyhow::bail!("Cancelled. {name} is as it was."),
        End::Cancelled { .. } => anyhow::bail!("Cancelled. {name} was only partly written."),
        End::Failed(f) => anyhow::bail!("{name}: {}. {}", f.title, f.detail),
    }
}

fn written_text(
    image: &str,
    name: &str,
    report: &Report,
    ejected: &Option<Result<(), String>>,
) -> String {
    let mut text = format!("{image} is on {name}");
    if report.verified {
        text.push_str(" · verified");
    }
    match ejected {
        Some(Ok(())) => text.push_str(" · ejected"),
        Some(Err(why)) => text.push_str(&format!(" · couldn't eject: {why}")),
        None => {}
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_says_what_happened_to_the_drive() {
        let untouched = failure(&Failed::Untouched("The drive is no longer there.".into()));
        assert_eq!(untouched.title, "Nothing was written");
        assert_eq!(untouched.detail, "The drive is no longer there.");
        let gone = failure(&Failed::Write(Error::Write {
            offset: 1 << 20,
            error: std::io::Error::other("Device not configured"),
        }));
        assert!(gone.body.contains("only partly written"), "{gone:?}");
        assert!(gone.detail.contains("Device not configured"));
        let bad = failure(&Failed::Write(Error::Mismatch { offset: 0 }));
        assert!(bad.title.starts_with("The drive returned different data"));
        // It was all written: nothing says "partly".
        assert!(!bad.body.contains("partly"));
    }

    #[test]
    fn progress_says_what_it_knows() {
        let now = Instant::now();
        let mut meter = Meter::default();
        meter.record(now, 0);
        let progress = Progress {
            phase: Phase::Writing,
            done: 0,
            total: None,
        };
        assert_eq!(progress_text(&progress, &meter, now), format_size(0));
        let later = now + Duration::from_secs(20);
        meter.record(later, 20_000_000);
        let progress = Progress {
            phase: Phase::Writing,
            done: 20_000_000,
            total: Some(40_000_000),
        };
        let text = progress_text(&progress, &meter, later);
        assert!(text.contains("/s"), "{text}");
        assert!(text.ends_with("20 s left"), "{text}");
        assert_eq!(duration(Duration::from_secs(61)), "1 min 1 s");
    }
}
