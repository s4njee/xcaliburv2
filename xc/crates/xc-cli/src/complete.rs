//! `xc __complete`: the paths in an archive, for the shells' Tab (USE-3).
//!
//! It answers from the cached index, or from an archive that is quick to read. It never asks for
//! a password, and says nothing when it cannot answer.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use xc_core::browse::{self, IndexCache, OpenOptions};

/// The arguments that are paths in the archive.
const MEMBERS: [&str; 4] = ["members", "member", "from", "to"];

/// `__complete words WORD…` has the words after `xc` up to the one being typed, and
/// `__complete line LINE` the line up to there. Writes one candidate a line. Returns the exit
/// status, or None for another command. It is 1 when no path in an archive belongs there.
pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let [first, form, rest @ ..] = args else {
        return None;
    };
    if first != "__complete" {
        return None;
    }
    let words = match (form.to_str(), rest) {
        (Some("line"), [line]) => split(line.as_bytes()).into_iter().skip(1).collect(),
        (Some("words"), words) => words.to_vec(),
        _ => return Some(1),
    };
    let Some((archive, word)) = question(&words) else {
        return Some(1);
    };
    let mut text = Vec::new();
    let mut options = OpenOptions::new();
    if let Some(dir) = IndexCache::default_location() {
        options = options.cache(IndexCache::new(dir));
    }
    let found = browse::next_parts(&archive, word.as_bytes(), &options);
    for candidate in found.unwrap_or_default() {
        text.extend(candidate);
        text.push(b'\n');
    }
    // The shell may be gone by now.
    let _ = std::io::stdout().write_all(&text);
    Some(0)
}

/// The words of a line, as a shell takes them, with the last one still being typed.
fn split(line: &[u8]) -> Vec<OsString> {
    let mut words = vec![Vec::new()];
    let (mut quote, mut is_open) = (None, false);
    let mut bytes = line.iter().copied();
    while let Some(byte) = bytes.next() {
        let word = words.last_mut().expect("one is there");
        match (quote, byte) {
            (Some(b'\''), b'\'') | (Some(b'"'), b'"') => quote = None,
            (None, b'\'' | b'"') => (quote, is_open) = (Some(byte), true),
            (None | Some(b'"'), b'\\') => {
                word.extend(bytes.next());
                is_open = true;
            }
            (None, b' ' | b'\t') => {
                if is_open {
                    words.push(Vec::new());
                    is_open = false;
                }
            }
            _ => {
                word.push(byte);
                is_open = true;
            }
        }
    }
    words.into_iter().map(OsString::from_vec).collect()
}

/// The archive, and the beginning of a path in it, if that is what the last of `words` is.
fn question(words: &[OsString]) -> Option<(PathBuf, OsString)> {
    use clap::CommandFactory;
    let (last, before) = words.split_last()?;
    let mut cli = super::Cli::command();
    // Options that every command takes are added to them here.
    cli.build();
    let mut command = &cli;
    let mut place = 0;
    let mut archive = None;
    let mut only_paths = false;
    let mut words = before.iter();
    while let Some(word) = words.next() {
        let bytes = word.as_bytes();
        if !only_paths && bytes == b"--" {
            only_paths = true;
        } else if !only_paths && bytes.starts_with(b"-") && bytes.len() > 1 {
            if takes_next(command, word.to_str()?) {
                // Without another word, it is this option's value that is being typed.
                words.next()?;
            }
        } else if std::ptr::eq(command, &cli) {
            command = cli.find_subcommand(word)?;
        } else {
            if positional(command, place)?.get_id() == "archive" {
                archive = Some(expand(word));
            }
            place += 1;
        }
    }
    if !only_paths && last.as_bytes().starts_with(b"-") {
        return None;
    }
    let wanted = positional(command, place)?;
    (MEMBERS.contains(&wanted.get_id().as_str())).then_some((archive?, last.clone()))
}

/// The positional argument that word number `place` belongs to. The last can repeat.
fn positional(command: &clap::Command, place: usize) -> Option<&clap::Arg> {
    let mut all = command.get_positionals();
    let last = command.get_positionals().last()?;
    all.nth(place).or_else(|| {
        let repeats = matches!(last.get_action(), clap::ArgAction::Append);
        repeats.then_some(last)
    })
}

/// Whether the option's value is the next word.
fn takes_next(command: &clap::Command, word: &str) -> bool {
    let needs = |arg: &clap::Arg| {
        arg.get_action().takes_values()
            && !arg.is_require_equals_set()
            && arg
                .get_num_args()
                .is_none_or(|count| count.min_values() > 0)
    };
    if let Some(long) = word.strip_prefix("--") {
        return !long.contains('=')
            && (command.get_arguments())
                .find(|arg| {
                    arg.get_long() == Some(long)
                        || (arg.get_all_aliases()).is_some_and(|all| all.contains(&long))
                })
                .is_some_and(needs);
    }
    // The first of several short ones that takes a value has the rest of the word, if any.
    let mut shorts = word.chars().skip(1);
    while let Some(short) = shorts.next() {
        let arg = (command.get_arguments()).find(|arg| arg.get_short() == Some(short));
        if arg.is_some_and(needs) {
            return shorts.next().is_none();
        }
    }
    false
}

/// `~/` as the shell will read it.
fn expand(word: &OsStr) -> PathBuf {
    match (Path::new(word).strip_prefix("~"), std::env::home_dir()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => word.into(),
    }
}

/// What the generated completions get added, by the shell whose they are.
#[cfg(test)]
pub(crate) fn amend(shell: &str, script: String) -> String {
    match shell {
        "bash" => {
            assert_eq!(script.matches("complete -F _xc ").count(), 2);
            let at = script
                .rfind("\nif [[")
                .expect("the registration comes last")
                + 1;
            let end = script[at..].replace("complete -F _xc ", "complete -F _xc_or_members ");
            format!(
                "{}{}\n{end}",
                &script[..at],
                include_str!("complete/members.bash")
            )
        }
        "zsh" => {
            let mut lines = Vec::new();
            for line in script.lines() {
                let id = (line.strip_prefix("'*::"))
                    .or_else(|| line.strip_prefix("'::"))
                    .or_else(|| line.strip_prefix("':"))
                    .and_then(|line| line.split_once(" -- "));
                lines.push(match id {
                    // With one colon less, zsh leaves the words before these to the function, and
                    // with a space first, it passes no more of its own.
                    Some((id, _)) if MEMBERS.contains(&id) => (line.replace("'*::", "'*:"))
                        .replace(":_files'", ": _xc_members'")
                        .replace(":_default'", ": _xc_members'"),
                    _ => line.to_owned(),
                });
            }
            let script = lines.join("\n") + "\n";
            assert!(script.matches(": _xc_members'").count() == 13);
            let at = script
                .rfind("\nif [ \"$funcstack")
                .expect("the registration comes last")
                + 1;
            let ours = include_str!("complete/members.zsh");
            format!("{}{ours}\n{}", &script[..at], &script[at..])
        }
        "fish" => script + include_str!("complete/members.fish"),
        _ => unreachable!("{shell}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(line: &str) -> Option<(String, String)> {
        let words: Vec<_> = split(line.as_bytes()).into_iter().skip(1).collect();
        let (archive, word) = question(&words)?;
        Some((archive.to_str()?.into(), word.to_str()?.into()))
    }

    #[test]
    fn a_path_in_an_archive_is_told_from_other_words() {
        for (line, archive, word) in [
            ("xc cat a.zip ", "a.zip", ""),
            ("xc cat a.zip one tw", "a.zip", "tw"),
            ("xc x a.zip -C out d/", "a.zip", "d/"),
            ("xc -q extract --directory=out a.zip d", "a.zip", "d"),
            (
                "xc extract -C out 'my file.zip' my\\ mem",
                "my file.zip",
                "my mem",
            ),
            ("xc view a.zip \"a b", "a.zip", "a b"),
            ("xc mv a.zip old ne", "a.zip", "ne"),
            ("xc cat a.zip -- -x", "a.zip", "-x"),
        ] {
            assert_eq!(asks(line), Some((archive.into(), word.into())), "{line}");
        }
        for line in [
            "xc",
            "xc ca",
            "xc cat a.z",
            "xc cat a.zip --ta",
            "xc extract a.zip -C ",
            "xc create a.zip fi",
            "xc view a.zip one tw",
            "xc nothing a.zip x",
            "xc mv a.zip a b c",
        ] {
            assert_eq!(asks(line), None, "{line}");
        }
    }
}
