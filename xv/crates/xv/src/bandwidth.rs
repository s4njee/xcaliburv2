//! A conservative startup ceiling and a sustained-congestion check for frame cadence.
//! Streetlight still handles the faster encoder bitrate changes within each ceiling.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use xv_viewer::Link;
use xv_viewer::core::{Client, Stats};

mod play;

pub(crate) use play::PROBE_INTERVAL;

const START_KBPS: u32 = 6_000;
const LOW_KBPS: u32 = 2_000;
const WEAK_KBPS: u32 = 3_000;
const LOW_FPS: u32 = 30;
const PLAY_FLOOR: u32 = 60;
const BAD_WINDOWS: u8 = 3;
const CLEAR_WINDOWS: u8 = 6;
const RTT_SAMPLES: usize = 20;

pub(crate) fn initial_ceiling(requested: u32, off_lan: bool) -> u32 {
    if off_lan {
        requested.min(START_KBPS)
    } else {
        requested
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Quality {
    kbps: u32,
    fps: u32,
}

struct Policy {
    full: Quality,
    current: Quality,
    bad: u8,
    clean: u8,
    offered: bool,
}

impl Policy {
    fn new(kbps: u32, fps: u32, off_lan: bool) -> Self {
        let full = Quality { kbps, fps };
        Self {
            full,
            current: Quality {
                kbps: initial_ceiling(kbps, off_lan),
                fps,
            },
            bad: 0,
            clean: 0,
            offered: false,
        }
    }

    fn sample(&mut self, congested: bool, play: bool) -> bool {
        if congested {
            self.clean = 0;
            self.bad += 1;
            if self.bad < BAD_WINDOWS {
                return false;
            }
            self.bad = 0;
            self.current.kbps = (self.current.kbps * 3 / 4).max(self.full.kbps.min(LOW_KBPS));
            if self.current.kbps > WEAK_KBPS || self.current.fps <= LOW_FPS {
                return false;
            }
            if !play {
                self.current.fps = LOW_FPS;
            } else if self.current.fps > PLAY_FLOOR {
                self.current.fps = PLAY_FLOOR;
            } else if !self.offered {
                self.offered = true;
                return true;
            }
        } else {
            self.bad = 0;
            self.clean += 1;
            if self.clean >= CLEAR_WINDOWS {
                self.clean = 0;
                self.offered = false;
                self.current.kbps =
                    (self.current.kbps + (self.current.kbps / 4).max(1_000)).min(self.full.kbps);
                if self.current.kbps >= self.full.kbps.min(START_KBPS) {
                    self.current.fps = self.full.fps;
                }
            }
        }
        false
    }
}

pub(crate) struct Monitor {
    policy: Policy,
    off_lan: bool,
    play: bool,
    last: Option<Stats>,
    sampled: Instant,
    rtt: VecDeque<f32>,
    applied: Option<Quality>,
    live_play: Option<LivePlay>,
    can_resize: bool,
}

struct LivePlay {
    policy: play::Policy,
    applied: Option<Quality>,
    last_probe: Option<u64>,
    sampled: Instant,
    last_stats: Stats,
}

pub(crate) struct Resize {
    pub size: (u32, u32),
    pub kbps: u32,
    tier: usize,
}

impl Monitor {
    pub fn new(kbps: u32, fps: u32, off_lan: bool, can_resize: bool) -> Self {
        Self {
            policy: Policy::new(kbps, fps, off_lan),
            off_lan,
            play: false,
            last: None,
            sampled: Instant::now(),
            rtt: VecDeque::with_capacity(RTT_SAMPLES),
            applied: None,
            live_play: None,
            can_resize,
        }
    }

    pub fn poll(
        &mut self,
        client: &Client,
        link: &Link,
        off_lan: bool,
        say: impl Fn(String),
    ) -> Option<Resize> {
        if link.is_play() && client.supports_play_video_quality() {
            return self.poll_play(client, link, off_lan, say);
        }
        if let Some(play) = self.live_play.take() {
            self.applied = None;
            self.sampled = Instant::now() - Duration::from_secs(1);
            self.policy.current = Quality {
                kbps: play.policy.quality.kbps,
                fps: self.policy.full.fps,
            };
            self.last = None;
            link.clear_frame_rate_prompt();
            if play.policy.tier() > 0 && self.can_resize {
                let size = play.policy.size(0);
                return Some(Resize {
                    size: (size.width, size.height),
                    kbps: self.policy.current.kbps,
                    tier: 0,
                });
            }
        }
        if !client.supports_video_quality() || self.sampled.elapsed() < Duration::from_secs(1) {
            return None;
        }
        self.sampled = Instant::now();
        let previous = self.policy.current;
        let play = link.is_play();
        if play != self.play {
            self.play = play;
            self.policy.bad = 0;
            self.policy.offered = false;
            link.clear_frame_rate_prompt();
            if play {
                self.policy.current.fps = self
                    .policy
                    .current
                    .fps
                    .max(self.policy.full.fps.min(PLAY_FLOOR));
            }
        }
        if off_lan != self.off_lan {
            self.off_lan = off_lan;
            self.rtt.clear();
            self.last = None;
            self.policy.bad = 0;
            self.policy.clean = 0;
            self.policy.offered = false;
            link.clear_frame_rate_prompt();
            if off_lan {
                self.policy.current.kbps = initial_ceiling(previous.kbps, true);
            }
        }
        let stats = client.stats();
        // A still screen can send few frames on a healthy connection. Use actual
        // transport feedback instead of treating low content FPS as congestion.
        if let Some(last) = self.last.replace(stats.clone()) {
            let lost = stats.frames_lost.saturating_sub(last.frames_lost);
            let recovered = stats.frames_recovered.saturating_sub(last.frames_recovered);
            let frames = stats.frames.saturating_sub(last.frames);
            if frames + lost > 0 {
                let rtt = stats.rtt_ms;
                if rtt.is_finite() && rtt > 0.0 {
                    if self.rtt.len() == RTT_SAMPLES {
                        self.rtt.pop_front();
                    }
                    self.rtt.push_back(rtt);
                }
                let baseline = self.rtt.iter().copied().reduce(f32::min).unwrap_or(rtt);
                let congested = lost > (frames / 50).max(1)
                    || recovered > (frames / 20).max(2)
                    || (rtt > baseline + 30.0 && rtt > baseline * 1.5);
                if self.policy.sample(congested, play) {
                    if link.frame_rate_prompt_available() {
                        link.request_lower_frame_rate();
                        say(format!(
                            "weak connection at {} fps, asking whether to use {LOW_FPS} fps",
                            self.policy.current.fps
                        ));
                    } else {
                        say(format!(
                            "weak connection, keeping {} fps without an interactive confirmation",
                            self.policy.current.fps
                        ));
                    }
                }
                if !self.policy.offered || !play {
                    link.clear_frame_rate_prompt();
                }
            }
        }
        if link.take_frame_rate_answer() == Some(true) && self.policy.offered && play {
            self.policy.current.fps = LOW_FPS;
        }
        let next = self.policy.current;
        if self.applied != Some(next) {
            client.set_video_quality(next.kbps, next.fps);
            self.applied = Some(next);
        }
        if next != previous {
            say(format!(
                "video quality adjusted to {} kbit/s ceiling at up to {} fps",
                next.kbps, next.fps
            ));
        }
        None
    }

    fn poll_play(
        &mut self,
        client: &Client,
        link: &Link,
        off_lan: bool,
        say: impl Fn(String),
    ) -> Option<Resize> {
        let now = Instant::now();
        let ceiling = self.policy.full.kbps.max(1000);
        let startup = initial_ceiling(ceiling, off_lan);
        let play = self.live_play.get_or_insert_with(|| {
            let info = link.info();
            let size = play::Size {
                width: info.width,
                height: info.height,
            };
            link.clear_frame_rate_prompt();
            LivePlay {
                policy: play::Policy::new(size, info.fps, ceiling, startup, self.can_resize),
                applied: None,
                last_probe: client.play_delay().map(|(sent, _)| sent),
                sampled: now,
                last_stats: client.stats(),
            }
        });
        if off_lan != self.off_lan {
            play.policy.set_path(startup);
            self.off_lan = off_lan;
            link.clear_frame_rate_prompt();
        }
        client.probe_play_delay();
        let rtt = client.play_delay().and_then(|(sent, delay)| {
            if play.last_probe == Some(sent) {
                return None;
            }
            play.last_probe = Some(sent);
            Some(delay)
        });
        let lost = if now.duration_since(play.sampled) >= Duration::from_millis(240) {
            play.sampled = now;
            let stats = client.stats();
            let previous = std::mem::replace(&mut play.last_stats, stats.clone());
            let frames = stats.frames.saturating_sub(previous.frames);
            stats.frames_lost.saturating_sub(previous.frames_lost) > (frames / 25).max(1)
                || stats
                    .frames_recovered
                    .saturating_sub(previous.frames_recovered)
                    > (frames / 10).max(2)
        } else {
            false
        };
        let change = play.policy.observe(now, rtt, lost);
        if change == play::Change::OfferLowerFps && link.frame_rate_prompt_available() {
            link.request_lower_frame_rate();
            say(format!(
                "weak connection at {} fps, asking whether to use {LOW_FPS} fps",
                play.policy.quality.fps
            ));
        }
        if link.take_frame_rate_answer() == Some(true) {
            play.policy.accept_lower_fps(now);
        }
        if !play.policy.offered() {
            link.clear_frame_rate_prompt();
        }
        let quality = play.policy.quality;
        if play.applied != Some(quality) {
            client.set_play_video_quality(quality.kbps, quality.fps);
            if play.applied.is_some() {
                say(format!(
                    "play video adjusted to {} kbit/s at up to {} fps",
                    quality.kbps, quality.fps
                ));
            }
            play.applied = Some(quality);
        }
        let play::Change::Size(tier) = change else {
            return None;
        };
        let size = play.policy.size(tier);
        Some(Resize {
            size: (size.width, size.height),
            kbps: quality.kbps,
            tier,
        })
    }

    pub fn resize_finished(&mut self, resize: Resize, succeeded: bool, stats: Stats) {
        self.can_resize &= succeeded;
        if let Some(play) = &mut self.live_play {
            play.applied = None;
            play.last_stats = stats;
            play.sampled = Instant::now();
            if succeeded {
                play.policy.resized(resize.tier, play.sampled);
            } else {
                play.policy.stop_resizing();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_lan_starts_capped_and_work_recovers_its_requested_quality() {
        let mut policy = Policy::new(8_000, 60, true);
        assert_eq!(
            policy.current,
            Quality {
                kbps: 6_000,
                fps: 60
            }
        );
        assert_eq!(initial_ceiling(8_000, false), 8_000);
        assert_eq!(initial_ceiling(3_000, true), 3_000);
        for _ in 0..12 {
            assert!(!policy.sample(true, false));
        }
        assert_eq!(
            policy.current,
            Quality {
                kbps: 2_000,
                fps: 30
            }
        );
        for _ in 0..50 {
            assert!(!policy.sample(false, false));
        }
        assert_eq!(policy.current, policy.full);
    }

    #[test]
    fn play_keeps_sixty_until_the_viewer_chooses_a_lower_rate() {
        let mut policy = Policy::new(6_000, 120, true);
        let offers = (0..18).filter(|_| policy.sample(true, true)).count();
        assert_eq!(offers, 1);
        assert_eq!(
            policy.current,
            Quality {
                kbps: 2_000,
                fps: 60
            }
        );
        for _ in 0..50 {
            assert!(!policy.sample(false, true));
        }
        assert_eq!(policy.current, policy.full);
    }
}
