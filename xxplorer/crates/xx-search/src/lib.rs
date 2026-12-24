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
    #[cfg(unix)]
    pub use xx_core::tags::read;

    /// Where Windows keeps a file's tags is not decided (WIN-DEC4).
    #[cfg(not(unix))]
    pub fn read(_: &std::path::Path) -> Vec<String> {
        Vec::new()
    }
}
