//! Recursive name and content search (plan §6.8). Headless: no UI types.

pub mod archives;
pub mod engine;
pub mod index;
pub mod query;
pub mod terms;

pub use archives::{Archives, Inside};
pub use engine::{FileProbe, Hit, Options, Stats, search};
pub use query::{Query, now};

mod tags {
    pub use xx_core::tags::read;
}
