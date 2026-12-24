//! The files that go with a job on another machine (plan.md QG-2). It runs in a folder of its own
//! there, which starts with the files it reads; those it writes come back once it has succeeded.
//! `xs` carries them, or `rsync` where there is no xs. What comes back is kept apart until all of
//! it is here, and does not replace a file that changed here in the meantime.

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use super::*;
use crate::spec::Files;

pub(super) enum Trouble {
    /// The other machine, or the way there: it may go better in a moment.
    Connection(String),
    Final(String),
}

/// Where this end keeps what is on its way back, in the job's folder.
fn incoming(job: &Job) -> PathBuf {
    folder(job).join(format!(".xq-{}.incoming", job.id))
}

fn folder(job: &Job) -> PathBuf {
    PathBuf::from(std::ffi::OsStr::from_bytes(&job.cwd))
}

/// A path that stays in the folder it is relative to.
fn inside(path: &Path) -> bool {
    path.components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        && path.components().any(|c| matches!(c, Component::Normal(_)))
}

/// Runs `command` to its end and returns its output, unless the job is told to end first.
fn run(
    shared: &Shared,
    id: i64,
    mut command: Command,
    script: Option<&str>,
) -> Result<Vec<u8>, Trouble> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command.stdin(if script.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    process::prepare(&mut command, &Limits::default(), &[], None);
    let mut child = command
        .spawn()
        .map_err(|e| Trouble::Final(format!("{}: {e}", command.get_program().display())))?;
    let pid = child.id() as i32;
    shared.guard.watch(pid);
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let out = read(child.stdout.take().map(|p| Box::new(p) as _));
    let errors = read(child.stderr.take().map(|p| Box::new(p) as _));
    if let (Some(stdin), Some(script)) = (child.stdin.take(), script) {
        let _ = remote::send(stdin, script, None);
    }
    let mut stopped = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => return Err(Trouble::Final(e.to_string())),
        }
        let ending = {
            let inner = shared.lock();
            inner.running.get(&id).is_none_or(|r| r.ending.is_some())
        };
        if ending && !stopped {
            stopped = true;
            signal_group(pid, libc::SIGTERM);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    shared.guard.forget(pid);
    if stopped {
        return Err(Trouble::Final("stopped".into()));
    }
    let errors = errors.join().unwrap_or_default();
    if !status.success() {
        let text = String::from_utf8_lossy(&errors);
        let text = text.trim();
        let text = if text.is_empty() {
            status.to_string()
        } else {
            text.into()
        };
        // 255 is ssh's own; anything else is what the script or the program came to.
        return Err(match status.code() {
            Some(code) if code != 255 => Trouble::Final(text),
            _ => Trouble::Connection(text),
        });
    }
    Ok(out.join().unwrap_or_default())
}

fn on_host(
    shared: &Shared,
    id: i64,
    host: &x_hosts::Host,
    script: &str,
) -> Result<Vec<u8>, Trouble> {
    let shell = remote::shell(host, &shared.paths.ssh()).map_err(Trouble::Final)?;
    run(shared, id, shell, Some(script))
}

/// The program that copies: `$XCAL_XQ_XS`, the xs beside this xq or on `PATH`, else rsync.
fn copier() -> Result<OsString, String> {
    let given = std::env::var_os("XCAL_XQ_XS").filter(|p| !p.is_empty());
    let beside = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("xs"));
    let beside = beside.filter(|p| p.is_file()).map(OsString::from);
    let works = |program: &OsString| {
        let mut command = Command::new(program);
        command.arg("--version").stdin(Stdio::null());
        command.stdout(Stdio::null()).stderr(Stdio::null());
        command.status().is_ok_and(|status| status.success())
    };
    [given, beside, Some("xs".into()), Some("rsync".into())]
        .into_iter()
        .flatten()
        .find(works)
        .ok_or_else(|| "neither xs nor rsync runs here".into())
}

/// Copies `names`, which are relative to `from`, to `to`. One of the two is on `host`.
fn copy(
    shared: &Shared,
    id: i64,
    host: &x_hosts::Host,
    names: &[PathBuf],
    from: &std::ffi::OsStr,
    to: &std::ffi::OsStr,
) -> Result<(), Trouble> {
    if names.is_empty() {
        return Ok(());
    }
    let ssh = x_hosts::ssh::Ssh::for_host(&shared.paths.ssh(), host)
        .map_err(|e| Trouble::Final(e.to_string()))?;
    let list = shared.paths.log(id).with_extension("files");
    let mut text = Vec::new();
    for name in names {
        text.extend_from_slice(name.as_os_str().as_bytes());
        text.push(0);
    }
    logs::private_dir(&shared.paths.logs())
        .and_then(|()| std::fs::write(&list, text))
        .map_err(|e| Trouble::Final(format!("{}: {e}", list.display())))?;
    let mut command = Command::new(copier().map_err(Trouble::Final)?);
    let mut files_from = OsString::from("--files-from=");
    files_from.push(&list);
    command.args(["-a", "--from0"]).arg(files_from);
    command.arg("-e").arg(ssh.rsh_os()).arg("--");
    command.arg(from).arg(to);
    let copied = run(shared, id, command, None);
    let _ = std::fs::remove_file(&list);
    // Its exit codes for a lost connection are many, and it goes on where it was.
    copied.map(drop).map_err(|e| match e {
        Trouble::Connection(text) | Trouble::Final(text) => Trouble::Connection(text),
    })
}

/// The files under `path` (or `path` itself), relative to `base`. Links are taken as links.
fn walk(base: &Path, path: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let full = base.join(path);
    let failed = |e: io::Error| format!("{}: {e}", full.display());
    if !std::fs::symlink_metadata(&full).map_err(failed)?.is_dir() {
        out.push(path.into());
        return Ok(());
    }
    for entry in std::fs::read_dir(&full).map_err(failed)? {
        walk(base, &path.join(entry.map_err(failed)?.file_name()), out)?;
    }
    Ok(())
}

/// What the job reads: the files it was given, else those its command names.
fn inputs(job: &Job, files: &Files) -> Result<Vec<PathBuf>, String> {
    let base = folder(job);
    let given: Vec<PathBuf> = if files.send.is_empty() && !job.shell {
        let named = job.argv.iter().map(|word| {
            let path = Path::new(std::ffi::OsStr::from_bytes(word));
            path.strip_prefix(&base).unwrap_or(path).to_path_buf()
        });
        named
            .filter(|path| inside(path) && base.join(path).symlink_metadata().is_ok())
            .filter(|path| !files.bring.iter().any(|out| Path::new(out) == path))
            .collect()
    } else {
        files.send.iter().map(PathBuf::from).collect()
    };
    let mut all = Vec::new();
    for path in given {
        walk(&base, &path, &mut all)?;
    }
    all.sort();
    all.dedup();
    Ok(all)
}

/// `host:path/`, as xs and rsync take it.
fn there(host: &x_hosts::Host, folder: &[u8]) -> OsString {
    let mut place = OsString::from(host.ssh.clone().unwrap_or_default());
    place.push(":");
    place.push(std::ffi::OsStr::from_bytes(folder));
    place.push("/");
    place
}

/// Makes the job's folder on `host` and puts the files it reads there.
pub(super) fn send(
    shared: &Shared,
    job: &Job,
    files: &Files,
    host: &x_hosts::Host,
    key: &str,
) -> Result<(), Trouble> {
    let names = inputs(job, files).map_err(Trouble::Final)?;
    // The folders of what it writes are made too: most programs do not make them.
    let folders: Vec<&Path> = files
        .bring
        .iter()
        .filter_map(|out| Path::new(out).parent())
        .filter(|parent| !parent.as_os_str().is_empty())
        .collect();
    let mut base = folder(job).into_os_string();
    base.push("/");
    let answer = on_host(shared, job.id, host, &remote::make_folder(key, &folders))?;
    let Some(place) = answer.strip_suffix(b"\0") else {
        return Err(Trouble::Connection("it sent no folder".into()));
    };
    copy(shared, job.id, host, &names, &base, &there(host, place))?;
    let text = format!("[xq: {} file(s) sent to {}]\n", names.len(), host.name);
    note(shared, job.id, &text);
    Ok(())
}

/// Brings back what the job wrote.
pub(super) fn bring(
    shared: &Shared,
    job: &Job,
    files: &Files,
    host: &x_hosts::Host,
    key: &str,
) -> Result<(), Trouble> {
    let list = on_host(shared, job.id, host, &remote::written(key, files))?;
    let mut parts = list.split(|b| *b == 0).filter(|part| !part.is_empty());
    let Some(place) = parts.next() else {
        return Err(Trouble::Connection("it sent no list".into()));
    };
    let place = there(host, place);
    let mut names = Vec::new();
    for part in parts {
        let name = Path::new(std::ffi::OsStr::from_bytes(part));
        if !inside(name) {
            let text = format!("it named a file outside its folder: {}", name.display());
            return Err(Trouble::Final(text));
        }
        // Without the leading `./`.
        let normal = name.components().filter(|c| *c != Component::CurDir);
        names.push(normal.collect::<PathBuf>());
    }
    names.sort();
    names.dedup();
    let staging = incoming(job);
    let _ = std::fs::remove_dir_all(&staging);
    logs::private_dir(&staging)
        .map_err(|e| Trouble::Final(format!("{}: {e}", staging.display())))?;
    let mut to = staging.clone().into_os_string();
    to.push("/");
    let placed = copy(shared, job.id, host, &names, &place, &to)
        .and_then(|()| put(job, &staging, &names).map_err(Trouble::Final));
    let _ = std::fs::remove_dir_all(&staging);
    let kept = placed?;
    let count = names.len() - kept.len();
    let mut text = format!("[xq: {count} file(s) back from {}]\n", host.name);
    for (name, instead) in &kept {
        text += &format!(
            "[xq: {} changed here in the meantime; the job's is in {}]\n",
            name.display(),
            instead.display()
        );
    }
    note(shared, job.id, &text);
    if kept.is_empty() {
        return Ok(());
    }
    let text = format!("{} file(s) changed here in the meantime", kept.len());
    Err(Trouble::Final(text))
}

/// Moves what came into the job's folder. Returns the files that were left as they are, and where
/// the job's went instead.
fn put(job: &Job, staging: &Path, names: &[PathBuf]) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let base = folder(job);
    let real = staging.canonicalize().map_err(|e| e.to_string())?;
    // All of them are here, and really here, before the first one is moved.
    for name in names {
        let from = real.join(name);
        let failed = |e: io::Error| format!("{} did not come: {e}", name.display());
        std::fs::symlink_metadata(&from).map_err(failed)?;
        let parent = from.parent().unwrap_or(&real);
        if !parent.canonicalize().map_err(failed)?.starts_with(&real) {
            return Err(format!("{} is behind a link", name.display()));
        }
    }
    let began = job.started_ms.unwrap_or(0);
    let mut kept = Vec::new();
    for name in names {
        let (from, to) = (real.join(name), base.join(name));
        let failed = |e: io::Error| format!("{}: {e}", to.display());
        let new = std::fs::symlink_metadata(&from).map_err(failed)?;
        let mut target = to.clone();
        if let Ok(old) = std::fs::symlink_metadata(&to) {
            let same = old.is_file()
                && (old.len(), old.mtime(), old.mtime_nsec())
                    == (new.len(), new.mtime(), new.mtime_nsec());
            let changed = old.ctime() * 1000 + old.ctime_nsec() / 1_000_000 > began;
            // The same: it came before the daemon was started again.
            if (changed && !same) || old.is_dir() {
                target = beside(&to, job.id);
                kept.push((name.clone(), target.clone()));
            }
        } else if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(failed)?;
        }
        std::fs::rename(&from, &target).map_err(failed)?;
    }
    Ok(kept)
}

/// A name next to `path` that nothing has: `out.mp4.xq-12`.
fn beside(path: &Path, id: i64) -> PathBuf {
    let name = |n: u32| {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".xq-{id}"));
        if n > 0 {
            name.push(format!(".{n}"));
        }
        PathBuf::from(name)
    };
    let free = |path: &PathBuf| path.symlink_metadata().is_err();
    (0..).map(name).find(free).unwrap_or_else(|| name(0))
}
