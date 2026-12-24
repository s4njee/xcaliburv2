//! The old file makes room for a new one (backlog.md G22.2). It is moved, never deleted, and only
//! while it still is what xdis2 published.

use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use xdis_core::SourceId;
use xdis_pipeline::{files, probe::source_id};
use xdis_store::Replaced;

/// An old file that was compared with its receipt.
#[derive(Clone, Debug)]
pub struct Old {
    replaced: Replaced,
    /// The file as it was then, so that it need not be read again.
    id: SourceId,
}

/// Reads the file at `target`. It must be what `replaced` says.
pub fn check(target: &Path, replaced: &Replaced, wanted: &dyn Fn() -> bool) -> Result<Old> {
    let changed = || {
        format!(
            "{} is no longer the file that job {} published; it stays",
            target.display(),
            replaced.job
        )
    };
    let meta = std::fs::symlink_metadata(target)?;
    ensure!(meta.is_file() && meta.len() == replaced.size, changed());
    let (_, hash) = files::hash_file_while(target, wanted)?;
    ensure!(hash == replaced.xxh3, changed());
    Ok(Old {
        replaced: replaced.clone(),
        id: source_id(&meta),
    })
}

/// Moves the old file away and returns where it is now. If it is gone already, there is nothing
/// to do.
pub fn put_away(target: &Path, old: &Old) -> Result<Option<PathBuf>> {
    let meta = match std::fs::symlink_metadata(target) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        source_id(&meta) == old.id,
        "{} changed while the new file was made; it stays",
        target.display()
    );
    let Some(folder) = &old.replaced.keep else {
        return match trash(target) {
            Ok(there) => Ok(Some(there)),
            // Many network disks have none. The encode took hours, so it does not fail for that.
            Err(error) if target.symlink_metadata().is_ok() => {
                let folder = target.parent().context("the output has no folder")?;
                let there = move_into(target, folder, &old.replaced)?;
                eprintln!(
                    "xdis2: the trash did not take {}: {error:#}; it is {} now",
                    target.display(),
                    there.display()
                );
                Ok(Some(there))
            }
            Err(error) => Err(error),
        };
    };
    move_into(target, folder, &old.replaced).map(Some)
}

fn trash(target: &Path) -> Result<PathBuf> {
    let env = |name: &str| std::env::var_os(name);
    let data = x_config::data_home_in(&env).context("there is no home folder")?;
    xx_ops::Trash::system(&data).put(target)
}

/// Moves a file to the first free name in `folder`, which may be on another disk.
fn move_into(file: &Path, folder: &Path, old: &Replaced) -> Result<PathBuf> {
    std::fs::create_dir_all(folder).with_context(|| folder.display().to_string())?;
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let ending = file
        .extension()
        .map(|ending| format!(".{}", ending.to_string_lossy()))
        .unwrap_or_default();
    let same = file.parent() == Some(folder);
    for number in 0..1000 {
        let there = folder.join(match number {
            0 if same => format!("{stem}.replaced{ending}"),
            0 => format!("{stem}{ending}"),
            n if same => format!("{stem}.replaced.{n}{ending}"),
            n => format!("{stem}.{n}{ending}"),
        });
        match link_or_copy(file, &there, old) {
            Ok(()) => {
                files::remove_durably(file)?;
                return Ok(there);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                // A crash between the copy and the removal left this one.
                let known = std::fs::symlink_metadata(&there)
                    .is_ok_and(|meta| meta.is_file() && meta.len() == old.size)
                    && files::hash_file(&there).is_ok_and(|(_, hash)| hash == old.xxh3);
                if known {
                    files::remove_durably(file)?;
                    return Ok(there);
                }
            }
            Err(error) => return Err(error).with_context(|| there.display().to_string()),
        }
    }
    bail!("{} has too many files of this name", folder.display())
}

fn link_or_copy(file: &Path, there: &Path, old: &Replaced) -> io::Result<()> {
    match files::link_no_replace(file, there) {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::CrossesDevices
                    | io::ErrorKind::Unsupported
                    | io::ErrorKind::PermissionDenied
            ) =>
        {
            if there.symlink_metadata().is_ok() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let part = files::part_path(there);
            files::remove_durably(&part)?;
            let copied = files::copy_checked(file, &part, old.size, &old.xxh3)
                .and_then(|()| files::rename_no_replace(&part, there));
            if copied.is_err() {
                let _ = files::remove_durably(&part);
            }
            copied
        }
        linked => linked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old(file: &Path, keep: &Path) -> Replaced {
        let (size, xxh3) = files::hash_file(file).unwrap();
        Replaced {
            job: 1,
            size,
            xxh3,
            keep: Some(keep.to_owned()),
        }
    }

    #[test]
    fn an_old_file_moves_only_while_it_is_the_published_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.av1.mkv");
        let keep = dir.path().join("old");
        std::fs::write(&file, "first").unwrap();
        let replaced = old(&file, &keep);
        let checked = check(&file, &replaced, &|| true).unwrap();
        // Written again since.
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, "other").unwrap();
        assert!(put_away(&file, &checked).is_err());
        assert!(check(&file, &replaced, &|| true).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "other");

        std::fs::write(&file, "first").unwrap();
        let checked = check(&file, &replaced, &|| true).unwrap();
        std::fs::create_dir(&keep).unwrap();
        std::fs::write(keep.join("a.av1.mkv"), "someone else's").unwrap();
        let there = put_away(&file, &checked).unwrap().unwrap();
        assert_eq!(there, keep.join("a.av1.1.mkv"));
        assert_eq!(std::fs::read_to_string(there).unwrap(), "first");
        assert!(!file.exists());
        assert_eq!(put_away(&file, &checked).unwrap(), None);
    }

    #[test]
    fn a_move_that_was_interrupted_does_not_make_a_second_copy() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mkv");
        let keep = dir.path().join("old");
        std::fs::create_dir(&keep).unwrap();
        std::fs::write(&file, "first").unwrap();
        std::fs::write(keep.join("a.mkv"), "first").unwrap();
        let checked = check(&file, &old(&file, &keep), &|| true).unwrap();
        assert_eq!(put_away(&file, &checked).unwrap(), Some(keep.join("a.mkv")));
        assert_eq!(std::fs::read_dir(&keep).unwrap().count(), 1);
    }
}
