//! What a whole session measured, for the report after it (P11.2). [`crate::timing`] keeps only
//! the last ten seconds and starts again on every connection; this keeps going.

use serde::{Deserialize, Serialize};
use streetlight_client_core::{FrameOrigin, Stats};

use crate::timing::FrameTimes;

/// Tenths of a millisecond, up to one second; longer times count in the last bucket.
const BUCKETS: usize = 10_001;
const WORST_STALLS: usize = 5;

/// Percentiles in milliseconds, to a tenth. One second stands for one second or more.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Percentiles {
    pub samples: u64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
}

/// A gap between shown frames whose cause the viewer saw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stall {
    /// Seconds into the session, counted from the first frame shown.
    pub at_s: f64,
    pub duration_ms: f64,
    pub cause: String,
}

/// What the network link carried, over every connection of the session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkUse {
    pub reconnects: u32,
    pub frames_received: u64,
    pub frames_decoded: u64,
    pub frames_lost: u64,
    pub frames_recovered: u64,
    pub decode_errors: u64,
    pub audio_underruns: u64,
    pub average_mbps: f64,
    pub round_trip_ms: Option<Percentiles>,
}

/// What the window showed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Window {
    pub frames_shown: u64,
    /// Between frames of a changing picture; the repeats of a still one are left out.
    pub frame_interval_ms: Option<Percentiles>,
    pub decode_ms: Option<Percentiles>,
    pub receive_to_present_ms: Option<Percentiles>,
    /// Only while the two clocks agreed closely enough.
    pub capture_to_present_ms: Option<Percentiles>,
    pub stalls: u64,
    /// The longest ones, longest first.
    pub worst_stalls: Vec<Stall>,
}

pub(crate) struct Shown {
    pub times: FrameTimes,
    pub capture_to_present_us: Option<u64>,
}

#[derive(Default)]
struct Histogram {
    counts: Vec<u32>,
    total: u64,
}

impl Histogram {
    fn add(&mut self, micros: u64) {
        if self.counts.is_empty() {
            self.counts.resize(BUCKETS, 0);
        }
        let bucket = ((micros + 50) / 100).min(BUCKETS as u64 - 1) as usize;
        self.counts[bucket] = self.counts[bucket].saturating_add(1);
        self.total += 1;
    }

    fn percentiles(&self) -> Option<Percentiles> {
        let rank = |p: u64| {
            let wanted = (self.total * p).div_ceil(100);
            let mut seen = 0;
            let bucket = self
                .counts
                .iter()
                .position(|&n| {
                    seen += u64::from(n);
                    seen >= wanted
                })
                .unwrap_or(0);
            bucket as f64 / 10.0
        };
        (self.total > 0).then(|| Percentiles {
            samples: self.total,
            p50: rank(50),
            p95: rank(95),
            p99: rank(99),
        })
    }
}

#[derive(Default)]
pub(crate) struct Session {
    /// Counts from connections that have ended.
    past: LinkUse,
    mbps_sum: f64,
    mbps_samples: u32,
    round_trip: Histogram,
    first_shown: Option<u64>,
    last: Option<FrameTimes>,
    window: Window,
    interval: Histogram,
    decode: Histogram,
    present: Histogram,
    capture: Histogram,
}

impl Session {
    pub fn add(&mut self, stats: &Stats) {
        let past = &mut self.past;
        past.frames_received += stats.frames;
        past.frames_decoded += stats.frames_decoded;
        past.frames_lost += stats.frames_lost;
        past.frames_recovered += stats.frames_recovered;
        past.decode_errors += stats.decode_errors;
        past.audio_underruns += stats.audio_underruns;
        // The next connection's first frame does not follow this one's last.
        self.last = None;
    }

    pub fn reconnected(&mut self, old: &Stats) {
        self.add(old);
        self.past.reconnects += 1;
    }

    pub fn sample(&mut self, stats: &Stats) {
        self.mbps_sum += f64::from(stats.mbps);
        self.mbps_samples += 1;
        if stats.rtt_ms > 0.0 {
            self.round_trip.add((stats.rtt_ms * 1000.0) as u64);
        }
    }

    pub fn shown(&mut self, frame: Shown) {
        let times = frame.times;
        let first = *self.first_shown.get_or_insert(times.submitted);
        self.window.frames_shown += 1;
        self.decode
            .add(times.decoded.saturating_sub(times.decode_started));
        self.present
            .add(times.submitted.saturating_sub(times.received));
        if let Some(micros) = frame.capture_to_present_us {
            self.capture.add(micros);
        }
        if let Some(last) = self.last.replace(times) {
            let gap = times.gap_from(&last);
            // Nothing arrived, and nothing here explains it: most often the screen was still.
            let quiet = gap.as_ref().is_some_and(|gap| {
                matches!(gap.reason, "unchanged_screen" | "upstream_unattributed")
            });
            if !quiet && times.context.origin != FrameOrigin::Refresh {
                self.interval
                    .add(times.submitted.saturating_sub(last.submitted));
            }
            if let Some(gap) = gap.filter(|_| !quiet) {
                self.window.stalls += 1;
                let worst = &mut self.window.worst_stalls;
                worst.push(Stall {
                    at_s: last.submitted.saturating_sub(first) as f64 / 1e6,
                    duration_ms: gap.duration as f64 / 1000.0,
                    cause: gap.reason.into(),
                });
                worst.sort_by(|a, b| b.duration_ms.total_cmp(&a.duration_ms));
                worst.truncate(WORST_STALLS);
            }
        }
    }

    pub fn link(&self, current: &Stats) -> LinkUse {
        let past = &self.past;
        LinkUse {
            reconnects: past.reconnects,
            frames_received: past.frames_received + current.frames,
            frames_decoded: past.frames_decoded + current.frames_decoded,
            frames_lost: past.frames_lost + current.frames_lost,
            frames_recovered: past.frames_recovered + current.frames_recovered,
            decode_errors: past.decode_errors + current.decode_errors,
            audio_underruns: past.audio_underruns + current.audio_underruns,
            average_mbps: self.mbps_sum / f64::from(self.mbps_samples.max(1)),
            round_trip_ms: self.round_trip.percentiles(),
        }
    }

    pub fn window(&self) -> Option<Window> {
        (self.window.frames_shown > 0).then(|| Window {
            frame_interval_ms: self.interval.percentiles(),
            decode_ms: self.decode.percentiles(),
            receive_to_present_ms: self.present.percentiles(),
            capture_to_present_ms: self.capture.percentiles(),
            ..self.window.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use streetlight_client_core::VideoContext;

    fn shown(at: u64, frames_lost: u64, origin: FrameOrigin) -> Shown {
        Shown {
            times: FrameTimes {
                received: at,
                decode_started: at + 100,
                decoded: at + 2_100,
                upload_started: at + 2_200,
                uploaded: at + 2_300,
                submitted: at + 5_000,
                context: VideoContext {
                    frames_lost,
                    origin,
                    ..VideoContext::default()
                },
            },
            capture_to_present_us: Some(12_000),
        }
    }

    #[test]
    fn a_session_keeps_its_worst_stalls_and_leaves_out_a_still_screen() {
        let fresh = VideoContext::default().origin;
        let mut session = Session::default();
        for frame in 0..100 {
            session.shown(shown(frame * 16_000, 0, fresh));
        }
        // Three still seconds, then a lost packet's 200 ms.
        session.shown(shown(5_000_000, 0, FrameOrigin::Refresh));
        session.shown(shown(5_200_000, 1, fresh));
        let window = session.window().unwrap();
        assert_eq!(window.frames_shown, 102);
        let interval = window.frame_interval_ms.unwrap();
        assert_eq!((interval.samples, interval.p50), (100, 16.0));
        assert_eq!(window.stalls, 1);
        assert_eq!(window.worst_stalls[0].cause, "network_loss");
        assert_eq!(window.worst_stalls[0].duration_ms, 200.0);
        assert_eq!(window.worst_stalls[0].at_s, 5.0);
        assert_eq!(window.decode_ms.unwrap().p95, 2.0);
        assert_eq!(window.capture_to_present_ms.unwrap().p50, 12.0);
    }

    #[test]
    fn counts_add_up_over_reconnections() {
        let stats = |frames, rtt_ms, mbps| Stats {
            frames,
            rtt_ms,
            mbps,
            ..Stats::default()
        };
        let mut session = Session::default();
        session.sample(&stats(10, 4.0, 10.0));
        session.reconnected(&stats(100, 4.0, 0.0));
        session.sample(&stats(5, 8.0, 20.0));
        let link = session.link(&stats(20, 8.0, 0.0));
        assert_eq!((link.reconnects, link.frames_received), (1, 120));
        assert_eq!(link.average_mbps, 15.0);
        let rtt = link.round_trip_ms.unwrap();
        assert_eq!((rtt.p50, rtt.p99), (4.0, 8.0));
        assert!(session.window().is_none(), "nothing was shown");
    }

    #[test]
    fn times_over_a_second_count_as_one() {
        let mut histogram = Histogram::default();
        histogram.add(9_000_000);
        assert_eq!(histogram.percentiles().unwrap().p50, 1000.0);
    }
}
