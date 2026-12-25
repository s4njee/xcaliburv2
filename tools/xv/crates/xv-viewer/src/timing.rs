//! Viewer timings for frames submitted to the presentation surface.

use std::collections::VecDeque;

use serde_json::{Map, Value, json};
use streetlight_client_core::{FrameOrigin, VideoContext};

const WINDOW_US: u64 = 10_000_000;
const STALL_US: u64 = 50_000;

#[derive(Clone, Copy)]
pub(crate) struct FrameTimes {
    pub received: u64,
    pub decode_started: u64,
    pub decoded: u64,
    pub upload_started: u64,
    pub uploaded: u64,
    pub submitted: u64,
    pub context: VideoContext,
}

const STAGES: [&str; 6] = [
    "receive_to_decode",
    "decode",
    "queue",
    "upload",
    "present_submit",
    "receive_to_present_submit",
];

impl FrameTimes {
    fn stages(&self) -> [u64; STAGES.len()] {
        [
            self.decode_started.saturating_sub(self.received),
            self.decoded.saturating_sub(self.decode_started),
            self.upload_started.saturating_sub(self.decoded),
            self.uploaded.saturating_sub(self.upload_started),
            self.submitted.saturating_sub(self.uploaded),
            self.submitted.saturating_sub(self.received),
        ]
    }

    pub(crate) fn gap_from(&self, last: &Self) -> Option<Gap> {
        let duration = self.submitted.saturating_sub(last.submitted);
        if duration <= STALL_US {
            return None;
        }
        let present = self
            .submitted
            .saturating_sub(self.decoded.max(last.submitted));
        let decode = self
            .decoded
            .saturating_sub(self.decode_started.max(last.submitted));
        let reason = if present > STALL_US {
            "present_stall"
        } else if decode > STALL_US {
            "decode_stall"
        } else if self.context.keyframe_recoveries > last.context.keyframe_recoveries {
            "waiting_for_keyframe"
        } else if self.context.frames_lost > last.context.frames_lost {
            "network_loss"
        } else if self.context.origin == FrameOrigin::Refresh {
            "unchanged_screen"
        } else {
            "upstream_unattributed"
        };
        Some(Gap {
            ended: self.submitted,
            duration,
            reason,
        })
    }
}

pub(crate) struct Gap {
    ended: u64,
    pub(crate) duration: u64,
    pub(crate) reason: &'static str,
}

#[derive(Default)]
pub(crate) struct Timing {
    frames: VecDeque<FrameTimes>,
    gaps: VecDeque<Gap>,
}

impl Timing {
    /// Keeps a frame's times. Returns why it was late, if it was for a reason seen from here.
    pub(crate) fn record(&mut self, times: FrameTimes) -> Option<&'static str> {
        let mut stall = None;
        if let Some(gap) = self.frames.back().and_then(|last| times.gap_from(last)) {
            tracing::debug!(
                gap_ms = gap.duration as f64 / 1000.0,
                cause = gap.reason,
                "viewer frame gap"
            );
            if !matches!(gap.reason, "unchanged_screen" | "upstream_unattributed") {
                stall = Some(gap.reason);
            }
            self.gaps.push_back(gap);
        }
        let cutoff = times.submitted.saturating_sub(WINDOW_US);
        while self.frames.front().is_some_and(|f| f.submitted < cutoff) {
            self.frames.pop_front();
        }
        while self.gaps.front().is_some_and(|gap| gap.ended < cutoff) {
            self.gaps.pop_front();
        }
        self.frames.push_back(times);
        stall
    }

    pub(crate) fn presented_since(&self, since_us: u64) -> bool {
        self.frames
            .back()
            .is_some_and(|frame| frame.submitted >= since_us)
    }

    pub(crate) fn drawing_ms(&self) -> Option<f64> {
        self.frames
            .back()
            .map(|f| f.submitted.saturating_sub(f.upload_started) as f64 / 1000.)
    }

    pub(crate) fn gaps(&self, now_us: u64) -> Value {
        let cutoff = now_us.saturating_sub(WINDOW_US);
        Value::Array(self.gaps.iter().filter(|gap| gap.ended >= cutoff).map(|gap| {
            json!({ "duration_ms": gap.duration as f64 / 1000.0, "cause": gap.reason })
        }).collect())
    }

    pub(crate) fn report(&self, now_us: u64) -> Map<String, Value> {
        let cutoff = now_us.saturating_sub(WINDOW_US);
        let mut stages: [Vec<u64>; STAGES.len()] = Default::default();
        for frame in self.frames.iter().filter(|f| f.submitted >= cutoff) {
            for (distribution, value) in stages.iter_mut().zip(frame.stages()) {
                distribution.push(value);
            }
        }
        STAGES
            .into_iter()
            .zip(stages)
            .filter_map(|(name, mut values)| {
                let count = values.len();
                if count == 0 {
                    return None;
                }
                values.sort_unstable();
                let rank = |p: usize| values[(p * count).div_ceil(100) - 1] as f64 / 1000.0;
                Some((
                    name.into(),
                    json!({
                        "samples": count, "p50": rank(50), "p95": rank(95), "p99": rank(99)
                    }),
                ))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timeline(at: u64, decode_us: u64) -> FrameTimes {
        FrameTimes {
            received: at,
            decode_started: at + 10,
            decoded: at + 10 + decode_us,
            upload_started: at + 20 + decode_us,
            uploaded: at + 30 + decode_us,
            submitted: at + 40 + decode_us,
            context: VideoContext::default(),
        }
    }

    #[test]
    fn stages_sum_to_the_total_for_each_frame() {
        let [receive, decode, queue, upload, submit, total] = timeline(100, 2000).stages();
        assert_eq!(total, receive + decode + queue + upload + submit);
        assert_eq!(total, 2040);
    }

    #[test]
    fn reporting_uses_the_last_ten_seconds_and_does_not_consume_samples() {
        let mut timing = Timing::default();
        timing.record(timeline(0, 10));
        timing.record(timeline(WINDOW_US, 2000));
        timing.record(timeline(WINDOW_US + 100_000, 4000));
        let now = WINDOW_US + 110_000;
        let report = timing.report(now);
        assert_eq!(
            report["decode"],
            json!({ "samples": 2, "p50": 2.0, "p95": 4.0, "p99": 4.0 })
        );
        assert_eq!(report["upload"]["p99"], json!(0.01));
        assert_eq!(report, timing.report(now));
        assert!(timing.report(2 * WINDOW_US + 200_000).is_empty());
    }

    #[test]
    fn gaps_report_observed_causes_without_guessing_about_the_host() {
        let previous = timeline(0, 100);
        let mut frame = timeline(60_000, 100);
        assert_eq!(
            frame.gap_from(&previous).unwrap().reason,
            "upstream_unattributed"
        );
        frame.context.origin = FrameOrigin::Refresh;
        assert_eq!(
            frame.gap_from(&previous).unwrap().reason,
            "unchanged_screen"
        );
        frame.context.frames_lost = 1;
        assert_eq!(frame.gap_from(&previous).unwrap().reason, "network_loss");
        frame.context.keyframe_recoveries = 1;
        assert_eq!(
            frame.gap_from(&previous).unwrap().reason,
            "waiting_for_keyframe"
        );
        frame.submitted += 60_000;
        assert_eq!(frame.gap_from(&previous).unwrap().reason, "present_stall");
        assert_eq!(
            timeline(0, 60_000).gap_from(&previous).unwrap().reason,
            "decode_stall"
        );
        assert!(timeline(STALL_US, 100).gap_from(&previous).is_none());
    }
}
