//! What several threads compress is read by the programs that define the formats. They are started
//! here and not in the unit tests, where a child could hold on to a lock of another test.

use std::io::{ErrorKind, Write};
use std::process::{Command, Stdio};
use xc_core::codec::Filter;
use xc_core::resources::{self, Resources};

/// Text with noise in it, and runs that bzip2 makes longer.
fn sample(len: usize) -> Vec<u8> {
    let words = ["alpha ", "beta ", "gamma ", "delta\n", "aaaa", "zeta "];
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(words[(state % words.len() as u64) as usize].as_bytes());
        out.push(state as u8);
    }
    out.truncate(len);
    out
}

fn decode(program: &str, stream: &[u8]) -> Option<Vec<u8>> {
    let child = Command::new(program)
        .arg("-dc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            eprintln!("skipped: no {program}");
            return None;
        }
        Err(error) => panic!("{program}: {error}"),
    };
    let mut stdin = child.stdin.take().unwrap();
    let output = std::thread::scope(|scope| {
        scope.spawn(move || stdin.write_all(stream).unwrap());
        child.wait_with_output().unwrap()
    });
    assert!(output.status.success(), "{program} refused it");
    Some(output.stdout)
}

#[test]
fn the_formats_own_programs_read_the_output() {
    resources::set(Resources {
        threads: Some(4),
        memory_limit: None,
        ..Resources::default()
    });
    let input = sample(4_500_000);
    for (filter, level, program) in [
        (Filter::Gzip, 1, "gzip"),
        (Filter::Gzip, 9, "gzip"),
        (Filter::Bzip2, 1, "bzip2"),
        (Filter::Bzip2, 9, "bzip2"),
        (Filter::Xz, 0, "xz"),
        (Filter::Zstd, 1, "zstd"),
        #[cfg(feature = "experimental-bzip3")]
        (Filter::Bzip3, 1, "bzip3"),
    ] {
        for len in [0, 1, input.len()] {
            let mut stream = Vec::new();
            filter
                .encode(
                    &mut stream,
                    Some(level),
                    |output| Ok(output.write_all(&input[..len])?),
                    || {},
                )
                .unwrap();
            if let Some(decoded) = decode(program, &stream) {
                assert!(decoded == input[..len], "{program} {len}");
            }
        }
    }
}
