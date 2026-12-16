//! ssh's command line. clap cannot express it: options may follow the host, and everything after
//! the first word of the command belongs to the command.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use super::proto::{Run, valid_name};
use crate::forward::{Spec as Forward, Target};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum TtyWish {
    /// A terminal for a login shell, none for a command.
    #[default]
    Auto,
    Never,
    Wanted,
    /// Even if standard input is not a terminal.
    Forced,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Mode {
    Run,
    /// Forwards only, with no session.
    Nothing,
    Attach {
        name: Option<String>,
        view: bool,
    },
    Sessions,
    /// Connect standard input and output to this address (`-W`).
    Connect(Target),
    /// Print the settings for this host (`-G`), by which git recognizes an ssh.
    Settings,
}

#[derive(Debug)]
pub(crate) struct Invocation {
    pub host: String,
    pub user: Option<String>,
    pub mode: Mode,
    pub run: Run,
    pub session: Option<String>,
    pub tty: TtyWish,
    pub escape: Option<u8>,
    pub forwards: Vec<Forward>,
    pub no_input: bool,
    pub background: bool,
    pub quiet: bool,
    pub verbose: bool,
    pub json: bool,
    pub lan_only: bool,
    /// Connect without the local daemon (`-S none`).
    pub alone: bool,
    pub forwards_required: bool,
    pub connect_timeout: Option<Duration>,
    pub send_env: Vec<String>,
    pub set_env: Vec<(String, String)>,
    /// Options whose effect a user would miss.
    pub warnings: Vec<String>,
    /// Options that were understood and have no effect here.
    pub ignored: Vec<String>,
}

pub(crate) const USAGE: &str = "\
usage: xsh [options] [user@]host [command [argument ...]]
       xsh [options] host --argv -- program [argument ...]
       xsh host --session NAME [command]     create a named session, or attach to it
       xsh host --attach [NAME] [--view]     attach to a session that is running
       xsh host --sessions [--json]          list sessions
       xsh cp [xs-rs options] source ... target

  -t, -T        ask for a terminal, or for none        -l USER  log in as USER
  -n, -f        no input; go to the background          -N       no command, forwards only
  -L, -R, -D    forward ports as ssh does               -W HOST:PORT  connect stdin and stdout
  -s            the command is a subsystem              -e CHAR  escape character, or none
  -q, -v        say less, or more                       -o OPTION  as in ssh_config
  -S none       connect without the local daemon, which keeps connections for the next command
  --lan-only    direct addresses and LAN discovery only

Run xsh --help for the commands that manage the local daemon. Use `xsh -- NAME` for a host that
has the name of one of them.";

struct Words {
    words: std::collections::VecDeque<OsString>,
}

impl Words {
    fn text(&mut self, option: &str) -> Result<String> {
        self.words
            .pop_front()
            .with_context(|| format!("{option} needs a value"))?
            .into_string()
            .map_err(|_| anyhow::anyhow!("the value of {option} is not UTF-8"))
    }
}

pub(crate) fn parse(words: impl IntoIterator<Item = OsString>) -> Result<Invocation> {
    let mut words = Words {
        words: words.into_iter().collect(),
    };
    let mut call = Invocation {
        host: String::new(),
        user: None,
        mode: Mode::Run,
        run: Run::Login,
        session: None,
        tty: TtyWish::Auto,
        escape: Some(b'~'),
        forwards: Vec::new(),
        no_input: false,
        background: false,
        quiet: false,
        verbose: false,
        json: false,
        lan_only: false,
        alone: false,
        forwards_required: false,
        connect_timeout: None,
        send_env: Vec::new(),
        set_env: Vec::new(),
        warnings: Vec::new(),
        ignored: Vec::new(),
    };
    let mut host = None::<String>;
    let mut subsystem = false;
    let mut argv = false;
    let mut command = Vec::<OsString>::new();
    while let Some(word) = words.words.pop_front() {
        let bytes = word.as_bytes();
        if bytes == b"--" {
            if host.is_none() {
                host = Some(words.text("--")?);
            }
            command = words.words.drain(..).collect();
            break;
        }
        if let Some(long) = bytes.strip_prefix(b"--") {
            let long = std::str::from_utf8(long).context("options are UTF-8")?;
            let (name, value) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (long, None),
            };
            match name {
                "attach" => {
                    // A separate name can only be told from a host once there is one.
                    let follows = host.is_some()
                        && words
                            .words
                            .front()
                            .is_some_and(|next| !next.as_bytes().starts_with(b"-"));
                    let name = match value {
                        Some(name) => Some(name),
                        None if follows => Some(words.text("--attach")?),
                        None => None,
                    };
                    let view = matches!(call.mode, Mode::Attach { view: true, .. });
                    call.mode = Mode::Attach { name, view };
                    continue;
                }
                "session" => {
                    call.session = Some(match value {
                        Some(name) => name,
                        None => words.text("--session")?,
                    });
                    continue;
                }
                _ => {}
            }
            ensure!(value.is_none(), "--{name} takes no value");
            match name {
                "sessions" => call.mode = Mode::Sessions,
                "view" => {
                    let name = match &mut call.mode {
                        Mode::Attach { name, .. } => name.take(),
                        _ => None,
                    };
                    call.mode = Mode::Attach { name, view: true };
                }
                "argv" => argv = true,
                "json" => call.json = true,
                "lan-only" => call.lan_only = true,
                _ => bail!("unknown option --{name}\n{USAGE}"),
            }
            continue;
        }
        if bytes.len() > 1 && bytes[0] == b'-' {
            let flags = word
                .to_str()
                .context("options are UTF-8")?
                .strip_prefix('-')
                .unwrap_or_default();
            for (at, flag) in flags.char_indices() {
                if "BbcDEeFIiJLlmOopQRSWwPE".contains(flag) {
                    let rest = &flags[at + flag.len_utf8()..];
                    let name = format!("-{flag}");
                    let value = if rest.is_empty() {
                        words.text(&name)?
                    } else {
                        rest.to_owned()
                    };
                    call.valued(flag, value)?;
                    break;
                }
                match flag {
                    't' if call.tty == TtyWish::Wanted => call.tty = TtyWish::Forced,
                    't' if call.tty != TtyWish::Forced => call.tty = TtyWish::Wanted,
                    't' => {}
                    'T' => call.tty = TtyWish::Never,
                    'n' => call.no_input = true,
                    'N' => call.mode = Mode::Nothing,
                    'f' => call.background = true,
                    'q' => call.quiet = true,
                    'v' => call.verbose = true,
                    's' => subsystem = true,
                    'G' => call.mode = Mode::Settings,
                    'A' => call
                        .warnings
                        .push("-A: xsh does not forward agents yet".into()),
                    '4' | '6' | 'a' | 'C' | 'g' | 'K' | 'k' | 'M' | 'x' | 'y' => {
                        call.ignored.push(format!("-{flag}"));
                    }
                    'X' | 'Y' => bail!("-{flag}: xsh does not forward X11"),
                    _ => bail!("unknown option -{flag}\n{USAGE}"),
                }
            }
            continue;
        }
        if host.is_none() {
            host = Some(
                word.into_string()
                    .map_err(|_| anyhow::anyhow!("the host name is not UTF-8"))?,
            );
            continue;
        }
        command.push(word);
        command.extend(words.words.drain(..));
    }
    let host = host.with_context(|| format!("no host is given\n{USAGE}"))?;
    let (user, host) = match host.rsplit_once('@') {
        Some((user, host)) => (Some(user.to_owned()), host.to_owned()),
        None => (None, host),
    };
    ensure!(!host.is_empty(), "no host is given");
    call.host = host;
    call.user = call.user.or(user);
    call.run = if subsystem {
        let [name] = command.as_slice() else {
            bail!("-s needs the name of one subsystem");
        };
        Run::Subsystem(name.to_string_lossy().into_owned())
    } else if argv {
        ensure!(!command.is_empty(), "--argv needs a program");
        Run::Argv(command.drain(..).map(OsStringExt::into_vec).collect())
    } else if command.is_empty() {
        Run::Login
    } else {
        let mut line = Vec::new();
        for word in &command {
            if !line.is_empty() {
                line.push(b' ');
            }
            line.extend_from_slice(word.as_bytes());
        }
        Run::Shell(line)
    };
    ensure!(
        matches!(call.mode, Mode::Run | Mode::Settings) || matches!(call.run, Run::Login),
        "a command cannot be combined with that option"
    );
    if let Some(name) = &call.session {
        ensure!(valid_name(name), "invalid session name {name:?}");
        ensure!(
            call.mode == Mode::Run && call.tty != TtyWish::Never,
            "--session starts or attaches to a session with a terminal"
        );
    }
    if call.background {
        call.no_input = true;
        ensure!(
            matches!(call.mode, Mode::Nothing) || !matches!(call.run, Run::Login),
            "-f needs a command or -N"
        );
    }
    Ok(call)
}

impl Invocation {
    pub fn wants_tty(&self, terminal: bool) -> bool {
        let terminal = terminal && !self.background;
        match self.tty {
            TtyWish::Never => false,
            TtyWish::Forced => true,
            TtyWish::Wanted => terminal,
            TtyWish::Auto => {
                matches!(self.mode, Mode::Attach { .. })
                    || self.session.is_some()
                    || (terminal && matches!(self.run, Run::Login))
            }
        }
    }

    fn valued(&mut self, flag: char, value: String) -> Result<()> {
        match flag {
            'l' => self.user = Some(value),
            'e' => self.escape = escape(&value)?,
            'L' => self.forwards.push(Forward::local(&value)?),
            'R' => self.forwards.push(Forward::remote(&value)?),
            'D' => self.forwards.push(Forward::dynamic(&value)?),
            'W' => self.mode = Mode::Connect(Target::parse(&value)?),
            'o' => self.option(&value)?,
            'J' => self
                .warnings
                .push(format!("-J {value}: xsh finds its own path to a peer")),
            'S' if value == "none" => self.alone = true,
            'O' | 'Q' | 'w' => bail!("-{flag} is not supported"),
            _ => self.ignored.push(format!("-{flag} {value}")),
        }
        Ok(())
    }

    /// One `-o` option, in either of ssh's spellings.
    fn option(&mut self, text: &str) -> Result<()> {
        let (name, value) = text
            .split_once(|c: char| c == '=' || c.is_whitespace())
            .with_context(|| format!("-o {text}: expected NAME=VALUE"))?;
        let value = value.trim_start_matches(|c: char| c == '=' || c.is_whitespace());
        let yes = matches!(value.to_ascii_lowercase().as_str(), "yes" | "true");
        match name.to_ascii_lowercase().as_str() {
            // Nothing is ever prompted for.
            "batchmode" => {}
            "user" => {
                self.user.get_or_insert_with(|| value.to_owned());
            }
            "connecttimeout" => {
                if value != "none" {
                    let seconds = value.parse().context("ConnectTimeout needs seconds")?;
                    self.connect_timeout = Some(Duration::from_secs(seconds));
                }
            }
            "requesttty" => {
                self.tty = match value.to_ascii_lowercase().as_str() {
                    "no" => TtyWish::Never,
                    "yes" => TtyWish::Wanted,
                    "force" => TtyWish::Forced,
                    _ => TtyWish::Auto,
                }
            }
            "escapechar" => self.escape = escape(value)?,
            "stdinnull" => self.no_input |= yes,
            "exitonforwardfailure" => self.forwards_required = yes,
            "clearallforwardings" if yes => self.forwards.clear(),
            "localforward" => self.forwards.push(Forward::local(&forward_words(value))?),
            "remoteforward" => self.forwards.push(Forward::remote(&forward_words(value))?),
            "dynamicforward" => self.forwards.push(Forward::dynamic(value)?),
            "loglevel" => match value.to_ascii_uppercase().as_str() {
                "QUIET" | "FATAL" => self.quiet = true,
                "VERBOSE" | "DEBUG" | "DEBUG1" | "DEBUG2" | "DEBUG3" => self.verbose = true,
                _ => {}
            },
            "sendenv" => self
                .send_env
                .extend(value.split_whitespace().map(str::to_owned)),
            "setenv" => {
                let (name, value) = value.split_once('=').context("SetEnv needs NAME=VALUE")?;
                self.set_env
                    .push((name.to_owned(), value.trim_matches('"').to_owned()));
            }
            "controlpath" if value == "none" => self.alone = true,
            "remotecommand" if value != "none" => bail!("RemoteCommand is not supported"),
            _ => self.ignored.push(format!("-o {name}={value}")),
        }
        Ok(())
    }
}

/// ssh_config separates the two halves of a forward with a space.
fn forward_words(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(":")
}

fn escape(value: &str) -> Result<Option<u8>> {
    match value.as_bytes() {
        b"none" => Ok(None),
        [byte] => Ok(Some(*byte)),
        [b'^', byte] => Ok(Some(byte & 0x1f)),
        _ => bail!("the escape character is one character, ^ and a letter, or none"),
    }
}

/// Whether these arguments are for a command on another machine, rather than for managing the
/// local daemon. `known` are the names of the latter.
pub(crate) fn is_remote(first: &OsStr, known: impl Fn(&str) -> bool) -> bool {
    !first
        .to_str()
        .is_some_and(|first| matches!(first, "-h" | "--help" | "-V" | "--version") || known(first))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forward::Listen;

    fn call(words: &[&str]) -> Invocation {
        parse(words.iter().map(OsString::from)).unwrap_or_else(|error| panic!("{words:?}: {error}"))
    }

    fn line(call: &Invocation) -> &str {
        match &call.run {
            Run::Shell(line) => std::str::from_utf8(line).unwrap(),
            run => panic!("{run:?}"),
        }
    }

    #[test]
    fn the_command_starts_at_its_first_word() {
        let login = call(&["apollo"]);
        assert!(matches!(login.run, Run::Login) && login.mode == Mode::Run);
        let options = call(&["me@apollo", "-tt", "ls", "-l", "--color", "a b"]);
        assert_eq!(
            (options.host.as_str(), options.user.as_deref(), options.tty),
            ("apollo", Some("me"), TtyWish::Forced)
        );
        assert_eq!(line(&options), "ls -l --color a b");
        assert_eq!(line(&call(&["apollo", "--", "-x"])), "-x");
        let argv = call(&["apollo", "--argv", "--", "printf", "%s", "a b"]);
        assert!(matches!(argv.run, Run::Argv(words) if words.len() == 3));
        // A host with the name of a subcommand.
        assert_eq!(call(&["--", "status"]).host, "status");
    }

    #[test]
    fn the_calls_other_programs_make_are_understood() {
        let sftp = call(&[
            "-oForwardX11 no",
            "-oPermitLocalCommand no",
            "-oRemoteCommand=none",
            "-oRequestTTY=no",
            "-oForwardAgent no",
            "-l",
            "me",
            "-s",
            "--",
            "apollo",
            "sftp",
        ]);
        assert!(matches!(&sftp.run, Run::Subsystem(name) if name == "sftp"));
        assert_eq!(
            (sftp.user.as_deref(), sftp.tty),
            (Some("me"), TtyWish::Never)
        );
        let git = call(&[
            "-o",
            "SendEnv=GIT_PROTOCOL",
            "-p",
            "22",
            "apollo",
            "git-upload-pack 'repo'",
        ]);
        assert_eq!(git.send_env, ["GIT_PROTOCOL"]);
        assert_eq!(line(&git), "git-upload-pack 'repo'");
        assert_eq!(call(&["-G", "-p", "22", "apollo"]).mode, Mode::Settings);
        let ansible = call(&[
            "-C",
            "-o",
            "ControlMaster=auto",
            "-o",
            "ControlPersist=60s",
            "-o",
            "ConnectTimeout=10",
            "-tt",
            "apollo",
            "/bin/sh -c 'echo ~'",
        ]);
        assert_eq!(ansible.connect_timeout, Some(Duration::from_secs(10)));
        assert_eq!(ansible.ignored.len(), 3);
    }

    #[test]
    fn sessions_and_forwards() {
        assert_eq!(
            call(&["apollo", "--attach", "build", "--view"]).mode,
            Mode::Attach {
                name: Some("build".into()),
                view: true
            }
        );
        assert_eq!(
            call(&["--attach", "apollo"]).mode,
            Mode::Attach {
                name: None,
                view: false
            }
        );
        assert_eq!(call(&["apollo", "--sessions"]).mode, Mode::Sessions);
        assert_eq!(
            call(&["apollo", "--session", "build", "make"])
                .session
                .as_deref(),
            Some("build")
        );
        let forward = call(&["-fNL", "8080:localhost:80", "-D1080", "apollo"]);
        assert!(forward.background && forward.mode == Mode::Nothing);
        assert_eq!(forward.forwards.len(), 2);
        assert!(matches!(
            forward.forwards[0].listen,
            Listen::Local { port: 8080, .. }
        ));
    }

    #[test]
    fn mistakes_are_refused() {
        for words in [
            &[][..],
            &["-t"],
            &["-o", "BatchMode", "apollo"],
            &["-X", "apollo"],
            &["--bogus", "apollo"],
            &["-f", "apollo"],
            &["apollo", "--session", "../x"],
            &["apollo", "--sessions", "ls"],
            &["-L", "80", "apollo"],
            &["-s", "apollo"],
        ] {
            assert!(
                parse(words.iter().map(OsString::from)).is_err(),
                "{words:?}"
            );
        }
    }

    #[test]
    fn management_commands_keep_their_names() {
        let known = |name: &str| name == "status";
        assert!(!is_remote(OsStr::new("status"), known));
        assert!(!is_remote(OsStr::new("--help"), known));
        assert!(is_remote(OsStr::new("apollo"), known));
        assert!(is_remote(OsStr::new("-v"), known));
    }
}
