//! Publish a new numbered set with the same rollback journal used by extraction.

use super::transaction::Transaction;
use crate::browse::volumes::{piece_name, piece_number};
use crate::error::Context;
use crate::{Error, ErrorKind, Result, parent_of};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::num::NonZeroU64;
use std::path::Path;

const MAX_VOLUMES: u64 = 9_999;

#[cfg(test)]
thread_local! {
    static AFTER_PUBLISH: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}

fn conflict(path: &Path) -> Error {
    Error::new(
        ErrorKind::Conflict,
        format!("{} already exists", path.display()),
    )
}

/// Match the reader's ASCII case-insensitive grouping, including extra trailing
/// parts and alternate widths such as .0001. Keep the individual names intact.
fn check_set(whole: &Path, expected: u64) -> Result<()> {
    match fs::symlink_metadata(whole) {
        Ok(_) => return Err(conflict(whole)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(Error::io(error, "checking", whole)),
    }
    let base = whole
        .file_name()
        .expect("a named archive")
        .to_ascii_lowercase();
    let parent = parent_of(whole);
    let mut present = 0;
    for entry in fs::read_dir(parent).with_context(|| format!("checking {}", parent.display()))? {
        crate::check_interrupt()?;
        let name = entry?.file_name();
        let Some(n) = piece_number(&base, &name.to_ascii_lowercase()) else {
            continue;
        };
        if n > expected || piece_name(whole, n).file_name() != Some(name.as_os_str()) {
            return Err(conflict(&parent.join(name)));
        }
        present += 1;
    }
    if present != expected {
        return Err(Error::source_changed(
            "a new archive volume disappeared during publication",
        ));
    }
    Ok(())
}

pub(crate) fn prepare(whole: &Path) -> Result<()> {
    Transaction::recover_idle(parent_of(whole))?;
    check_set(whole, 0)
}

pub(crate) fn publish(archive: &mut File, whole: &Path, size: NonZeroU64) -> Result<u64> {
    let size = size.get();
    let len = archive.metadata()?.len();
    let count = len.div_ceil(size).max(1);
    if count > MAX_VOLUMES {
        return Err(Error::invalid_request(format!(
            "the archive would need {count} volumes. Choose a larger size to stay within {MAX_VOLUMES} parts."
        )));
    }
    let destination = parent_of(whole);
    let mut transaction = Transaction::begin_shared(destination)?.ok_or_else(|| {
        Error::unsupported_format(format!(
            "{} does not support the recovery journal required to create split archives",
            destination.display()
        ))
    })?;
    let result = (|| {
        check_set(whole, 0)?;
        let mut pending = Vec::new();
        // Cut from the end so the verified archive can give back space as we stage each part.
        for n in (1..=count).rev() {
            let start = (n - 1) * size;
            let (slot, mut part) = transaction.stage_file(0o666)?;
            archive.seek(SeekFrom::Start(start))?;
            if crate::copy(&mut (&mut *archive).take(size), &mut part)? != size.min(len - start) {
                return Err(Error::source_changed(
                    "the staged archive changed while splitting",
                ));
            }
            part.sync_all()?;
            archive.set_len(start)?;
            pending.push((slot, n));
        }
        check_set(whole, 0)?;
        // The first part signals that the set can be opened.
        for (slot, n) in pending {
            crate::check_interrupt()?;
            let path = piece_name(whole, n);
            transaction.publish_file(&slot, Path::new(path.file_name().expect("a volume name")))?;
            #[cfg(test)]
            if let Some(fault) = AFTER_PUBLISH.take() {
                fault(whole);
            }
        }
        check_set(whole, count)?;
        transaction.commit()
    })();
    if let Err(error) = result {
        transaction.abort().with_context(|| {
            format!(
                "rolling back split archive {} after {error}",
                whole.display()
            )
        })?;
        return Err(error);
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_late_volume_collision_rolls_back_the_published_parts() -> Result<()> {
        let root = tempfile::tempdir()?;
        let whole = root.path().canonicalize()?.join("archive.zip");
        let mut archive = crate::stage_output(&whole, None)?;
        archive.write_all(b"one two three")?;
        AFTER_PUBLISH.set(Some(|name| {
            assert!(piece_name(name, 3).exists());
            fs::write(piece_name(name, 1), b"another writer").unwrap();
        }));
        let err = publish(archive.as_file_mut(), &whole, NonZeroU64::new(5).unwrap());
        assert!(err.is_err());
        assert_eq!(fs::read(piece_name(&whole, 1))?, b"another writer");
        assert!(!piece_name(&whole, 2).exists());
        assert!(!piece_name(&whole, 3).exists());
        Ok(())
    }
}
