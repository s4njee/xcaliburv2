//! LIB-15: compression in frames stays within the memory it is given. Each case is a
//! process of its own, so what the process takes at most is what it measures.

use std::io::{self, Write};
use std::process::Command;
use xc_core::codec::Filter;
use xc_core::stream::frame::{FrameSettings, FramedEncoder};

const MIB: u64 = 1 << 20;

/// The most memory that this process has had so far.
fn peak() -> u64 {
    // SAFETY: getrusage fills in the struct, for which zeros are valid.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, &mut usage), 0);
        usage
    };
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    usage.ru_maxrss as u64 * unit
}

/// Compress `size` bytes that hardly compress, which takes the most memory.
fn compress(settings: FrameSettings, size: u64) {
    let mut encoder = FramedEncoder::new(io::sink(), settings).unwrap();
    let mut state = 1u64;
    let mut block = vec![0; MIB as usize];
    for _ in 0..size / MIB {
        for bytes in block.as_chunks_mut::<8>().0 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            *bytes = (state ^ state >> 29).to_le_bytes();
        }
        encoder.write_all(&block).unwrap();
    }
    encoder.finish().unwrap();
}

/// The filter, level, frame size, memory in MiB, and MiB to compress.
type Case = (Filter, u32, Option<usize>, u64, u64);

const CASES: [Case; 5] = [
    (Filter::Zstd, 3, None, 48, 128),
    (Filter::Zstd, 3, Some(4 << 20), 160, 400),
    (Filter::Zstd, 19, None, 300, 48),
    (Filter::Xz, 0, Some(1 << 20), 64, 24),
    (Filter::Xz, 6, None, 220, 48),
];

#[test]
fn compression_stays_within_its_memory() {
    const CASE: &str = "XC_MEMORY_CASE";
    let Ok(case) = std::env::var(CASE) else {
        for (case, what) in CASES.iter().enumerate() {
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "compression_stays_within_its_memory",
                    "--exact",
                    "--nocapture",
                ])
                .env(CASE, case.to_string())
                .status()
                .unwrap();
            assert!(status.success(), "{what:?}");
        }
        return;
    };
    let (filter, level, frame, memory, size) = CASES[case.parse::<usize>().unwrap()];
    let mut settings = FrameSettings::new(filter);
    settings.level = Some(level);
    settings.frame_size = frame;
    settings.memory = Some(memory * MIB);
    let start = peak();
    compress(settings, size * MIB);
    let took = (peak() - start) / MIB;
    println!("{filter:?} at {level}: {took} of {memory} MiB");
    // The test's own block, and what the allocator keeps, which is more on a busy machine.
    assert!(took <= memory + 32);
}
