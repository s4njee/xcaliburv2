//! Which programs stand in the way of an operation, for its message (WIN-O07).

use std::path::Path;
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
    /// can be why.
    pub fn name(&mut self, error: anyhow::Error, paths: &[&Path]) -> anyhow::Error {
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
    fn other_errors_stay_as_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let error = |code| anyhow::Error::new(std::io::Error::from_raw_os_error(code));
        for code in [2, 32, 5] {
            let named = Blame::default().name(error(code), &[dir.path()]);
            assert_eq!(named.to_string(), error(code).to_string());
        }
    }
}
