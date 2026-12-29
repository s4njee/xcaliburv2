//! File offers and progress through xv's structured command output.

use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;

pub use xv_ctl::LocalFileTransfer;
use xv_ctl::viewer::FileTransfer;

use crate::machines::{check, checked};

pub enum Update {
    Transfer(FileTransfer),
    End(io::Result<()>),
}

pub struct Send {
    pub cancel: async_channel::Sender<()>,
    pub updates: async_channel::Receiver<Update>,
}

impl Send {
    pub fn start(host: &str, paths: Vec<PathBuf>) -> io::Result<Self> {
        let mut child = crate::xv_command()
            .args(["send", "--json", "--control-stdin", "--", host])
            .args(paths)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("send stdin");
        let stdout = child.stdout.take().expect("send stdout");
        let (cancel, cancelled) = async_channel::bounded(1);
        let (report, updates) = async_channel::unbounded();
        std::thread::spawn(move || {
            if cancelled.recv_blocking().is_ok() {
                let _ = stdin.write_all(b"cancel\n");
            }
        });
        let done = cancel.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(row) = serde_json::from_str(&line) {
                    let _ = report.send_blocking(Update::Transfer(row));
                }
            }
            let result = child.wait().and_then(|status| {
                if status.success() {
                    Ok(())
                } else if status.code() == Some(11) {
                    Err(io::Error::other(
                        "A viewer already has this machine open. Send files from that session.",
                    ))
                } else {
                    Err(io::Error::other(format!("xv send exited with {status}")))
                }
            });
            done.close();
            let _ = report.send_blocking(Update::End(result));
        });
        Ok(Self { cancel, updates })
    }
}

pub fn local_status() -> io::Result<Vec<LocalFileTransfer>> {
    serde_json::from_slice(&checked(&["server", "files", "status", "--json"])?)
        .map_err(io::Error::other)
}

pub fn approve_local(id: u64, directory: &Path, rename: Option<&str>) -> io::Result<()> {
    let mut command = crate::xv_command();
    command.args(["server", "files", "approve", &id.to_string()]);
    if let Some(name) = rename {
        command.args(["--rename", name]);
    }
    check(command.arg("--").arg(directory).output()?).map(drop)
}

pub fn cancel_local(id: u64, incoming: bool) -> io::Result<()> {
    let mut command = crate::xv_command();
    command.args(["server", "files", "cancel", &id.to_string()]);
    if !incoming {
        command.arg("--outgoing");
    }
    check(command.output()?).map(drop)
}
