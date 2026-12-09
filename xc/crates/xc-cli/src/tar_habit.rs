//! Turn old-style tar flag bundles into a command the user can run.

use crate::Cli;
use clap::{CommandFactory, error::ErrorKind};
use std::ffi::OsStr;

fn command_word(arg: &OsStr) -> String {
    let word = arg.to_string_lossy();
    if !word.is_empty()
        && word
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_./-+".contains(&byte))
    {
        word.into_owned()
    } else {
        let mut quoted = String::from("'");
        for c in word.chars() {
            match c {
                '\'' => quoted.push_str("'\\''"),
                c if c.is_control() => quoted.extend(c.escape_default()),
                c => quoted.push(c),
            }
        }
        quoted.push('\'');
        quoted
    }
}

pub fn check() {
    let mut args = std::env::args_os().skip(1);
    let Some(first) = args.next() else { return };
    let Some(flags) = first.to_str() else { return };
    let bundle = flags.strip_prefix('-').unwrap_or(flags);
    if bundle.len() < 2 {
        return;
    }
    let mut verb = None;
    for flag in bundle.bytes() {
        let action = match flag {
            b'c' => "create",
            b'x' => "extract",
            b't' => "list",
            b if b"afzjJZvwpmkhBPOSUWRV".contains(&b) => continue,
            _ => return,
        };
        if verb.replace(action).is_some() {
            return;
        }
    }
    let Some(verb) = verb else { return };
    let archive = args.next().filter(|arg| {
        bundle.contains('f') && (arg == "-" || !arg.to_string_lossy().starts_with('-'))
    });
    let archive = command_word(archive.as_deref().unwrap_or(OsStr::new("archive.tar.gz")));
    let example = if verb == "create" { " PATH..." } else { "" };
    Cli::command().error(
        ErrorKind::InvalidSubcommand,
        format!("'{flags}' is a tar-style flag bundle.\n\nxc uses `xc {verb} {archive}{example}`. For tar's exact flags use `xct {flags} {archive}{example}`."),
    ).exit();
}
