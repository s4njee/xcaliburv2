//! Private last-frame thumbnails for pinned hosts.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::Result;
use xv_viewer::decode::Picture;

use crate::config::create_private_dir;
use crate::hosts::Hosts;

fn path(viewer: &Path, fingerprint: &str) -> Option<PathBuf> {
    (!fingerprint.is_empty() && fingerprint.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| viewer.join("thumbnails").join(format!("{fingerprint}.png")))
}

fn lock(directory: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(".lock"))?;
    file.lock()?;
    Ok(file)
}

pub fn saved(viewer: &Path, fingerprint: &str) -> Option<(PathBuf, u128)> {
    let path = path(viewer, fingerprint)?;
    let metadata = path.symlink_metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    let time = metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis();
    Some((path, time))
}

pub fn save(viewer: &Path, fingerprint: &str, picture: &Picture) -> Result<()> {
    let Some(path) = path(viewer, fingerprint) else {
        return Ok(());
    };
    let directory = path.parent().expect("thumbnail directory");
    create_private_dir(directory)?;
    let _guard = lock(directory)?;
    // A session may have been open when the user forgot its host.
    if !Hosts::load(viewer)
        .list()
        .iter()
        .any(|host| host.fingerprint == fingerprint)
    {
        return Ok(());
    }
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    xv_viewer::capture::write_thumbnail(staged.as_file_mut(), picture)?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    Ok(())
}

pub fn forget(viewer: &Path, fingerprint: &str) -> io::Result<()> {
    let Some(path) = path(viewer, fingerprint) else {
        return Ok(());
    };
    let directory = path.parent().expect("thumbnail directory");
    if !directory.exists() {
        return Ok(());
    }
    let _guard = lock(directory)?;
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
