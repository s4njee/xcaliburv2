//! The transfer module root: the sender and receiver engines, the writer both send
//! through, and the helpers they share. The sender is `transfer::sender`, the receiver
//! `transfer::receiver`, the writer `transfer::outbox`, and the itemized output events
//! `transfer::event`.

use std::io;
use std::sync::atomic::Ordering;

use xs_wire::Frame;

use crate::protocol::{decode_err, msg_kind};

/// `xs mirror`'s refusal of a destination unrelated to the source (UX-U5), which ends the
/// run with code 25, as the deletion guard's does.
pub(crate) const REFUSE_UNRELATED: &str = "refusing to mirror into ";

/// The refusal's text for `dest`, which the receiver or the bucket writer sends.
pub(crate) fn unrelated_destination(dest: &str) -> String {
    format!(
        "{REFUSE_UNRELATED}{dest}: it is not empty and has nothing the source has at its top level (a wrong path or direction?). Nothing was written; xs -aHAX --delete SRC/ DST/ copies into it anyway"
    )
}

/// rsync's code for a connection that ended before the transfer did (`RERR_STREAMIO`).
pub(crate) const CONNECTION_CLOSED: i32 = 12;

/// How long to wait for the far end's reason once it has stopped listening. Normally it comes, or the
/// connection ends, at once; this is for a peer that does neither.
pub(crate) const LAST_WORD: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether a read failed because the far end went away, rather than on what it sent.
pub(crate) fn lost_connection(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
    )
}

/// A client's connection that ended before the transfer did, said as rsync says it; `side`
/// is this end's role. Its code is `CONNECTION_CLOSED`.
pub(crate) fn connection_closed(side: &str) -> i32 {
    let received = crate::progress::stats().wire_recv.load(std::sync::atomic::Ordering::Relaxed);
    crate::progress::eprint_code(
        CONNECTION_CLOSED,
        &format!("xs: connection unexpectedly closed ({received} bytes received so far) [{side}]"),
    );
    crate::hints::connection_lost();
    CONNECTION_CLOSED
}

pub(crate) fn msg_code(frame: &Frame) -> io::Result<Option<i32>> {
    if crate::errors::say_record(&frame.payload)? {
        return Ok(None);
    }
    let message = xs_wire::Message::decode(&frame.payload).map_err(decode_err)?;
    if message.kind == msg_kind::FATAL {
        if !message.text.is_empty() {
            crate::progress::eprint_code(message.code as i32, &format!("xs: {}", message.text));
        }
        return Ok(Some(message.code as i32));
    }
    if message.kind == msg_kind::SPACE {
        if let Ok(needs) = message.text.parse() {
            crate::progress::space(crate::progress::Space { free: message.code, needs });
        }
        return Ok(None);
    }
    if message.kind == msg_kind::SYNCED {
        crate::context::with(|context| context.synced.store(true, std::sync::atomic::Ordering::Relaxed));
        return Ok(None);
    }
    if message.kind == msg_kind::ERROR && !message.text.is_empty() {
        crate::progress::eprint(&format!("xs: {}", message.text));
    }
    if message.kind == msg_kind::OUT && !message.text.is_empty() {
        crate::output::info(&message.text);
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
pub(crate) use file::FlagsLater;
mod hardlink;
mod local;
mod moving;
pub(crate) use local::suits as suits_local_copy;
pub mod objstore;
pub(crate) mod outbox;
mod receiver;
mod restart;
/// rsync's lexical test for a symlink leaving the transfer: the receiver's `--safe-links`, the
/// sender's `--copy-unsafe-links`.
pub(crate) use receiver::dir::{unsafe_link, MUNGE_PREFIX};
#[cfg(fuzzing)]
pub(crate) mod fuzz;
#[cfg(test)]
mod lane_tests;
mod sender;
mod twin;

pub(crate) use file::{abandon_temps, Writing};
pub(crate) use receiver::ReceivedData;
pub use receiver::{run_receiver, DataIn};
pub(crate) use sender::DataOutputs;
pub use sender::{run_sender, DataLaneLimit, DataOut};
