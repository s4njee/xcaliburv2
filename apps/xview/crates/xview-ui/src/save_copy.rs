use std::{
    fs, io,
    path::{Path, PathBuf},
};

use gpui::{AsyncWindowContext, PromptLevel};

pub async fn save(
    source: &Path,
    suffix: &str,
    cx: &mut AsyncWindowContext,
    write: impl FnOnce(&mut fs::File) -> io::Result<()> + Send + 'static,
) -> Result<Option<PathBuf>, String> {
    save_from_sources(std::slice::from_ref(&source.to_owned()), suffix, cx, write).await
}

pub async fn save_from_sources(
    sources: &[PathBuf],
    suffix: &str,
    cx: &mut AsyncWindowContext,
    write: impl FnOnce(&mut fs::File) -> io::Result<()> + Send + 'static,
) -> Result<Option<PathBuf>, String> {
    let source = sources.first().ok_or("There is no source for this copy")?;
    let directory = source.parent().ok_or("Choose a folder for the copy")?;
    let stem = source
        .file_stem()
        .unwrap_or(source.as_os_str())
        .to_string_lossy();
    let suggested = format!("{stem} copy.{suffix}");
    let choose = cx
        .update(|_, cx| cx.prompt_for_new_path(directory, Some(&suggested)))
        .map_err(|error| error.to_string())?;
    let Some(path) = choose
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    let path = if path.extension().is_none() {
        path.with_extension(suffix)
    } else {
        path
    };
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(suffix))
    {
        return Err(format!("Choose a .{suffix} filename"));
    }
    let sources = sources.to_vec();
    let destination = path.clone();
    let expected = cx
        .background_executor()
        .spawn(async move { target(&sources, &destination) })
        .await
        .map_err(|error| error.to_string())?;
    if expected.is_some() {
        let message = format!(
            "Replace {}?",
            path.file_name().unwrap_or_default().to_string_lossy()
        );
        let prompt = cx
            .update(|window, cx| {
                window.prompt(
                    PromptLevel::Warning,
                    &message,
                    Some("The previous contents will be replaced by this copy."),
                    &["Cancel", "Replace"],
                    cx,
                )
            })
            .map_err(|error| error.to_string())?;
        if prompt.await.ok() != Some(1) {
            return Ok(None);
        }
    }
    let destination = path.clone();
    cx.background_executor()
        .spawn(async move { commit(&destination, expected, write) })
        .await
        .map_err(|error| error.to_string())?;
    Ok(Some(path))
}

#[derive(PartialEq)]
struct Revision([u64; 7]);

fn revision(metadata: &fs::Metadata) -> Revision {
    use std::os::unix::fs::MetadataExt;

    Revision([
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime() as u64,
        metadata.mtime_nsec() as u64,
        metadata.ctime() as u64,
        metadata.ctime_nsec() as u64,
    ])
}

fn target(sources: &[PathBuf], path: &Path) -> io::Result<Option<Revision>> {
    let expected = target_revision(path)?;
    if sources.iter().any(|source| {
        source == path
            || expected.as_ref().is_some_and(|r| {
                fs::metadata(source).is_ok_and(|meta| revision(&meta).0[..2] == r.0[..2])
            })
    }) {
        return Err(io::Error::other("Choose a different path for the copy"));
    }
    Ok(expected)
}

fn target_revision(path: &Path) -> io::Result<Option<Revision>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(revision(&meta))),
        Ok(_) => Err(io::Error::other("Choose a regular file for the copy")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn commit(
    path: &Path,
    expected: Option<Revision>,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or(io::Error::other("Choose a folder for the copy"))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    write(temp.as_file_mut())?;
    temp.as_file().sync_all()?;
    if let Some(expected) = expected {
        if target_revision(path)? != Some(expected) {
            return Err(io::Error::other(
                "The destination changed. Choose the save location again.",
            ));
        }
        temp.persist(path)?;
    } else {
        temp.persist_noclobber(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn export_failure_and_late_destination_changes_preserve_existing_files() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source.pdf");
        let copy = folder.path().join("copy.pdf");
        fs::write(&source, b"source").unwrap();
        fs::write(&copy, b"old").unwrap();
        let sources = std::slice::from_ref(&source);
        assert!(target(sources, &source).is_err());
        assert!(
            commit(&copy, target(sources, &copy).unwrap(), |file| {
                file.write_all(b"unfinished")?;
                Err(io::Error::other("export failed"))
            })
            .is_err()
        );
        assert_eq!(fs::read(&copy).unwrap(), b"old");
        let previous = target(sources, &copy).unwrap();
        fs::write(&copy, b"changed").unwrap();
        assert!(commit(&copy, previous, |file| file.write_all(b"new")).is_err());
        assert_eq!(fs::read(copy).unwrap(), b"changed");
        assert_eq!(fs::read(source).unwrap(), b"source");
    }
}
