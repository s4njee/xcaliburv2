//! The Play policy runs on individual, unsmoothed delay samples. Changes to the
//! capture size need a fresh stream, so they use a longer settling period.
use std::time::{Duration, Instant};

use super::{LOW_FPS, PLAY_FLOOR, Quality};

const CUT_INTERVAL: Duration = Duration::from_millis(180);
const CUT_AT_FLOOR: Duration = Duration::from_millis(540);
const RAISE_INTERVAL: Duration = Duration::from_millis(220);
const CLEAN_TO_RAISE: Duration = Duration::from_millis(450);
const CLEAN_TO_RESIZE: Duration = Duration::from_secs(3);
const QUEUE_THRESHOLD: Duration = Duration::from_millis(8);

pub(crate) const PROBE_INTERVAL: Duration = Duration::from_millis(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    fn area(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    fn downscaled(self, factor: u32) -> Self {
        Self {
            width: (self.width * factor / 100) & !1,
            height: (self.height * factor / 100) & !1,
        }
    }
}

#[derive(PartialEq, Eq)]
pub(super) enum Change {
    Keep,
    Size(usize),
    OfferLowerFps,
}

pub(super) struct Policy {
    pub quality: Quality,
    pub ceiling: u32,
    pub full_fps: u32,
    sizes: Vec<Size>,
    tier: usize,
    floor_base: u32,
    applied_at: Option<Instant>,
    last_cut: Option<Instant>,
    clean_since: Option<Instant>,
    baseline: Option<Duration>,
    allow_resize: bool,
    offered: bool,
}

impl Policy {
    pub fn new(size: Size, fps: u32, ceiling: u32, startup: u32, allow_resize: bool) -> Self {
        let sizes = std::iter::once(size)
            .chain(
                [75, 50]
                    .into_iter()
                    .map(|factor| size.downscaled(factor))
                    .filter(|size| size.width.min(size.height) >= 540),
            )
            .collect();
        Self {
            quality: Quality { kbps: startup, fps },
            full_fps: fps,
            ceiling,
            sizes,
            tier: 0,
            floor_base: startup,
            applied_at: None,
            last_cut: None,
            clean_since: None,
            baseline: None,
            allow_resize,
            offered: false,
        }
    }

    pub fn size(&self, tier: usize) -> Size {
        self.sizes[tier]
    }

    pub fn tier(&self) -> usize {
        self.tier
    }

    pub fn resized(&mut self, tier: usize, now: Instant) {
        self.tier = tier;
        self.clean_since = None;
        self.applied_at = Some(now);
        self.last_cut = Some(now);
    }

    pub fn stop_resizing(&mut self) {
        self.allow_resize = false;
    }

    pub fn set_path(&mut self, startup: u32) {
        self.quality.kbps = self.quality.kbps.min(startup);
        self.floor_base = startup;
        self.clean_since = None;
        self.baseline = None;
        self.applied_at = None;
        self.last_cut = None;
        self.offered = false;
    }

    fn floor(&self, tier: usize, fps: u32) -> u32 {
        // Keep a per-pixel, per-frame bit budget, referenced to half of the
        // user or route's full-size bitrate. The encoder's absolute minimum is 1 Mbit/s.
        let rate =
            u128::from(self.floor_base) * u128::from(self.sizes[tier].area()) * u128::from(fps);
        let reference = 2 * u128::from(self.sizes[0].area()) * u128::from(self.full_fps);
        (rate / reference).clamp(1000, u128::from(self.ceiling)) as u32
    }

    pub fn observe(&mut self, now: Instant, rtt: Option<Duration>, lost: bool) -> Change {
        let mut queued = false;
        if let Some(rtt) = rtt {
            let base = self.baseline.map_or(rtt, |previous| previous.min(rtt));
            self.baseline = Some(base);
            queued = rtt >= base + QUEUE_THRESHOLD.max(base / 8);
        }
        if queued || lost {
            self.clean_since = None;
            return self.reduce(now);
        }
        if rtt.is_none() {
            return Change::Keep;
        }
        self.recover(now)
    }

    fn reduce(&mut self, now: Instant) -> Change {
        let floor = self.floor(self.tier, self.quality.fps);
        let elapsed = self
            .applied_at
            .map_or(Duration::MAX, |changed| now.duration_since(changed));
        if self.quality.kbps > floor
            && self
                .last_cut
                .is_none_or(|cut| now.duration_since(cut) >= CUT_INTERVAL)
        {
            self.quality.kbps =
                (u64::from(self.quality.kbps) * 82 / 100).max(u64::from(floor)) as u32;
            self.applied_at = Some(now);
            self.last_cut = Some(now);
        } else if self.quality.kbps <= floor && elapsed >= CUT_AT_FLOOR {
            if self.allow_resize && self.tier + 1 < self.sizes.len() {
                return Change::Size(self.tier + 1);
            }
            if self.quality.fps > PLAY_FLOOR {
                self.quality.fps = PLAY_FLOOR;
                self.applied_at = Some(now);
            } else if self.quality.fps > LOW_FPS && !self.offered {
                self.offered = true;
                return Change::OfferLowerFps;
            }
        }
        Change::Keep
    }

    pub fn accept_lower_fps(&mut self, now: Instant) {
        if self.offered && self.quality.fps > LOW_FPS {
            self.quality.fps = LOW_FPS;
            self.applied_at = Some(now);
        }
    }

    pub fn offered(&self) -> bool {
        self.offered
    }

    fn recover(&mut self, now: Instant) -> Change {
        let clean = now.duration_since(*self.clean_since.get_or_insert(now));
        if clean < CLEAN_TO_RAISE
            || self
                .applied_at
                .is_some_and(|at| now.duration_since(at) < RAISE_INTERVAL)
        {
            return Change::Keep;
        }
        self.offered = false;
        if self.quality.fps < self.full_fps {
            let next = if self.quality.fps < PLAY_FLOOR {
                self.full_fps.min(PLAY_FLOOR)
            } else {
                self.full_fps
            };
            if self.quality.kbps >= self.floor(self.tier, next) {
                self.quality.fps = next;
                self.applied_at = Some(now);
                return Change::Keep;
            }
        } else if self.allow_resize
            && self.tier > 0
            && clean >= CLEAN_TO_RESIZE
            && u64::from(self.quality.kbps)
                >= u64::from(self.floor(self.tier - 1, self.full_fps)) * 5 / 4
        {
            return Change::Size(self.tier - 1);
        }
        if self.quality.kbps < self.ceiling {
            self.quality.kbps = self
                .quality
                .kbps
                .saturating_add((self.quality.kbps / 5).max(200))
                .min(self.ceiling);
            self.applied_at = Some(now);
        }
        Change::Keep
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESKTOP: Size = Size {
        width: 1920,
        height: 1080,
    };
    const CLEAN: Option<Duration> = Some(Duration::from_millis(2));
    const QUEUED: Option<Duration> = Some(Duration::from_millis(26));

    #[test]
    fn delay_cuts_bitrate_on_the_first_queued_probe() {
        let start = Instant::now();
        let mut policy = Policy::new(DESKTOP, 120, 16_000, 16_000, true);
        policy.observe(start, CLEAN, false);
        policy.observe(
            start + PROBE_INTERVAL,
            Some(Duration::from_millis(7)),
            false,
        );
        assert_eq!(policy.quality.kbps, 16_000);
        assert!(policy.observe(start + 2 * PROBE_INTERVAL, QUEUED, false) == Change::Keep);
        assert_eq!(
            policy.quality,
            Quality {
                kbps: 13_120,
                fps: 120
            }
        );
        assert_eq!(policy.tier(), 0);
    }

    #[test]
    fn size_changes_keep_the_quality_floor_and_precede_refresh_loss() {
        let start = Instant::now();
        let mut policy = Policy::new(DESKTOP, 120, 16_000, 16_000, true);
        policy.observe(start, CLEAN, false);
        let mut sizes = Vec::new();
        for i in 1..350 {
            let now = start + PROBE_INTERVAL * i;
            if let Change::Size(tier) = policy.observe(now, QUEUED, false) {
                assert_eq!(policy.quality.fps, 120);
                sizes.push(policy.size(tier));
                policy.resized(tier, now);
            }
            assert!(policy.quality.kbps >= policy.floor(policy.tier(), policy.quality.fps));
        }
        assert_eq!(
            sizes,
            [
                Size {
                    width: 1440,
                    height: 810
                },
                Size {
                    width: 960,
                    height: 540
                }
            ]
        );
        assert_eq!(policy.quality.fps, 60);
        assert!(policy.offered());
        policy.accept_lower_fps(start + PROBE_INTERVAL * 350);
        assert_eq!(policy.quality.fps, 30);

        for i in 351..1000 {
            let now = start + PROBE_INTERVAL * i;
            if let Change::Size(tier) = policy.observe(now, CLEAN, false) {
                assert_eq!(policy.quality.fps, 120);
                policy.resized(tier, now);
            }
        }
        assert_eq!(
            policy.quality,
            Quality {
                kbps: 16_000,
                fps: 120
            }
        );
        assert_eq!(policy.tier(), 0);
    }

    #[test]
    fn off_lan_startup_ceiling_does_not_limit_clean_recovery() {
        let start = Instant::now();
        let mut policy = Policy::new(DESKTOP, 120, 7000, 6000, true);
        for i in 0..60 {
            policy.observe(start + PROBE_INTERVAL * i, CLEAN, false);
        }
        assert_eq!(
            policy.quality,
            Quality {
                kbps: 7000,
                fps: 120
            }
        );
    }
}
