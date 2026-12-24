//! The helper's side: `xxplorer-admin-helper`, as root, started by pkexec. One request comes in
//! on its input, a line of JSON, and one report goes out.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::UnixDatagram;
use std::path::Path;

use anyhow::{Context, ensure};
use rustix::process::{geteuid, umask};

use super::{AdminRequest, REFUSED_REQUEST, REQUEST_MAX, STARTED, recover};
use crate::JobControl;

/// The journals of changes under way, kept over a restart of the computer so that one cut short
/// is put right.
const JOBS: &str = "/var/lib/xxplorer-admin";

/// The whole program. It takes no arguments.
pub fn admin_helper_main() -> i32 {
    match run() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("xxplorer-admin-helper: {error:#}");
            REFUSED_REQUEST
        }
    }
}

fn run() -> anyhow::Result<()> {
    ensure!(
        std::env::args_os().len() <= 1,
        "the request comes on the input"
    );
    ensure!(geteuid().is_root(), "run through pkexec");
    // pkexec names who asked; nothing else is believed.
    let asked: u32 = std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|uid| uid.parse().ok())
        .context("run through pkexec")?;
    umask(rustix::fs::Mode::from_bits_truncate(0o022));
    println!("{STARTED}");
    let request = read(io::stdin().lock())?;
    let jobs = Path::new(JOBS);
    private_folder(jobs)?;
    let mut log = |line: &str| syslog(asked, line);
    if let Err(error) = recover(jobs) {
        let _ = log(&format!("an earlier change isn't put right yet: {error:#}"));
    }

    // Its input closes when the user cancels, or xxplorer is gone.
    let control = JobControl::default();
    let stop = control.clone();
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
        stop.cancel();
    });
    let report = request.run(jobs, &control, &mut log);
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &report)?;
    out.flush()?;
    Ok(())
}

pub(super) fn read(input: impl Read) -> anyhow::Result<AdminRequest> {
    let mut line = Vec::new();
    // Byte by byte would do; what is read past the line is only the end.
    BufReader::new(input.take(REQUEST_MAX)).read_until(b'\n', &mut line)?;
    ensure!(line.ends_with(b"\n"), "the request is cut short");
    serde_json::from_slice(&line).context("the request can't be read")
}

/// Make `folder` where it is missing, and take it only if it is this user's alone.
pub(super) fn private_folder(folder: &Path) -> anyhow::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
            return Err(error).with_context(|| format!("making {}", folder.display()));
        }
        _ => {}
    }
    let meta = fs::symlink_metadata(folder)?;
    ensure!(
        meta.is_dir() && meta.uid() == geteuid().as_raw() && meta.mode() & 0o077 == 0,
        "{} isn't the administrator's alone",
        folder.display()
    );
    Ok(())
}

/// To the system log, among sign-ins and `sudo` (`journalctl -t xxplorer-admin-helper`).
fn syslog(asked: u32, line: &str) -> io::Result<()> {
    let socket = UnixDatagram::unbound()?;
    // Facility 10, security messages, at level 5, notice.
    let text = format!(
        "<85>xxplorer-admin-helper[{}]: for user {asked}: {line}",
        std::process::id()
    );
    socket.send_to(text.as_bytes(), "/dev/log").map(drop)
}
