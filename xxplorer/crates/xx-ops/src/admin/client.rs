//! xxplorer's side: ask pkexec to run the helper, which shows the system's own password window.
//! The password never passes through here.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, bail};

use super::{AdminReport, AdminRequest, HELPER, STARTED};
use crate::JobControl;

const PKEXEC: &str = "/usr/bin/pkexec";

/// Another place for the helper, for development. polkit then asks with its general action.
fn helper() -> PathBuf {
    std::env::var_os("XXPLORER_ADMIN_HELPER")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| HELPER.into())
}

/// The owner has installed the helper (`scripts/install-admin-helper.sh`).
pub fn admin_available() -> bool {
    cfg!(target_os = "linux") && helper().is_file() && Path::new(PKEXEC).is_file()
}

/// Ask for the password and make the change. `None`: cancelled before it began. `started` is
/// called once the password was accepted.
pub fn run_as_admin(
    request: &AdminRequest,
    control: &JobControl,
    started: impl FnOnce(),
) -> anyhow::Result<Option<AdminReport>> {
    ask(Path::new(PKEXEC), request, control, started)
}

pub(super) fn ask(
    pkexec: &Path,
    request: &AdminRequest,
    control: &JobControl,
    started: impl FnOnce(),
) -> anyhow::Result<Option<AdminReport>> {
    request.check()?;
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    let mut child = Command::new(pkexec)
        .arg(helper())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Couldn't ask for the administrator password")?;
    let mut input = child.stdin.take();
    let output = child.stdout.take().context("No output")?;
    let errors = child.stderr.take().context("No output")?;

    // Threads read what it says, so it never waits for a full pipe.
    let (tx, rx) = std::sync::mpsc::channel();
    let reading = std::thread::spawn(move || {
        let mut output = BufReader::new(output);
        let mut first = String::new();
        let _ = output.read_line(&mut first);
        let began = first.trim_end() == STARTED;
        if began {
            let _ = tx.send(());
        }
        drop(tx);
        let mut report = Vec::new();
        let _ = output.read_to_end(&mut report);
        report
    });
    let complaint = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = errors.take(64 * 1024).read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let mut started = Some(started);
    let status = loop {
        if let Ok(()) = rx.try_recv()
            && let Some(started) = started.take()
        {
            started();
            // Only now is anyone there to read it. Its input stays open: closing it cancels.
            if let Some(input) = &mut input {
                let _ = input.write_all(&line);
            }
        }
        if control.is_cancelled() {
            input = None;
            if started.is_some() {
                // The password window goes with it. Once it runs as root this does nothing.
                let _ = child.kill();
            }
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    let report = reading.join().unwrap_or_default();
    let complaint = complaint.join().unwrap_or_default();
    if control.is_cancelled() && started.is_some() {
        return Ok(None);
    }
    match status.code() {
        Some(0) => serde_json::from_slice(&report)
            .map(Some)
            .context("The administrator helper gave no answer"),
        // pkexec: its window was dismissed, or polkit said no.
        Some(126 | 127) => bail!("Nothing was changed: the administrator password wasn't given"),
        _ => {
            let first = complaint.trim().lines().next().unwrap_or_default();
            let first = first
                .strip_prefix("xxplorer-admin-helper: ")
                .unwrap_or(first);
            bail!("The administrator helper stopped: {first}")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;

    use super::*;
    use crate::{AdminItem, AdminName};

    fn fake(script: &str) -> (tempfile::TempDir, PathBuf, AdminRequest) {
        let temp = crate::test_tempdir();
        let path = temp.path().join("pkexec");
        // Written by another program: a test starting one at the same time would hand it a file
        // open for writing here, and Linux doesn't run a file while that is open.
        let wrote = Command::new("/bin/sh")
            .args([
                "-c",
                r#"printf '#!/bin/sh\n%s\n' "$2" > "$1" && chmod 755 "$1""#,
                "sh",
            ])
            .arg(&path)
            .arg(script)
            .status();
        assert!(wrote.unwrap().success());
        let request = AdminRequest::NewFolder {
            within: AdminItem::folder(temp.path()).unwrap(),
            name: AdminName::new(OsStr::new("new")),
        };
        (temp, path, request)
    }

    #[test]
    fn the_request_arrives_and_the_report_comes_back() {
        let (temp, pkexec, request) = fake(
            r#"echo started; read -r line; printf %s "$line" > "$(dirname "$0")/got"
               echo '{"done":1,"errors":["a"]}'"#,
        );
        let mut began = false;
        let report = ask(&pkexec, &request, &JobControl::default(), || began = true);
        let report = report.unwrap().unwrap();
        assert_eq!((report.done, report.errors), (1, vec!["a".to_owned()]));
        assert!(began);
        let mut got = fs::read(temp.path().join("got")).unwrap();
        got.push(b'\n');
        assert_eq!(super::super::helper::read(&got[..]).unwrap(), request);
    }

    #[test]
    fn a_refused_password_and_a_refusal_say_so() {
        for (script, says) in [
            ("exit 126", "password wasn't given"),
            (
                "echo started; echo 'xxplorer-admin-helper: no' >&2; exit 2",
                "stopped: no",
            ),
        ] {
            let (_temp, pkexec, request) = fake(script);
            let error = ask(&pkexec, &request, &JobControl::default(), || {}).unwrap_err();
            assert!(error.to_string().ends_with(says), "{error}");
        }
    }

    #[test]
    fn cancelling_ends_the_question_or_tells_the_helper() {
        let (_temp, pkexec, request) = fake("exec sleep 30");
        let control = JobControl::default();
        control.cancel();
        assert_eq!(ask(&pkexec, &request, &control, || {}).unwrap(), None);

        // Begun: its input closes, and it reports what it did until then.
        let (_temp, pkexec, request) =
            fake(r#"echo started; cat > /dev/null; echo '{"done":0,"errors":["stopped"]}'"#);
        let control = JobControl::default();
        let stop = control.clone();
        let report = ask(&pkexec, &request, &control, move || stop.cancel());
        assert_eq!(report.unwrap().unwrap().errors, ["stopped"]);
    }
}
