//! xdis2's model, with no I/O (plan.md §4.2): settings, profiles and recipes, the probe model and
//! the decisions made from it, output names, the frozen job spec, and the job and task state
//! machines. Everything here is a pure function of its inputs, so it is tested without tools.

pub mod bandwidth;
pub mod config;
pub mod decide;
pub mod keys;
pub mod naming;
pub mod path_serde;
pub mod piece;
pub mod probe;
pub mod rate;
pub mod settings;
pub mod spec;
pub mod state;

pub use config::{Config, ConfigError, QueuePolicy, Recipe, Tools};
pub use decide::{
    AudioAction, AudioLabel, AudioTrack, Chunk, Correction, Crop, Decision, Dovi, Hdr, Refusal,
    SubAction, SubLook, SubTrack,
};
pub use piece::Fingerprint;
pub use probe::{Chapter, Probe, SideData, Stream};
pub use rate::Rate;
pub use settings::{
    Audio, AudioMode, Deinterlace, PixelFormat, Schedule, Settings, SubtitleMode, Subtitles,
    TrackNames, Video,
};
pub use spec::{Reuse, SourceId, Spec};
pub use state::{FailureClass, JobState, TaskKind, TaskState};

/// xxh3-128 of `bytes`, as 32 lowercase hex digits: the suite's content hash.
pub fn hash_hex(bytes: &[u8]) -> String {
    format!("{:032x}", xxhash_rust::xxh3::xxh3_128(bytes))
}

/// File extensions taken as video sources when a directory is added.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "m4v", "m2ts", "ts", "mov", "avi", "webm", "mpg", "vob",
];

/// Whether a file name looks like a video source.
pub fn is_video_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && VIDEO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
    })
}

/// A share of the processor: `50` or `50%`.
pub fn parse_percent(text: &str) -> Result<u8, String> {
    let number = text.trim().trim_end_matches('%').trim_end().parse().ok();
    number
        .filter(|percent| (1..=100).contains(percent))
        .ok_or_else(|| format!("cpu is a share of the processor from 1% to 100%, not {text:?}"))
}
