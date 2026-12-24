//! A share of the processor for all tasks of this user together (backlog.md G15.4): a systemd slice
//! of the user's own, whose control group holds them to it. Where that cannot be had, the caller
//! takes fewer cores instead.

use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};

const SLICE: &str = "xdis2.slice";
/// Tests give a folder of their own for `/proc` and `/sys/fs/cgroup`.
const PROC: &str = "XCAL_XDIS2_PROC";
const GROUPS: &str = "XCAL_XDIS2_CGROUP";

fn folder(name: &str, usual: &str) -> PathBuf {
    std::env::var_os(name).map_or_else(|| usual.into(), PathBuf::from)
}

/// Whether this system can hold tasks to a share, in one way or the other.
pub fn possible() -> bool {
    cfg!(target_os = "linux") || std::env::var_os(GROUPS).is_some()
}

fn run(program: &str, args: &[&str]) -> Result<String> {
    let mut command = Command::new(program);
    if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        let user = rustix::process::getuid().as_raw();
        command.env("XDG_RUNTIME_DIR", format!("/run/user/{user}"));
    }
    let done = command
        .args(["--user"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("start {program}"))?;
    let error = String::from_utf8_lossy(&done.stderr);
    ensure!(done.status.success(), "{program}: {}", error.trim());
    Ok(String::from_utf8_lossy(&done.stdout).trim().to_owned())
}

/// What is in the way of a control group that outlives this connection.
fn lingers() -> Result<()> {
    let user = rustix::process::getuid().as_raw().to_string();
    let done = Command::new("loginctl")
        .args(["show-user", &user, "--property=Linger", "--value"])
        .stdin(Stdio::null())
        .output()
        .context("start loginctl")?;
    // Without it, systemd ends everything in the user's groups after the last logout.
    ensure!(
        String::from_utf8_lossy(&done.stdout).trim() == "yes",
        "the user's services end at logout; `loginctl enable-linger` changes that"
    );
    Ok(())
}

/// Holds the slice to `percent` of `threads` logical CPUs, or to nothing with `None`, and checks
/// that the kernel has it.
pub fn set(percent: Option<u8>, threads: usize) -> Result<()> {
    let Some(percent) = percent else {
        run(
            "systemctl",
            &["set-property", "--runtime", SLICE, "CPUQuota="],
        )?;
        return Ok(());
    };
    lingers()?;
    let quota = usize::from(percent) * threads;
    let property = format!("CPUQuota={quota}%");
    run("systemctl", &["start", SLICE])?;
    run(
        "systemctl",
        &["set-property", "--runtime", SLICE, &property],
    )?;
    let group = run(
        "systemctl",
        &["show", "--property=ControlGroup", "--value", SLICE],
    )?;
    let group = group.trim_start_matches('/');
    ensure!(!group.is_empty(), "systemd made no control group");
    let file = folder(GROUPS, "/sys/fs/cgroup").join(group).join("cpu.max");
    let text = std::fs::read_to_string(&file)
        .context("the user's control groups cannot limit the processor")?;
    ensure!(
        share(&text).is_some_and(|share| (share - quota as f64).abs() < 1.0),
        "the control group has another limit: {}",
        text.trim()
    );
    // Whether processes can be moved there shows only by moving one.
    let mut child = Command::new("sleep")
        .arg("10")
        .stdin(Stdio::null())
        .spawn()?;
    let pid = child.id() as i32;
    let moved = move_in(pid, || vec![pid]);
    let _ = child.kill();
    let _ = child.wait();
    moved
}

/// `max 100000` or `400000 100000`, in percent of one CPU.
fn share(text: &str) -> Option<f64> {
    let (quota, period) = text.trim().split_once(' ')?;
    Some(quota.parse::<f64>().ok()? / period.parse::<f64>().ok()? * 100.0)
}

/// Moves the processes of a session into the slice. What they start stays there with them.
pub fn hold(session: i32) -> Result<()> {
    move_in(session, || members(session))
}

fn move_in(session: i32, members: impl Fn() -> Vec<i32>) -> Result<()> {
    let proc = folder(PROC, "/proc");
    let outside = |pid: &i32| {
        match std::fs::read_to_string(proc.join(format!("{pid}/cgroup"))) {
            Ok(text) => !text.contains(&format!("/{SLICE}/")),
            // It has ended, or the tests' folder does not have it yet.
            Err(_) => std::env::var_os(PROC).is_some(),
        }
    };
    let mut last = BTreeSet::new();
    for round in 0..20 {
        let now: BTreeSet<i32> = members().into_iter().filter(&outside).collect();
        if now.is_empty() {
            return Ok(());
        }
        ensure!(now != last, "systemd did not move the tasks");
        let me = std::process::id();
        let name = format!("xdis2-{me}-{session}-{round}.scope");
        let count = now.len().to_string();
        let pids: Vec<String> = now.iter().map(i32::to_string).collect();
        let mut args = vec![
            "call",
            "org.freedesktop.systemd1",
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
            "StartTransientUnit",
            "ssa(sv)a(sa(sv))",
            &name,
            "fail",
            "2",
            "Slice",
            "s",
            SLICE,
            "PIDs",
            "au",
            &count,
        ];
        args.extend(pids.iter().map(String::as_str));
        args.push("0");
        run("busctl", &args)?;
        // The job that moves them runs on its own.
        for _ in 0..50 {
            if !now.iter().any(&outside) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        last = now;
    }
    Err(io::Error::other("new processes kept starting outside the control group").into())
}

fn members(session: i32) -> Vec<i32> {
    if cfg!(target_os = "linux") && std::env::var_os(PROC).is_none() {
        x_hosts::cpus::session_threads(session)
            .into_iter()
            .map(|(pid, _)| pid)
            .collect()
    } else {
        vec![session]
    }
}

/// How many of `cores` make up `percent` of them.
pub fn cores(percent: u8, cores: usize) -> usize {
    ((usize::from(percent) * cores + 50) / 100).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_is_read_and_rounded() {
        assert_eq!(share("400000 100000\n"), Some(400.0));
        assert_eq!(share("max 100000\n"), None);
        assert_eq!(
            [(50, 8), (50, 5), (1, 8), (90, 16)].map(|(p, n)| cores(p, n)),
            [4, 3, 1, 14]
        );
    }
}
