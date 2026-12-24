//! `--trash`, `xs trash` and `xs undo` (UX-U7, UX-U17): what a run replaces or deletes is moved
//! into `DST/.xs-trash/DATE/`, and can be put back.
//!
//! `run` is the receiver's side: it keeps the files and records what the run changes. `keeper`
//! lists, puts back and empties, beside the files; this file is the command line, which starts
//! a keeper here or over ssh.

pub mod keeper;
pub mod run;

use std::ffi::OsString;
use std::io::Write;

use crate::backup::{text, Failure, Keeper, Kind};
use crate::cli::Cli;
use crate::plan::take;

pub const KEEPER: &str = "--trash-keeper";
/// The first line of a keeper, which a login shell's own output may come before.
pub const HELLO: &str = "xs-trash 1";
/// The folder at the top of a destination.
pub const DIR: &str = ".xs-trash";

const FAR_END: Kind = Kind { option: KEEPER, hello: HELLO, purpose: "a trash folder" };

const TRASH_HELP: &str = "usage: xs trash list DST [RUN]
       xs trash restore [-n] DST RUN [PATH...]
       xs trash empty [--older-than=30d] [--yes] DST

A copy with --trash moves each file it replaces or deletes into DST/.xs-trash/RUN/ instead,
where RUN is the time it started, such as 2026-12-23T14-36-22. DST may be HOST:PATH.

  list          name the runs, oldest first, or the files RUN keeps
  restore       put RUN's files back where they were, or only PATH. What is there now goes to
                the trash in turn, so that xs undo takes the restore back
  empty         show which runs would be deleted; with --yes, delete them for good. With
                --older-than, only runs from before that long ago: 12h, 30d or 8w

RUN may be shortened as long as only one run begins that way.

To copy a folder called trash, write it as ./trash";

const UNDO_HELP: &str = "usage: xs undo [-n] [--force] DST

Take back what the last copy with --trash did to DST: put back the files it replaced or
deleted, and take away what it added. What is taken away goes to the trash, so nothing is
lost. Run it again to take back the copy before that one. DST may be HOST:PATH.

  -n            show what would be done
  --force       also for files that have changed since that copy, which are otherwise left

To copy a folder called undo, write it as ./undo";

fn usage(text: impl Into<String>) -> Failure {
    (1, text.into())
}

/// Whether a command's help is asked for, or nothing at all.
fn wants_help(args: &[OsString]) -> bool {
    args.is_empty() || args.iter().take_while(|arg| *arg != "--").any(|arg| arg == "--help")
}

pub fn run(args: &[OsString]) -> i32 {
    if wants_help(args) {
        println!("{TRASH_HELP}");
        return i32::from(args.is_empty());
    }
    crate::backup::finish(match args[0].to_str() {
        Some("list") => list(&args[1..]),
        Some("restore") => restore(&args[1..]),
        Some("empty") => empty(&args[1..]),
        _ => Err(usage("trash takes list, restore or empty: see xs trash --help (a folder called trash is ./trash)")),
    })
}

pub fn undo(args: &[OsString]) -> i32 {
    if wants_help(args) {
        println!("{UNDO_HELP}");
        return i32::from(args.is_empty());
    }
    crate::backup::finish(parse("undo", args).and_then(|cli| {
        let [dest] = &cli.paths[..] else { return Err(usage("usage: xs undo [-n] [--force] DST")) };
        let words = [dry(&cli), if cli.options.force { "force" } else { "" }.into()];
        ask(&cli, dest, "undo", &words)
    }))
}

fn parse(command: &str, args: &[OsString]) -> Result<Cli, Failure> {
    crate::backup::parse(command, args)
}

/// Whether `-n` was given, as a word for the keeper.
fn dry(cli: &Cli) -> OsString {
    if cli.options.dry_run { "dry" } else { "do" }.into()
}

fn list(args: &[OsString]) -> Result<i32, Failure> {
    let cli = parse("trash", args)?;
    match &cli.paths[..] {
        [dest] => ask(&cli, dest, "list", &[]),
        [dest, run] => ask(&cli, dest, "files", std::slice::from_ref(run)),
        _ => Err(usage("usage: xs trash list DST [RUN]")),
    }
}

fn restore(args: &[OsString]) -> Result<i32, Failure> {
    let cli = parse("trash", args)?;
    let [dest, run, paths @ ..] = &cli.paths[..] else {
        return Err(usage("usage: xs trash restore [-n] DST RUN [PATH...] (xs trash list DST names the runs)"));
    };
    let words = [&[dry(&cli), run.clone()], paths].concat();
    ask(&cli, dest, "restore", &words)
}

fn empty(args: &[OsString]) -> Result<i32, Failure> {
    let mut args = args.to_vec();
    let age = match take(&mut args, "--older-than")? {
        Some(age) => seconds(&text(age)?).map_err(usage)?,
        None => 0,
    };
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let yes = args[..end].iter().position(|arg| arg == "--yes").map(|at| args.remove(at)).is_some();
    let cli = parse("trash", &args)?;
    let [dest] = &cli.paths[..] else { return Err(usage("usage: xs trash empty [--older-than=30d] [--yes] DST")) };
    if yes && cli.options.dry_run {
        return Err(usage("trash empty takes --yes or -n, not both"));
    }
    ask(&cli, dest, "empty", &[age.to_string().into(), if yes { "yes" } else { "no" }.into()])
}

/// `30d`, `12h`, `8w`.
fn seconds(text: &str) -> Result<u64, String> {
    let bad = || format!("--older-than={text}: write it as 12h, 30d or 8w");
    let unit = match text.chars().last() {
        Some('h') => 3600,
        Some('d') => 86_400,
        Some('w') => 7 * 86_400,
        _ => return Err(bad()),
    };
    let count = &text[..text.len() - 1];
    if !count.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(bad());
    }
    count.parse::<u64>().ok().and_then(|count| count.checked_mul(unit)).ok_or_else(bad)
}

/// Have the keeper beside `dest` do `action`, and print what it says.
fn ask(cli: &Cli, dest: &OsString, action: &str, words: &[OsString]) -> Result<i32, Failure> {
    let mut keeper = Keeper::open(&FAR_END, cli, dest, action, words)?;
    let mut code = None;
    let mut out = std::io::stdout().lock();
    while let Some((word, rest)) = keeper.line()? {
        match word.as_str() {
            "|" if cli.verbose >= 0 => {
                // It goes on whether or not anyone reads what it says.
                let _ = out.write_all(&[&rest[..], b"\n"].concat());
            }
            "!" => crate::progress::eprint(&format!("xs: {}", String::from_utf8_lossy(&rest))),
            "code" => code = String::from_utf8_lossy(&rest).parse().ok(),
            _ => {}
        }
    }
    let ended = keeper.end();
    code.ok_or_else(|| {
        (ended.max(1), format!("lost the connection to {}; look at what was done before trying again", keeper.place))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages_have_a_unit() {
        assert_eq!(seconds("12h"), Ok(43_200));
        assert_eq!(seconds("30d"), Ok(2_592_000));
        assert_eq!(seconds("8w"), Ok(4_838_400));
        for wrong in ["", "30", "d", "-1d", "+1d", "1.5d", "30 d", "99999999999999999999d", "3é"] {
            assert!(seconds(wrong).is_err(), "{wrong}");
        }
    }
}
