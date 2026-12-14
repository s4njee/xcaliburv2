//! Fixed, push-only xs profile over a caller-authenticated byte stream.
//!
//! The caller supplies the destination and one expected root basename. The wire
//! cannot negotiate paths, special files, ownership, deletes, or remote commands.

use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;

use xs_wire::feature;
use xs_wire::io_control::IoControl;

use crate::{context, protocol::Options, run_receiver, run_sender};

const FEATURES: u64 = feature::CORE | feature::ZSTD | feature::DIR_CHILDREN | feature::RESUME;

fn options() -> Options {
    Options {
        recursive: true,
        compress: true,
        partial: true,
        times: true,
        checksum: true,
        pushing: true,
        jobs: 1,
        ..Options::default()
    }
}

/// Sends one named file or tree. The source must have a basename and no trailing slash.
pub fn send(input: impl Read, output: impl Write + Send + 'static, source: &Path) -> io::Result<i32> {
    let _context = context::enter(Arc::new(context::Context::new(None, false)));
    run_sender(
        &mut io::BufReader::new(input),
        output,
        &options(),
        FEATURES,
        &[source.as_os_str().to_owned()],
        Arc::new(IoControl::new()),
        None,
        Default::default(),
    )
}

/// Receives into an existing private staging directory owned exclusively by the caller.
/// Keep the directory between attempts so xs can verify and resume interrupted files.
pub fn receive(input: impl Read, output: impl Write + Send + 'static, stage: &Path, name: Vec<u8>) -> io::Result<i32> {
    let _context = context::enter(Arc::new(context::Context::new(None, false)));
    let opts = Options { inbox_name: Some(name), am_server: true, perms: true, fsync: true, ..options() };
    run_receiver(
        &mut io::BufReader::new(input),
        output,
        &opts,
        FEATURES,
        stage.as_os_str().as_bytes(),
        Arc::new(IoControl::new()),
        None,
        Vec::new(),
    )
}
