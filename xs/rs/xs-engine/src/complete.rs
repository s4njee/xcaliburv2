//! `xs --complete-path WORD` (UX-U26): what a path on another computer may go on as, for the
//! shells' Tab.
//!
//! It runs `ls` there, so it needs no xs on the other end. ssh may not ask for anything: a host
//! that wants a password completes nothing, unless a connection to it is open to share
//! (ssh's ControlMaster).

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::process::Stdio;

use crate::{cli, remote};

/// The longest that a Tab waits for a host to answer, in seconds.
const WAIT: u32 = 3;

/// The names in the folder that `path` is in, each one with `/` after it if it is a folder.
fn names(cli: &mut cli::Cli, host: &[u8], folder: &[u8]) -> Option<Vec<Vec<u8>>> {
    let shell = remote::shell_string(cli);
    if remote::is_ssh(&cli::split_words(&shell)) {
        let mut quiet = shell;
        quiet.push(" -oBatchMode=yes");
        cli.rsh = Some(quiet);
        cli.ssh_wait.get_or_insert(WAIT.into());
    }
    // A path from the home directory, where the remote shell starts, and never an option.
    let folder = match folder {
        b"" | b"~/" => b"./".to_vec(),
        folder if folder.starts_with(b"/") => folder.to_vec(),
        folder => [b"./", folder.strip_prefix(b"~/").unwrap_or(folder)].concat(),
    };
    let mut command = remote::shell_command(cli, host).ok()?;
    command.arg(OsString::from_vec([b"ls -1ApL ".as_slice(), &remote::shell_quote(&folder)].concat()));
    let output = command.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    Some(output.stdout.split(|&byte| byte == b'\n').filter(|name| !name.is_empty()).map(<[u8]>::to_vec).collect())
}

/// `word` with each name it may go on with.
fn candidates(word: &OsStr) -> Option<Vec<Vec<u8>>> {
    let bytes = word.as_bytes();
    let colon = bytes.iter().position(|&byte| byte == b':')?;
    if bytes.starts_with(b"-") || bytes[colon..].starts_with(b"://") {
        return None;
    }
    // What was typed is split here, and not what a place stands for: the shell needs it back.
    let start = bytes.iter().rposition(|&byte| byte == b'/').map_or(colon, |slash| slash.max(colon)) + 1;
    let (typed, begun) = bytes.split_at(start);
    let mut args = crate::places::expand(vec![OsStr::from_bytes(typed).into()]).ok()?;
    let mut address = args.pop()?;
    // A place is a folder.
    if !address.as_bytes().ends_with(b"/") && !address.as_bytes().ends_with(b":") {
        address.push("/");
    }
    if cli::daemon_address(&address) || cli::object_url(&address) {
        return None;
    }
    let spec = cli::parse_remote(&address);
    if !spec.remote || spec.iroh || spec.xsh || spec.host.is_empty() || spec.host.starts_with(b"-") {
        return None;
    }
    args.push(address);
    let mut cli = cli::parse(args).ok()?;
    let fits = |name: &Vec<u8>| {
        // Hidden names only when asked for, and none that would confuse a terminal.
        name.starts_with(begun) && (begun.starts_with(b".") || !name.starts_with(b".")) && !name.iter().any(u8::is_ascii_control)
    };
    let names = names(&mut cli, &spec.host, &spec.path)?;
    Some(names.into_iter().filter(fits).map(|name| [typed, &name].concat()).collect())
}

/// `--complete-path WORD`: one candidate a line. Finding none is no error, as a shell would only
/// show it in the middle of the line being typed.
pub fn run(args: &[OsString]) -> bool {
    let [option, word] = args else { return false };
    if option != "--complete-path" {
        return false;
    }
    let mut out = std::io::stdout().lock();
    for candidate in candidates(word).unwrap_or_default() {
        let _ = out.write_all(&[&candidate[..], b"\n"].concat());
    }
    true
}

/// What the generated completions get added, by the shell whose they are.
#[cfg(test)]
pub fn add_to(shell: &str, script: &str) -> String {
    let swap = |from: &str, to: &str| {
        assert_eq!(script.matches(from).count(), 1, "{from} in the {shell} completions");
        script.replace(from, to)
    };
    match shell {
        "bash" => {
            assert_eq!(script.matches("complete -F _xs ").count(), 2);
            let start = script.find("\nif [[ \"${BASH_VERSINFO[0]}\" -eq 4").expect("the registration comes last") + 1;
            let end = script[start..].replace("complete -F _xs ", "complete -F _xs_or_remote ");
            format!("{}{}\n{end}", &script[..start], include_str!("complete/remote.bash"))
        }
        "zsh" => {
            let script = swap("'*::operands:_files'", "'*::operands:_xs_paths'");
            let at = script.find("if [ \"$funcstack[1]\"").expect("the registration comes last");
            format!("{}{}\n{}", &script[..at], include_str!("complete/remote.zsh"), &script[at..])
        }
        "fish" => format!("{script}{}", include_str!("complete/remote.fish")),
        _ => unreachable!("{shell}"),
    }
}
