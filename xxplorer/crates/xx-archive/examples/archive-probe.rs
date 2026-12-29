//! E0 probe (plan-extract.md §11): read every member of each archive given, decoding all data,
//! and report format, filters, members, bytes, time, encryption and errors.
//!
//!   cargo run --release -p xx-archive --example archive-probe -- [--password PW] FILE...

#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::time::Instant;

use xx_archive::{OpenOptions, Reader};

fn main() {
    let mut opts = OpenOptions::default();
    let mut files = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--password" {
            opts.password = args.next().map(String::into_bytes);
        } else {
            files.push(a);
        }
    }
    println!("libarchive {}", xx_archive::version());
    println!("| file | format | filters | members | unpacked | time | encrypted | result |");
    println!("|---|---|---|---|---|---|---|---|");
    for f in files {
        let name = std::path::Path::new(&f)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let file = match std::fs::File::open(&f) {
            Ok(file) => file,
            Err(e) => {
                println!("| {name} | | | | | | | open: {e} |");
                continue;
            }
        };
        let start = Instant::now();
        #[cfg(unix)]
        let reader = Reader::open_fd(file.as_raw_fd(), &opts);
        #[cfg(windows)]
        let reader = Reader::open_file(file, &opts);
        let mut r = match reader {
            Ok(r) => r,
            Err(e) => {
                println!("| {name} | | | | | | | {e} |");
                continue;
            }
        };
        let (mut members, mut bytes, mut result) = (0u64, 0u64, String::from("ok"));
        let mut buf = vec![0u8; 256 * 1024];
        'outer: loop {
            match r.next_header() {
                Ok(Some(_h)) => {
                    members += 1;
                    loop {
                        match r.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => bytes += n as u64,
                            Err(e) => {
                                result = format!("{e}");
                                break 'outer;
                            }
                        }
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    result = format!("{e}");
                    break;
                }
            }
        }
        let fmt = r.format();
        if !r.warnings.is_empty() {
            result.push_str(&format!(
                " ({} warnings: {})",
                r.warnings.len(),
                r.warnings[0]
            ));
        }
        println!(
            "| {name} | {} ({:?}) | {} | {members} | {bytes} | {:.0} ms | {:?} | {result} |",
            fmt.name,
            fmt.family(),
            fmt.filters.join("+"),
            start.elapsed().as_secs_f64() * 1000.0,
            r.has_encrypted(),
        );
    }
}
