//! Reading a new archive back before it gets its name (VER-2).

use crate::archive;
use crate::entry::Kind;
use crate::error::{Context, Error, Result};
use crate::progress::{Phase, Progress};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};

/// What an archive should have. Nothing is collected unless it is to be checked.
pub(super) struct Expected {
    wanted: bool,
    digest: Option<blake3::Hash>,
    /// How many members have a name, and the size of the last file with it.
    members: HashMap<PathBuf, (u64, Option<u64>)>,
}

impl Expected {
    pub(super) fn new(wanted: bool) -> Self {
        Self {
            wanted,
            digest: None,
            members: HashMap::new(),
        }
    }

    pub(super) fn member(&mut self, path: &Path, kind: &Kind, size: u64) {
        if self.wanted {
            let (count, last) = self.members.entry(path.to_owned()).or_default();
            *count += 1;
            *last = matches!(kind, Kind::File).then_some(size);
        }
    }

    /// Write to `output`, and remember what was written.
    pub(super) fn write(
        &mut self,
        output: &mut dyn Write,
        write: impl FnOnce(&mut Self, &mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        if !self.wanted {
            return write(self, output);
        }
        let mut hashing = Hashing {
            output,
            digest: blake3::Hasher::new(),
        };
        write(self, &mut hashing)?;
        self.digest = Some(hashing.digest.finalize());
        Ok(())
    }

    /// Check that `file`, which will be `path`, has the bytes that were written, and that they decode to
    /// the members that should be there.
    pub(super) fn check(&mut self, path: &Path, file: &File, progress: &Progress) -> Result<()> {
        if !self.wanted {
            return Ok(());
        }
        progress.phase(Phase::Verifying);
        self.compare(path, file)
            .map_err(|error| error.in_archive(path))
            .context("checking the new archive")
    }

    fn compare(&mut self, path: &Path, file: &File) -> Result<()> {
        let mut file = file.try_clone()?;
        file.rewind()?;
        let mut digest = blake3::Hasher::new();
        crate::copy(&mut file, &mut digest)?;
        if Some(digest.finalize()) != self.digest {
            return Err(Error::corrupt(
                "the disk doesn't have what was written to it",
            ));
        }
        file.rewind()?;
        let quiet = Progress::default();
        let members = &mut self.members;
        archive::visit_integrity(
            path,
            Some(file),
            &quiet,
            false,
            |_| true,
            |entry, data| {
                let mut data: &mut dyn Read = data;
                let size = crate::copy(&mut data, &mut io::sink())?;
                // A name that is not Unicode can come back in another form from a ZIP.
                if let Some((count, expected)) = members.get_mut(&entry.path) {
                    *count = count.saturating_sub(1);
                    let expected = expected.filter(|_| *count == 0);
                    if matches!(entry.kind, Kind::File)
                        && (size != entry.size || expected.is_some_and(|expected| size != expected))
                    {
                        return Err(Error::corrupt("the member has another size than its file")
                            .at_member(&entry.path));
                    }
                }
                Ok(())
            },
        )?;
        let missing = members
            .iter()
            .filter(|(path, (count, _))| *count > 0 && path.to_str().is_some())
            .map(|(path, _)| path)
            .min();
        match missing {
            Some(path) => Err(Error::corrupt("the member is missing").at_member(path)),
            None => Ok(()),
        }
    }
}

struct Hashing<'a> {
    output: &'a mut dyn Write,
    digest: blake3::Hasher,
}

impl Write for Hashing<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.output.write(bytes)?;
        self.digest.update(&bytes[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

#[cfg(test)]
mod tests {
    use crate::ErrorKind;
    use crate::archive::Format;
    use crate::codec::Filter;
    use crate::job::{CheckedEdit, CreateMapped, Edit, Request, SourceMapping, run};
    use crate::progress::Progress;
    use std::fs;
    use std::io::{Read, Seek, SeekFrom, Write};

    #[test]
    fn a_write_that_goes_wrong_is_found_and_publishes_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("a"), "contents").unwrap();
        fs::hard_link(source.join("a"), source.join("b")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("a", source.join("link")).unwrap();
        #[cfg(windows)]
        fs::write(source.join("link"), "contents").unwrap();
        let mut formats = vec![Format::Tar(Filter::None), Format::Tar(Filter::Zstd)];
        if cfg!(feature = "libarchive") {
            formats.extend([Format::Zip, Format::SevenZip]);
        }
        for format in formats {
            let archive = folder.path().join("archive");
            let mut create = CreateMapped {
                archive: archive.clone(),
                sources: vec![SourceMapping {
                    source: source.clone(),
                    member: "source".into(),
                }],
                excludes: vec![],
                follow_symlinks: false,
                one_file_system: false,
                encoding: Default::default(),
                overwrite: Default::default(),
            };
            create.encoding.format = Some(format);
            create.encoding.verify = true;
            let create = Request::CreateMapped(create);
            let go = |request: &Request| run(request, None, &Progress::default());
            let fault = || {
                crate::STAGED_FAULT.set(Some(|mut file| {
                    let at = file.metadata().unwrap().len() / 2;
                    let position = file.stream_position().unwrap();
                    let mut byte = [0];
                    file.seek(SeekFrom::Start(at)).unwrap();
                    file.read_exact(&mut byte).unwrap();
                    file.seek(SeekFrom::Start(at)).unwrap();
                    file.write_all(&[byte[0] ^ 1]).unwrap();
                    file.seek(SeekFrom::Start(position)).unwrap();
                }));
            };

            fault();
            let error = go(&create).unwrap_err();
            assert!(
                matches!(error.kind(), ErrorKind::Corrupt { .. }),
                "{error:#}"
            );
            assert!(!archive.exists());
            go(&create).unwrap();

            let before = fs::read(&archive).unwrap();
            let index = crate::browse::ArchiveIndex::open(&archive).unwrap();
            let edit = Request::CheckedEdit(
                CheckedEdit::new(
                    &index,
                    Edit {
                        archive: archive.clone(),
                        add: vec![],
                        add_as: vec![],
                        remove: vec!["source/link".into()],
                        rename: vec![],
                        comment: None,
                        verify: true,
                    },
                )
                .unwrap(),
            );
            drop(index);
            fault();
            assert!(go(&edit).is_err(), "{format:?}");
            assert_eq!(fs::read(&archive).unwrap(), before);
            let cancel = crate::cancel::CancelToken::new();
            crate::STAGED_FAULT.set(Some(|_| crate::cancel::current().unwrap().cancel()));
            let error = crate::cancel::scope(&cancel, || go(&edit)).unwrap_err();
            assert!(error.is_cancelled(), "{format:?}: {error:#}");
            assert_eq!(fs::read(&archive).unwrap(), before);
            go(&edit).unwrap();
            assert_ne!(fs::read(&archive).unwrap(), before);
            fs::remove_file(&archive).unwrap();
        }
    }
}
