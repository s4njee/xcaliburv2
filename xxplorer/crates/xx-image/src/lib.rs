//! The Disk Imager's engine (plan-imager.md): what an image is (§3), its checksums (§3.4),
//! which drives may take it (§4), and the write and verify engine (§5). Headless: the UI and
//! udisks2 plumbing live in `xx-ui` and `xx-sys`.

pub mod detect;
pub mod engine;
pub mod save;
pub mod signature;
pub mod sums;
pub mod targets;

pub use detect::{Format, Image, Kind, Refused, Table, inspect, is_image_name};
pub use engine::{Device, Options, Phase, Progress, Report, write};
pub use save::save;
pub use targets::{Identity, Refusal, Snapshot, Target};
