//! A job's input (plan.md QA-7): `cat list.txt | xq ./process` saves the list with the job.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use x_term::exit;

use crate::paths::Paths;

/// Whether stdin was given to this command alone: a pipe or a file that the shell around it does
/// not read too. In `while read f; do xq gzip "$f"; done < list`, stdin is the loop's.
pub(crate) fn given() -> bool {
    let Ok(stdin) = std::io::stdin().as_fd().try_clone_to_owned() else {
        return false;
    };
    let Ok(meta) = File::from(stdin).metadata() else {
        return false;
    };
    let kind = meta.file_type();
    if !kind.is_fifo() && !kind.is_file() {
        return false;
    }
    let parent = std::os::unix::process::parent_id() as i32;
    match (identity(std::process::id() as i32), identity(parent)) {
        (Some(mine), Some(parents)) => mine != parents,
        // The parent has none: it is this command's.
        (Some(_), None) => parent > 1 && alive(parent),
        _ => false,
    }
}

fn alive(pid: i32) -> bool {
    // SAFETY: a plain system call; signal 0 sends nothing.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// What a process's stdin is, to compare with another's.
#[cfg(target_os = "linux")]
fn identity(pid: i32) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStringExt;
    let link = std::fs::read_link(format!("/proc/{pid}/fd/0")).ok()?;
    Some(link.into_os_string().into_vec())
}

#[cfg(target_os = "macos")]
fn identity(pid: i32) -> Option<Vec<u8>> {
    // From <sys/proc_info.h>, which the libc crate has only in part: the kind of question, the
    // size of its answer, and where in that the identity is.
    const VNODE: (i32, usize) = (1, 176);
    const PIPE: (i32, usize) = (6, 184);
    for ((what, size), identity) in [(PIPE, 160..176), (VNODE, 24..40)] {
        let mut answer = [0u8; 256];
        // SAFETY: the kernel writes at most `size` bytes into a buffer larger than that.
        let n =
            unsafe { libc::proc_pidfdinfo(pid, 0, what, answer.as_mut_ptr().cast(), size as i32) };
        if n == size as i32 {
            return Some([&[what as u8], &answer[identity]].concat());
        }
    }
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn identity(_: i32) -> Option<Vec<u8>> {
    None
}

fn failed(e: std::io::Error) -> (String, i32) {
    (format!("saving the job's input: {e}"), exit::IO_ERR)
}

/// A new file for an input, and the name it has among them.
fn new(paths: &Paths) -> Result<(String, File), (String, i32)> {
    crate::logs::private_dir(&paths.state).map_err(failed)?;
    crate::logs::private_dir(&paths.inputs()).map_err(failed)?;
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|e| failed(std::io::Error::other(e.to_string())))?;
    let name: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let path = paths.inputs().join(&name);
    let file = crate::logs::private_append(&path).map_err(failed)?;
    Ok((name, file))
}

/// Saves `bytes` as a job's input.
pub(crate) fn save_bytes(paths: &Paths, bytes: &[u8]) -> Result<String, (String, i32)> {
    let (name, mut file) = new(paths)?;
    if let Err(e) = file.write_all(bytes) {
        discard(paths, &name);
        return Err(failed(e));
    }
    Ok(name)
}

/// Saves stdin beside the ledger. Returns its name there, for the daemon to take over.
pub(crate) fn save(paths: &Paths) -> Result<String, (String, i32)> {
    let (name, mut file) = new(paths)?;
    // Someone may have left a pipe open by mistake: say what this waits for.
    let (arrived, first) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        if first.recv_timeout(Duration::from_secs(3)) == Err(mpsc::RecvTimeoutError::Timeout) {
            eprintln!("xq: reading the job's input from stdin (without one: < /dev/null)");
        }
    });
    let copied = (|| {
        let mut stdin = std::io::stdin().lock();
        let mut buffer = vec![0u8; 64 << 10];
        loop {
            match stdin.read(&mut buffer) {
                Ok(0) => return file.flush(),
                Ok(n) => {
                    let _ = arrived.send(());
                    file.write_all(&buffer[..n])?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    })();
    if let Err(e) = copied {
        discard(paths, &name);
        return Err(failed(e));
    }
    Ok(name)
}

pub(crate) fn discard(paths: &Paths, name: &str) {
    let _ = std::fs::remove_file(paths.inputs().join(name));
}

/// Only a name that [`save`] made.
pub(crate) fn valid(name: &str) -> bool {
    name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Where a job's saved input is: with its log, so that they go together.
pub(crate) fn of(log: &Path) -> std::path::PathBuf {
    log.with_extension("in")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pipe_is_told_from_another() {
        // Three `cat`s: two share a pipe, the third has one of its own.
        use std::process::{Command, Stdio};
        let spawn = |stdin: Stdio| {
            let mut cat = Command::new("cat");
            cat.stdin(stdin).stdout(Stdio::null()).spawn().unwrap()
        };
        let (reader, writer) = std::io::pipe().unwrap();
        let mut cats = [
            spawn(reader.try_clone().unwrap().into()),
            spawn(reader.into()),
            spawn(Stdio::piped()),
        ];
        let ids: Vec<_> = cats.iter().map(|c| identity(c.id() as i32)).collect();
        assert!(ids[0].is_some() && ids[2].is_some());
        assert_eq!(ids[0], ids[1]);
        assert_ne!(ids[0], ids[2]);
        drop(writer);
        for cat in &mut cats {
            let _ = cat.kill();
            let _ = cat.wait();
        }
    }
}
