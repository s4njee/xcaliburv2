//! What stands in the way of an operation, for its message: a program (WIN-O07), or a drive or
//! share that is gone (WIN-CI02).

use std::path::{Component, Path, Prefix};
use std::time::{Duration, Instant};

use xx_winapi::errors::FileFailure;

/// For one run over many items: looking takes time, and the first answers say enough.
pub(super) struct Blame {
    left: Duration,
}

impl Default for Blame {
    fn default() -> Self {
        Self {
            left: Duration::from_secs(3),
        }
    }
}

impl Blame {
    /// `error`, which came of working with `paths`, with the programs that have those open if that
    /// can be why, or with the drive that isn't there any more.
    pub fn name(&mut self, error: anyhow::Error, paths: &[&Path]) -> anyhow::Error {
        if let Some(gone) = gone(&error, paths) {
            return error.context(gone);
        }
        let code = (error.chain())
            .find_map(|cause| cause.downcast_ref::<std::io::Error>()?.raw_os_error())
            .map(FileFailure::from_win32);
        let folder = |path: &Path| path.symlink_metadata().is_ok_and(|meta| meta.is_dir());
        let possible = match code {
            Some(code) if code.is_lock() => true,
            // What Windows says of a folder with something open in it.
            Some(FileFailure::AccessDenied) => paths.iter().any(|path| folder(path)),
            _ => false,
        };
        if !possible {
            return error;
        }
        for path in paths {
            if self.left.is_zero() {
                break;
            }
            let start = Instant::now();
            let programs = xx_winapi::eject::holders(&[path.to_path_buf()], self.left);
            self.left = self.left.saturating_sub(start.elapsed());
            if programs.is_empty() {
                continue;
            }
            let what = format!(
                "{}“{}” is open in {}",
                if folder(path) { "Something in " } else { "" },
                path.file_name().unwrap_or(path.as_os_str()).display(),
                list(programs.into_iter().map(|(_, name)| name).collect())
            );
            return error.context(what);
        }
        error
    }
}

/// Windows says "path not found" of everything on a drive that was unplugged.
fn gone(error: &anyhow::Error, paths: &[&Path]) -> Option<String> {
    // Not found, no such drive or device, not ready, or gone since.
    const DRIVE: [i32; 10] = [2, 3, 15, 21, 31, 55, 433, 1006, 1167, 1617];
    // The server or its share doesn't answer.
    const SHARE: [i32; 9] = [53, 59, 64, 67, 121, 1231, 1232, 1236, 1256];
    let code =
        (error.chain()).find_map(|cause| cause.downcast_ref::<std::io::Error>()?.raw_os_error())?;
    paths.iter().find_map(|path| {
        let Component::Prefix(prefix) = path.components().next()? else {
            return None;
        };
        match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                let letter = char::from(letter);
                let gone = (DRIVE.contains(&code) || SHARE.contains(&code))
                    && std::fs::metadata(format!("{letter}:\\")).is_err();
                gone.then(|| format!("The drive {letter}: isn't connected"))
            }
            Prefix::UNC(server, _) | Prefix::VerbatimUNC(server, _) => SHARE
                .contains(&code)
                .then(|| format!("“{}” doesn't answer", server.display())),
            _ => None,
        }
    })
}

fn list(mut names: Vec<String>) -> String {
    names.sort();
    names.dedup();
    let more = names.len().saturating_sub(3);
    names.truncate(3);
    if more > 0 {
        names.push(format!("{more} more"));
    }
    match names.pop() {
        Some(last) if !names.is_empty() => format!("{} and {last}", names.join(", ")),
        last => last.unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_listed_once_and_not_too_many() {
        let of = |names: &str| list(names.split(' ').map(str::to_owned).collect());
        assert_eq!(of("a.exe"), "a.exe");
        assert_eq!(of("b a b"), "a and b");
        assert_eq!(of("e d c b a"), "a, b, c and 2 more");
    }

    #[test]
    fn a_drive_that_is_gone_is_named() {
        let letters = xx_winapi::volumes::letters();
        let free = ('D'..='Z').find(|&at| letters & (1 << (at as u32 - 'A' as u32)) == 0);
        let lost = format!("{}:\\folder", free.unwrap());
        let named = |code, path: &str| {
            let error = anyhow::Error::new(std::io::Error::from_raw_os_error(code));
            let here = std::env::temp_dir();
            let named = Blame::default().name(error, &[&here, Path::new(path)]);
            named.to_string()
        };
        let expected = format!("The drive {}: isn't connected", free.unwrap());
        for code in [3, 21] {
            assert_eq!(named(code, &lost), expected);
        }
        // A full disk isn't a missing one.
        assert_ne!(named(112, &lost), expected);
        assert_eq!(named(64, r"\\nas\media\a"), "“nas” doesn't answer");
    }

    #[test]
    fn other_errors_stay_as_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let error = |code| anyhow::Error::new(std::io::Error::from_raw_os_error(code));
        for code in [2, 32, 5] {
            let named = Blame::default().name(error(code), &[dir.path()]);
            assert_eq!(named.to_string(), error(code).to_string());
        }
    }
}
