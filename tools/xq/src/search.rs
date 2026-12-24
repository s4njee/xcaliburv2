//! Looking back, and at a glance: `xq history`, `xq grep`, `xq status`; and `xq edit`
//! (plan.md QA-6, QA-8, QE-5, QF-2).

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::Path;

use clap::Args;
use serde::{Deserialize, Serialize};
use x_term::{Role, exit};

use crate::ledger::State;
use crate::proto::{Edited, Request, Response};
use crate::queue::Queue;
use crate::{Out, Outcome, ask, done, elapsed, state_role, time_text, unexpected};

// ------------------------------------------------------------------------------------------- history

#[derive(Args, Debug)]
pub(crate) struct HistoryArgs {
    /// Only commands and names with this in them
    pattern: Option<String>,
    /// Only jobs that ran in this folder or below it
    #[arg(long, value_name = "FOLDER")]
    folder: Option<String>,
    /// Only these states, separated by commas
    #[arg(long, value_name = "STATES", value_delimiter = ',')]
    state: Vec<String>,
    /// Only jobs that ended since then: 7d, yesterday
    #[arg(long, value_name = "WHEN")]
    since: Option<String>,
    /// The most jobs to list
    #[arg(short, long, value_name = "N", default_value_t = 50)]
    number: usize,
    /// Print the end of this job's output, as it was kept
    #[arg(long, value_name = "ID", conflicts_with_all = ["pattern", "folder", "state", "since"])]
    log: Option<i64>,
    #[arg(long)]
    json: bool,
}

pub(crate) fn history(paths: &Queue, out: &Out, args: HistoryArgs) -> Outcome {
    for state in &args.state {
        if State::parse(state).is_none() {
            return Err((format!("--state {state}: not a state"), exit::USAGE));
        }
    }
    let folder = args.folder.as_ref().map(|folder| {
        let full = std::path::absolute(folder).unwrap_or_else(|_| folder.into());
        let full = full.canonicalize().unwrap_or(full);
        full.display().to_string()
    });
    let request = Request::History {
        id: args.log,
        pattern: args.pattern,
        folder,
        states: args.state,
        since_ms: args.since.as_deref().map(crate::since).transpose()?,
        limit: args.number,
    };
    let entries = match ask(paths, &request)? {
        Response::History { entries } => entries,
        r => return Err(unexpected(r)),
    };
    if let Some(id) = args.log {
        let entry = entries
            .into_iter()
            .next()
            .ok_or_else(|| (format!("job {id} is not in the history"), exit::NO_INPUT))?;
        return std::io::stdout()
            .write_all(&entry.tail)
            .map(|()| exit::OK)
            .map_err(|e| (e.to_string(), exit::IO_ERR));
    }
    if args.json {
        let list: Vec<_> = entries.iter().map(|e| crate::job_json(&e.job)).collect();
        println!("{}", serde_json::Value::from(list));
        return Ok(exit::OK);
    }
    if entries.is_empty() {
        out.say("nothing in the history matches (jobs come here when xq clean removes them)");
        return Ok(exit::OK);
    }
    let rows = entries
        .iter()
        .map(|e| {
            let job = &e.job;
            let took = job.started_ms.zip(job.finished_ms).map(|(a, b)| b - a);
            vec![
                (Role::Strong, job.id.to_string()),
                (state_role(job.state), crate::state_text(job)),
                (
                    Role::Time,
                    job.finished_ms.map_or_else(|| "-".into(), time_text),
                ),
                (Role::Time, took.map_or_else(|| "-".into(), elapsed)),
                (Role::Muted, String::from_utf8_lossy(&job.cwd).into_owned()),
                (Role::Strong, job.command_line()),
            ]
        })
        .collect();
    let header = ["ID", "STATE", "ENDED", "TIME", "FOLDER", "COMMAND"];
    print!("{}", crate::table(out, &header, rows));
    Ok(exit::OK)
}

// ---------------------------------------------------------------------------------------------- grep

pub(crate) fn grep(
    paths: &Queue,
    out: &Out,
    pattern: String,
    refs: Vec<String>,
    ignore_case: bool,
) -> Outcome {
    let request = Request::Grep {
        pattern,
        refs,
        ignore_case,
    };
    let (found, more) = match ask(paths, &request)? {
        Response::Found { found, more } => (found, more),
        r => return Err(unexpected(r)),
    };
    let mut text = String::new();
    for line in &found {
        text += &format!(
            "{}:{}: {}\n",
            out.theme.bold(Role::Accent, &line.job.to_string()),
            out.theme.paint(Role::Muted, &line.line.to_string()),
            // A log can hold anything: nothing in it may drive this terminal.
            line.text
                .replace(|c: char| c.is_control() && c != '\t', "\u{fffd}")
        );
    }
    if let Err(e) = std::io::stdout().write_all(text.as_bytes())
        && e.kind() != std::io::ErrorKind::BrokenPipe
    {
        return Err((e.to_string(), exit::IO_ERR));
    }
    if more && !out.quiet {
        eprintln!("xq: only the first {} lines are shown", found.len());
    }
    // As grep does: 1 when nothing matched.
    Ok(i32::from(found.is_empty()))
}

// -------------------------------------------------------------------------------------------- status

pub(crate) fn status(paths: &Queue, out: &Out, short: bool, waybar: bool) -> Outcome {
    // A prompt asks this all the time: it must not start a daemon.
    let up = match paths {
        Queue::Local(paths) => UnixStream::connect(&paths.socket).is_ok(),
        _ => true,
    };
    let mut counts = Counts::default();
    if up {
        let request = Request::List {
            since_ms: Some(crate::daemon::now_ms() - crate::RECENT.as_millis() as i64),
            all: false,
            ids: None,
        };
        let Response::Queue { jobs, services, .. } = ask(paths, &request)? else {
            return Err(("the daemon sent no queue".into(), exit::PROTOCOL));
        };
        for job in &jobs {
            match job.state {
                State::Running => counts.running += 1,
                State::Paused => counts.paused += 1,
                State::Queued => counts.queued += 1,
                state if state.bad() => counts.failed += 1,
                _ => {}
            }
        }
        counts.services = services;
    }
    if waybar {
        println!("{}", counts.waybar(&out.theme));
    } else if short {
        // Nothing at all when there is nothing to say, so that a prompt stays clean.
        let text = counts.short(&out.theme);
        if !text.is_empty() {
            println!("{text}");
        }
    } else {
        println!("{}", counts.long());
    }
    Ok(exit::OK)
}

#[derive(Default)]
struct Counts {
    running: u32,
    paused: u32,
    queued: u32,
    /// In the last day.
    failed: u32,
    services: BTreeMap<String, u64>,
}

impl Counts {
    fn short(&self, theme: &x_term::Theme) -> String {
        [
            (self.running, "▶", ">"),
            (self.paused, "⏸", "="),
            (self.queued, "…", "."),
            (
                self.failed + self.services.get("errored").copied().unwrap_or(0) as u32,
                "✗",
                "!",
            ),
        ]
        .iter()
        .filter(|(n, ..)| *n > 0)
        .map(|(n, mark, plain)| format!("{n}{}", theme.glyph(mark, plain)))
        .collect::<Vec<_>>()
        .join(" ")
    }

    fn long(&self) -> String {
        let mut parts: Vec<String> = [
            (self.running, "running"),
            (self.paused, "paused"),
            (self.queued, "queued"),
            (self.failed, "failed in the last day"),
        ]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        if parts.is_empty() {
            parts.push("no jobs".into());
        }
        let mut text = parts.join(", ");
        if !self.services.is_empty() {
            let services = self.services.iter().map(|(what, n)| format!("{n} {what}"));
            text += &format!("; services: {}", services.collect::<Vec<_>>().join(", "));
        }
        text
    }

    /// waybar's custom module, with `"return-type": "json"`.
    fn waybar(&self, theme: &x_term::Theme) -> serde_json::Value {
        let errored = self.services.contains_key("errored");
        let class = match self {
            c if c.failed > 0 || errored => "failed",
            c if c.running > 0 => "running",
            c if c.queued + c.paused > 0 => "waiting",
            _ => "idle",
        };
        serde_json::json!({ "text": self.short(theme), "tooltip": self.long(), "class": class })
    }
}

// ---------------------------------------------------------------------------------------------- edit

/// The file that `xq edit` opens.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sheet {
    command: Command,
    folder: String,
    group: String,
    label: String,
    priority: i64,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum Command {
    /// For `sh -c`.
    Line(String),
    Words(Vec<String>),
}

pub(crate) fn edit(paths: &Queue, out: &Out, reference: &str) -> Outcome {
    let job = crate::get(paths, reference, false)?.job;
    let text = |bytes: &[u8]| {
        String::from_utf8(bytes.to_vec()).map_err(|_| {
            let text = "its command or folder is not UTF-8, which an editor could damage";
            (format!("job {}: {text}", job.title()), exit::REFUSED)
        })
    };
    let words: Vec<String> = job.argv.iter().map(|a| text(a)).collect::<Result<_, _>>()?;
    let before = Sheet {
        command: match (job.shell, words.as_slice()) {
            (true, [line]) => Command::Line(line.clone()),
            _ => Command::Words(words),
        },
        folder: text(&job.cwd)?,
        group: job.group.clone(),
        label: job.label.clone().unwrap_or_default(),
        priority: job.priority,
    };
    let failed = |e: String| (format!("editing job {}: {e}", job.title()), exit::IO_ERR);
    let sheet = toml::to_string(&before).map_err(|e| failed(e.to_string()))?;
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|e| failed(e.to_string()))?;
    let random: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let file = std::env::temp_dir().join(format!("xq-edit-{random}.toml"));
    let note = "# A command is a list of words, or one text for the shell. Leave it as it is to \
                change nothing.\n";
    let result = crate::logs::private_append(&file)
        .and_then(|mut f| f.write_all(format!("{note}{sheet}").as_bytes()))
        .map_err(|e| failed(e.to_string()))
        .and_then(|()| run_editor(&file).map_err(failed))
        .and_then(|()| std::fs::read_to_string(&file).map_err(|e| failed(e.to_string())));
    let _ = std::fs::remove_file(&file);
    let after = result?;
    let after: Sheet =
        toml::from_str(&after).map_err(|e| (format!("nothing was changed: {e}"), exit::CONFIG))?;
    if after == before {
        out.say("nothing was changed");
        return Ok(exit::OK);
    }
    let (shell, command) = match after.command {
        Command::Line(line) => (true, vec![line.into_bytes()]),
        Command::Words(words) => (false, words.into_iter().map(String::into_bytes).collect()),
    };
    let edited = Edited {
        shell,
        command,
        folder: after.folder.into_bytes(),
        group: after.group,
        label: Some(after.label).filter(|l| !l.is_empty()),
        priority: after.priority,
    };
    let edited = Box::new(edited);
    done(out, ask(paths, &Request::Edit { id: job.id, edited })?)
}

fn run_editor(file: &Path) -> Result<(), String> {
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|e| !e.trim().is_empty()))
        .unwrap_or_else(|| "vi".into());
    // The shell splits it: EDITOR may have options.
    let status = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(file)
        .status()
        .map_err(|e| format!("{editor}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{editor} ended with {status}; nothing was changed"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_line_leaves_out_what_is_not_there() {
        let theme = x_term::Theme::detect(false, x_term::ColorChoice::Never, None);
        let mut counts = Counts::default();
        assert_eq!(counts.short(&theme), "");
        assert_eq!(counts.waybar(&theme)["class"], "idle");
        counts.running = 2;
        counts.queued = 5;
        counts.failed = 1;
        let text = counts.short(&theme);
        assert_eq!(text.split(' ').count(), 3, "{text}");
        assert_eq!(
            counts.long(),
            "2 running, 5 queued, 1 failed in the last day"
        );
        assert_eq!(counts.waybar(&theme)["class"], "failed");
    }
}
