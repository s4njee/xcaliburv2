//! Short names for places (UX-U22): `xs place add photos nas:/tank/photos`, then
//! `xs -a Pictures/ photos:`.
//!
//! They are lines in `~/.config/xsync/places`, beside the personal defaults: a name, the place
//! and any options for it, quoted as in a shell. A name takes the place of an ssh host of the
//! same name, as an alias in ssh's own settings does.

use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::cli;
use crate::plan::Failure;

const HELP: &str = "usage: xs place add NAME PLACE [options]
       xs place list
       xs place remove NAME

Give a place a short name. After

    xs place add photos nas:/tank/media/photos --bwlimit=10M

xs -a Pictures/ photos: copies there, with that option, and photos:2026/ is the folder 2026 in
it. The name works wherever xs takes a path, also with xs mv, backup, diff and undo. Options on
the command line win over those of the place.

The names are in ~/.config/xsync/places, one to a line. An ssh host of the same name is hidden
by it: write ./photos: for a file, and user@photos: for the host.

To copy a folder called place, write it as ./place";

const HEADING: &str = "# Places for xs, as `xs place add` writes them: a name, the place, and options for it.\n";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    name: String,
    path: OsString,
    options: Vec<OsString>,
}

fn usage(text: impl Into<String>) -> Failure {
    (1, text.into())
}

/// The file, beside the personal defaults'. None when those are turned off.
fn file() -> Option<PathBuf> {
    crate::defaults::file().map(|(config, _)| config.with_file_name("places"))
}

fn parse_line(line: &[u8]) -> Result<Option<Place>, String> {
    let line = line.trim_ascii();
    if line.is_empty() || line.starts_with(b"#") {
        return Ok(None);
    }
    let mut words = cli::split_words(OsStr::from_bytes(line)).into_iter();
    let name = words.next().and_then(|name| name.into_string().ok()).ok_or("the name is not valid text")?;
    check_name(&name)?;
    let path = words.next().ok_or_else(|| format!("{name} has no place"))?;
    Ok(Some(Place { name, path, options: words.collect() }))
}

fn check_name(name: &str) -> Result<(), String> {
    let plain = |c: char| c.is_alphanumeric() || "-_.".contains(c);
    if name.is_empty() || name.starts_with(['-', '.']) || !name.chars().all(plain) {
        return Err(format!("{name}: a name has letters, digits, - and _ only"));
    }
    Ok(())
}

fn read() -> Result<(Option<PathBuf>, Vec<u8>), String> {
    let Some(path) = file() else { return Ok((None, Vec::new())) };
    match std::fs::read(&path) {
        Ok(content) => Ok((Some(path), content)),
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            Ok((Some(path), Vec::new()))
        }
        Err(error) => Err(format!("reading {}: {}", path.display(), crate::errors::describe(&error))),
    }
}

fn places(path: Option<&Path>, content: &[u8]) -> Result<Vec<Place>, String> {
    let mut all = Vec::new();
    for (index, line) in content.split(|&byte| byte == b'\n').enumerate() {
        let at = || path.map_or(String::new(), |path| format!("{} line {}: ", path.display(), index + 1));
        all.extend(parse_line(line).map_err(|text| at() + &text)?);
    }
    Ok(all)
}

/// `NAME:REST` for a place: its path, with REST inside it.
fn resolve<'a>(arg: &OsStr, places: &'a [Place]) -> Option<(OsString, &'a Place)> {
    let bytes = arg.as_bytes();
    let colon = bytes.iter().position(|&byte| byte == b':')?;
    // `NAME::MODULE` and `xs://` are other addresses.
    if bytes[colon + 1..].starts_with(b":") || bytes[colon + 1..].starts_with(b"//") {
        return None;
    }
    let place = places.iter().find(|place| place.name.as_bytes() == &bytes[..colon])?;
    let rest = bytes[colon + 1..].strip_prefix(b"/").unwrap_or(&bytes[colon + 1..]);
    let mut path = place.path.clone();
    if !rest.is_empty() {
        if !path.as_bytes().ends_with(b"/") && !path.as_bytes().ends_with(b":") {
            path.push("/");
        }
        path.push(OsStr::from_bytes(rest));
    } else if bytes.ends_with(b"/") && !path.as_bytes().ends_with(b"/") {
        path.push("/");
    }
    Some((path, place))
}

/// Where a place's options go: before the user's own, and after a command's name.
fn options_at(args: &[OsString]) -> usize {
    let first = args.first().and_then(|arg| arg.to_str()).unwrap_or_default();
    let second = args.get(1).and_then(|arg| arg.to_str()).unwrap_or_default();
    match first {
        "backup" if ["list", "versions", "restore", "prune"].contains(&second) => 2,
        "trash" => 2.min(args.len()),
        "backup" | "import" | "mv" | "undo" | "diff" | "get" | "mirror" => 1,
        _ => 0,
    }
}

/// `args` with the places in them written out.
pub fn expand(args: Vec<OsString>) -> Result<Vec<OsString>, String> {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let first = args.first().map(|arg| arg.as_bytes()).unwrap_or_default();
    // A server's paths are its own, a plan's were written out when it was made, and a run that
    // xs starts has them written out already.
    let stop = |arg: &OsString| arg == "--server" || arg == crate::defaults::OFF || arg.as_bytes().starts_with(b"--apply");
    let ours = [b"place".as_slice(), b"help", crate::backup::KEEPER.as_bytes(), crate::trash::KEEPER.as_bytes()];
    let named = |arg: &OsString| !arg.as_bytes().starts_with(b"-") && arg.as_bytes().contains(&b':');
    if cli::as_rsync() || ours.contains(&first) || args[..end].iter().any(stop) || !args.iter().any(named) {
        return Ok(args);
    }
    let (file, content) = read()?;
    write_out(args, &places(file.as_deref(), &content)?)
}

fn write_out(mut args: Vec<OsString>, places: &[Place]) -> Result<Vec<OsString>, String> {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let mut used: Vec<&Place> = Vec::new();
    for at in 0..args.len() {
        // What follows an option that takes a value is no path.
        if at < end && (args[at].as_bytes().starts_with(b"-") || at > 0 && crate::fallback::wants_value(&args[at - 1])) {
            continue;
        }
        if let Some((path, place)) = resolve(&args[at], places) {
            args[at] = path;
            if !used.contains(&place) {
                used.push(place);
            }
        }
    }
    if used.is_empty() {
        return Ok(args);
    }
    let options: Vec<OsString> = used.iter().flat_map(|place| place.options.iter().cloned()).collect();
    let at = options_at(&args);
    args.splice(at..at, options);
    Ok(args)
}

/// A line for `place`, which [`parse_line`] reads back.
fn line(place: &Place) -> Vec<u8> {
    let plain = |byte: &u8| byte.is_ascii_alphanumeric() || b"@%+=:,./-_[]~".contains(byte);
    let quote = |word: &OsStr| match word.as_bytes() {
        bytes if !bytes.is_empty() && bytes.iter().all(plain) => bytes.to_vec(),
        bytes => crate::remote::shell_quote(bytes),
    };
    let words = [OsStr::new(&place.name), &place.path].into_iter().chain(place.options.iter().map(OsString::as_os_str));
    words.map(quote).collect::<Vec<_>>().join(&b' ')
}

/// The file without `name`'s line, and with `new` at its end.
fn rewritten(content: &[u8], name: &str, new: Option<&Place>) -> Vec<u8> {
    let is_named = |line: &[u8]| parse_line(line).is_ok_and(|place| place.is_some_and(|place| place.name == name));
    let mut kept: Vec<u8> =
        content.split_inclusive(|&byte| byte == b'\n').filter(|line| !is_named(line)).flatten().copied().collect();
    if kept.is_empty() {
        kept.extend_from_slice(HEADING.as_bytes());
    }
    if !kept.ends_with(b"\n") {
        kept.push(b'\n');
    }
    if let Some(place) = new {
        kept.extend_from_slice(&line(place));
        kept.push(b'\n');
    }
    kept
}

fn save(path: &Path, content: &[u8]) -> Result<(), Failure> {
    let failed = |error: io::Error| (11, format!("{}: {}", path.display(), crate::errors::describe(&error)));
    // A link to a file kept elsewhere stays one.
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let dir = real.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(failed)?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(failed)?;
    file.write_all(content).map_err(failed)?;
    file.persist(&real).map_err(|error| failed(error.error))?;
    Ok(())
}

fn add(name: &OsStr, args: &[OsString]) -> Result<i32, Failure> {
    let name = name.to_str().ok_or_else(|| usage("the name is not valid text"))?.trim_end_matches(':').to_string();
    check_name(&name).map_err(usage)?;
    // Parsed with a second path, so that only what a copy takes is kept.
    let mut copy = args.to_vec();
    copy.push("dest".into());
    let parsed = cli::parse(copy).map_err(|text| usage(crate::with_suggestion(text)))?;
    if parsed.paths.len() != 2 || parsed.rest_at.is_some() || parsed.help || parsed.version || parsed.install.is_some() {
        return Err(usage("place add takes a name, one place and options: xs place add NAME PLACE [options]"));
    }
    let mut path = parsed.paths[0].clone();
    if !cli::parse_remote(&path).remote && !cli::object_url(&path) && !cli::daemon_address(&path) {
        path = std::path::absolute(&path).map_err(|error| usage(crate::errors::describe(&error)))?.into_os_string();
    }
    let options = args.iter().enumerate().filter(|(at, _)| !parsed.path_at.contains(at)).map(|(_, arg)| arg.clone()).collect();
    let place = Place { name, path, options };
    let (file, content) = read().map_err(usage)?;
    let file = file.ok_or_else(|| usage("$XSYNC_CONFIG is empty, so there is no file for places"))?;
    let known = places(Some(&file), &content).map_err(usage)?;
    if line(&place).contains(&b'\n') {
        return Err(usage("a place cannot have a line break in it"));
    }
    save(&file, &rewritten(&content, &place.name, Some(&place)))?;
    if let Some(old) = known.iter().find(|old| old.name == place.name && **old != place) {
        crate::progress::eprint(&format!("xs: {}: was {}", place.name, String::from_utf8_lossy(&line(old))));
    }
    Ok(0)
}

fn make(args: &[OsString]) -> Result<i32, Failure> {
    let words: Vec<&str> = args.iter().map(|arg| arg.to_str().unwrap_or_default()).collect();
    match words[..] {
        ["add", _, _, ..] => add(&args[1], &args[2..]),
        ["list"] => {
            let (file, content) = read().map_err(usage)?;
            let mut out = io::stdout().lock();
            for place in places(file.as_deref(), &content).map_err(usage)? {
                let written = line(&place);
                let _ = out.write_all(&[place.name.as_bytes(), b":  ", &written[place.name.len() + 1..], b"\n"].concat());
            }
            Ok(0)
        }
        ["remove", name] => {
            let name = name.trim_end_matches(':');
            let (file, content) = read().map_err(usage)?;
            let known = places(file.as_deref(), &content).map_err(usage)?;
            match file {
                Some(file) if known.iter().any(|place| place.name == name) => {
                    save(&file, &rewritten(&content, name, None)).map(|()| 0)
                }
                _ => Err(usage(format!("no place is called {name}: xs place list"))),
            }
        }
        _ => Err(usage("place takes add NAME PLACE, list or remove NAME: xs place --help (a folder called place is ./place)")),
    }
}

/// `xs place …`. The exit code.
pub fn run(args: &[OsString]) -> i32 {
    if args.is_empty() || args.iter().any(|arg| arg == "--help") {
        println!("{HELP}");
        return i32::from(args.is_empty());
    }
    crate::backup::finish(make(args))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<OsString> {
        text.split_whitespace().map(OsString::from).collect()
    }

    fn known() -> Vec<Place> {
        let content =
            b"# mine\nphotos nas:/tank/photos --bwlimit=10M\n\nnas nas:/tank\nhome 'box:' -e 'ssh -p 22'\nlocal /big/disk/\n";
        places(None, content).unwrap()
    }

    #[test]
    fn a_name_becomes_its_place() {
        for (given, becomes) in [
            ("-a p/ photos:", "--bwlimit=10M -a p/ nas:/tank/photos"),
            ("-a p/ photos:2026/", "--bwlimit=10M -a p/ nas:/tank/photos/2026/"),
            ("-a photos:/ d", "--bwlimit=10M -a nas:/tank/photos/ d"),
            ("mirror p/ photos:", "mirror --bwlimit=10M p/ nas:/tank/photos"),
            ("backup list photos:", "backup list --bwlimit=10M nas:/tank/photos"),
            // Once only, though the place is on a host of that name.
            ("-a nas:x nas:y", "-a nas:/tank/x nas:/tank/y"),
            ("-a local:a b", "-a /big/disk/a b"),
            ("-a -- photos: b", "--bwlimit=10M -a -- nas:/tank/photos b"),
            // Another host, a value, a local file, a module.
            ("-a me@photos:x other:y", "-a me@photos:x other:y"),
            ("-a --chown photos:staff ./photos: photos::m", "-a --chown photos:staff ./photos: photos::m"),
        ] {
            assert_eq!(write_out(words(given), &known()).unwrap(), words(becomes), "{given}");
        }
        let home = write_out(words("a home:b"), &known()).unwrap();
        assert_eq!(home, ["-e", "ssh -p 22", "a", "box:b"]);
    }

    #[test]
    fn the_file_keeps_what_a_person_wrote_in_it() {
        let place = Place { name: "stick".into(), path: "/Volumes/MY STICK".into(), options: words("--no-o") };
        let added = rewritten(b"# mine\nstick old:\nother x:", "stick", Some(&place));
        assert_eq!(String::from_utf8_lossy(&added), "# mine\nother x:\nstick '/Volumes/MY STICK' --no-o\n");
        assert_eq!(places(None, &added).unwrap()[1], place);
        assert_eq!(rewritten(&added, "stick", None), b"# mine\nother x:\n");
        assert!(rewritten(b"", "stick", Some(&place)).starts_with(b"# Places"));
    }

    #[test]
    fn a_broken_line_is_named() {
        let error = places(Some(Path::new("places")), b"a b:\nc\n").unwrap_err();
        assert_eq!(error, "places line 2: c has no place");
        assert!(places(None, b"a/b c:").is_err());
    }
}
