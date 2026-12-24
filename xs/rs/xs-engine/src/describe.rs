//! `--explain-cmd` (UX-U43): what a command would do, in words, without doing or looking at
//! anything.

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;

use crate::cli::{self, Cli};
use crate::plan::Failure;

/// What a path is to the copy: a folder's contents, or the thing itself.
fn source(path: &OsString) -> String {
    let shown = path.to_string_lossy();
    let bytes = path.as_bytes();
    if [b"/".as_slice(), b"/.", b":"].iter().any(|end| bytes.ends_with(end)) || bytes == b"." || bytes == b".." {
        format!("what is in {shown}, but not the folder itself")
    } else {
        format!("{shown}, itself and what is in it if it is a folder")
    }
}

fn last_name(path: &OsString) -> String {
    let path = cli::parse_remote(path).path;
    String::from_utf8_lossy(path.rsplit(|&byte| byte == b'/').next().unwrap_or_default()).into_owned()
}

fn sentence(cli: &Cli) -> Result<String, Failure> {
    let [sources @ .., dest] = &cli.paths[..] else { return Err((1, "--explain-cmd needs a copy: SRC... DEST".into())) };
    if sources.is_empty() || cli.options.list_only {
        let paths: Vec<_> = cli.paths.iter().map(|path| path.to_string_lossy()).collect();
        return Ok(format!("List {}. Nothing is copied.", paths.join(" and ")));
    }
    let what: Vec<String> = sources.iter().map(source).collect();
    let shown = dest.to_string_lossy();
    let into = shown.trim_end_matches('/');
    let whole = |path: &OsString| !source(path).starts_with("what is in");
    let mut text = format!("Copy {}, to {shown}.", what.join("; and "));
    if cli.options.relative {
        text += " Each source keeps its whole path there.";
    } else if let Some(path) = sources.iter().find(|path| whole(path)) {
        let name = last_name(path);
        let slash = if into.ends_with(':') { "" } else { "/" };
        text += &format!(" A folder {name} arrives as {into}{slash}{name}.");
    }
    let remote = |path: &OsString| cli::parse_remote(path).remote;
    if sources.iter().any(remote) != remote(dest) {
        let host =
            sources.iter().chain([dest]).find(|path| remote(path)).map(|path| cli::parse_remote(path).host).unwrap_or_default();
        text += &format!(" {} is another computer.", String::from_utf8_lossy(&host));
    }
    if !cli.options.recursive && !cli.options.dir_requested {
        text += " Folders are left out: nothing asks for them (-a or -r does).";
    }
    text += if cli.options.dry_run {
        " This is only a trial: it says what would change and changes nothing."
    } else if cli.options.del {
        " What is there and not in the source is deleted."
    } else {
        " Nothing is deleted there; files that differ are replaced."
    };
    Ok(text)
}

/// Each option of `args`, as written, and its name for the help.
fn options(args: &[OsString], cli: &Cli) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let end = cli.rest_at.unwrap_or(args.len());
    let mut at = 0;
    while at < end {
        let arg = &args[at];
        let text = arg.to_string_lossy().into_owned();
        at += 1;
        if cli.path_at.contains(&(at - 1)) || !text.starts_with('-') {
            continue;
        }
        let mut value = String::new();
        if crate::fallback::wants_value(arg) && at < end {
            value = format!(" {}", args[at].to_string_lossy());
            at += 1;
        }
        if text.starts_with("--") {
            let name = text.split('=').next().unwrap_or(&text).to_string();
            found.push((text + &value, name));
            continue;
        }
        let letters: Vec<char> = text[1..].chars().collect();
        for (index, letter) in letters.iter().enumerate() {
            let rest: String = letters[index + 1..].iter().collect();
            if "efjBMT".contains(*letter) {
                found.push((
                    format!("-{letter} {}", if rest.is_empty() { value.trim_start() } else { &rest }),
                    format!("-{letter}"),
                ));
                break;
            }
            found.push((format!("-{letter}"), format!("-{letter}")));
        }
    }
    found
}

fn explain(args: &[OsString]) -> Result<i32, Failure> {
    let mirror = args.first().is_some_and(|arg| arg == "mirror");
    // The parser counts `mirror` as the options it stands for: they are explained as such.
    let args: Vec<OsString> = if mirror {
        cli::MIRROR_PRESET.iter().map(OsString::from).chain(args[1..].iter().cloned()).collect()
    } else {
        args.to_vec()
    };
    let cli = cli::parse(args.clone()).map_err(|text| (1, crate::with_suggestion(text)))?;
    let mut text = sentence(&cli)?;
    if mirror {
        text += " xs mirror stands for the first options below.";
    }
    let options = options(&args, &cli);
    if !options.is_empty() {
        text += "\n";
        let width = options.iter().map(|(shown, _)| shown.chars().count()).max().unwrap_or(0).min(24);
        for (shown, name) in options {
            let what = crate::help::what(&name).unwrap_or_else(|| "see rsync's manual".into());
            text += &format!("\n  {shown:width$}  {what}");
        }
    }
    println!("{text}");
    Ok(0)
}

/// `--explain-cmd` among `args`: do it, and return the exit code.
pub fn run(args: &[OsString]) -> Option<i32> {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let at = args[..end].iter().position(|arg| arg == "--explain-cmd")?;
    let mut args = args.to_vec();
    args.remove(at);
    args.retain(|arg| arg != crate::defaults::OFF);
    Some(crate::backup::finish(explain(&args)))
}
