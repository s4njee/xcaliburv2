//! `xc FILE`, `xc -x FILE` and `xc -c PATH`: commands without a name (USE-4, DD3.2).
//!
//! They stand for `info` with the beginning of the listing, `extract`, and `create` or
//! `compress`. What is not clear is refused, never guessed.

use crate::Cli;
use clap::CommandFactory;
use clap::error::ErrorKind;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};
use xc_core::browse::{ProbeKind, probe, volumes::Volumes};

/// The whole command line, with a command in it if it had none.
pub(crate) fn command_line(mut args: Vec<OsString>) -> Result<Vec<OsString>, clap::Error> {
    let Some(first) = args.get(1) else {
        return Ok(args);
    };
    let (flag, at) = match first.as_bytes() {
        b"-x" | b"-c" => (first.as_bytes()[1], 1),
        [b'-', ..] => return Ok(args),
        _ if Cli::command().find_subcommand(first).is_some() => return Ok(args),
        // The flag can come second.
        _ => match args.get(2).map(|arg| arg.as_bytes()) {
            Some(b"-x") => (b'x', 2),
            Some(b"-c") => (b'c', 2),
            _ => (0, 0),
        },
    };
    let path = &args[if at == 1 { 2.min(args.len() - 1) } else { 1 }];
    if at == 1 && args.len() == 2 {
        let what = if flag == b'x' { "an archive" } else { "a path" };
        return Err(refuse(
            ErrorKind::MissingRequiredArgument,
            format!("-{} needs {what}", char::from(flag)),
        ));
    }
    if Path::new(path).symlink_metadata().is_err() {
        // Perhaps a command, mistyped. clap knows which are like it.
        if at == 0 {
            return Ok(args);
        }
        return Err(refuse(
            ErrorKind::ValueValidation,
            format!("{}: there is no such file", shown(path)),
        ));
    }
    match flag {
        b'x' => {
            args.remove(at);
            args.insert(1, "extract".into());
            Ok(args)
        }
        b'c' => {
            args.remove(at);
            compress(args)
        }
        _ => show(args),
    }
}

/// `xc FILE`.
fn show(mut args: Vec<OsString>) -> Result<Vec<OsString>, clap::Error> {
    let path = Path::new(&args[1]);
    let name = shown(&args[1]);
    let hint = if path.is_dir() {
        format!("{name} is a folder. To make an archive of it, use xc -c {name}")
    } else {
        match kind(path) {
            Some(ProbeKind::Compressed) => {
                format!("{name} is one compressed file. To unpack it, use xc -x {name}")
            }
            Some(_) => {
                args.splice(1..1, ["info".into(), "--first-entries".into()]);
                return Ok(args);
            }
            None => format!("{name} is not an archive. To compress it, use xc -c {name}"),
        }
    };
    Err(refuse(ErrorKind::ValueValidation, hint))
}

/// `xc -c PATH`, without the flag.
fn compress(mut args: Vec<OsString>) -> Result<Vec<OsString>, clap::Error> {
    let invalid = |text| Err(refuse(ErrorKind::ValueValidation, text));
    let path = Path::new(&args[1]);
    let name = shown(&args[1]);
    if !path.is_dir() {
        if kind(path).is_some() {
            return invalid(format!(
                "{name} is compressed already. To make another format of it, use xc convert"
            ));
        }
        args.insert(1, "compress".into());
        return Ok(args);
    }
    if args
        .get(2)
        .is_some_and(|arg| !arg.as_bytes().starts_with(b"-"))
    {
        return invalid("-c takes one folder. For several, use xc create ARCHIVE PATH...".into());
    }
    // `.` and `..` have no name of their own.
    let (Some(Component::Normal(last)), parent) = (path.components().next_back(), path.parent())
    else {
        return invalid(format!(
            "{name} gives no name for the archive. Use xc create ARCHIVE {name}"
        ));
    };
    let mut archive = last.to_owned();
    archive.push(".tar.zst");
    // Beside the folder, and with the folder's own name inside.
    let parent = parent.filter(|parent| !parent.as_os_str().is_empty());
    let archive = parent.map_or_else(|| archive.clone().into(), |parent| parent.join(&archive));
    let mut line = vec![args[0].clone(), "create".into()];
    if let Some(parent) = parent {
        line.extend(["-C".into(), parent.into()]);
    }
    line.extend(args.iter().skip(2).cloned());
    line.extend(["--".into(), archive.into(), last.into()]);
    Ok(line)
}

fn kind(path: &Path) -> Option<ProbeKind> {
    if matches!(Volumes::find(path), Ok(Some(_)))
        || matches!(crate::age_args::header(path), Ok(Some(_)))
    {
        return Some(ProbeKind::Archive);
    }
    probe(path).map(|format| format.kind)
}

fn shown(path: &OsStr) -> String {
    crate::listing::safe(&path.to_string_lossy())
}

fn refuse(kind: ErrorKind, text: String) -> clap::Error {
    Cli::command().error(kind, text)
}
