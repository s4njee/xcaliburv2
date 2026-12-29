//! Single-file compression streams, distinct from compressed TAR containers.

use std::{
    ffi::{OsStr, OsString},
    fs::OpenOptions,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use xc_core::{
    Error,
    archive::Format,
    codec::Filter,
    job::{Decompress, Request},
};

use crate::{archive_output, browse::ArchiveSession, filesystem, native_path};

#[derive(Clone)]
pub enum OpenedSource {
    Archive(Arc<ArchiveSession>),
    Stream(CompressedStream),
}

impl OpenedSource {
    pub fn path(&self) -> &Path {
        match self {
            Self::Archive(session) => &session.info.path,
            Self::Stream(stream) => &stream.path,
        }
    }

    pub fn archive(&self) -> Option<&ArchiveSession> {
        match self {
            Self::Archive(session) => Some(session),
            Self::Stream(_) => None,
        }
    }
    /// Give xc's archive index priority even when the filename ends in `.gz`
    /// rather than `.tar.gz`. Do not reinterpret a damaged named container.
    pub fn open(path: &Path) -> xc_core::Result<Self> {
        Self::open_with_archive_path(path, path)
    }

    /// Browser tabs deduplicate archive aliases by canonical path. Streams
    /// still use the selected spelling to choose their output name.
    pub fn open_with_archive_path(path: &Path, archive_path: &Path) -> xc_core::Result<Self> {
        match ArchiveSession::open(archive_path) {
            // xc also accepts a zero-byte decoded stream as a zero-entry TAR.
            // With a bare codec suffix it should decompress to an empty file.
            Ok(session) if session.info.entries == 0 => {
                Ok(CompressedStream::probe(path, true)?
                    .map_or(Self::Archive(session), Self::Stream))
            }
            Ok(session) => Ok(Self::Archive(session)),
            // xc-core reports a compressed stream with no tar inside (an empty one included) as
            // NotAnArchive; older xc-core said Corrupt, or opened an empty one as an empty tar.
            // Either way it may be a bare stream; anything else keeps xc's error.
            Err(error)
                if matches!(
                    error.kind(),
                    xc_core::ErrorKind::Corrupt { .. } | xc_core::ErrorKind::NotAnArchive
                ) =>
            {
                CompressedStream::probe(path, false)?
                    .map(Self::Stream)
                    .ok_or(error)
            }
            Err(error) => Err(error),
        }
    }
}

#[derive(Clone, Debug)]
pub struct CompressedStream {
    pub path: PathBuf,
    pub filter: Filter,
    pub packed_size: u64,
    output_name: OsString,
}

impl CompressedStream {
    fn probe(path: &Path, empty_only: bool) -> xc_core::Result<Option<Self>> {
        if Format::from_path(path).is_some() {
            return Ok(None);
        }
        let Some(expected) = Filter::from_suffix(path) else {
            return Ok(None);
        };
        let input = filesystem::nonblocking(OpenOptions::new().read(true)).open(path)?;
        let meta = input.metadata()?;
        if !meta.is_file() {
            return Ok(None);
        }
        let (prefix, input) = xc_core::probe(input)?;
        let filter = Filter::detect(&prefix);
        if filter != expected {
            return Ok(None);
        }
        filter.check_available()?;
        if empty_only && filter.reader(input)?.read(&mut [0])? != 0 {
            return Ok(None);
        }
        let name = path.file_name().unwrap_or(OsStr::new("output"));
        let bytes = name.as_encoded_bytes();
        let output_name = match bytes.iter().rposition(|byte| *byte == b'.') {
            Some(i) if i > 0 && !matches!(&bytes[..i], b"." | b"..") => {
                native_path::prefix(name, i).to_owned()
            }
            _ => {
                let mut output = name.to_owned();
                output.push(".out");
                output
            }
        };
        Ok(Some(Self {
            path: path.to_path_buf(),
            filter,
            packed_size: meta.len(),
            output_name,
        }))
    }

    pub fn output_in(&self, directory: &Path) -> PathBuf {
        directory.join(&self.output_name)
    }

    pub fn request(&self, output: PathBuf, overwrite: bool) -> xc_core::Result<Request> {
        if output.file_name().is_none() || output == Path::new("-") {
            return Err(Error::invalid_request("Choose an output file."));
        }
        // Atomically replacing a hardlink or a symlink is technically safe,
        // but don't prompt users to overwrite any alias of the source.
        self.output_exists(&output)?;
        Ok(Request::Decompress(Decompress {
            input: self.path.clone(),
            output,
            overwrite,
        }))
    }

    pub fn output_exists(&self, output: &Path) -> io::Result<bool> {
        archive_output::checked_output_exists(
            &self.path,
            output,
            "Choose a different output. Decompression cannot replace its source.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job_history::JobHistory;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStringExt;
    use std::{
        fs::{self, File},
        io::Write,
    };
    use xc_core::job::{Engine, Status};

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "macOS file names are UTF-8")]
    fn engine_decompresses_bare_streams_and_preserves_the_raw_output_name() {
        let tmp = tempfile::tempdir().unwrap();
        for (filter, extension) in [
            (Filter::Gzip, "GZ"),
            (Filter::Bzip2, "bz2"),
            (Filter::Bzip3, "bz3"),
            (Filter::Xz, "xz"),
            (Filter::Zstd, "zstd"),
        ] {
            if filter.check_available().is_err() {
                continue;
            }
            #[cfg(unix)]
            let expected = OsString::from_vec(b"test\xff.txt".to_vec());
            #[cfg(windows)]
            let expected = OsString::from("tést.txt");
            let mut name = expected.clone();
            name.push(".");
            name.push(extension);
            let input = tmp.path().join(name);
            let mut encoder = filter.encoder(File::create(&input).unwrap(), None).unwrap();
            encoder.write_all(b"some contents\n").unwrap();
            encoder.finish().unwrap();
            let OpenedSource::Stream(stream) = OpenedSource::open(&input).unwrap() else {
                panic!("expected a {filter:?} stream");
            };
            let output = stream.output_in(tmp.path());
            assert_eq!(output.file_name().unwrap(), expected);
            fs::write(&output, b"original").unwrap();
            assert_eq!(
                Engine::new()
                    .run(stream.request(output.clone(), false).unwrap())
                    .status,
                Status::Failed
            );
            assert_eq!(fs::read(&output).unwrap(), b"original");
            let request = stream.request(output.clone(), true).unwrap();
            let result = Engine::new().run(request.clone());
            assert_eq!(result.status, Status::Succeeded);
            assert_eq!(fs::read(&output).unwrap(), b"some contents\n");
            let history = tmp.path().join(format!("{extension}.json"));
            JobHistory::write(&history, &request, &result).unwrap();
            let recorded = JobHistory::read(&history).unwrap();
            assert_eq!(recorded.request, request);
            assert_eq!(recorded.result, result);
            assert!(stream.request(input.clone(), true).is_err());
            fs::remove_file(&output).unwrap();
            fs::hard_link(&input, &output).unwrap();
            assert!(stream.request(output.clone(), true).is_err());
            fs::remove_file(output).unwrap();
        }
    }

    #[test]
    fn compressed_empty_file_is_still_a_stream() {
        let tmp = tempfile::tempdir().unwrap();
        let input = tmp.path().join("empty.gz");
        Filter::Gzip
            .encoder(File::create(&input).unwrap(), None)
            .unwrap()
            .finish()
            .unwrap();
        let OpenedSource::Stream(stream) = OpenedSource::open(&input).unwrap() else {
            panic!("expected a gzip stream");
        };
        let output = stream.output_in(tmp.path());
        let result = Engine::new().run(stream.request(output.clone(), false).unwrap());
        assert_eq!(result.status, Status::Succeeded);
        assert_eq!(fs::metadata(output).unwrap().len(), 0);
    }

    #[test]
    fn content_wins_for_tar_and_damage_is_not_reinterpreted() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("member.txt");
        fs::write(&source, b"some contents").unwrap();
        let disguised = tmp.path().join("archive.gz");
        Format::Tar(Filter::Gzip)
            .create(
                xc_core::Sink::File(&disguised),
                None,
                [(source, "member.txt".into())],
                false,
                &xc_core::progress::Progress::default(),
            )
            .unwrap();
        assert!(matches!(
            OpenedSource::open(&disguised),
            Ok(OpenedSource::Archive(_))
        ));
        let known_tar = tmp.path().join("broken.tar.gz");
        let mut encoder = Filter::Gzip
            .encoder(File::create(&known_tar).unwrap(), None)
            .unwrap();
        encoder.write_all(b"not a tar").unwrap();
        encoder.finish().unwrap();
        assert!(OpenedSource::open(&known_tar).is_err());
    }
}
