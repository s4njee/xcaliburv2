//! WIN-CI05 local copy benchmark against Robocopy. Run on the reference Windows VM with
//! `cargo test --locked --release -p xx-ops --test windows_copy_speed -- --ignored --nocapture`.

#![cfg(windows)]

use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use xx_ops::{Job, Transfer};

const MIB: usize = 1024 * 1024;
const FILE_MIB: usize = 256;

#[test]
#[ignore = "measures throughput using a 256 MiB temporary fixture"]
fn a_local_copy_is_measured_against_robocopy() -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let source_dir = scratch.path().join("source");
    fs::create_dir(&source_dir)?;
    let name = "payload.bin";
    let source = source_dir.join(name);
    let mut file = File::create(&source)?;
    let mut bytes = vec![0; MIB];
    let mut state = 0x8128_abd4_563b_a098u64;
    for _ in 0..FILE_MIB {
        for block in bytes.as_chunks_mut::<8>().0 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *block = state.to_le_bytes();
        }
        file.write_all(&bytes)?;
    }
    file.sync_all()?;
    drop(file);

    let copy = |with_xxplorer| -> Result<Duration> {
        let target = tempfile::tempdir_in(scratch.path())?;
        let start = Instant::now();
        if with_xxplorer {
            let result = Job::create(
                &scratch.path().join("jobs"),
                std::slice::from_ref(&source),
                target.path(),
                Transfer::Copy,
                |_| Ok(()),
            )?
            .run(|_| Ok(()))?;
            ensure!(
                result.completed == 1 && result.errors.is_empty(),
                "{:?}",
                result.errors
            );
        } else {
            let result = Command::new("robocopy.exe")
                .arg(&source_dir)
                .arg(target.path())
                .args([name, "/J", "/R:0", "/W:0", "/NP"])
                .output()?;
            // Robocopy reports one successful copy into an empty directory as exit code 1.
            ensure!(result.status.code() == Some(1), "Robocopy: {result:?}");
        }
        let elapsed = start.elapsed();
        same_file(&source, &target.path().join(name))?;
        let engine = if with_xxplorer {
            "XXplorer"
        } else {
            "Robocopy /J"
        };
        println!(
            "{engine}: {:.1} MiB/s ({elapsed:.3?})",
            FILE_MIB as f64 / elapsed.as_secs_f64()
        );
        Ok(elapsed)
    };

    let (mut xxplorer, mut robocopy) = (Vec::new(), Vec::new());
    // Alternate the order to reduce the effect of the first read and the write cache.
    for first in [true, false, true, false, true] {
        for engine in [first, !first] {
            let elapsed = copy(engine)?;
            if engine {
                xxplorer.push(elapsed);
            } else {
                robocopy.push(elapsed);
            }
        }
    }
    xxplorer.sort_unstable();
    robocopy.sort_unstable();
    let ratio = robocopy[2].as_secs_f64() / xxplorer[2].as_secs_f64();
    println!(
        "Median XXplorer throughput: {:.1}% of Robocopy /J",
        100.0 * ratio
    );
    Ok(())
}

fn same_file(source: &Path, copy: &Path) -> Result<()> {
    let mut source = BufReader::new(File::open(source)?);
    let mut copy = BufReader::new(File::open(copy)?);
    let (mut expected, mut actual) = (vec![0; MIB], vec![0; MIB]);
    for block in 0..FILE_MIB {
        source.read_exact(&mut expected)?;
        copy.read_exact(&mut actual)?;
        ensure!(actual == expected, "Copy differs at block {block}");
    }
    ensure!(copy.read(&mut actual[..1])? == 0, "Copy has extra data");
    Ok(())
}
