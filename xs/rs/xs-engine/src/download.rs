//! `xs URL…`: parses the command line, runs the downloads (the `xs-download` crate) and draws
//! their progress.
mod options;

use std::ffi::OsString;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc;
use std::time::Duration;
use xs_download::{Client, Download};

use crate::job_display::{self, Display};
use crate::signals::IO_CANCELLED;

pub(super) fn has_url(args: &[OsString]) -> bool {
    args.iter().any(|arg| xs_download::is_url(arg))
}

pub(super) fn run(args: Vec<OsString>) -> i32 {
    crate::signals::cooperative_io();
    let (opts, requests) = match options::parse(args) {
        Ok(value) => value,
        Err(e) => {
            eprintln!("xs download: {}", job_display::printable(&e));
            return 2;
        }
    };
    if opts.dry_run {
        for request in &requests {
            println!("{}", job_display::printable(&request.path.to_string_lossy()));
        }
        return 0;
    }
    let client = Client::new(opts.settings);
    let downloads: Vec<_> = requests.into_iter().map(Download::new).collect();
    let next = AtomicUsize::new(0);
    let mut display = Display::new(opts.progress, opts.quiet, "download", downloads.len());
    let mut failures = 0;
    let mut saved = 0;
    let (tx, rx) = mpsc::channel();
    std::thread::scope(|s| {
        let (client, downloads, next) = (&client, &downloads, &next);
        for _ in 0..opts.concurrent.min(downloads.len()) {
            let tx = tx.clone();
            s.spawn(move || loop {
                if IO_CANCELLED.load(Relaxed) {
                    break;
                }
                let id = next.fetch_add(1, Relaxed);
                let Some(download) = downloads.get(id) else { break };
                let _ = tx.send((id, download.run(client)));
            });
        }
        drop(tx);
        let mut cancelled = false;
        loop {
            if !cancelled && IO_CANCELLED.load(Relaxed) {
                // Ctrl-C and the other stop signals reach every download.
                downloads.iter().for_each(|download| download.control().cancel());
                cancelled = true;
            }
            match rx.recv_timeout(Duration::from_millis(150)) {
                Ok((id, result)) => {
                    let path = downloads[id].path();
                    let name = path.to_string_lossy();
                    match result {
                        Ok(n) => {
                            saved += n;
                            display.item(&name, n);
                        }
                        Err(e) => {
                            failures += 1;
                            display.error(&name, &e.to_string());
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            let done = downloads.iter().fold(0u64, |n, d| n.saturating_add(d.progress().done()));
            let total = downloads.iter().try_fold(0u64, |n, d| n.checked_add(d.progress().total()?));
            display.progress("Downloading", done, total);
        }
    });
    let code = if IO_CANCELLED.load(Relaxed) { crate::signals::EXIT_SIGNAL } else { i32::from(failures != 0) };
    display.done(code, saved);
    code
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_stage_hash_matches_the_c_library() {
        // xs-download hashes staged prefixes in Rust; stages written by the C library must resume.
        let bytes: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let mut c = crate::ffi::Xxh3_128::new().unwrap();
        c.update(&bytes).unwrap();
        let rust = xxhash_rust::xxh3::xxh3_128(&bytes);
        assert_eq!(c.digest(), [rust as u64, (rust >> 64) as u64]);
    }
}
