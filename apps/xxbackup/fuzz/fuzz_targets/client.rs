//! What a server answers.
#![no_main]

use libfuzzer_sys::fuzz_target;
use std::io::{Cursor, Error, ErrorKind, Read};
use std::sync::Mutex;
use xb_store::serve::Connection;
use xb_store::{Backend, ServeStore, Store};

mod common;

fuzz_target!(|bytes: &[u8]| {
    let _threads = common::ThreadsEnd::new();
    // One connection gets the input, and there is no other.
    let first = Mutex::new(Some(bytes.to_vec()));
    let store = ServeStore::with_connection("/repo", move || {
        let bytes = first.lock().unwrap().take();
        Ok(Connection {
            input: Box::new(Cursor::new(bytes.ok_or(Error::from(ErrorKind::NotFound))?)),
            output: Box::new(std::io::sink()),
            process: None,
        })
    });
    let _ = store.list("");
    let _ = store.list_stats("parts/");
    let _ = store.stat("config.json");
    if let Ok(object) = store.open("config.json") {
        let _ = std::io::copy(&mut object.take(common::MOST), &mut std::io::sink());
    }
    let _ = store.snapshot_names();
    let _ = store.put_once("parts/aa/x.tar", &mut &b"data"[..]);
    let _ = store.delete("parts/aa/x.tar");
});
