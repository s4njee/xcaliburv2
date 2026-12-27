//! Cargo's `RUSTC_WRAPPER` for fuzz.sh: coverage for xxplorer's crates and the targets, which get
//! a copy of the generic code that they call. No others: libFuzzer reads every
//! counter after each input, and those of the linked libraries would make it many times slower.
//! A program and not a script, because Windows starts no scripts here.

use std::process::{Command, exit};

fn main() {
    let mut given = std::env::args_os().skip(1);
    let mut rustc = Command::new(given.next().expect("the compiler"));
    let args: Vec<_> = given.collect();
    let target = std::env::var_os("CARGO_BIN_NAME").is_some();
    let ours = target
        || args.windows(2).any(|pair| {
            pair[0] == "--crate-name"
                && pair[1].to_str().is_some_and(|name| name.starts_with("xx_"))
        });
    rustc.args(&args);
    if ours {
        rustc.args([
            "-Cpasses=sancov-module",
            "-Cllvm-args=-sanitizer-coverage-level=4",
            "-Cllvm-args=-sanitizer-coverage-inline-8bit-counters",
            "-Cllvm-args=-sanitizer-coverage-pc-table",
            "-Cllvm-args=-sanitizer-coverage-trace-compares",
        ]);
    }
    let status = rustc.status().expect("the compiler starts");
    exit(status.code().unwrap_or(1));
}
