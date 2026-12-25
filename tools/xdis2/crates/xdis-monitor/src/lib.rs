//! Reconstruct and render a fleet from xdis2 snapshots and ordered deltas.

mod fleet;
mod model;
#[cfg(test)]
mod picture;
mod render;
#[cfg(test)]
mod svg;
#[cfg(test)]
mod tests;

use std::io::{self, BufRead};

use xdis_wire::MonitorRecord;

pub use model::{Local, Model};
pub use render::{Pane, Screen, Selection, duration, gib, jobs};

/// Apply a saved NDJSON event stream and return its final state.
pub fn replay(input: &mut impl BufRead) -> io::Result<Model> {
    let mut model = Model::default();
    let mut saw_snapshot = false;
    while let Some(record) = xdis_wire::read::<MonitorRecord>(input)? {
        saw_snapshot |= matches!(record, MonitorRecord::Snapshot { .. });
        model.apply(record);
    }
    if !saw_snapshot {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "recording does not contain a monitor snapshot",
        ));
    }
    Ok(model)
}
