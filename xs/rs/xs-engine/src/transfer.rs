//! The transfer module root: the sender and receiver engines, the writer both send
//! through, and the helpers they share. The sender is `transfer::sender`, the receiver
//! `transfer::receiver`, the writer `transfer::outbox`, and the itemized output events
//! `transfer::event`.

use std::io;
use std::sync::atomic::Ordering;

use xs_wire::Frame;

use crate::protocol::{decode_err, msg_kind};

pub(crate) fn msg_code(frame: &Frame) -> io::Result<Option<i32>> {
    let message = xs_wire::Message::decode(&frame.payload).map_err(decode_err)?;
    if message.kind == msg_kind::FATAL {
        if !message.text.is_empty() {
            crate::progress::eprint_code(message.code as i32, &format!("xs-rs: {}", message.text));
        }
        return Ok(Some(message.code as i32));
    }
    if message.kind == msg_kind::ERROR && !message.text.is_empty() {
        crate::progress::eprint(&format!("xs-rs: {}", message.text));
    }
    if message.kind == msg_kind::OUT && !message.text.is_empty() {
        crate::output::sender_line(&message.text);
    }
    Ok(None)
}

/// What the receiver counted as transferred: a pulling client's receiver records its own
/// totals, and a pushing client the receiver's latest progress acknowledgment (as the C++
/// client sets `xfer` from the acknowledged counts).
pub(crate) fn record_totals(bytes: u64, files: u64) {
    let stats = crate::progress::stats();
    stats.acked_bytes.store(bytes, Ordering::Relaxed);
    stats.acked_files.store(files, Ordering::Relaxed);
    stats.acknowledged.store(true, Ordering::Relaxed);
}

/// Entries the receiver deleted (or would delete): its own count, or DONE's.
pub(crate) fn record_deleted(deleted: u64) {
    crate::progress::stats().deleted.store(deleted, Ordering::Relaxed);
}

mod event;
mod file;
mod hardlink;
pub mod objstore;
pub(crate) mod outbox;
mod receiver;
/// rsync's lexical test for a symlink leaving the transfer: the receiver's `--safe-links`, the
/// sender's `--copy-unsafe-links`.
pub(crate) use receiver::dir::{unsafe_link, MUNGE_PREFIX};
mod sender;
#[cfg(test)]
mod lane_tests;

pub use receiver::{run_receiver, DataIn};
pub(crate) use receiver::ReceivedData;
pub use sender::{run_sender, DataLaneLimit, DataOut};
pub(crate) use sender::DataOutputs;
pub(crate) use file::abandon_temps;
