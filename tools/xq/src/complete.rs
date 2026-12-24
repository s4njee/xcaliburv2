//! Names and ids for the shell's Tab (plan.md QA-2). The completion scripts ask
//! `xq __complete jobs|services|timers`, which prints `NAME<Tab>WHAT IT IS` lines, says nothing on
//! any failure, and never starts a daemon.

use std::ffi::OsString;
use std::os::unix::net::UnixStream;

use crate::paths::Paths;
use crate::proto::{Request, Response};
use crate::queue::Queue;

/// Whether this command line is a completion script's question; answers it if so.
pub(crate) fn answered(args: &[OsString]) -> bool {
    if args.get(1).is_none_or(|a| a != "__complete") {
        return false;
    }
    let Ok(paths) = Paths::new() else {
        return true;
    };
    if UnixStream::connect(&paths.socket).is_err() {
        return true;
    }
    let queue = Queue::Local(paths);
    let what = args.get(2).and_then(|a| a.to_str()).unwrap_or_default();
    for (name, about) in names(&queue, what).unwrap_or_default() {
        // Only what a shell can put on the line as it is.
        let plain = |c: char| c.is_alphanumeric() || "-_.@%/+".contains(c);
        if !name.is_empty() && name.chars().all(plain) {
            let about: String = about.chars().filter(|c| !c.is_control()).take(60).collect();
            println!("{name}\t{about}");
        }
    }
    true
}

fn names(queue: &Queue, what: &str) -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    match what {
        "timers" => {
            if let Response::Timers { timers } = crate::ask(queue, &Request::Timers).ok()? {
                out.extend(
                    timers
                        .into_iter()
                        .map(|t| (t.name.clone(), t.command_line())),
                );
            }
        }
        "services" => {
            if let Response::Services { services } = crate::ask(queue, &Request::Services).ok()? {
                let names = services
                    .into_iter()
                    .filter_map(|s| Some((s.job.name?, s.status)));
                out.extend(names);
                out.sort();
                out.dedup_by(|a, b| a.0 == b.0);
            }
        }
        _ => {
            let request = Request::List {
                since_ms: Some(crate::daemon::now_ms() - crate::RECENT.as_millis() as i64),
                all: false,
                ids: None,
            };
            let Response::Queue { jobs, groups, .. } = crate::ask(queue, &request).ok()? else {
                return None;
            };
            // The newest first.
            for job in jobs.iter().rev() {
                let about = format!("{}: {}", crate::state_text(job), job.command_line());
                if let Some(name) = &job.name {
                    out.push((name.clone(), about.clone()));
                }
                out.push((job.id.to_string(), about));
            }
            out.push(("last".into(), "the newest job".into()));
            let used = groups
                .iter()
                .filter(|g| jobs.iter().any(|j| j.group == g.name));
            out.extend(used.map(|g| (format!("@{}", g.name), "a group's jobs".into())));
            out.extend(names(queue, "services")?);
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|(name, _)| seen.insert(name.clone()));
    Some(out)
}

/// The commands whose arguments are of each kind.
#[cfg(test)]
fn commands(argument: &[&str]) -> Vec<String> {
    let cli = crate::command();
    let takes = |c: &&clap::Command| {
        c.get_positionals()
            .any(|a| argument.contains(&a.get_id().as_str()))
    };
    let found = cli.get_subcommands().filter(takes);
    found.map(|c| c.get_name().to_string()).collect()
}

/// Joins the questions into the scripts that clap makes.
#[cfg(test)]
pub(crate) fn amend(shell: &str, script: String) -> String {
    let jobs = commands(&["job", "jobs"]);
    let services = commands(&["names"]);
    let fill = |text: &str, between: &str| {
        text.replace("@JOBS@", &jobs.join(between))
            .replace("@SERVICES@", &services.join(between))
    };
    match shell {
        "bash" => {
            let script = script.replace("complete -F _xq ", "complete -F _xq_or_names ");
            let at = script.rfind("\nif [[").expect("where bash is told") + 1;
            let ours = fill(include_str!("complete/names.bash"), "|");
            format!("{}{ours}\n{}", &script[..at], &script[at..])
        }
        "zsh" => {
            let mut lines = Vec::new();
            for line in script.lines() {
                let is = |ids: &[&str]| {
                    ids.iter().any(|id| {
                        line.starts_with(&format!("'*::{id}"))
                            || line.starts_with(&format!("':{id}"))
                            || line.starts_with(&format!("'::{id}"))
                    })
                };
                let kind = if is(&["jobs", "job"])
                    || line.contains("]:JOB:_")
                    || line.contains("]:JOBS:_")
                {
                    "jobs"
                } else if is(&["names"]) {
                    "services"
                } else if is(&["timers"]) {
                    "timers"
                } else {
                    lines.push(line.to_string());
                    continue;
                };
                // With a space first, zsh passes the words as they are.
                let ours = format!(": _xq_names {kind}'");
                lines.push(line.replace(":_default'", &ours));
            }
            let script = lines.join("\n") + "\n";
            let at = script.rfind("\nif [ \"$funcstack").expect("zsh's end") + 1;
            let ours = include_str!("complete/names.zsh");
            format!("{}{ours}\n{}", &script[..at], &script[at..])
        }
        _ => script + &fill(include_str!("complete/names.fish"), " "),
    }
}
