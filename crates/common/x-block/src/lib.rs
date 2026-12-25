//! The drives of a Linux machine: what lies on them ([`Map`]) and how busy they are ([`Meter`]).
//!
//! Everything is read from `/sys`, `/proc` and udev's database, as any user. No drive is asked
//! anything (but see [`temperature`]), so none wakes up, and no mounted file system is touched, so one that hangs holds up
//! nothing. Every function takes the root of the file system, so tests run on made-up machines
//! and on any platform.

mod activity;
mod groups;
mod map;

pub use activity::{Counters, Meter, Rates, counters};
pub use groups::{Group, groups};
pub use map::{Bus, Drive, Kind, Map, Node, temperature};

/// A device's major and minor number.
pub type Number = (u32, u32);

/// `8:16`, as sysfs and mountinfo write it.
pub fn number(text: &str) -> Option<Number> {
    let (major, minor) = text.trim().split_once(':')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}
