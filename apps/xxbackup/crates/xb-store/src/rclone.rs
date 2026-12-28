//! Storage that rclone knows. It runs as a WebDAV server for this process only.

use crate::cloud::{Publish, dav};
use crate::random_name;
use crate::remote::invalid;
use opendal::Operator;
use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, ErrorKind};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const SCHEME: &str = "rclone://";
const START: Duration = Duration::from_secs(60);

/// It ends rclone once this process closes its input, or is gone.
const WATCH: &str = r#""$@" </dev/null & child=$!
{ cat; kill "$child"; } <&3 3<&- >/dev/null 2>&1 & watch=$!
exec 3<&-
wait "$child"; code=$?
kill "$watch" 2>/dev/null
exit "$code""#;

pub(crate) struct Rclone {
    child: Child,
}

impl Drop for Rclone {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

pub(crate) fn is_address(address: &str) -> bool {
    address.starts_with(SCHEME)
}

/// What rclone calls `rclone://REMOTE/PATH`. A path with two slashes is
/// absolute.
fn remote(address: &str) -> io::Result<String> {
    let rest = address.strip_prefix(SCHEME).unwrap_or_default();
    let (name, path) = rest.split_once('/').unwrap_or((rest, ""));
    let known = |c: char| c.is_alphanumeric() || "_-+@. ".contains(c);
    if name.is_empty() || name.starts_with(['-', ' ']) || !name.chars().all(known) {
        return Err(invalid(
            "the address needs the name of a remote in rclone's config: rclone://REMOTE/PATH",
        ));
    }
    if path.split('/').any(|part| part == "..") {
        return Err(invalid("the path of a repository has no .."));
    }
    Ok(format!("{name}:{}", path.trim_end_matches('/')))
}

pub(crate) fn open(address: &str, program: &OsStr) -> io::Result<(Operator, Publish, Rclone)> {
    let remote = remote(address)?;
    let password = random_name("")?;
    let mut child = Command::new("sh")
        // The input has another number, since a shell gives none to what it
        // runs beside itself.
        .args(["-c", &format!("exec 3<&0\n{WATCH}"), "sh"])
        .arg(program)
        .args(["serve", "webdav", "--addr", "127.0.0.1:0"])
        // Others write there, too, and what is written has to be there.
        .args(["--dir-cache-time", "0s", "--poll-interval", "0"])
        .args(["--vfs-cache-mode", "off"])
        .arg("--")
        .arg(remote)
        // Not in the arguments, which other users see.
        .env("RCLONE_USER", "xxbackup")
        .env("RCLONE_PASS", &password)
        .env("RCLONE_LOG_LEVEL", "NOTICE")
        .env_remove("RCLONE_LOG_FILE")
        .env_remove("RCLONE_USE_JSON_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        // Ctrl-C is for this process, which still has to remove its lock.
        .process_group(0)
        .spawn()?;
    let output = child.stderr.take().expect("it has a pipe");
    let child = Rclone { child };
    let (found, address) = mpsc::channel();
    std::thread::Builder::new()
        .name("rclone".into())
        .spawn(move || {
            let mut found = Some(found);
            let mut before = Vec::new();
            for line in BufReader::new(output).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line).into_owned();
                let Some(sender) = &found else {
                    eprintln!("rclone: {line}");
                    continue;
                };
                if let Some(address) = served(&line) {
                    let _ = sender.send(Ok(address));
                    found = None;
                } else {
                    before.push(line);
                }
            }
            if let Some(sender) = found {
                let _ = sender.send(Err(before.join("\n")));
            }
        })?;
    let endpoint = match address.recv_timeout(START) {
        Ok(Ok(endpoint)) => endpoint,
        Ok(Err(output)) => {
            let output = output.trim();
            return Err(io::Error::new(
                ErrorKind::NotConnected,
                format!("rclone did not start: {output}"),
            ));
        }
        Err(_) => {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "rclone did not start in time",
            ));
        }
    };
    let operator = dav(&endpoint, "/", Some("xxbackup"), Some(&password), None)?;
    let publish = Publish::Move {
        operator: operator.clone(),
        // Another computer has another rclone.
        atomic: false,
    };
    Ok((operator, publish, child))
}

/// The address in rclone's line about its start.
fn served(line: &str) -> Option<String> {
    let start = line.find("http://127.0.0.1:")?;
    let address = &line[start..];
    let host = "http://".len();
    let end = address[host..].find([']', '/', ' ', '"']);
    Some(address[..end.map_or(address.len(), |end| host + end)].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked() {
        for (address, expected) in [
            ("rclone://drive/some/path/", "drive:some/path"),
            ("rclone://my drive", "my drive:"),
            ("rclone://nas//srv/repo", "nas:/srv/repo"),
        ] {
            assert_eq!(remote(address).unwrap(), expected);
        }
        for bad in [
            "rclone://",
            "rclone:///p",
            "rclone://-x/p",
            "rclone://a:b/p",
            "rclone://a/../b",
        ] {
            assert!(remote(bad).is_err(), "{bad}");
        }
        let line = "2026/12/25 NOTICE: disk: WebDav Server started on [http://127.0.0.1:4321/]";
        assert_eq!(served(line).unwrap(), "http://127.0.0.1:4321");
        assert_eq!(served("NOTICE: other"), None);
    }
}
