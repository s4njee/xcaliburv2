//! xsfs-tlshd: runs the kernel's TLS handshakes for `xsfs.ko` (see `xsfs::tlshd`).
//!
//!   xsfs-tlshd --ca ca.pem --cert client.pem --key client.key

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: xsfs-tlshd --ca FILE --cert FILE --key FILE";

fn main() -> ExitCode {
    let (mut ca, mut cert, mut key) = (None, None, None);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let slot = match arg.as_str() {
            "--ca" => &mut ca,
            "--cert" => &mut cert,
            "--key" => &mut key,
            _ => {
                eprintln!("xsfs-tlshd: unknown argument {arg}\n{USAGE}");
                return ExitCode::FAILURE;
            }
        };
        *slot = args.next().map(PathBuf::from);
    }
    let (Some(ca), Some(cert), Some(key)) = (ca, cert, key) else {
        eprintln!("xsfs-tlshd: {USAGE}");
        return ExitCode::FAILURE;
    };
    let result = xsfs::agent_tls(&ca, &cert, &key)
        .and_then(|cfg| xsfs::tlshd::run(cfg, || eprintln!("xsfs-tlshd: waiting for handshake requests")));
    if let Err(e) = result {
        eprintln!("xsfs-tlshd: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
