//! Machines that get too hot or draw too much (backlog.md G17.3): `max_temp` and `max_watts` in
//! hosts.toml, and `max_watts` of the whole fleet in xdis2.toml. The share of the processor goes
//! down in small steps, and up again slowly. Nothing here reads a clock.

use std::time::{Duration, Instant};

/// A reading counts by its average over about this time, and for this long.
const SMOOTH: Duration = Duration::from_secs(10);
const FRESH: Duration = Duration::from_secs(30);
/// A lower share needs this long to show.
const DOWN: Duration = Duration::from_secs(20);
/// The first wait before more is allowed. It doubles each time that this was too much.
const UP: Duration = Duration::from_secs(2 * 60);
const LONGEST: Duration = Duration::from_secs(30 * 60);
const LOWEST: u8 = 10;
/// Only this far below the limits does it go up.
const COOLER: f64 = 3.0;
const LESS: f64 = 0.95;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Limits {
    pub max_temp: Option<f64>,
    pub max_watts: Option<f64>,
}

#[derive(Clone, Copy, Debug)]
struct Average {
    value: f64,
    at: Instant,
}

impl Average {
    fn add(this: &mut Option<Self>, value: Option<f64>, now: Instant) {
        *this = this.filter(|old| now.saturating_duration_since(old.at) < FRESH);
        let Some(value) = value.filter(|value| value.is_finite() && *value > 0.0) else {
            return;
        };
        let value = this.map_or(value, |old| {
            let time = now.saturating_duration_since(old.at).as_secs_f64();
            old.value + (value - old.value) * (1.0 - (-time / SMOOTH.as_secs_f64()).exp())
        });
        *this = Some(Self { value, at: now });
    }
}

#[derive(Clone, Debug)]
struct Held {
    percent: u8,
    why: String,
    changed: Instant,
    /// The last change was one up.
    rose: bool,
    wait: Duration,
}

/// What is known of one machine.
#[derive(Clone, Debug, Default)]
pub(crate) struct State {
    temp: Option<Average>,
    watts: Option<Average>,
    /// The most that it drew.
    peak: f64,
    held: Option<Held>,
}

impl State {
    /// The most that its tasks may use now, in percent.
    pub fn percent(&self) -> Option<u8> {
        self.held.as_ref().map(|held| held.percent)
    }

    pub fn why(&self) -> Option<&str> {
        self.held.as_ref().map(|held| held.why.as_str())
    }

    pub fn knows_temp(&self) -> bool {
        self.temp.is_some()
    }

    pub fn watts(&self) -> Option<f64> {
        self.watts.map(|watts| watts.value)
    }

    pub fn peak(&self) -> f64 {
        self.peak
    }

    pub fn read(&mut self, temp: Option<f64>, watts: Option<f64>, now: Instant) {
        Average::add(&mut self.temp, temp, now);
        Average::add(&mut self.watts, watts, now);
        self.peak = self.peak.max(self.watts().unwrap_or(0.0));
    }

    /// Goes one step up or down if it is time. A limit without a reading does nothing.
    pub fn look(&mut self, limits: Limits, now: Instant) {
        let temp = self.temp.map(|temp| temp.value).zip(limits.max_temp);
        let watts = self.watts().zip(limits.max_watts);
        if temp.is_none() && watts.is_none() {
            self.held = None;
            return;
        }
        // How far it is over, as a share of the limit.
        let over = |pair: Option<(f64, f64)>| pair.map_or(0.0, |(value, most)| value / most - 1.0);
        let (hot, hungry) = (over(temp), over(watts));
        let waited = |since: Instant, time| now.saturating_duration_since(since) >= time;
        if hot > 0.0 || hungry > 0.0 {
            if let Some(held) = &self.held
                && !waited(held.changed, DOWN)
            {
                return;
            }
            let step = match hot.max(hungry) {
                far if far > 0.2 => 20,
                near if near < 0.03 => 5,
                _ => 10,
            };
            let why = if hot >= hungry {
                temp.map(|(value, most)| format!("{value:.0} °C, and {most:.0} °C is the most"))
            } else {
                watts.map(|(value, most)| format!("{value:.0} W, and {most:.0} W is the most"))
            };
            let before = self.held.take();
            let wait = match &before {
                Some(held) if held.rose => (held.wait * 2).min(LONGEST),
                Some(held) => held.wait,
                None => UP,
            };
            let percent = before.map_or(100, |held| held.percent);
            self.held = Some(Held {
                percent: percent.saturating_sub(step).max(LOWEST),
                why: why.unwrap_or_default(),
                changed: now,
                rose: false,
                wait,
            });
            return;
        }
        let room = temp.is_none_or(|(value, most)| value <= most - COOLER)
            && watts.is_none_or(|(value, most)| value <= most * LESS);
        if let Some(held) = &mut self.held
            && room
            && waited(held.changed, held.wait)
        {
            held.percent += 5;
            held.changed = now;
            held.rose = true;
            if held.percent >= 100 {
                self.held = None;
            }
        }
    }
}

/// One machine that shares the fleet's power.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Consumer {
    pub watts: f64,
    pub peak: f64,
    /// Frames a second for each watt. None: it does not encode, so there is nothing to hold back.
    pub frames: Option<f64>,
}

/// How much each may draw so that all stay below `most`: what is left beside the ones that do not
/// encode, by the frames that each makes of a watt, and to nobody more than it can use.
pub(crate) fn share(most: f64, machines: &[Consumer]) -> Vec<f64> {
    let idle = machines.iter().filter(|machine| machine.frames.is_none());
    let mut left = (most - idle.map(|machine| machine.watts).sum::<f64>()).max(0.0);
    // Room above the peak, or it would count as being at its limit.
    let can_use = |machine: &Consumer| machine.peak * 1.1;
    let mut shares: Vec<Option<f64>> = machines
        .iter()
        .map(|machine| machine.frames.is_none().then(|| can_use(machine)))
        .collect();
    loop {
        let open = || (0..machines.len()).filter(|&i| shares[i].is_none());
        let weight = |i: usize| machines[i].frames.unwrap_or(0.0).max(1e-9);
        let all: f64 = open().map(weight).sum();
        let full: Vec<usize> = open()
            .filter(|&i| left * weight(i) / all >= can_use(&machines[i]))
            .collect();
        if full.is_empty() {
            let rest: Vec<_> = open().map(|i| (i, left * weight(i) / all)).collect();
            for (i, watts) in rest {
                shares[i] = Some(watts);
            }
            break;
        }
        for i in full {
            shares[i] = Some(can_use(&machines[i]));
            left -= can_use(&machines[i]);
        }
    }
    shares.into_iter().map(Option::unwrap_or_default).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A processor of `heat` °C above the room at full load, which takes a minute to warm up.
    fn run(state: &mut State, heat: f64, most: f64, from: Instant, minutes: u64) -> (f64, u32) {
        let limits = Limits {
            max_temp: Some(most),
            max_watts: None,
        };
        let (mut temp, mut changes, mut last) = (40.0, 0, state.percent());
        for second in 0..minutes * 60 {
            let share = f64::from(state.percent().unwrap_or(100)) / 100.0;
            temp += (25.0 + heat * share - temp) / 60.0;
            let now = from + Duration::from_secs(second);
            state.read(Some(temp), None, now);
            state.look(limits, now);
            changes += u32::from(state.percent() != last);
            last = state.percent();
        }
        (temp, changes)
    }

    #[test]
    fn a_hot_machine_settles_below_its_limit() {
        let mut state = State::default();
        let start = Instant::now();
        let (temp, _) = run(&mut state, 75.0, 85.0, start, 60);
        assert!((75.0..86.0).contains(&temp), "{temp}");
        let share = state.percent().unwrap();
        assert!((60..=80).contains(&share), "{share}");
        // It tries less and less often whether more is possible.
        let hour = Duration::from_secs(3600);
        let (_, changes) = run(&mut state, 75.0, 85.0, start + hour, 60);
        assert!(changes <= 12, "{changes}");
        // In a cooler room it goes back to all of it.
        run(&mut state, 40.0, 85.0, start + 2 * hour, 600);
        assert_eq!(state.percent(), None);
    }

    #[test]
    fn a_missing_reading_is_not_cold_and_not_hot() {
        let mut state = State::default();
        let start = Instant::now();
        let limits = Limits {
            max_temp: Some(80.0),
            max_watts: None,
        };
        let at = |seconds| start + Duration::from_secs(seconds);
        state.read(Some(95.0), None, at(0));
        state.look(limits, at(0));
        assert_eq!(state.percent(), Some(90));
        state.read(None, None, at(10));
        state.look(limits, at(10));
        assert_eq!(state.percent(), Some(90), "one that is late");
        for reading in [None, Some(0.0), Some(f64::NAN)] {
            state.read(reading, None, at(60));
            state.look(limits, at(60));
            assert!(state.percent().is_none() && !state.knows_temp());
        }
    }

    #[test]
    fn the_fleets_power_goes_where_it_makes_the_most_frames() {
        let machine = |watts, peak, frames| Consumer {
            watts,
            peak,
            frames,
        };
        let three = [
            machine(200.0, 200.0, Some(0.3)),
            machine(200.0, 200.0, Some(0.1)),
            machine(50.0, 60.0, None),
        ];
        let shares = share(250.0, &three);
        assert!((shares[0] - 150.0).abs() < 1e-6 && (shares[1] - 50.0).abs() < 1e-6);
        // What one cannot use goes to the other.
        let shares = share(350.0, &three);
        assert!((shares[0] - 220.0).abs() < 1e-6 && (shares[1] - 80.0).abs() < 1e-6);
        let shares = share(1000.0, &three);
        assert!(
            shares
                .iter()
                .zip(&three)
                .all(|(share, machine)| *share > machine.peak)
        );
        assert!(share(100.0, &[]).is_empty());
    }
}
