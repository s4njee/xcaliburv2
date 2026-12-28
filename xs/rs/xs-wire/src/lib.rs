//! The xs wire protocol, as the C++ xs speaks it (`src/remote.cpp`, `src/common.h`).
//!
//! A connection is one byte stream each way (the stdin and stdout of `xs --server`, spawned through
//! ssh). Every frame is a 5-byte header, the payload length as a little-endian `u32` and a type byte,
//! then the payload. Integers inside payloads are unsigned LEB128 (`var`) or zigzag LEB128 (`svar`);
//! strings are a `var` length and the bytes.
//!
//! # Another protocol over the same frames
//!
//! [`frame`] and [`codec`] know nothing of xs's messages, and other programs speak protocols of their
//! own with them (`xxbackup serve`, xs-access). What those rely on, and `tests/second_protocol.rs`
//! holds:
//!
//! - The header, the integers and the strings stay as described above, byte for byte. A change that
//!   an older end could not read would be another framing, beside this one.
//! - A frame's type byte means what its protocol says. The numbers in [`frame_type`] are xs's alone.
//! - The first frame each way names the protocol and its version: a string that is not xs's
//!   [`MAGIC`], then a `var`. An end that reads another name than its own says so and stops. xs refuses
//!   every HELLO without its own magic, so neither is ever taken for the other.
//! - A reader sets the largest payload that it accepts ([`frame::read_frame_with_limit`], or
//!   [`frame::read_frame_with_kind_limit`] for each type), and no reader makes room for more than a few
//!   MiB before the bytes arrive.

pub mod algorithms;
pub mod codec;
pub mod compress;
pub mod config;
pub mod consts;
pub mod frame;
pub mod hardware;
pub mod hello;
pub mod idmap;
pub mod io_control;
pub mod output;
pub mod resume;
pub mod xsum;

pub use compress::{Suffixes, DEFAULT_SKIP_COMPRESS};

pub use codec::{DecodeError, Decoder, Encoder};
pub use consts::*;
pub use frame::{read_frame, write_frame, Frame, FrameError};
pub use hello::{ClientHello, ErrorRecord, Message, Options, Role, ServerHello};
pub use output::{OutputEvent, ProgressAck};
