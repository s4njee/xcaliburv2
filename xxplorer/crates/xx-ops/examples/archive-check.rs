//! Headless check of real archives (plan-extract E5's manual run, the part that needs no
//! screen): `test` decodes each archive and writes nothing; `extract` extracts one into a
//! folder through the same path as the app, journal and staging included.
//!
//!     cargo run --release -p xx-ops --example archive-check -- test ARCHIVE...
//!     cargo run --release -p xx-ops --example archive-check -- extract ARCHIVE OUTPUT

use std::path::PathBuf;
use std::time::Instant;

use xx_ops::JobControl;
use xx_ops::archive::{self, Progress, ReadOptions};

fn main() -> anyhow::Result<()> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let control = JobControl::default();
    let options = ReadOptions {
        publish_damaged: false,
        ..ReadOptions::default()
    };
    match args.first().and_then(|a| a.to_str()) {
        Some("test") => {
            for path in &args[1..] {
                let start = Instant::now();
                let packed = std::fs::metadata(path)?.len();
                let mut format = String::new();
                let summary = archive::test(path, &options, &control, |p| {
                    if let Progress::Opened { format: f, .. } = p {
                        format = f;
                    }
                    Ok(())
                })?;
                let secs = start.elapsed().as_secs_f64();
                println!(
                    "{:.2} GB packed, {} members, {:.2} GB unpacked, {} damaged, {:.1} s ({:.0} MB/s) [{format}]",
                    packed as f64 / 1e9,
                    summary.members,
                    summary.bytes as f64 / 1e9,
                    summary.damaged.len(),
                    secs,
                    summary.bytes as f64 / 1e6 / secs,
                );
            }
        }
        Some("extract") if args.len() == 3 => {
            let start = Instant::now();
            let mut notes = Vec::new();
            archive::extract_with(&args[1], &args[2], &options, &control, |p| {
                if let Progress::Note(n) = p {
                    notes.push(n);
                }
                Ok(())
            })?;
            println!(
                "extracted in {:.1} s; notes: {notes:?}",
                start.elapsed().as_secs_f64()
            );
        }
        _ => anyhow::bail!("usage: archive-check test ARCHIVE... | extract ARCHIVE OUTPUT"),
    }
    Ok(())
}
