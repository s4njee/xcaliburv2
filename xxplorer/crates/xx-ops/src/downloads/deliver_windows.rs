//! Gives a finished download its name (DL-04.4), without ever replacing a file. As on the other
//! systems, but Windows has one rename that refuses to replace on every kind of drive.
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::windows::shell::name_new;

/// Renames `staged`, whose folder is in the folder of `path`.
pub(super) fn rename(staged: &Path, path: &Path) -> io::Result<PathBuf> {
    name_new(staged, path)?;
    Ok(path.to_path_buf())
}

/// The hidden file a download is copied to first, beside where it goes.
fn copy_stage(path: &Path, id: u64) -> PathBuf {
    path.with_file_name(format!(".xxpart-download-{id}"))
}

/// Copies `staged` to `path`: under a hidden name first, so that it is never there in part.
/// `complete` gets the copy before it has its name, and `stop` is asked between blocks.
pub(super) fn copy(
    staged: &Path,
    path: &Path,
    id: u64,
    complete: &dyn Fn(&File),
    stop: &dyn Fn() -> bool,
) -> io::Result<PathBuf> {
    clean(path, id)?;
    if path.symlink_metadata().is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let hidden = copy_stage(path, id);
    let mut from = File::open(staged)?;
    let size = from.metadata()?.len();
    let mut to = File::create_new(&hidden)?;
    let result = (|| {
        let mut block = vec![0; 1 << 20];
        loop {
            if stop() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let n = from.read(&mut block)?;
            if n == 0 {
                break;
            }
            to.write_all(&block[..n])?;
        }
        complete(&to);
        to.sync_all()?;
        drop(to);
        if hidden.symlink_metadata()?.len() != size {
            return Err(io::Error::other("the copy is not complete"));
        }
        name_new(&hidden, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&hidden);
    }
    result?;
    Ok(path.to_path_buf())
}

/// Deletes what a copy to `path` that was cut off left there.
pub(super) fn clean(path: &Path, id: u64) -> io::Result<()> {
    match fs::remove_file(copy_stage(path, id)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
