//! Copies onto and off xs mounts run as xs transfers: the `xs` program, over the browse
//! session's ssh connection, rather than the job engine working through FUSE (a transfer is
//! several times faster than one FUSE read at a time). So do copies onto and off SFTP mounts of
//! servers that have xs. What xs can't do, the job engine does through the mount.
//!
//! `xs -a --ignore-existing` never replaces anything: a name already at the destination is
//! refused before the copy starts ([`plan`]), and one that turns up meanwhile is left alone.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Context;

use super::{Remote, remote_of};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// From this machine onto an xs mount.
    Push,
    /// Off an xs mount onto this machine.
    Pull,
}

/// Why an xs folder takes nothing but plain copies.
pub const TOO_OLD: &str = "The xs on that computer is too old to change files. Update it there.";

/// One copy as an xs transfer.
#[derive(Clone, Debug)]
pub struct Plan {
    pub direction: Direction,
    pub remote: Remote,
    /// The items' names, as they will be at the destination.
    pub names: Vec<OsString>,
    /// The copy as asked for, for the job engine to do instead.
    pub paths: Vec<PathBuf>,
    pub folder: PathBuf,
    sources: Vec<OsString>,
    destination: OsString,
}

/// Why the job engine can't bring `sources` into `destination`, taking them away if it `moves`
/// them, when that would change an xs folder that takes no changes.
pub fn refused(sources: &[PathBuf], destination: &Path, moves: bool) -> Option<&'static str> {
    let fixed = |path: &Path| remote_of(path).is_some_and(|remote| remote.read_only);
    (fixed(destination) || (moves && sources.iter().any(|path| fixed(path)))).then_some(TOO_OLD)
}

/// How a copy of `sources` into `destination` runs: `None` when the job engine copies it (no
/// xs mount is involved, or the mounts can do what xs can't), an xs transfer, or why it can't
/// be done.
pub fn plan(sources: &[PathBuf], destination: &Path) -> Option<Result<Plan, String>> {
    let into = remote_of(destination);
    let from: Vec<Option<Remote>> = sources.iter().map(|s| remote_of(s)).collect();
    if into.is_none() && from.iter().all(Option::is_none) {
        return None;
    }
    let read_only = into.as_ref().is_some_and(|remote| remote.read_only);
    let planned = plan_with(sources, destination, into, from);
    (read_only || planned.is_ok()).then_some(planned)
}

fn plan_with(
    sources: &[PathBuf],
    destination: &Path,
    into: Option<Remote>,
    from: Vec<Option<Remote>>,
) -> Result<Plan, String> {
    let names = sources
        .iter()
        .map(|source| {
            source
                .file_name()
                .map(OsStr::to_os_string)
                .ok_or_else(|| format!("Can't copy {}", source.display()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(name) = names
        .iter()
        .find(|name| destination.join(name).symlink_metadata().is_ok())
    {
        return Err(format!(
            "“{}” is already in {}; copies to this xs folder don't replace items",
            name.to_string_lossy(),
            destination.display()
        ));
    }
    let spec = |remote: &Remote, path: &Path| -> Result<OsString, String> {
        let remote_path = remote
            .remote_path(path)
            .ok_or_else(|| format!("{} is not in {}", path.display(), remote.label))?;
        let mut arg = OsString::from(&remote.transfers.host);
        arg.push(":");
        arg.push(remote_path);
        Ok(arg)
    };
    let directory = |mut arg: OsString| {
        if !arg.as_bytes().ends_with(b"/") {
            arg.push("/");
        }
        arg
    };
    match into {
        Some(remote) => {
            if from.iter().any(Option::is_some) {
                return Err(format!("{TOO_OLD} Copy to this machine first."));
            }
            Ok(Plan {
                direction: Direction::Push,
                paths: sources.to_vec(),
                folder: destination.to_path_buf(),
                destination: directory(spec(&remote, destination)?),
                sources: sources.iter().map(|s| s.as_os_str().to_owned()).collect(),
                names,
                remote,
            })
        }
        None => {
            let first = from[0].clone();
            let Some(remote) = first.filter(|first| {
                from.iter()
                    .all(|r| r.as_ref().is_some_and(|r| r.mount == first.mount))
            }) else {
                return Err(
                    "Copy from one xs folder at a time, without items from elsewhere".into(),
                );
            };
            Ok(Plan {
                direction: Direction::Pull,
                paths: sources.to_vec(),
                folder: destination.to_path_buf(),
                sources: sources
                    .iter()
                    .map(|source| spec(&remote, source))
                    .collect::<Result<_, _>>()?,
                destination: directory(destination.as_os_str().to_owned()),
                names,
                remote,
            })
        }
    }
}

impl Plan {
    /// The job engine could do this copy too.
    pub fn engine_can(&self) -> bool {
        self.direction == Direction::Pull || !self.remote.read_only
    }

    /// After a failure: whether the job engine can do the copy instead, because it can reach
    /// the folder and nothing has arrived. Later copies onto and off this folder use it at once.
    pub fn leave_to_engine(&self) -> bool {
        if !self.engine_can() {
            return false;
        }
        super::forget(&self.remote.mount);
        (self.names.iter()).all(|name| self.folder.join(name).symlink_metadata().is_err())
    }

    /// The `xs` command line for the copy.
    pub fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .args([
                "-a",
                "--ignore-existing",
                "--no-fallback",
                "--progress=json",
            ])
            .arg("-e")
            .arg(&self.remote.transfers.rsh)
            .arg("--")
            .args(&self.sources)
            .arg(&self.destination)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        command
    }
}

/// The `xs` to run here: `$XXPLORER_XS_RS`, else `xs-rs` then `xs`, each on the PATH and then
/// where `xs --install` puts it. `xs-rs` comes first, as in xs's own remote lookup: it is the
/// Rust engine's name from before MONO-7 (now a link to `xs`), while an `xs` alone may still be
/// the retired C++ engine.
pub fn program() -> Option<PathBuf> {
    if let Some(program) = std::env::var_os("XXPLORER_XS_RS").filter(|p| !p.is_empty()) {
        return Some(program.into());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::var_os("HOME");
    ["xs-rs", "xs"].into_iter().find_map(|name| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .chain(
                home.as_ref()
                    .map(|home| Path::new(home).join(".local/bin").join(name)),
            )
            .find(|candidate| candidate.is_file())
    })
}

/// How far a copy is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub files: u64,
    pub files_total: u64,
    pub bytes: u64,
    pub bytes_total: u64,
    /// Still finding what to send.
    pub scanning: bool,
}

/// What a finished copy did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Copied {
    pub files: u64,
    pub bytes: u64,
}

/// What xs said, line by line.
#[derive(Debug, PartialEq)]
enum Event {
    Progress(Progress),
    Error(String),
    /// The last event; its counters are the run's totals.
    Done {
        exit_code: i32,
        copied: Copied,
        totals: Progress,
    },
    /// Not an event: ssh's or the remote's own words.
    Text(String),
    Other,
}

fn parse(line: &str) -> Event {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        return Event::Text(line.trim().to_owned());
    };
    let number = |key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    let counters = Progress {
        files: number("files"),
        files_total: number("files_total"),
        bytes: number("bytes"),
        bytes_total: number("bytes_total"),
        scanning: value.get("scanning").and_then(serde_json::Value::as_bool) == Some(true),
    };
    match value.get("type").and_then(serde_json::Value::as_str) {
        Some("progress") => Event::Progress(counters),
        Some("error") => Event::Error(
            value
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("xs failed")
                .to_owned(),
        ),
        Some("done") => Event::Done {
            exit_code: value
                .get("exit_code")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(-1) as i32,
            copied: Copied {
                files: number("files"),
                bytes: number("bytes"),
            },
            totals: counters,
        },
        _ => Event::Other,
    }
}

/// Runs the copy with the `xs` at `program`, reporting progress as it goes. `Ok(None)`: it
/// was cancelled.
pub fn run(
    plan: &Plan,
    program: &Path,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Progress),
) -> anyhow::Result<Option<Copied>> {
    let mut child = plan.command(program).spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            anyhow::anyhow!("xs isn't installed on this machine")
        } else {
            anyhow::Error::from(error).context("Could not start xs")
        }
    })?;
    let stderr = child.stderr.take().context("xs has no stderr")?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("xxplorer-xs-copy".into())
        .spawn(move || {
            for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                if tx.send(parse(&String::from_utf8_lossy(&line))).is_err() {
                    break;
                }
            }
        })?;
    let mut errors = Vec::new();
    let mut text = Vec::new();
    let mut done = None;
    loop {
        if cancelled() {
            // SIGTERM: xs removes its partial files and stops the far end.
            if let Ok(pid) = i32::try_from(child.id())
                && let Some(pid) = rustix::process::Pid::from_raw(pid)
            {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
            }
            let _ = child.wait();
            return Ok(None);
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::Progress(now)) => progress(now),
            Ok(Event::Error(message)) => errors.push(message),
            Ok(Event::Done {
                exit_code,
                copied,
                totals,
            }) => {
                progress(totals);
                done = Some((exit_code, copied));
            }
            Ok(Event::Text(line)) if !line.is_empty() => {
                text.push(line);
                if text.len() > 20 {
                    text.remove(0);
                }
            }
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child.wait()?;
    match done {
        Some((0, copied)) if status.success() => Ok(Some(copied)),
        _ => {
            let why = errors
                .last()
                .or(text.last())
                .cloned()
                .unwrap_or_else(|| format!("xs {status}"));
            let why = why
                .strip_prefix("xs: ")
                .or_else(|| why.strip_prefix("xs-rs: "))
                .unwrap_or(&why)
                .to_owned();
            anyhow::bail!(
                "Copying {} {} failed: {why}",
                match plan.direction {
                    Direction::Push => "to",
                    Direction::Pull => "from",
                },
                plan.remote.label
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::xs::Transfers;

    fn remote(mount: &Path) -> Remote {
        Remote {
            mount: mount.to_path_buf(),
            root: "/Users/me".into(),
            label: "mac".into(),
            transfers: Transfers {
                rsh: "ssh -F /run/x.conf".into(),
                host: "me@mac.local".into(),
            },
            read_only: true,
        }
    }

    fn args(plan: &Plan) -> Vec<String> {
        plan.command(Path::new("xs"))
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn pushes_and_pulls_name_the_remote_side_by_host_and_path() {
        let here = tempfile::tempdir().unwrap();
        let mount = here.path().join("mount");
        let local = here.path().join("local");
        std::fs::create_dir_all(&local).unwrap();
        let r = remote(&mount);

        let pull = plan_with(
            &[mount.join("Pictures/a b.jpg"), mount.join("Music")],
            &local,
            None,
            vec![Some(r.clone()), Some(r.clone())],
        )
        .unwrap();
        assert_eq!(pull.direction, Direction::Pull);
        let tail = &args(&pull)[7..];
        assert_eq!(
            tail,
            [
                "me@mac.local:/Users/me/Pictures/a b.jpg".to_string(),
                "me@mac.local:/Users/me/Music".into(),
                format!("{}/", local.display()),
            ]
        );
        assert_eq!(pull.names, [OsString::from("a b.jpg"), "Music".into()]);

        let push = plan_with(
            &[local.join("x:y")],
            &mount.join("Desktop"),
            Some(r.clone()),
            vec![None],
        )
        .unwrap();
        assert_eq!(push.direction, Direction::Push);
        assert_eq!(
            args(&push),
            [
                "-a",
                "--ignore-existing",
                "--no-fallback",
                "--progress=json",
                "-e",
                "ssh -F /run/x.conf",
                "--",
                &local.join("x:y").display().to_string(),
                "me@mac.local:/Users/me/Desktop/",
            ]
        );
        // The mount itself is its remote root.
        let push = plan_with(&[local.join("f")], &mount, Some(r.clone()), vec![None]).unwrap();
        assert_eq!(args(&push).last().unwrap(), "me@mac.local:/Users/me/");
    }

    #[test]
    fn what_it_cant_do_yet_is_refused_before_anything_starts() {
        let here = tempfile::tempdir().unwrap();
        let mount = here.path().join("mount");
        let local = here.path().join("local");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("taken.txt"), b"keep me").unwrap();
        let r = remote(&mount);
        let other = remote(&here.path().join("other"));

        let error = plan_with(
            &[mount.join("taken.txt")],
            &local,
            None,
            vec![Some(r.clone())],
        )
        .unwrap_err();
        assert!(error.contains("“taken.txt” is already in"), "{error}");
        assert!(
            plan_with(
                &[mount.join("a")],
                &other.mount.join("b"),
                Some(other.clone()),
                vec![Some(r.clone())]
            )
            .unwrap_err()
            .contains("too old to change files")
        );
        assert!(
            plan_with(
                &[mount.join("a"), local.join("taken.txt")],
                &here.path().join("elsewhere"),
                None,
                vec![Some(r.clone()), None]
            )
            .unwrap_err()
            .contains("one xs folder at a time")
        );
        assert!(
            plan_with(
                &[mount.join("a"), other.mount.join("b")],
                &here.path().join("elsewhere"),
                None,
                vec![Some(r), Some(other)]
            )
            .is_err()
        );
    }

    #[test]
    fn events_become_progress_and_failures() {
        assert_eq!(
            parse(
                r#"{"type":"progress","tool":"xs","files":1,"files_total":3,"bytes":10,"bytes_total":30,"scanning":false}"#
            ),
            Event::Progress(Progress {
                files: 1,
                files_total: 3,
                bytes: 10,
                bytes_total: 30,
                scanning: false
            })
        );
        assert_eq!(
            parse(
                r#"{"type":"error","code":"partial","message":"xs: open \"a\": Permission denied"}"#
            ),
            Event::Error("xs: open \"a\": Permission denied".into())
        );
        assert_eq!(
            parse(
                r#"{"type":"done","exit_code":23,"success":false,"files":2,"files_total":3,"bytes":5,"bytes_total":9}"#
            ),
            Event::Done {
                exit_code: 23,
                copied: Copied { files: 2, bytes: 5 },
                totals: Progress {
                    files: 2,
                    files_total: 3,
                    bytes: 5,
                    bytes_total: 9,
                    scanning: false
                }
            }
        );
        assert_eq!(
            parse("ssh: connect to host mac port 22: No route to host"),
            Event::Text("ssh: connect to host mac port 22: No route to host".into())
        );
        assert_eq!(parse(r#"{"type":"start"}"#), Event::Other);
    }
}
