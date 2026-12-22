use std::process::ExitCode;
use xb_core as _;
use xb_proto as _;

fn main() -> ExitCode {
    eprintln!("{} is not implemented yet", env!("CARGO_PKG_NAME"));
    ExitCode::FAILURE
}
