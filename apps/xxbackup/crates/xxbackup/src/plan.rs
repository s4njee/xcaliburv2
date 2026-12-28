//! `xxbackup plan`: plans as files, for people and for configuration
//! management (DMN-7).

use crate::cli::{Options, Plan as Args, PlanCommand};
use crate::daemon::{connect, failed};
use crate::output::{self, clean};
use serde_json::json;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use xb_core::job::{Error, Result};
use xb_plan::Ready;
use xb_plan::file;
use xb_proto::{Call, Client, Plan, Plans, valid_name};

/// Something is different or did not work, as with other commands.
const PARTIAL: u8 = 3;

fn text(path: &Path) -> Result<String> {
    let mut text = String::new();
    let result = if path == Path::new("-") {
        io::stdin().read_to_string(&mut text)
    } else {
        File::open(path).and_then(|mut file| file.read_to_string(&mut text))
    };
    result.map_err(|error| Error::io(error, "read", path))?;
    Ok(text)
}

fn name(path: &Path) -> Result<&str> {
    path.file_stem()
        .and_then(|name| name.to_str())
        .filter(|name| valid_name(name))
        .ok_or_else(|| {
            Error::invalid_request(format!(
                "{}: the name of the file has to be that of the plan: up to 64 letters, digits, \
                 `.`, `_` and `-`",
                path.display()
            ))
        })
}

/// All files, or an error before anything has changed.
fn read(files: &[PathBuf]) -> Result<Vec<Ready>> {
    let mut plans: Vec<Ready> = Vec::new();
    for path in files {
        let name = name(path)?;
        if plans.iter().any(|ready| ready.plan.name == name) {
            return Err(Error::invalid_request(format!(
                "there are two files for the plan {name}"
            )));
        }
        let plan = file::read(name, &text(path)?)
            .map_err(|error| Error::invalid_request(format!("{}:{error}", path.display())))?;
        plans.push(plan);
    }
    Ok(plans)
}

fn known(client: &mut Client) -> Result<Vec<Plan>> {
    let all: Plans = client.call(Call::Plans).map_err(failed)?;
    for message in &all.broken {
        eprintln!("{}", clean(message));
    }
    Ok(all.plans.into_iter().map(|status| status.plan).collect())
}

pub fn run(args: Args, options: &Options) -> Result<ExitCode> {
    match &args.command {
        PlanCommand::Validate { files } => validate(files, options),
        PlanCommand::Import { files } => {
            let plans = read(files)?;
            let mut client = connect(args.system)?;
            for ready in plans {
                let name = ready.plan.name.clone();
                let call = Call::PutPlan(Box::new(ready.plan));
                client.call::<serde_json::Value>(call).map_err(failed)?;
                if !options.quiet {
                    writeln!(io::stdout(), "Imported {name}")?;
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        PlanCommand::Export { plans, to } => {
            let mut client = connect(args.system)?;
            export(&mut client, plans, to.as_deref())
        }
        PlanCommand::Diff { files } => {
            let plans = read(files)?;
            let mut client = connect(args.system)?;
            diff(&mut client, &plans, options)
        }
    }
}

fn validate(files: &[PathBuf], options: &Options) -> Result<ExitCode> {
    let mut mistakes = Vec::new();
    for path in files {
        let text = text(path)?;
        // Standard input and temporary files of other programs have any name.
        let name = name(path).unwrap_or("plan");
        match file::read(name, &text) {
            Err(error) => mistakes.push((path, error)),
            Ok(ready) if !options.json && !options.quiet => {
                let starts = ready.timing.map(|timing| timing.starts(1));
                let next = match starts.as_deref() {
                    Some([start, ..]) if ready.plan.enabled => {
                        format!("runs next at {}", start.strftime("%Y-%m-%d %H:%M"))
                    }
                    _ => "runs when somebody asks".to_owned(),
                };
                let path = clean(&path.to_string_lossy());
                writeln!(io::stdout(), "{path}: good, {next}")?;
            }
            Ok(_) => {}
        }
    }
    if options.json {
        let list: Vec<_> = mistakes
            .iter()
            .map(|(path, error)| {
                json!({
                    "file": path.to_string_lossy(),
                    "line": error.line,
                    "column": error.column,
                    "message": error.message,
                })
            })
            .collect();
        output::json(&list)?;
    } else {
        for (path, error) in &mistakes {
            eprintln!("{}", clean(&format!("{}:{error}", path.display())));
        }
    }
    Ok(if mistakes.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn export(client: &mut Client, names: &[String], to: Option<&Path>) -> Result<ExitCode> {
    let mut plans = known(client)?;
    if let Some(missing) = names
        .iter()
        .find(|name| !plans.iter().any(|plan| plan.name == **name))
    {
        return Err(Error::no_such_member(format!(
            "there is no plan {missing:?}"
        )));
    }
    if !names.is_empty() {
        plans.retain(|plan| names.contains(&plan.name));
    }
    if to.is_none() && plans.len() > 1 {
        return Err(Error::invalid_request(
            "there are several plans, so name one or use --to with a folder",
        ));
    }
    if let Some(folder) = to {
        fs::create_dir_all(folder).map_err(|error| Error::io(error, "create", folder))?;
    }
    for plan in plans {
        let name = plan.name.clone();
        // With its comments, as it is on disk.
        let text: String = client
            .call(Call::PlanText(Box::new(plan)))
            .map_err(failed)?;
        match to {
            None => io::stdout().write_all(text.as_bytes())?,
            Some(folder) => {
                let path = folder.join(format!("{name}.toml"));
                File::create_new(&path)
                    .and_then(|mut file| file.write_all(text.as_bytes()))
                    .map_err(|error| Error::io(error, "create", &path))?;
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn diff(client: &mut Client, plans: &[Ready], options: &Options) -> Result<ExitCode> {
    let known = known(client)?;
    let mut different = false;
    let mut list = Vec::new();
    for Ready { plan, .. } in plans {
        let old = known.iter().find(|old| old.name == plan.name);
        let empty = Plan::default();
        let changes = file::diff(old.unwrap_or(&empty), plan);
        if old.is_some() && changes.is_empty() {
            continue;
        }
        different = true;
        if options.json {
            let changes: Vec<_> = changes
                .iter()
                .map(|it| json!({"setting": it.setting, "old": it.old, "new": it.new}))
                .collect();
            list.push(json!({"plan": plan.name, "new": old.is_none(), "changes": changes}));
            continue;
        }
        let mut out = io::stdout().lock();
        let new = if old.is_none() { " (new)" } else { "" };
        writeln!(out, "{}{new}", plan.name)?;
        for change in changes {
            let setting = clean(&change.setting);
            if let Some(old) = change.old {
                writeln!(out, "- {setting} = {}", clean(&old))?;
            }
            if let Some(new) = change.new {
                writeln!(out, "+ {setting} = {}", clean(&new))?;
            }
        }
    }
    if options.json {
        output::json(&list)?;
    }
    Ok(if different {
        ExitCode::from(PARTIAL)
    } else {
        ExitCode::SUCCESS
    })
}
