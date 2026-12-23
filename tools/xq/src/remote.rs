//! Jobs on other machines (XQ-7, first version): `--on HOST` runs the job there over ssh, with
//! x-hosts' private config and shared connection.
//!
//! - **Folder.** The job runs in the same folder on the host (a shared or mirrored tree). It does
//!   not copy inputs or outputs; that is xs-engine's part, still to come (plan.md XQ-7).
//! - **Environment.** The host's own login environment, plus the variables given with
//!   `xq add -e NAME=VALUE`. The client's whole environment is for this machine only.
//! - **Process.** A remote shell prints its pid on the first line, starts a session of its own when
//!   the host has `setsid -w` (util-linux; it waits, so ssh ends with the job), and `exec`s the
//!   command. `kill` and `pause` signal that process group
//!   through a second ssh, and the job's exit comes back as ssh's.
//! - **Slots.** A host's `slots` in hosts.toml, else `[host.xq] slots`, else 1. `--on any` picks
//!   the remote host with the most room.

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};

use x_hosts::Host;
use x_hosts::ssh::{Ssh, sh_quote};

use crate::ledger::Job;
use crate::spec::Limits;

/// The variables `xq add -e` set: kept in the job's environment under this prefix, so a remote job
/// knows which ones to pass.
pub const PASS: &str = "XQ_PASS_";

/// The hosts `on` may use: `any` for every remote host, otherwise an x-hosts selector
/// (`apollo`, `@gpu`, `all,-zeus`).
pub fn candidates<'a>(hosts: &'a [Host], on: &str) -> Result<Vec<&'a Host>, String> {
    if hosts.is_empty() {
        return Err(format!(
            "--on {on}: no hosts.toml (xdis hosts init writes one)"
        ));
    }
    let chosen: Vec<&Host> = if on == "any" {
        hosts.iter().filter(|h| !h.is_local()).collect()
    } else {
        let all = x_hosts::Hosts::from_hosts(hosts.to_vec()).map_err(|e| e.to_string())?;
        let names: Vec<String> = all
            .select(on)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|h| h.name.clone())
            .collect();
        hosts.iter().filter(|h| names.contains(&h.name)).collect()
    };
    if chosen.is_empty() {
        return Err(format!("--on {on}: hosts.toml names no host to run it on"));
    }
    Ok(chosen)
}

pub fn slots(host: &Host) -> u32 {
    host.slots
        .or_else(|| {
            host.tool("xq")?
                .get("slots")?
                .as_integer()
                .map(|n| n.max(0) as u32)
        })
        .unwrap_or(1)
}

/// The host to start a job on now: the one with the most free slots (the fewest running, on a
/// tie; then file order), or `None` when every one is full. This machine, when `on` names it,
/// is never full here: the job's group limits it. `fits`: whether a host has what the job needs.
pub fn pick(
    on: &str,
    hosts: &[Host],
    running: &HashMap<String, u32>,
    fits: impl Fn(&Host) -> bool,
) -> Result<Option<Host>, String> {
    let chosen = candidates(hosts, on)?;
    if let Some(local) = chosen.iter().find(|h| h.is_local()) {
        return Ok(Some((*local).clone()));
    }
    let best = chosen
        .into_iter()
        .map(|h| {
            let busy = running.get(&h.name).copied().unwrap_or(0);
            (h, slots(h).saturating_sub(busy), busy)
        })
        .filter(|(host, free, _)| *free > 0 && fits(host))
        .min_by_key(|(_, free, busy)| (std::cmp::Reverse(*free), *busy));
    Ok(best.map(|(h, _, _)| h.clone()))
}

/// The programs that start the command under its limits there. A host without one of them fails the
/// job, and the log says which. Cores are counted for the host, but not picked.
fn wrappers(limits: &Limits) -> String {
    let mut out = String::new();
    let scope: Vec<String> = [
        limits.mem_bytes().map(|n| format!("MemoryMax={n}")),
        limits.mem_bytes().map(|_| "MemorySwapMax=0".into()),
        limits.cpu_percent().map(|n| format!("CPUQuota={n}%")),
        limits.io_weight.map(|n| format!("IOWeight={n}")),
        limits.pids_max.map(|n| format!("TasksMax={n}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !scope.is_empty() {
        out += "systemd-run --user --scope --quiet --collect ";
        for property in scope {
            out += &format!("-p {property} ");
        }
        out += "-- ";
    }
    if let Some(cpus) = &limits.cpus {
        out += &format!("taskset -c {} ", sh_quote(cpus));
    }
    if let Some(sched) = &limits.sched {
        out += &format!(
            "chrt --{} 0 ",
            if sched == "idle" { "idle" } else { "batch" }
        );
    }
    if let Some((class, level)) = limits.io_class() {
        out += &format!("ionice -c {class} ");
        if class == 2 {
            out += &format!("-n {level} ");
        }
    }
    if let Some(nice) = limits.nice {
        out += &format!("nice -n {nice} ");
    }
    out
}

/// The shell script the host runs.
pub fn script(job: &Job, limits: &Limits) -> String {
    // ssh carries the command as text: bytes that are not UTF-8 become U+FFFD.
    let word = |b: &[u8]| sh_quote(&String::from_utf8_lossy(b));
    let command = if job.shell {
        format!(
            "/bin/sh -c {}",
            word(job.argv.first().map_or(&[][..], |a| a))
        )
    } else {
        job.argv
            .iter()
            .map(|a| word(a))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut exports = String::new();
    for (k, v) in &job.env {
        let Some(name) = k.strip_prefix(PASS.as_bytes()) else {
            continue;
        };
        let name = String::from_utf8_lossy(name);
        if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            exports.push_str(&format!("export {name}={}; ", word(v)));
        }
    }
    let inner = format!(
        "echo \"xq-pid $$\"; cd {} || exit 127; {exports}exec {}{command}",
        word(&job.cwd),
        wrappers(limits)
    );
    format!(
        "if setsid -w true >/dev/null 2>&1; then exec setsid -w /bin/sh -c {q}; else exec /bin/sh -c {q}; fi",
        q = sh_quote(&inner)
    )
}

pub fn command(
    job: &Job,
    host: &Host,
    limits: &Limits,
    config_dir: &Path,
) -> Result<Command, String> {
    if host.transport == x_hosts::Transport::Xsh {
        return Err(format!(
            "{}: select this xsh queue with --queue-host",
            host.name
        ));
    }
    let ssh = Ssh::for_host(config_dir, host).map_err(|e| format!("{}: {e}", host.name))?;
    Ok(ssh.command(&script(job, limits)))
}

/// The start of a remote job's output.
pub enum Head<'a> {
    /// Its pid there, and the output after that line.
    Pid(i64, &'a [u8]),
    /// Not a whole line yet.
    More,
    /// Something else came first (an error from ssh or the shell): it is all output.
    Other,
}

pub fn take_pid(bytes: &[u8]) -> Head<'_> {
    let Some(end) = bytes.iter().position(|&b| b == b'\n') else {
        return Head::More;
    };
    match std::str::from_utf8(&bytes[..end])
        .ok()
        .and_then(|line| line.strip_prefix("xq-pid "))
        .and_then(|n| n.trim().parse().ok())
    {
        Some(pid) => Head::Pid(pid, &bytes[end + 1..]),
        None => Head::Other,
    }
}

/// Sends `signal` to process group `pid` on `host` (its process alone when it has no group).
pub fn signal(host: &Host, pid: i64, signal: i32) {
    let Ok(paths) = crate::paths::Paths::new() else {
        return;
    };
    let Ok(ssh) = Ssh::for_host(&paths.ssh(), host) else {
        return;
    };
    let script = format!("kill -{signal} -- -{pid} 2>/dev/null || kill -{signal} {pid}");
    let _ = ssh
        .command(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Whether `host` can be reached now.
pub fn answers(host: &Host, config_dir: &Path) -> bool {
    if host.transport == x_hosts::Transport::Xsh {
        return crate::queue::Queue::Peer(host.name.clone())
            .connect()
            .is_ok();
    }
    let Ok(ssh) = Ssh::for_host(config_dir, host) else {
        return false;
    };
    ssh.command("true")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts() -> Vec<Host> {
        let mut a = Host::new("apollo", Some("apollo.lan".into()));
        a.slots = Some(2);
        a.groups = vec!["gpu".into()];
        let b = Host::new("zeus", Some("zeus".into()));
        vec![Host::new("here", None), a, b]
    }

    #[test]
    fn any_picks_the_host_with_the_most_room() {
        let hosts = hosts();
        let mut running = HashMap::new();
        assert_eq!(
            pick("any", &hosts, &running, |_| true)
                .unwrap()
                .unwrap()
                .name,
            "apollo"
        );
        running.insert("apollo".to_string(), 1);
        // apollo 1 free, zeus 1 free: zeus is less busy.
        assert_eq!(
            pick("any", &hosts, &running, |_| true)
                .unwrap()
                .unwrap()
                .name,
            "zeus"
        );
        running.insert("zeus".to_string(), 1);
        assert_eq!(
            pick("any", &hosts, &running, |_| true)
                .unwrap()
                .unwrap()
                .name,
            "apollo"
        );
        running.insert("apollo".to_string(), 2);
        assert!(pick("any", &hosts, &running, |_| true).unwrap().is_none());
        assert!(pick("zeus", &hosts, &running, |_| true).unwrap().is_none());
        assert_eq!(
            pick("@gpu,here", &hosts, &running, |_| true)
                .unwrap()
                .unwrap()
                .name,
            "here"
        );
        assert!(pick("mars", &hosts, &running, |_| true).is_err());
        assert!(pick("any", &[], &running, |_| true).is_err());
    }

    #[test]
    fn the_remote_script_reports_its_pid_and_keeps_words_whole() {
        let job = Job {
            id: 1,
            group: "default".into(),
            label: None,
            shell: false,
            argv: vec![b"echo".to_vec(), b"it's here".to_vec()],
            cwd: b"/srv/a b".to_vec(),
            env: vec![
                (b"XQ_PASS_MODE".to_vec(), b"fast".to_vec()),
                (b"HOME".to_vec(), b"/home/me".to_vec()),
            ],
            on: Some("apollo".into()),
            ..Job::default()
        };
        let script = script(&job, &Limits::default());
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(&script)
            .current_dir("/")
            .output()
            .unwrap();
        // /srv/a b does not exist here: the script says its pid, then fails to cd.
        assert_eq!(out.status.code(), Some(127));
        assert!(matches!(take_pid(&out.stdout), Head::Pid(_, b"")));
        let mut here = job.clone();
        here.cwd = b"/".to_vec();
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(script_with_env(&here))
            .output()
            .unwrap();
        match take_pid(&out.stdout) {
            Head::Pid(pid, rest) => {
                assert!(pid > 0);
                assert_eq!(rest, b"it's here fast\n");
            }
            _ => panic!("{}", String::from_utf8_lossy(&out.stdout)),
        }
        assert!(!script.contains("HOME"));
        assert!(matches!(take_pid(b"ssh: no route\n"), Head::Other));
        assert!(matches!(take_pid(b"xq-pid 1"), Head::More));
    }

    fn script_with_env(job: &Job) -> String {
        let mut job = job.clone();
        job.argv = vec![
            b"/bin/sh".to_vec(),
            b"-c".to_vec(),
            b"echo \"it's here $MODE\"".to_vec(),
        ];
        let limits = Limits {
            nice: Some(1),
            ..Limits::default()
        };
        script(&job, &limits)
    }
}
