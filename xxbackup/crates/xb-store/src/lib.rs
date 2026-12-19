//! Repository storage backends for xxbackup.

mod local;

pub use local::LocalStore;

use xs_wire as _;
