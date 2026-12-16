//! `xdu apollo:/mnt`: the xdu on the other machine scans and writes an ncdu export to its stdout,
//! with its progress as events on stderr. The result is browsed here.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;

use anyhow::{Context, Result, bail};
use x_hosts::{Hosts, Transport, ssh};
use x_term::exit;

use crate::status::{Scanned, Status};

/// The scan there, as the other machine's command line takes it.
pub struct Request<'a> {
    pub host: &'a str,
    pub path: &'a Path,
    pub cross_filesystems: bool,
    pub exclude: &'a [String],
    pub threads: usize,
}

enum Message {
    Scanned(Scanned),
    /// A line of stderr that is no event: ssh's, the shell's, or an error's text.
    Said(String),
    Received(u64),
    Finished(io::Result<Vec<u8>>),
}

/// Run the scan there and return its export. `None`: hosts.toml says the name is this machine.
pub fn fetch(request: &Request, status: &mut Status) -> Result<Option<Vec<u8>>> {
    let hosts = Hosts::load()?;
    let host = hosts.as_ref().and_then(|hosts| hosts.get(request.host));
    let script = script(request);
    // Holds the ssh config while ssh runs.
    let config = tempfile::tempdir()?;
    let mut command = match host {
        Some(host) if host.transport == Transport::Xsh => {
            let program = std::env::var_os("XS_XSH_BIN").filter(|name| !name.is_empty());
            let mut command = Command::new(program.unwrap_or_else(|| "xsh".into()));
            let mut remote = OsString::from("/bin/sh -c ");
            remote.push(ssh::sh_quote_os(&script));
            command.args(["--", &host.name]).arg(remote);
            command
        }
        Some(host) if host.is_local() => return Ok(None),
        _ => {
            if let Some(hosts) = &hosts {
                ssh::write_host_options(hosts)?;
            }
            let destination = host.and_then(|host| host.ssh.as_deref());
            ssh::Ssh::new(config.path(), "xdu", destination.unwrap_or(request.host))?
                .command_os(&script)
        }
    };
    let name = command.get_program().to_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot run {}", name.display()))?;

    let (send, receive) = mpsc::channel();
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let data = send.clone();
    thread::spawn(move || {
        let result = read_all(stdout, &data);
        let _ = data.send(Message::Finished(result));
    });
    thread::spawn(move || read_events(stderr, &send));

    let mut export = None;
    let mut said = Vec::new();
    for message in receive {
        match message {
            Message::Scanned(at) => status.scanning(&at)?,
            Message::Received(bytes) => status.receiving(bytes),
            Message::Said(line) if said.len() < 20 => said.push(line),
            Message::Said(_) => {}
            Message::Finished(result) => export = Some(result?),
        }
    }
    let code = child.wait()?.code();
    // Some folders there could not be read: the export says which.
    if matches!(code, Some(exit::OK | exit::PARTIAL)) {
        return Ok(export);
    }
    let reason = match code {
        Some(127) => format!("xdu is not installed on {}", request.host),
        Some(code) => format!("the scan on {} failed (exit {code})", request.host),
        None => format!("the scan on {} was interrupted", request.host),
    };
    if said.is_empty() {
        bail!(reason);
    }
    bail!("{reason}: {}", said.join("\n  "));
}

/// The command for the other machine's shell. `~/.local/bin` is where the suite installs, and a
/// shell that is not interactive often leaves it out of PATH.
fn script(request: &Request) -> OsString {
    let mut script: OsString = match std::env::var_os("XCAL_XDU_REMOTE_BIN") {
        Some(program) if !program.is_empty() => {
            let mut set = OsString::from("set -- ");
            set.push(ssh::sh_quote_os(&program));
            set
        }
        _ => "PATH=$PATH:$HOME/.local/bin; if command -v xdu >/dev/null; then set -- xdu; \
              elif command -v xcalibur >/dev/null; then set -- xcalibur xdu; else exit 127; fi"
            .into(),
    };
    script.push("; exec \"$@\" -o - --progress=json");
    if request.cross_filesystems {
        script.push(" --cross-filesystems");
    }
    if request.threads > 0 {
        script.push(format!(" --threads={}", request.threads));
    }
    for pattern in request.exclude {
        script.push(" --exclude=");
        script.push(ssh::sh_quote(pattern));
    }
    script.push(" -- ");
    // A path with a colon would be read as a host there.
    let path = request.path.as_os_str();
    if request.path.is_relative() && path.as_bytes().contains(&b':') {
        script.push("./");
    }
    script.push(ssh::sh_quote_os(path));
    script
}

fn read_all(mut from: impl Read, to: &mpsc::Sender<Message>) -> io::Result<Vec<u8>> {
    let mut all = Vec::new();
    let mut reported = 0;
    loop {
        let read = (&mut from).take(1 << 20).read_to_end(&mut all)?;
        if read == 0 {
            return Ok(all);
        }
        if all.len() - reported >= 1 << 20 {
            reported = all.len();
            let _ = to.send(Message::Received(reported as u64));
        }
    }
}

fn read_events(from: impl Read, to: &mpsc::Sender<Message>) {
    let mut from = BufReader::new(from);
    let mut line = Vec::new();
    loop {
        line.clear();
        // Lines are short; a machine that sends something else is not read without end.
        match (&mut from).take(1 << 16).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if let Some(message) = event(&line)
            && to.send(message).is_err()
        {
            return;
        }
    }
}

fn event(line: &[u8]) -> Option<Message> {
    let Ok(serde_json::Value::Object(event)) = serde_json::from_slice(line) else {
        let text = crate::view::printable(line.trim_ascii());
        return (!text.is_empty()).then_some(Message::Said(text));
    };
    let text = |field: &str| {
        event
            .get(field)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
    };
    let number = |field: &str| event.get(field).and_then(|v| v.as_u64()).unwrap_or(0);
    match text("type") {
        "progress" => Some(Message::Scanned(Scanned {
            items: number("items"),
            bytes: number("bytes"),
            current: text("current").to_owned(),
        })),
        "error" => Some(Message::Said(crate::view::printable(
            text("message").as_bytes(),
        ))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_quotes_what_it_is_given() {
        let request = Request {
            host: "nas",
            path: Path::new("it's: here"),
            cross_filesystems: true,
            exclude: &["*.tmp; reboot".into()],
            threads: 3,
        };
        let script = script(&request).into_string().unwrap();
        assert!(
            script.ends_with(
                "exec \"$@\" -o - --progress=json --cross-filesystems --threads=3 \
                 --exclude='*.tmp; reboot' -- ./'it'\\''s: here'"
            ),
            "{script}"
        );
    }

    #[test]
    fn events_are_told_from_other_output() {
        let line = br#"{"type":"progress","items":12,"bytes":34,"current":"/mnt"}"#;
        let Some(Message::Scanned(at)) = event(line) else {
            panic!("a progress event");
        };
        assert_eq!((at.items, at.bytes, at.current.as_str()), (12, 34, "/mnt"));
        let Some(Message::Said(text)) = event(b"ssh: \x1b[31mno route\n") else {
            panic!("a line of text");
        };
        assert!(!text.contains('\x1b'), "{text:?}");
        assert!(event(br#"{"type":"done","exit_code":0}"#).is_none());
        assert!(event(b"\n").is_none());
    }
}
