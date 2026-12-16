//! Frame rates as exact fractions: `60000/1001` stays `60000/1001`, so frame counts and chunk
//! boundaries never drift.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rate {
    pub num: u64,
    pub den: u64,
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

impl Rate {
    /// A positive rate in lowest terms, or `None` for zero or a zero denominator.
    pub fn new(num: u64, den: u64) -> Option<Rate> {
        if num == 0 || den == 0 {
            return None;
        }
        let g = gcd(num, den);
        Some(Rate {
            num: num / g,
            den: den / g,
        })
    }

    /// `60000/1001`, `25/1` or `25`, as ffprobe and vspipe write them.
    pub fn parse(text: &str) -> Option<Rate> {
        let text = text.trim();
        match text.split_once('/') {
            Some((n, d)) => Rate::new(n.trim().parse().ok()?, d.trim().parse().ok()?),
            None => Rate::new(text.parse().ok()?, 1),
        }
    }

    /// Twice the rate: what QTGMC makes of a field rate.
    pub fn doubled(self) -> Rate {
        Rate::new(self.num * 2, self.den).expect("a positive rate doubled is positive")
    }

    /// The number of frames in `seconds`, rounded to the nearest frame, at least one.
    pub fn frames_in(self, seconds: u32) -> u64 {
        let twice = 2 * self.num * u64::from(seconds);
        ((twice + self.den) / (2 * self.den)).max(1)
    }

    /// The duration of `frames` frames, in seconds.
    pub fn seconds(self, frames: u64) -> f64 {
        frames as f64 * self.den as f64 / self.num as f64
    }

    pub fn as_f64(self) -> f64 {
        self.num as f64 / self.den as f64
    }

    /// Within 1/1000 of a frame per second of `other`. Matroska stores the frame duration in
    /// whole nanoseconds, so `60000/1001` comes back slightly off.
    pub fn close_to(self, other: Rate) -> bool {
        let a = u128::from(self.num) * u128::from(other.den);
        let b = u128::from(other.num) * u128::from(self.den);
        a.abs_diff(b) * 1000 <= u128::from(self.den) * u128::from(other.den)
    }

    /// The inverse, as FFmpeg's `-enc_time_base` takes it.
    pub fn time_base(self) -> String {
        format!("{}/{}", self.den, self.num)
    }
}

impl fmt::Display for Rate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.num, self.den)
    }
}

impl Serialize for Rate {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Rate {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Rate, D::Error> {
        let text = String::deserialize(d)?;
        Rate::parse(&text)
            .ok_or_else(|| serde::de::Error::custom(format!("not a frame rate: {text:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_reduces() {
        assert_eq!(
            Rate::parse("60000/1001"),
            Some(Rate {
                num: 60000,
                den: 1001
            })
        );
        assert_eq!(Rate::parse("50/2"), Some(Rate { num: 25, den: 1 }));
        assert_eq!(Rate::parse("24"), Some(Rate { num: 24, den: 1 }));
        assert_eq!(Rate::parse("0/0"), None);
        assert_eq!(Rate::parse("x"), None);
    }

    #[test]
    fn chunk_lengths_round_to_whole_frames() {
        let ntsc = Rate::parse("30000/1001").unwrap().doubled();
        assert_eq!(
            ntsc,
            Rate {
                num: 60000,
                den: 1001
            }
        );
        // Legacy's round(rate * 100) for 59.94: 5994.006 -> 5994, as in the running encode.
        assert_eq!(ntsc.frames_in(100), 5994);
        assert_eq!(Rate::parse("25").unwrap().frames_in(100), 2500);
    }

    #[test]
    fn matroska_rounding_is_close_enough() {
        let exact = Rate::parse("60000/1001").unwrap();
        // 1/16683333 ns, as Matroska's DefaultDuration gives it back.
        let stored = Rate::parse("1000000000/16683333").unwrap();
        assert!(exact.close_to(stored));
        assert!(!exact.close_to(Rate::parse("60").unwrap()));
    }
}
