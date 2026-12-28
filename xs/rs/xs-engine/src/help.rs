//! `xs help examples` and `xs help FLAG` (UX-U42).

use std::ffi::OsString;

/// Everyday commands: the title of a group, then each command and what it does.
const EXAMPLES: &[(&str, &[(&str, &str)])] = &[
    (
        "Copy",
        &[
            ("xs -a photos /backup/", "copy the folder photos to /backup/photos"),
            ("xs -a photos/ /backup/", "copy what is in photos, not the folder itself, into /backup"),
            ("xs -a -n -i photos/ /backup/", "show what that copy would change, and change nothing"),
            ("xs -a --explain=a.jpg photos/ /backup/", "say why that copy would send a file, or would not"),
            ("xs -a --confirm photos/ /backup/", "say how much it is, and ask before starting"),
        ],
    ),
    (
        "Another computer, over ssh",
        &[
            ("xs get 'web{1..4}:/var/log/app' logs/{host}/", "fetch the same folder from several at once"),
            ("xs -a photos nas:/tank/", "send a folder"),
            ("xs -a nas:/tank/photos .", "fetch it"),
            ("xs -a --reconnect photos nas:/tank/", "go on by itself after a lost connection"),
            ("xs --install nas", "put xs on the other computer, for faster copies"),
        ],
    ),
    (
        "Keep a folder the same as another",
        &[
            ("xs -a --delete photos/ /backup/photos/", "also delete there what is no longer in photos"),
            ("xs -a --delete --trash photos/ /backup/photos/", "the same, keeping what goes in a trash folder there"),
            ("xs -a --watch src/ nas:src/", "copy again whenever something changes"),
        ],
    ),
    (
        "Choose what to copy",
        &[
            ("xs -a --exclude='*.tmp' work/ /backup/work/", "leave out files by name"),
            ("xs -a --gitignore --no-git-dir work/ /backup/work/", "leave out what git ignores, and .git"),
            ("xs -a --newer-than=7d work/ /backup/work/", "only what changed in the last week"),
        ],
    ),
    (
        "One archive",
        &[
            ("xs pack work nas:work.tar.zst", "pack a folder straight onto another computer"),
            ("xs unpack nas:work.tar.zst restored/", "and unpack it here"),
        ],
    ),
    (
        "Short names",
        &[("xs place add photos nas:/tank/photos", "give a place a name"), ("xs -a pictures/ photos:", "copy there")],
    ),
    (
        "Compare",
        &[
            ("xs diff photos /backup/photos", "say how two folders differ, by size and time"),
            ("xs diff -c photos nas:/tank/photos", "the same, comparing what is in every file"),
        ],
    ),
    (
        "Move, and copy to a stick",
        &[
            ("xs mv videos /big/", "move a folder, removing each file once its copy is there"),
            ("xs import /Volumes/CARD/DCIM pictures/", "copy a camera's new photos into folders by date"),
            ("xs -a --eject photos /Volumes/STICK/", "copy to a USB stick, then unmount it"),
        ],
    ),
];

/// rsync's options that people use most, which `--help` leaves to the man page.
const RSYNC: &[(&str, &str)] = &[
    ("-a, --archive", "copy folders with what is in them, and keep links, permissions, times, groups, owners and devices"),
    ("-v, --verbose", "name each file as it is copied; -vv says more"),
    ("-q, --quiet", "print nothing but errors"),
    ("-r, --recursive", "copy folders with what is in them; -a includes it"),
    ("-l, --links", "copy symlinks as symlinks; -a includes it"),
    ("-L, --copy-links", "copy what symlinks point to"),
    ("-p, --perms", "keep permissions; -a includes it"),
    ("-t, --times", "keep modification times; -a includes it. Without them the next run looks at every file again"),
    ("-o, --owner", "keep owners, which needs root; -a includes it"),
    ("-g, --group", "keep groups; -a includes it"),
    ("-D, --devices, --specials", "keep device files, sockets and pipes; -a includes it"),
    ("-H, --hard-links", "keep hard links between the copied files"),
    ("-A, --acls", "keep access control lists"),
    ("-X, --xattrs", "keep extended attributes"),
    ("-R, --relative", "keep the whole path of each source, not only its last name"),
    ("-x, --one-file-system", "stay on the source's disk"),
    ("-c, --checksum", "compare the contents of files, not only their sizes and times"),
    ("-u, --update", "leave files that are newer at the destination"),
    ("-i, --itemize-changes", "say what changes about each file, in rsync's short codes"),
    ("-P", "show progress, and keep partly copied files"),
    ("-W, --whole-file", "send changed files whole, without comparing them block by block"),
    ("-I, --ignore-times", "look at every file, also those with the same size and time"),
    ("-e, --rsh=COMMAND", "the remote shell, such as -e 'ssh -p 2222'"),
    ("--delete", "delete at the destination what is not in the source. Try it with -n first"),
    ("--delete-excluded", "with --delete, also delete what the exclude rules leave out"),
    ("--exclude=PATTERN", "leave out what matches, such as '*.tmp', or 'cache/' for a folder"),
    ("--exclude-from=FILE", "leave out what matches the patterns in FILE, one to a line"),
    ("--include=PATTERN", "copy what matches although a later --exclude would leave it out"),
    ("-f, --filter=RULE", "add an include or exclude rule, as in rsync"),
    ("--files-from=FILE", "copy only the files that FILE lists, one to a line"),
    ("--existing", "update files that are at the destination already, and create none"),
    ("--ignore-existing", "leave every file that is at the destination already"),
    ("--size-only", "take files of the same size as unchanged, whatever their times"),
    ("--max-size=SIZE", "leave out larger files"),
    ("--min-size=SIZE", "leave out smaller files"),
    ("--bwlimit=RATE", "use at most this many KiB each second, or 10M and the like; 08-18:5M,0 is a limit by day only"),
    ("--partial", "keep a partly copied file, for the next run to go on from"),
    ("--stats", "say at the end how much was looked at and sent"),
    ("--chmod=CHANGES", "change permissions on the way, such as D755,F644"),
    ("--log-file=FILE", "write what the run does to FILE"),
];

const USAGE: &str = "xs help examples   everyday commands
xs help OPTION     what one option does, such as xs help --delete
xs --help          every option";

/// Whether `line` of the help text begins the entry of an option.
fn begins(line: &str) -> bool {
    line.len() - line.trim_start().len() <= 6 && line.trim_start().starts_with('-')
}

/// The part of an entry's first line that names its options.
fn named(line: &str) -> &str {
    let line = line.trim_start();
    line.split_once("  ").map_or(line, |(names, _)| names)
}

/// Whether `option`, with its dashes, stands in `text` as a whole word.
fn has(text: &str, option: &str) -> bool {
    text.match_indices(option).any(|(at, _)| {
        let word = |c: char| c.is_ascii_alphanumeric() || c == '-';
        !text[..at].ends_with(word) && !text[at + option.len()..].starts_with(word)
    })
}

/// The entries of the help text, each with its indented lines.
fn entries() -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut inside = false;
    for line in crate::HELP.lines() {
        if begins(line) {
            inside = true;
            found.push(line.to_string());
        } else if inside && line.starts_with("          ") {
            let entry = found.last_mut().expect("pushed when it began");
            entry.push('\n');
            entry.push_str(line);
        } else {
            inside = false;
        }
    }
    found.extend(RSYNC.iter().map(|(names, what)| format!("  {names}  {what}")));
    found
}

/// The options an entry names, with their dashes.
fn names(entry: &str) -> Vec<String> {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '-';
    named(entry.lines().next().unwrap_or_default())
        .split([' ', ',', ';', '/', '['])
        .map(|part| part.split(|c| !word(c)).next().unwrap_or_default().to_string())
        .filter(|part| part.starts_with('-') && !part.trim_start_matches('-').is_empty())
        .collect()
}

fn examples() -> String {
    let mut out = String::new();
    for (title, commands) in EXAMPLES {
        out.push_str(&format!("{title}:\n"));
        for (command, what) in *commands {
            out.push_str(&format!("  {command}\n      {what}\n"));
        }
        out.push('\n');
    }
    out + "A folder that ends in / stands for what is in it; without the /, for the folder itself."
}

/// What the help says of an option, however it was written, and examples with it.
fn option(word: &str) -> Option<String> {
    let bare = word.split('=').next().unwrap_or(word).trim_start_matches('-');
    if bare.is_empty() {
        return None;
    }
    let wanted = if bare.chars().count() == 1 { format!("-{bare}") } else { format!("--{bare}") };
    let all = entries();
    let mut text: Vec<String> = all.iter().filter(|entry| names(entry).contains(&wanted)).cloned().collect();
    // Some are only spoken of beside another.
    if text.is_empty() {
        text = all.into_iter().filter(|entry| has(entry, &wanted)).collect();
    }
    let mut spelled: Vec<String> = text.first()?.lines().next().map(names).unwrap_or_default();
    if !spelled.contains(&wanted) {
        spelled = vec![wanted];
    }
    let shown: Vec<String> = EXAMPLES
        .iter()
        .flat_map(|(_, commands)| commands.iter())
        .filter(|(command, _)| spelled.iter().any(|name| has(command, name)))
        .take(3)
        .map(|(command, what)| format!("  {command}\n      {what}"))
        .collect();
    if !shown.is_empty() {
        text.push(format!("\nFor example:\n{}", shown.join("\n")));
    }
    Some(text.join("\n"))
}

/// What an option does, in one line, for `--explain-cmd`.
pub(crate) fn what(option: &str) -> Option<String> {
    let entries = entries();
    // rsync's own come last, and say more of what a command does.
    let entry = entries.iter().rev().find(|entry| names(entry).iter().any(|name| name == option))?;
    let text = entry.trim_start().strip_prefix(named(entry.lines().next()?)).unwrap_or(entry);
    Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// `xs help …`. The exit code.
pub fn run(args: &[OsString]) -> i32 {
    let word = args.first().map(|arg| arg.to_string_lossy().into_owned());
    let text = match word.as_deref() {
        _ if args.len() > 1 => None,
        None => Some(USAGE.to_string()),
        Some("examples") => Some(examples()),
        Some(word) => option(word),
    };
    match text {
        Some(text) => {
            println!("{text}");
            0
        }
        None => {
            let what = if args.len() > 1 {
                "help takes one word".to_string()
            } else {
                format!("no option is called {}", word.unwrap_or_default())
            };
            eprintln!("xs: {what} (a folder called help is ./help)\n{USAGE}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_option_has_help() {
        for opt in crate::OPTIONS {
            let long = format!("--{}", opt.long.unwrap());
            let text = option(&long).unwrap_or_else(|| panic!("nothing about {long}"));
            assert!(text.contains(&long) || opt.short.is_some_and(|short| has(&text, &format!("-{short}"))), "{long}: {text}");
        }
        assert!(option("no-such-option").is_none());
    }

    #[test]
    fn rsyncs_options_are_ones_xs_takes() {
        for name in RSYNC.iter().flat_map(|(spelled, _)| names(spelled)) {
            let value = if name.contains("size") && name != "--size-only" { "=1K" } else { "=x" };
            let spelled = [
                name.clone(),
                format!("{name}{value}"),
                format!("{name}=D755"),
                format!("{name}=- x"),
                format!("{name}=/dev/null"),
                format!("{name}=1000"),
            ];
            let taken = |arg: &String| crate::cli::parse(vec![arg.into(), "a".into(), "b".into()]).is_ok();
            assert!(name.len() == 2 || spelled.iter().any(taken), "{name}");
        }
    }

    #[test]
    fn an_option_is_found_however_it_is_written() {
        let delete = option("--delete").unwrap();
        assert!(delete.contains("For example:") && delete.contains("--delete --trash"), "{delete}");
        assert_eq!(option("delete").unwrap(), delete);
        assert_eq!(option("-B").unwrap(), option("--block-size=4K").unwrap());
        assert!(!option("--eject").unwrap().contains("--no-defaults"));
    }

    #[test]
    fn the_examples_are_commands_that_parse() {
        for (command, _) in EXAMPLES.iter().flat_map(|(_, commands)| commands.iter()) {
            let mut args: Vec<OsString> = command.split(' ').skip(1).map(|word| word.replace('\'', "").into()).collect();
            args.retain(|arg| {
                arg != "mv"
                    && arg != "import"
                    && arg != "diff"
                    && arg != "place"
                    && arg != "pack"
                    && arg != "unpack"
                    && arg != "get"
                    && arg != "--confirm"
                    && !arg.to_string_lossy().starts_with("--explain")
            });
            assert!(crate::cli::parse(args).is_ok(), "{command}");
        }
    }
}
