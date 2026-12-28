//! `xv ssh DEST` (XV-305): view a machine you can ssh to, without typing a PIN.
//!
//! ssh runs `xv server --once --print-pairing --viewer FP` there. That server prints a ticket (its
//! fingerprint, port and a one-time PIN) on stdout, which only arrives through the authenticated
//! ssh channel, and accepts a pairing only from the viewer certificate FP with that PIN. The viewer
//! then connects over UDP as usual, pinning the ticket's fingerprint. Closing ssh (when the viewer
//! exits) closes the remote server's stdin, and `--once` stops it.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::cli::SshArgs;
use crate::config::Paths;
use crate::exit::{Code, fail};
use crate::hosts::Hosts;
use crate::serve::PairingTicket;
use crate::view::{self, Target, Ticket};

/// Kills the ssh process however the viewer ends.
struct Remote(Child);

impl Drop for Remote {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.0.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn run(paths: &Paths, args: &SshArgs, opts: &view::Options) -> Result<()> {
    if let Some(pipe) = &opts.pipe {
        pipe.stage(xv_ctl::viewer::Stage::Ssh)?;
    }
    let rsh: Vec<&str> = args.rsh.split_whitespace().collect();
    let Some((program, rsh_args)) = rsh.split_first() else {
        return Err(fail(Code::Usage, "-e needs a command, like 'ssh -p 2222'"));
    };
    let viewer_dir = paths.ensure(&paths.viewer_dir())?;
    let identity = streetlight_proto::net::Identity::load_or_create(&viewer_dir, "client")?;
    let our_fp = streetlight_proto::pair::fingerprint_hex(&identity.fingerprint());

    let mut remote_cmd = format!(
        "{} server --once --print-pairing --viewer {our_fp}",
        sh_quote(&args.remote_xv)
    );
    for a in &args.server_args {
        remote_cmd.push(' ');
        remote_cmd.push_str(&sh_quote(a));
    }
    tracing::debug!(%remote_cmd, "ssh");
    if !opts.quiet {
        eprintln!("starting xv server on {} over ssh…", args.destination);
    }
    let child = Command::new(program)
        .args(rsh_args)
        .arg(&args.destination)
        .arg(&remote_cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| fail(Code::Usage, format!("cannot run `{}`: {e}", args.rsh)))?;
    let mut remote = Remote(child);
    let ticket = read_ticket(&mut remote, Duration::from_secs(30), opts.pipe.is_some())?;

    let host = ssh_hostname(program, rsh_args, &args.destination);
    let address = crate::addr::with_port(&host, ticket.port);
    let saved = Hosts::load(&viewer_dir)
        .list()
        .into_iter()
        .find(|h| h.fingerprint == ticket.fingerprint);
    let target = Target {
        label: args.destination.clone(),
        address,
        saved,
    };
    let result = view::view(
        paths,
        target,
        opts,
        Some(Ticket {
            fingerprint: ticket.fingerprint,
            pin: ticket.pin,
        }),
    );
    drop(remote);
    result
}

fn read_ticket(remote: &mut Remote, wait: Duration, cancellable: bool) -> Result<PairingTicket> {
    let stdout = remote.0.stdout.take().expect("piped");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(ticket) = serde_json::from_str::<PairingTicket>(&line)
                && ticket.xv_pairing == 1
            {
                let _ = tx.send(ticket);
                return;
            }
        }
    });
    let deadline = Instant::now() + wait;
    loop {
        if cancellable && crate::signal::stopping() {
            return Err(fail(Code::Usage, "SSH startup cancelled"));
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(ticket) => return Ok(ticket),
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
            Err(_) => {}
        }
        if let Some(status) = remote.0.try_wait()? {
            return Err(remote_failed(status.code()));
        }
        if Instant::now() >= deadline {
            return Err(fail(
                Code::Unreachable,
                format!(
                    "the remote xv server printed no pairing ticket within {} s",
                    wait.as_secs()
                ),
            ));
        }
    }
}

fn remote_failed(code: Option<i32>) -> anyhow::Error {
    match code {
        Some(10) => fail(
            Code::ServerCapture,
            "the remote xv server cannot capture that desktop (its reason is above)",
        ),
        Some(127) => fail(
            Code::Usage,
            "xv is not on the remote PATH; install it there or pass --xv PATH",
        ),
        Some(255) => fail(
            Code::Unreachable,
            "ssh could not connect (its message is above)",
        ),
        Some(n) => fail(
            Code::Usage,
            format!(
                "the remote xv server exited with code {n} before it was ready (its message is above)"
            ),
        ),
        None => fail(
            Code::Usage,
            "the remote xv server was killed before it was ready",
        ),
    }
}

/// Where ssh actually connects for `destination`, honouring ~/.ssh/config (`ssh -G`). Falls back
/// to the host part of `[user@]host`.
fn ssh_hostname(program: &str, rsh_args: &[&str], destination: &str) -> String {
    let fallback = destination
        .rsplit_once('@')
        .map_or(destination, |(_, h)| h)
        .to_string();
    let Ok(out) = Command::new(program)
        .args(rsh_args)
        .arg("-G")
        .arg(destination)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return fallback;
    };
    if !out.status.success() {
        return fallback;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("hostname ").map(|h| h.trim().to_string()))
        .filter(|h| !h.is_empty())
        .unwrap_or(fallback)
}

/// Quotes `s` for a POSIX shell, which is what ssh hands the remote command to.
fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("--port"), "--port");
        assert_eq!(sh_quote("my desk"), "'my desk'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(sh_quote(""), "''");
    }
}
