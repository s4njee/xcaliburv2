//! The xcalibur suite's terminal look and its machine-readable side (plan.md, XC-TERM, §5.2, §5.3).
//!
//! Every tool's live display, summary and errors are built from these pieces, so that the suite
//! looks like one product:
//!
//! - [`color`]: how many colours a stream takes, after `--color`, `NO_COLOR`, `CLICOLOR`,
//!   `CLICOLOR_FORCE`, `TERM` and `COLORTERM`.
//! - [`theme`]: what each piece of text is ([`Role`]) and its colour, in a dark and a light
//!   palette: a crimson bar while work runs, green when it is done. Every colour can be
//!   configured (`XCAL_COLORS`, a tool's own variable, or [`Theme::with_colors`]).
//! - [`text`]: display widths that ignore colour codes, clipping and path fitting.
//! - [`fmt`]: sizes, rates, counts and times, formatted the same in every tool.
//! - [`line`]: a row as coloured runs, and the bar and pulse that show progress.
//! - [`live`]: the rows redrawn in place on standard error.
//! - [`event`]: the NDJSON events of `--progress=json`.
//! - [`exit`]: the suite's exit codes.
//! - [`llm`]: `--help-llm`, a tool's page for language models.
//!
//! Nothing here reads a tool's own state: tools decide what their rows say, x-term how they look.

pub mod color;
pub mod event;
pub mod exit;
pub mod fmt;
pub mod line;
pub mod live;
pub mod llm;
pub mod out;
pub mod text;
pub mod theme;

pub use color::{ColorChoice, Depth, Rgb};
pub use line::{Ink, Line};
pub use live::Live;
pub use theme::{Palette, Role, Theme};
