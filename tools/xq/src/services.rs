//! What services (plan.md QD) need beside a job: when to run again, health checks, watched files
//! and environment files. The daemon holds the state; this module decides and looks.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::ledger::State;
use crate::spec::{Health, Restart, Service, Watch};

/// The longest wait before a restart.
const MAX_DELAY_MS: i64 = 60_000;

/// What happens after a service's process ended by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Again after a delay; `failures` in a row so far.
    Again { delay_ms: i64, failures: u32 },
    /// Nothing until a watched file changes.
    Change,
    /// It is over, as a job would be.
    End,
    /// A crash loop.
    Errored(String),
}

/// `uptime_ms`: how long it ran. `failures`: short runs in a row before this one. `ends`: how many
/// times it ended within the service's window, this one too.
pub fn next(service: &Service, state: State, uptime_ms: i64, failures: u32, ends: u32) -> Next {
    let over = match service.restart {
        Restart::Always => false,
        Restart::OnFailure => state == State::Succeeded,
        Restart::Never | Restart::OnChange => true,
    };
    if over {
        return if service.watch.is_some() {
            Next::Change
        } else {
            Next::End
        };
    }
    if ends > service.max_restarts {
        if service.watch.is_some() {
            return Next::Change;
        }
        let within = Duration::from_millis(service.within_ms as u64);
        return Next::Errored(format!(
            "ended {ends} times in {}",
            x_time::format_short(within)
        ));
    }
    let failures = if uptime_ms >= service.min_uptime_ms {
        0
    } else {
        failures.saturating_add(1)
    };
    let factor = 1i64 << failures.saturating_sub(1).min(20);
    Next::Again {
        delay_ms: service
            .restart_delay_ms
            .saturating_mul(factor)
            .min(MAX_DELAY_MS.max(service.restart_delay_ms)),
        failures,
    }
}

// ---------------------------------------------------------------------------------- environment files

/// `NAME=VALUE` lines, as dotenv files have them: comments, `export`, and quotes. In single quotes
/// everything is as written; in double quotes `\n`, `\"` and `\\` are escapes.
pub fn parse_env(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // The line itself may hold a secret: say only where it is.
        let bad = || format!("line {}: not NAME=VALUE", n + 1);
        let (name, value) = line.split_once('=').ok_or_else(bad)?;
        let name = name.trim_end();
        if name.is_empty() || name.contains(char::is_whitespace) {
            return Err(bad());
        }
        let value = value.trim_start();
        let value = if let Some(rest) = value.strip_prefix('\'') {
            rest.split_once('\'').ok_or_else(bad)?.0.to_string()
        } else if let Some(rest) = value.strip_prefix('"') {
            let mut text = String::new();
            let mut chars = rest.chars();
            loop {
                match chars.next().ok_or_else(bad)? {
                    '"' => break text,
                    '\\' => match chars.next().ok_or_else(bad)? {
                        'n' => text.push('\n'),
                        't' => text.push('\t'),
                        other => text.push(other),
                    },
                    other => text.push(other),
                }
            }
        } else {
            // A comment needs a space before it: a value may hold `#`.
            value
                .split_once(" #")
                .map_or(value, |(value, _)| value)
                .trim_end()
                .to_string()
        };
        out.push((name.to_string(), value));
    }
    Ok(out)
}

/// The variables in `files`, relative to `folder`; later ones win.
pub fn read_env(folder: &Path, files: &[String]) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    for file in files {
        let path = folder.join(file);
        let read = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|text| parse_env(&text))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        for (name, value) in read {
            out.retain(|(n, _)| *n != name);
            out.push((name, value));
        }
    }
    Ok(out)
}

// -------------------------------------------------------------------------------------------- health

/// One check. `command`: the service's folder and environment, for a `cmd` check.
pub fn check(health: &Health, command: impl FnOnce() -> Command) -> Result<(), String> {
    let limit = Duration::from_millis(health.timeout_ms.max(1) as u64);
    if let Some(line) = &health.cmd {
        let mut command = command();
        command
            .args(["-c", line])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        return run(command, limit);
    }
    if let Some(at) = &health.tcp {
        let address = if at.contains(':') {
            at.clone()
        } else {
            format!("localhost:{at}")
        };
        return connect(&address, limit).map(drop);
    }
    http(health.http.as_deref().unwrap_or_default(), limit)
}

fn run(mut command: Command, limit: Duration) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    // Its own group, so that a check that hangs goes with what it started.
    command.process_group(0);
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => {
                return Err(match status.code() {
                    Some(code) => format!("the check exited with {code}"),
                    None => "the check was ended by a signal".into(),
                });
            }
            None if Instant::now() >= deadline => {
                crate::process::signal_group(child.id() as i32, libc::SIGKILL);
                let _ = child.wait();
                return Err("the check took too long".into());
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn connect(address: &str, limit: Duration) -> Result<TcpStream, String> {
    let mut last = format!("{address}: no such host");
    for to in address
        .to_socket_addrs()
        .map_err(|e| format!("{address}: {e}"))?
    {
        match TcpStream::connect_timeout(&to, limit) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = format!("{address}: {e}"),
        }
    }
    Err(last)
}

fn http(url: &str, limit: Duration) -> Result<(), String> {
    let rest = url.strip_prefix("http://").unwrap_or(url);
    let (host, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, "/"),
    };
    let port = host
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    let address = if port {
        host.to_string()
    } else {
        format!("{host}:80")
    };
    let failed = |e: std::io::Error| format!("{url}: {e}");
    let mut stream = connect(&address, limit)?;
    stream.set_read_timeout(Some(limit)).map_err(failed)?;
    stream.set_write_timeout(Some(limit)).map_err(failed)?;
    // In one piece: a server may answer, and close, before it has read all of several.
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: xq\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).map_err(failed)?;
    let mut line = String::new();
    BufReader::new(stream.take(1024))
        .read_line(&mut line)
        .map_err(failed)?;
    let status: u16 = line
        .strip_prefix("HTTP/1.")
        .and_then(|rest| rest.split(' ').nth(1)?.trim().parse().ok())
        .ok_or_else(|| format!("{url}: not an HTTP answer"))?;
    if (200..400).contains(&status) {
        Ok(())
    } else {
        Err(format!("{url} answered {status}"))
    }
}

// --------------------------------------------------------------------------------------------- watch

/// What `.gitignore` files and `--ignore` leave out. `.git` is always left out.
struct Ignores(Vec<(PathBuf, ignore::gitignore::Gitignore)>);

impl Ignores {
    fn new(roots: &[PathBuf], patterns: &[String]) -> Result<Ignores, String> {
        use ignore::gitignore::GitignoreBuilder;
        let mut out = Vec::new();
        for root in roots {
            // From the repository's top down to the folder: the rules that git would use there.
            let mut folders: Vec<&Path> = Vec::new();
            for folder in root.ancestors() {
                folders.push(folder);
                if folder.join(".git").exists() {
                    break;
                }
            }
            if !folders.last().is_some_and(|f| f.join(".git").exists()) {
                folders.truncate(1);
            }
            for folder in folders {
                let mut builder = GitignoreBuilder::new(folder);
                if folder.join(".gitignore").exists() {
                    builder.add(folder.join(".gitignore"));
                }
                if folder == root {
                    let _ = builder.add_line(None, ".git");
                    for pattern in patterns {
                        builder
                            .add_line(None, pattern)
                            .map_err(|e| format!("--ignore {pattern}: {e}"))?;
                    }
                }
                let rules = builder.build().map_err(|e| e.to_string())?;
                out.push((folder.to_path_buf(), rules));
            }
        }
        Ok(Ignores(out))
    }

    fn has(&self, path: &Path, is_dir: bool) -> bool {
        self.0.iter().any(|(folder, rules)| {
            path.starts_with(folder)
                && path != folder
                && rules.matched_path_or_any_parents(path, is_dir).is_ignore()
        })
    }
}

/// Whether an event about `path` tells of something from before the watch `began`: macOS reports what
/// was written in the seconds before it too, which would run a job twice.
fn late_news(path: &Path, began: std::time::SystemTime) -> bool {
    use std::os::unix::fs::MetadataExt;
    const LATE: Duration = Duration::from_secs(10);
    if began.elapsed().is_ok_and(|since| since > LATE) {
        return false;
    }
    // The time of the last change of any kind, which a move or a copied date changes too.
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    let began = began
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (meta.ctime(), meta.ctime_nsec()) < (began.as_secs() as i64, began.subsec_nanos() as i64)
}

/// Calls `changed` after files under `watch`'s paths change and then stay still for a moment, until
/// `stop` is dropped or told. Blocks: for a thread of its own.
pub fn watch(
    folder: &Path,
    watch: &Watch,
    stop: &mpsc::Receiver<()>,
    mut changed: impl FnMut(&Path),
) -> Result<(), String> {
    use notify::{RecursiveMode, Watcher};
    const QUIET: Duration = Duration::from_millis(200);
    let began = std::time::SystemTime::now();
    // Events carry real paths (on macOS /var is /private/var).
    let roots = watch
        .paths
        .iter()
        .map(|path| {
            let path = folder.join(path);
            path.canonicalize()
                .map_err(|e| format!("--watch {}: {e}", path.display()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let ignores = Ignores::new(&roots, &watch.ignore)?;
    let (events, received) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(events).map_err(|e| e.to_string())?;
    // inotify watches one folder at a time: ignored ones (node_modules) are not worth one.
    let mut look_at = |path: &Path| -> Result<(), String> {
        let failed = |e: notify::Error| format!("--watch {}: {e}", path.display());
        if !cfg!(target_os = "linux") || !path.is_dir() {
            return watcher
                .watch(path, RecursiveMode::Recursive)
                .map_err(failed);
        }
        watcher
            .watch(path, RecursiveMode::NonRecursive)
            .map_err(failed)?;
        let mut folders = vec![path.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                let path = entry.path();
                if entry.file_type().is_ok_and(|t| t.is_dir()) && !ignores.has(&path, true) {
                    // One that went away meanwhile, or that cannot be read, has nothing to say.
                    let _ = watcher.watch(&path, RecursiveMode::NonRecursive);
                    folders.push(path);
                }
            }
        }
        Ok(())
    };
    for root in &roots {
        look_at(root)?;
    }
    let mut pending: Option<PathBuf> = None;
    loop {
        match stop.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {}
            _ => return Ok(()),
        }
        let wait = if pending.is_some() {
            QUIET
        } else {
            Duration::from_millis(500)
        };
        let event = match received.recv_timeout(wait) {
            Ok(Ok(event)) => event,
            Ok(Err(_)) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(path) = pending.take() {
                    changed(&path);
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        };
        if event.kind.is_access() {
            continue;
        }
        for path in event.paths {
            let is_dir = path.is_dir();
            if ignores.has(&path, is_dir) || roots.contains(&path) && is_dir {
                continue;
            }
            if cfg!(target_os = "macos") && late_news(&path, began) {
                continue;
            }
            if is_dir && event.kind.is_create() && cfg!(target_os = "linux") {
                let _ = look_at(&path);
            }
            pending = Some(path);
        }
    }
}

// ------------------------------------------------------------------------------------------- journald

/// Sends a service's lines to journald, by its native protocol.
pub struct Journal {
    socket: std::os::unix::net::UnixDatagram,
    name: String,
    /// Unfinished lines of stdout and stderr.
    open: [Vec<u8>; 2],
}

impl Journal {
    pub fn open(name: &str) -> std::io::Result<Journal> {
        let socket = std::os::unix::net::UnixDatagram::unbound()?;
        socket.connect("/run/systemd/journal/socket")?;
        Ok(Journal {
            socket,
            name: name.into(),
            open: Default::default(),
        })
    }

    pub fn write(&mut self, stream: crate::logs::Stream, bytes: &[u8]) {
        let err = stream == crate::logs::Stream::Err;
        self.open[err as usize].extend_from_slice(bytes);
        while let Some(end) = self.open[err as usize]
            .iter()
            .position(|b| *b == b'\n')
            .or_else(|| (self.open[err as usize].len() > 32 << 10).then_some(32 << 10))
        {
            let line: Vec<u8> = self.open[err as usize].drain(..=end).collect();
            self.send(err, line.strip_suffix(b"\n").unwrap_or(&line));
        }
    }

    fn send(&self, err: bool, line: &[u8]) {
        let _ = self.socket.send(&message(&self.name, err, line));
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        for (err, line) in self.open.iter().enumerate() {
            if !line.is_empty() {
                self.send(err == 1, line);
            }
        }
    }
}

/// One entry. The message goes with its length, so it may hold any byte.
fn message(name: &str, err: bool, line: &[u8]) -> Vec<u8> {
    let priority = if err { 3 } else { 6 };
    let mut out = format!("SYSLOG_IDENTIFIER={name}\nPRIORITY={priority}\nMESSAGE\n").into_bytes();
    out.extend_from_slice(&(line.len() as u64).to_le_bytes());
    out.extend_from_slice(line);
    out.push(b'\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_loop_slows_down_and_then_stops() {
        let service = Service::default();
        let failed = |uptime, failures, ends| next(&service, State::Failed, uptime, failures, ends);
        let again = |delay_ms, failures| Next::Again { delay_ms, failures };
        assert_eq!(failed(10, 0, 1), again(100, 1));
        assert_eq!(failed(10, 1, 2), again(200, 2));
        assert_eq!(failed(10, 9, 10), again(51_200, 10));
        assert_eq!(failed(10, 30, 1), again(60_000, 31));
        assert_eq!(
            failed(10, 10, 11),
            Next::Errored("ended 11 times in 1m".into())
        );
        // It ran long enough: the next restart is quick again.
        assert_eq!(failed(6_000, 8, 1), again(100, 0));
        // The backoff leaves room for the default limit within its window.
        let waits: i64 = (0..9).map(|n| 100 << n).sum();
        assert!(waits < service.within_ms);
    }

    #[test]
    fn policies_say_when_a_service_is_over() {
        let service = |restart| Service {
            restart,
            ..Service::default()
        };
        let end = |restart, state| next(&service(restart), state, 0, 0, 1);
        assert_eq!(end(Restart::OnFailure, State::Succeeded), Next::End);
        assert!(matches!(
            end(Restart::OnFailure, State::TimedOut),
            Next::Again { .. }
        ));
        assert_eq!(end(Restart::Never, State::Failed), Next::End);
        let watched = Service {
            restart: Restart::OnChange,
            watch: Some(Watch::default()),
            ..Service::default()
        };
        assert_eq!(next(&watched, State::Failed, 0, 0, 99), Next::Change);
    }

    #[test]
    fn environment_files_are_read_as_dotenv_does() {
        let text = "# a comment\nA=1\nexport B = two words # said\nC='x # \\n y'\nD=\"q\\\"\\n\"\nE=\nF=a#b\n";
        let read = parse_env(text).unwrap();
        let get = |n: &str| read.iter().find(|(k, _)| k == n).unwrap().1.as_str();
        assert_eq!(get("A"), "1");
        assert_eq!(get("B"), "two words");
        assert_eq!(get("C"), "x # \\n y");
        assert_eq!(get("D"), "q\"\n");
        assert_eq!((get("E"), get("F")), ("", "a#b"));
        let e = parse_env("A=1\nhunter2\n").unwrap_err();
        assert!(e.contains("line 2") && !e.contains("hunter2"), "{e}");
    }

    #[test]
    fn checks_pass_and_fail() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for (n, stream) in listener.incoming().enumerate() {
                let Ok(mut stream) = stream else { return };
                let status = if n == 0 { "204 No Content" } else { "500 Oops" };
                let mut request = [0; 512];
                let _ = stream.read(&mut request);
                let _ = write!(stream, "HTTP/1.1 {status}\r\n\r\n");
            }
        });
        let health = Health {
            http: Some(format!("http://127.0.0.1:{port}/ok")),
            timeout_ms: 2_000,
            ..Health::default()
        };
        let shell = || Command::new("/bin/sh");
        assert_eq!(check(&health, shell), Ok(()));
        assert!(check(&health, shell).unwrap_err().contains("500"));
        let tcp = Health {
            tcp: Some(format!("127.0.0.1:{port}")),
            ..Health::default()
        };
        assert_eq!(check(&tcp, shell), Ok(()));
        let cmd = |line: &str, timeout_ms| Health {
            cmd: Some(line.into()),
            timeout_ms,
            ..Health::default()
        };
        assert_eq!(check(&cmd("true", 20_000), shell), Ok(()));
        assert!(
            check(&cmd("exit 4", 20_000), shell)
                .unwrap_err()
                .contains('4')
        );
        assert!(
            check(&cmd("sleep 9", 300), shell)
                .unwrap_err()
                .contains("long")
        );
    }

    #[test]
    fn a_change_is_told_once_and_ignored_files_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join(".gitignore"), "target\n").unwrap();
        let (stop, stopped) = mpsc::channel();
        let (tell, told) = mpsc::channel();
        let folder = root.clone();
        let thread = std::thread::spawn(move || {
            let what = Watch {
                paths: vec![".".into()],
                ignore: vec!["*.log".into()],
            };
            watch(&folder, &what, &stopped, |path| {
                let _ = tell.send(path.to_path_buf());
            })
        });
        // On a busy Mac it takes seconds until the watcher sees anything: change a file until it does.
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            std::fs::write(root.join("src/first"), "x").unwrap();
            if told.recv_timeout(Duration::from_millis(500)).is_ok() {
                break;
            }
            assert!(Instant::now() < deadline, "the watcher sees nothing");
        }
        while told.recv_timeout(Duration::from_secs(1)).is_ok() {}
        std::fs::write(root.join("target/out"), "x").unwrap();
        std::fs::write(root.join("a.log"), "x").unwrap();
        assert!(told.recv_timeout(Duration::from_millis(900)).is_err());
        std::fs::write(root.join("src/main.rs"), "1").unwrap();
        std::fs::write(root.join("src/main.rs"), "2").unwrap();
        let path = told.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(path.ends_with("src/main.rs"), "{}", path.display());
        assert!(told.recv_timeout(Duration::from_millis(500)).is_err());
        drop(stop);
        assert_eq!(thread.join().unwrap(), Ok(()));
    }

    #[test]
    fn journald_gets_whole_messages() {
        let got = message("web", true, b"one\ntwo");
        assert!(
            got.starts_with(b"SYSLOG_IDENTIFIER=web\nPRIORITY=3\nMESSAGE\n\x07\0\0\0\0\0\0\0one")
        );
        assert!(got.ends_with(b"two\n"));
    }

    #[test]
    fn what_was_written_before_the_watch_is_no_change() {
        let watches: Vec<_> = (0..40)
            .map(|n| {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(n * 13));
                    let dir = tempfile::tempdir().unwrap();
                    std::fs::write(dir.path().join("a.c"), "1").unwrap();
                    let what = Watch {
                        paths: vec![".".into()],
                        ignore: Vec::new(),
                    };
                    let (stop, stopped) = mpsc::channel();
                    let (tell, told) = mpsc::channel();
                    let folder = dir.path().to_path_buf();
                    let thread = std::thread::spawn(move || {
                        watch(&folder, &what, &stopped, |path| {
                            let _ = tell.send(path.to_path_buf());
                        })
                    });
                    let early = told.recv_timeout(Duration::from_millis(1500)).ok();
                    drop(stop);
                    thread.join().unwrap().unwrap();
                    early
                })
            })
            .collect();
        let early: Vec<_> = watches
            .into_iter()
            .filter_map(|thread| thread.join().unwrap())
            .collect();
        assert!(early.is_empty(), "{} of 40: {early:?}", early.len());
    }
}
