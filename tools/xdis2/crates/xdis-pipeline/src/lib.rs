//! The video pipeline (plan.md G6): where the tools are, what a file is (probe), what will be made
//! of it (plan), the exact command of each task, the checks on each result, and the file steps of
//! publishing. It builds commands; the agent runs them.
//!
//! The commands are legacy `xdis video`'s (`worker.py`, `runner.py`), which a documentary
//! encode runs with: the whole source opened through BestSource and trimmed afterwards, so QTGMC
//! sees across chunk boundaries; SVT-AV1 with the same argv on every host; and a stream-copy mux.

pub mod ass;
pub mod check;
pub mod commands;
pub mod crop;
pub mod cues;
pub mod dovi;
pub mod files;
pub mod layout;
pub mod piece;
pub mod plan;
pub mod probe;
pub mod readings;
pub mod samples;
mod script;
pub mod sources;
pub mod tools;

pub use layout::Layout;
pub use plan::{PlanError, Planned, plan_file};
pub use tools::{ResolvedTools, ToolError};

/// The VapourSynth script every encode and index runs.
pub const FRAMES_VPY: &str = include_str!("frames.vpy");
/// Reads a PGS track into SubRip text, with a neural recogniser checked against Tesseract.
pub const OCR_PY: &str = include_str!("ocr.py");
/// Bumped when a command changes the encoded picture.
const COMMANDS_VERSION: &str = "encode/1";

/// What the encoded video depends on besides the spec: the scripts and the command version.
pub fn salt() -> String {
    xdis_core::hash_hex(format!("{COMMANDS_VERSION}\n{FRAMES_VPY}").as_bytes())
}
