//! `xc config`: the settings in effect and where each came from.

use crate::config::{self, FileState, Origin};
use crate::stdout;
use crate::theme::Role;
use serde::Serialize;
use std::io::{IsTerminal, Write};
use xc_core::resources::{self, Machine};
use xc_core::{Error, Result};

#[derive(Serialize)]
struct Report<'a> {
    file: File<'a>,
    settings: Vec<Setting<'a>>,
    machine: MachineReport,
    /// How a tar.zst is written at the configured zstd level.
    zstd: Plan,
}

#[derive(Serialize)]
struct File<'a> {
    path: Option<&'a std::path::Path>,
    state: FileState,
}

#[derive(Serialize)]
struct Setting<'a> {
    name: &'a str,
    /// The value, or null when xc decides (`default` says how).
    value: Option<String>,
    default: &'a str,
    /// "default", a flag, a variable, or the file and line.
    source: String,
    env: &'a str,
    flag: &'a str,
    about: &'a str,
}

#[derive(Serialize)]
struct MachineReport {
    processors: usize,
    cgroup_memory: Option<u64>,
    physical_memory: Option<u64>,
}

#[derive(Serialize)]
struct Plan {
    level: u32,
    threads: usize,
    frame_size: usize,
    budget: u64,
}

pub fn run(json: bool, path: bool, example: bool) -> Result<()> {
    let settings = config::get();
    let mut out = stdout::stdout();
    if example {
        out.write_all(config::example().as_bytes())?;
        return Ok(out.flush()?);
    }
    if path {
        let path = settings
            .path
            .as_ref()
            .ok_or_else(|| Error::invalid_request("no configuration path: HOME is not set"))?;
        writeln!(out, "{}", path.display())?;
        return Ok(out.flush()?);
    }
    let machine = resources::detect();
    let level = settings
        .stream_level(xc_core::codec::Filter::Zstd)
        .unwrap_or(3);
    let plan = resources::zstd_plan(level);
    if json {
        let report = Report {
            file: File {
                path: settings.path.as_deref(),
                state: settings.file,
            },
            settings: settings
                .rows()
                .into_iter()
                .map(|row| Setting {
                    name: row.name,
                    value: row.value,
                    default: row.default,
                    source: source(&row.origin),
                    env: row.env,
                    flag: row.flag,
                    about: row.about,
                })
                .collect(),
            machine: MachineReport {
                processors: machine.processors,
                cgroup_memory: machine.cgroup_memory,
                physical_memory: machine.physical_memory,
            },
            zstd: Plan {
                level,
                threads: plan.threads,
                frame_size: plan.frame_size,
                budget: plan.budget,
            },
        };
        serde_json::to_writer_pretty(&mut out, &crate::report::versioned(&report))
            .map_err(std::io::Error::from)?;
        writeln!(out)?;
        return Ok(out.flush()?);
    }
    let theme = crate::theme::detect(std::io::stdout().is_terminal());
    let file = match (&settings.path, settings.file) {
        (_, FileState::Ignored) => "ignored (--no-config or XC_NO_CONFIG)".to_owned(),
        (Some(path), FileState::Read) => path.display().to_string(),
        (Some(path), FileState::Missing) => format!("{} (not found)", path.display()),
        (None, _) => "none (HOME is not set)".to_owned(),
    };
    writeln!(
        out,
        "{} {file}",
        theme.bold(Role::Strong, "Configuration file")
    )?;
    writeln!(out)?;
    let rows = settings.rows();
    let values: Vec<String> = rows
        .iter()
        .map(|row| match (&row.value, row.name) {
            (Some(value), "pager") if value.is_empty() => "none".to_owned(),
            (Some(value), _) => value.clone(),
            (None, "threads") => format!("auto ({})", plural(machine.processors, "processor")),
            (None, "memory-limit") => format!("auto ({})", budget(machine)),
            (None, _) => row.default.to_owned(),
        })
        .collect();
    let name_width = rows.iter().map(|row| row.name.len()).max().unwrap_or(0);
    let value_width = values
        .iter()
        .map(|value| console::measure_text_width(value))
        .max()
        .unwrap_or(0);
    writeln!(
        out,
        "{}",
        theme.paint(
            Role::Muted,
            &format!(
                "{:<name_width$}  {:<value_width$}  From",
                "Setting", "Value"
            )
        )
    )?;
    for (row, value) in rows.iter().zip(&values) {
        let padded = format!("{value:<value_width$}");
        let value = if row.value.is_some() {
            theme.bold(Role::Strong, &padded)
        } else {
            padded
        };
        let source = source(&row.origin);
        let source = if row.origin == Origin::Default {
            theme.paint(Role::Muted, &source)
        } else {
            source
        };
        writeln!(out, "{:<name_width$}  {value}  {source}", row.name)?;
    }
    writeln!(out)?;
    writeln!(out, "tar.zst at level {level}: {plan}")?;
    if !settings.warnings.is_empty() {
        writeln!(out)?;
        for warning in &settings.warnings {
            writeln!(out, "{} {warning}", theme.paint(Role::Accent, "warning:"))?;
        }
    }
    Ok(out.flush()?)
}

fn source(origin: &Origin) -> String {
    match origin {
        Origin::Tool(name) => format!("{name} (another tool's variable)"),
        Origin::File { .. } => format!("{origin} (config file)"),
        other => other.to_string(),
    }
}

/// "2 GiB: half of 512 MiB cgroup limit".
fn budget(machine: &Machine) -> String {
    let budget = resources::binary_size(resources::default_budget(machine));
    match machine.memory() {
        Some(memory) if memory / 2 < resources::DEFAULT_BUDGET => format!(
            "{budget}: half of {} {}",
            resources::binary_size(memory),
            machine.memory_source()
        ),
        _ => budget,
    }
}

fn plural(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}
