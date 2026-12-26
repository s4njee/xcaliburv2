//! What a client sends to `xxbackup serve`. The first byte chooses the options. Nothing may appear or
//! change beside the allowed directory.
#![no_main]

use common::Fence;
use libfuzzer_sys::fuzz_target;
use xb_core::{ServeOptions, serve};

mod common;

fuzz_target!(|bytes: &[u8]| {
    let _threads = common::ThreadsEnd::new();
    let Some((flags, bytes)) = bytes.split_first() else {
        return;
    };
    let fence = Fence::new();
    let options = ServeOptions {
        append_only: flags & 1 != 0,
        read_only: flags & 2 != 0,
        restrict: vec![fence.inside.clone()],
        quota: (flags & 4 != 0).then_some(1000),
        // It would listen on the network.
        udp_ports: None,
    };
    // The starting inputs name a repository in the current directory.
    std::env::set_current_dir(&fence.inside).unwrap();
    let _ = serve(bytes, std::io::sink(), &options);
    fence.check();
});
