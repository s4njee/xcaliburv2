//! Terminal frontend for extraction questions: conflicts, and limits against archive bombs.

use crate::progress;
use std::io::{self, Write};
use xc_core::Result;
use xc_core::job::Comparison;
use xc_core::questions::{Answer, Conflict, Resolution, Scope};

pub fn conflict(
    question: &Conflict,
    preview: &mut dyn FnMut() -> Result<Option<Comparison>>,
) -> Result<Answer> {
    let path = question.path.to_string_lossy().escape_debug().to_string();
    let age = match (question.existing.modified, question.incoming.modified) {
        (Some(old), Some(new)) if old > new => ", newer",
        (Some(old), Some(new)) if old < new => ", older",
        (Some(_), Some(_)) => ", same timestamp",
        _ => "",
    };
    let mut stderr = io::stderr().lock();
    loop {
        write!(
            stderr,
            "{path} exists ({}{age}). [o]verwrite [s]kip [r]ename [a]ll/[n]one [d]iff [q]uit: ",
            progress::amount(question.existing.size)
        )?;
        stderr.flush()?;
        let (resolution, scope) = match reply()?.as_deref() {
            Some(b"o" | b"overwrite") => (Resolution::Replace, Scope::Item),
            Some(b"s" | b"skip" | b"") => (Resolution::Skip, Scope::Item),
            Some(b"r" | b"rename") => {
                writeln!(
                    stderr,
                    "Keeping the incoming entry as {}",
                    question.keep_both_name.to_string_lossy().escape_debug()
                )?;
                (Resolution::KeepBoth, Scope::Item)
            }
            Some(b"a" | b"all") => (Resolution::Replace, Scope::Job),
            Some(b"n" | b"none") => (Resolution::Skip, Scope::Job),
            Some(b"q" | b"quit") | None => (Resolution::Cancel, Scope::Item),
            Some(b"d" | b"diff") => {
                // Don't hold the terminal lock while reading archive data;
                // a read can report progress through the same display.
                drop(stderr);
                let result = preview()?;
                stderr = io::stderr().lock();
                show_diff(&mut stderr, &path, result)?;
                continue;
            }
            _ => {
                writeln!(stderr, "Choose o, s, r, a, n, d, or q.")?;
                continue;
            }
        };
        return Ok(Answer::Conflict { resolution, scope });
    }
}

/// EXT-4, TRUST-2: ask before going past a limit against archive bombs. No is the default.
pub fn exceed_limit(path: &std::path::Path, message: &str) -> Result<bool> {
    let path = path.to_string_lossy().escape_debug().to_string();
    let mut stderr = io::stderr().lock();
    writeln!(stderr, "{path}: {}.", crate::listing::safe(message))?;
    writeln!(
        stderr,
        "This guards against archive bombs: archives made to fill the disk."
    )?;
    loop {
        write!(stderr, "Go on anyway, without this limit? [y/N] ")?;
        stderr.flush()?;
        return match reply()?.as_deref() {
            Some(b"y" | b"yes") => Ok(true),
            Some(b"n" | b"no" | b"") | None => Ok(false),
            _ => {
                writeln!(stderr, "Answer y or n.")?;
                continue;
            }
        };
    }
}

fn reply() -> Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        xc_core::check_interrupt()?;
        let mut input = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll and read receive valid storage for their counts.
        let status = unsafe { libc::poll(&mut input, 1, 100) };
        if status < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        if status == 0 {
            continue;
        }
        let mut byte = 0u8;
        let count = unsafe { libc::read(libc::STDIN_FILENO, (&mut byte as *mut u8).cast(), 1) };
        if count == 0 {
            return Ok(None);
        }
        if count < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        if byte == b'\n' {
            if line.len() > 128 {
                return Ok(Some(b"invalid".to_vec()));
            }
            if !line.is_ascii() {
                return Ok(Some(b"invalid".to_vec()));
            }
            let answer = String::from_utf8_lossy(&line);
            return Ok(Some(answer.trim().to_ascii_lowercase().into_bytes()));
        }
        if line.len() <= 128 {
            line.push(byte);
        }
    }
}

fn show_diff(out: &mut dyn Write, path: &str, pair: Option<Comparison>) -> io::Result<()> {
    let text = pair.as_ref().and_then(|(a, b)| {
        if a.contains(&0) || b.contains(&0) {
            return None;
        }
        Some((std::str::from_utf8(a).ok()?, std::str::from_utf8(b).ok()?))
    });
    let Some((old, new)) = text else {
        return writeln!(
            out,
            "Diff needs two readable UTF-8 files of at most 64 KiB each."
        );
    };
    if old == new {
        return writeln!(out, "The files are identical.");
    }
    let old: Vec<_> = old.split_inclusive('\n').collect();
    let new: Vec<_> = new.split_inclusive('\n').collect();
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    writeln!(
        out,
        "--- existing/{path}\n+++ archive/{path}\n@@ line {} @@",
        start + 1
    )?;
    for (mark, lines) in [
        ('-', &old[start..old.len() - end]),
        ('+', &new[start..new.len() - end]),
    ] {
        for line in lines.iter().take(20) {
            let line = line.strip_suffix('\n').unwrap_or(line);
            let short: String = line
                .chars()
                .take(200)
                .flat_map(char::escape_debug)
                .collect();
            writeln!(
                out,
                "{mark}{short}{}",
                if line.chars().count() > 200 {
                    "..."
                } else {
                    ""
                }
            )?;
        }
        if lines.len() > 20 {
            writeln!(out, "... {} more {mark} lines", lines.len() - 20)?;
        }
    }
    Ok(())
}
