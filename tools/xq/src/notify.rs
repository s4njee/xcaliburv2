//! What happens when a job ends for good: its hooks (QE-3), xq.toml's hooks, and notifications
//! (QE-4). It all runs on a thread of its own, after the ledger has the job's end, so a slow hook
//! or an unreachable server never holds up the queue.
//!
//! - **Hooks** run with `/bin/sh -c` in the job's folder, with its environment and `XQ_ID`,
//!   `XQ_NAME`, `XQ_STATE`, `XQ_EXIT`, `XQ_SIGNAL`, `XQ_COMMAND`, `XQ_LOG` and `XQ_DURATION_MS`.
//!   Their output goes into the job's log after a `[xq: … hook: …]` line. A hook gets a minute;
//!   one that fails is logged, never retried.
//! - **Notifications** go to `[notify] to` when the job asked (`--notify`) or a `[notify] when`
//!   rule matches. Senders are programs (`notify-send`, `curl`, `sendmail`), so xq links no HTTP
//!   or D-Bus code.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::config::{self, Config};
use crate::ledger::{Job, State};
use crate::proto;

const HOOK_TIME: Duration = Duration::from_secs(60);

/// Runs the hooks and sends the notifications for `job`, which has just ended for good.
pub fn ended(job: Job, log: PathBuf) {
    let _ = std::thread::Builder::new()
        .name(format!("ended-{}", job.id))
        .spawn(move || {
            let config = config::load_or_default();
            for (kind, line) in hooks(&job, &config) {
                run_hook(&job, &log, kind, &line);
            }
            if job.notify || rules_match(&job, &config.notify.when) {
                let (title, body) = message(&job);
                let notice = Notice {
                    app: "xq",
                    title: &title,
                    body: &body,
                    event: &proto::job_event(&job, "finished"),
                    urgent: job.state.bad(),
                };
                for target in &config.notify.to {
                    if let Err(e) = send(target, &notice, Some((&job, &log))) {
                        eprintln!("xq: job {}: notify {target}: {e}", job.id);
                    }
                }
            }
        });
}

/// Uses xq's configured targets for a daemon event. Call from a notification worker.
pub fn fleet_notice(rule: &str, subject: &str, title: &str, event: &serde_json::Value) {
    let config = config::load_or_default();
    if !config.notify.when.iter().any(|entry| {
        let (kind, name) = entry.split_once('@').unwrap_or((entry, ""));
        kind.trim() == rule && (name.trim().is_empty() || name.trim() == subject)
    }) {
        return;
    }
    let notice = Notice {
        app: "xdis2",
        title,
        body: event.get("reason").and_then(|v| v.as_str()).unwrap_or(""),
        event,
        urgent: rule == "host-offline",
    };
    for target in &config.notify.to {
        if let Err(error) = send(target, &notice, None) {
            eprintln!("xdis2: notify {target}: {error}");
        }
    }
}

/// The hooks that apply, the job's own before xq.toml's.
fn hooks(job: &Job, config: &Config) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for hooks in [&job.hooks, &config.hooks] {
        if job.state == State::Succeeded
            && let Some(line) = &hooks.on_success
        {
            out.push(("on-success", line.clone()));
        }
        if job.state.bad()
            && let Some(line) = &hooks.on_failure
        {
            out.push(("on-failure", line.clone()));
        }
        if let Some(line) = &hooks.on_finish {
            out.push(("on-finish", line.clone()));
        }
    }
    out
}

/// What a hook or a `command:` notification sees: the job's environment and the `XQ_*` variables.
fn environment(job: &Job, log: &Path) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = job
        .env
        .iter()
        .filter(|(k, _)| !k.starts_with(crate::remote::PASS.as_bytes()))
        .map(|(k, v)| (OsString::from_vec(k.clone()), OsString::from_vec(v.clone())))
        .collect();
    if env.is_empty() {
        env = std::env::vars_os().collect();
    }
    let duration = match (job.started_ms, job.finished_ms) {
        (Some(s), Some(f)) => (f - s).max(0).to_string(),
        _ => String::new(),
    };
    for (k, v) in [
        ("XQ_ID", job.id.to_string()),
        ("XQ_NAME", job.name.clone().unwrap_or_default()),
        ("XQ_STATE", job.state.name().to_string()),
        (
            "XQ_EXIT",
            job.exit_code.map(|c| c.to_string()).unwrap_or_default(),
        ),
        (
            "XQ_SIGNAL",
            job.signal.map(|s| s.to_string()).unwrap_or_default(),
        ),
        ("XQ_GROUP", job.group.clone()),
        ("XQ_COMMAND", job.command_line()),
        ("XQ_LOG", log.display().to_string()),
        ("XQ_DURATION_MS", duration),
    ] {
        env.push((k.into(), v.into()));
    }
    env
}

fn folder(job: &Job) -> PathBuf {
    let cwd = PathBuf::from(OsString::from_vec(job.cwd.clone()));
    if cwd.is_dir() { cwd } else { "/".into() }
}

fn run_hook(job: &Job, log: &Path, kind: &str, line: &str) {
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log) else {
        return;
    };
    let _ = writeln!(file, "[xq: {kind} hook: {line}]");
    let (Ok(out), Ok(err)) = (file.try_clone(), file.try_clone()) else {
        return;
    };
    let child = Command::new("/bin/sh")
        .arg("-c")
        .arg(line)
        .current_dir(folder(job))
        .env_clear()
        .envs(environment(job, log))
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(file, "[xq: the hook did not start: {e}]");
            return;
        }
    };
    let deadline = Instant::now() + HOOK_TIME;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = writeln!(
                    file,
                    "[xq: the hook took over {}s and was stopped]",
                    HOOK_TIME.as_secs()
                );
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break None,
        }
    };
    if let Some(status) = status.filter(|s| !s.success()) {
        let _ = writeln!(file, "[xq: the hook ended with {status}]");
    }
}

/// Whether a `[notify] when` rule matches the job's end.
pub fn rules_match(job: &Job, rules: &[String]) -> bool {
    rules.iter().any(|rule| {
        let (what, group) = match rule.rsplit_once('@') {
            Some((what, group)) => (what.trim(), Some(group.trim())),
            None => (rule.trim(), None),
        };
        if group.is_some_and(|g| g != job.group) {
            return false;
        }
        match what {
            "failed" => job.state.bad(),
            // A service that xq gave up on.
            "errored" => job.state.bad() && job.spec.service.is_some(),
            "succeeded" => job.state == State::Succeeded,
            "killed" => job.state == State::Killed,
            "finished" => job.state.finished(),
            "host-offline" | "queue-finished" | "attention" => false,
            longer => match longer.strip_prefix("longer:").map(x_time::parse_duration) {
                Some(Ok(limit)) => match (job.started_ms, job.finished_ms) {
                    (Some(s), Some(f)) => (f - s).max(0) as u128 >= limit.as_millis(),
                    _ => false,
                },
                _ => {
                    eprintln!("xq: [notify] when: {rule:?} is not a rule");
                    false
                }
            },
        }
    })
}

/// A notification's title and body.
pub fn message(job: &Job) -> (String, String) {
    let how = match (job.state, job.exit_code, job.signal) {
        _ if job.reason.is_some() => format!(
            "{} ({})",
            job.state.name(),
            job.reason.as_deref().unwrap_or_default()
        ),
        (State::Failed, Some(code), _) => format!("failed ({code})"),
        (State::Failed, None, Some(sig)) => format!("failed (signal {sig})"),
        (state, _, _) => state.name().replace('_', " "),
    };
    let title = format!("xq: job {} {how}", job.title());
    let mut body = job.command_line();
    if body.chars().count() > 200 {
        body = body.chars().take(199).collect::<String>() + "…";
    }
    if let (Some(s), Some(f)) = (job.started_ms, job.finished_ms) {
        body.push_str(&format!(
            "\n{} in {}",
            x_time::format_short(Duration::from_millis((f - s).max(0) as u64)),
            String::from_utf8_lossy(&job.cwd)
        ));
    }
    (title, body)
}

struct Notice<'a> {
    app: &'a str,
    title: &'a str,
    body: &'a str,
    event: &'a serde_json::Value,
    urgent: bool,
}

fn send(target: &str, notice: &Notice<'_>, job: Option<(&Job, &Path)>) -> Result<(), String> {
    let Notice {
        app,
        title,
        body,
        event,
        urgent,
    } = *notice;
    let (program, args, stdin): (&str, Vec<String>, Option<String>) =
        match target.split_once(':') {
            None if target == "desktop" => {
                let urgency = if urgent { "critical" } else { "normal" };
                (
                    "notify-send",
                    vec![
                        "-a".into(),
                        app.into(),
                        "-u".into(),
                        urgency.into(),
                        title.into(),
                        body.into(),
                    ],
                    None,
                )
            }
            Some(("ntfy", url)) => (
                "curl",
                vec![
                    "-fsS".into(),
                    "-m".into(),
                    "10".into(),
                    "-H".into(),
                    format!("Title: {title}"),
                    "--data-binary".into(),
                    body.into(),
                    url.into(),
                ],
                None,
            ),
            Some(("webhook", url)) => (
                "curl",
                vec![
                    "-fsS".into(),
                    "-m".into(),
                    "10".into(),
                    "-H".into(),
                    "Content-Type: application/json".into(),
                    "--data-binary".into(),
                    "@-".into(),
                    url.into(),
                ],
                Some(event.to_string()),
            ),
            Some(("mail", address)) => (
                "sendmail",
                vec!["-t".into()],
                Some(format!("To: {address}\nSubject: {title}\n\n{body}\n")),
            ),
            Some(("command", line)) => (
                "/bin/sh",
                vec!["-c".into(), line.into()],
                Some(event.to_string()),
            ),
            _ => return Err(
                "not a target: use desktop, ntfy:URL, webhook:URL, mail:ADDRESS or command:LINE"
                    .into(),
            ),
        };
    let mut command = Command::new(program);
    command
        .args(&args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if target.starts_with("command:") {
        if let Some((job, log)) = job {
            command
                .current_dir(folder(job))
                .env_clear()
                .envs(environment(job, log));
        }
        command.env("XQ_TITLE", title).env("XQ_BODY", body);
    } else if target == "desktop"
        && std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
        && let Some((job, _)) = job
    {
        // A daemon started outside the session: reach the desktop the job was added from.
        for (k, v) in &job.env {
            if [
                &b"DBUS_SESSION_BUS_ADDRESS"[..],
                b"DISPLAY",
                b"WAYLAND_DISPLAY",
            ]
            .contains(&k.as_slice())
            {
                command.env(OsString::from_vec(k.clone()), OsString::from_vec(v.clone()));
            }
        }
    }
    command.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = command.spawn().map_err(|e| format!("{program}: {e}"))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let _ = pipe.write_all(text.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{program} ended with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{Hooks, Retry};

    fn job(state: State, group: &str, ran_ms: i64) -> Job {
        Job {
            id: 7,
            group: group.into(),
            name: Some("enc".into()),
            label: None,
            shell: false,
            argv: vec![b"x265".to_vec(), b"in.y4m".to_vec()],
            cwd: b"/".to_vec(),
            env: Vec::new(),
            state,
            added_ms: 0,
            start_at_ms: None,
            started_ms: Some(1000),
            finished_ms: Some(1000 + ran_ms),
            exit_code: (state == State::Failed).then_some(3),
            signal: None,
            after: vec![],
            after_any: false,
            retry_interrupted: false,
            on: None,
            host: None,
            pid: None,
            pid_start: None,
            attempts: 1,
            priority: 0,
            position: 7,
            immediate: false,
            timeout_ms: None,
            retry: Retry::default(),
            failures: 0,
            hooks: Hooks::default(),
            notify: false,
            why: None,
            spec: Default::default(),
            granted: None,
            usage: None,
            reason: None,
            progress: None,
        }
    }

    #[test]
    fn rules_pick_the_endings_that_notify() {
        let rules = |r: &[&str]| r.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(rules_match(
            &job(State::Failed, "default", 10),
            &rules(&["failed"])
        ));
        assert!(rules_match(
            &job(State::TimedOut, "default", 10),
            &rules(&["failed"])
        ));
        assert!(!rules_match(
            &job(State::Succeeded, "default", 10),
            &rules(&["failed"])
        ));
        assert!(rules_match(
            &job(State::Succeeded, "encode", 10),
            &rules(&["succeeded@encode"])
        ));
        assert!(!rules_match(
            &job(State::Succeeded, "default", 10),
            &rules(&["succeeded@encode"])
        ));
        assert!(rules_match(
            &job(State::Succeeded, "default", 700_000),
            &rules(&["longer:10m"])
        ));
        assert!(!rules_match(
            &job(State::Succeeded, "default", 1_000),
            &rules(&["longer:10m"])
        ));
        assert!(rules_match(
            &job(State::Killed, "default", 1),
            &rules(&["finished"])
        ));
        assert!(!rules_match(
            &job(State::Killed, "default", 1),
            &rules(&["nonsense"])
        ));
    }

    #[test]
    fn hooks_follow_the_end() {
        let mut j = job(State::Failed, "default", 5);
        j.hooks = Hooks {
            on_success: Some("s".into()),
            on_failure: Some("f".into()),
            on_finish: Some("e".into()),
        };
        let config = Config {
            hooks: Hooks {
                on_failure: Some("global".into()),
                ..Hooks::default()
            },
            ..Config::default()
        };
        let kinds: Vec<String> = hooks(&j, &config).into_iter().map(|(_, l)| l).collect();
        assert_eq!(kinds, ["f", "e", "global"]);
        j.state = State::Succeeded;
        let kinds: Vec<String> = hooks(&j, &config).into_iter().map(|(_, l)| l).collect();
        assert_eq!(kinds, ["s", "e"]);
        let (title, body) = message(&job(State::Failed, "default", 65_000));
        assert_eq!(title, "xq: job 7 (enc) failed (3)");
        assert!(body.starts_with("x265 in.y4m\n1m5s"), "{body}");
    }
}
