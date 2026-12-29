use super::{
    DigestKey, Digests, Hashers, Kind, Reader, Sealed, decode_path, embedded_tar_zstd,
    tree::ExpectedTree,
};
use crate::archive::Format;
#[cfg(feature = "libarchive")]
use crate::browse::source::FileSource;
use crate::codec::Filter;
use crate::entry::{self, Entry, EntryContent, FileOutput};
use crate::platform::FileReadAt;
use crate::stream::tap::{Tap, TapWriter};
use crate::{Error, Result};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek};
use std::path::{Path, PathBuf};

pub(crate) struct ExtractionVerifier {
    expected: ExpectedTree,
    key: Option<DigestKey>,
    tar: bool,
    #[cfg(feature = "libarchive")]
    zip_names: Option<Option<crate::browse::ZipNames>>,
}

fn detached(path: &Path) -> Result<Option<File>> {
    if path == Path::new("-") {
        return Ok(None);
    }
    let mut sidecar = path.as_os_str().to_owned();
    sidecar.push(".manifest");
    match File::open(&sidecar) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::io(error, "opening manifest", Path::new(&sidecar))),
    }
}

/// Check for a manifest before falling back to raw decompression.
#[doc(hidden)]
pub fn reject_manifest_for_raw_stream(path: &Path, file: &mut File) -> Result<()> {
    if ExtractionVerifier::load(path, Some(file))?.is_some() {
        return Err(Error::corrupt(
            "manifest describes an archive, but the input is not an archive",
        ));
    }
    Ok(())
}

impl ExtractionVerifier {
    pub(crate) fn load(path: &Path, file: Option<&mut File>) -> Result<Option<Self>> {
        if let Some(file) = file.as_deref()
            && super::sealed::is_sealed(file)?
        {
            return Self::load_sealed(path, file);
        }
        if let Some(sidecar) = detached(path)? {
            let mut reader = Reader::new(BufReader::new(sidecar))?;
            let expected = ExpectedTree::read_members(&mut reader)?;
            if expected.record(0).is_none()
                && matches!(reader.header().format.as_str(), "zip" | "7z" | "rar")
                && let Some(file) = file.as_deref()
            {
                let index = crate::browse::ArchiveIndex::open_file(
                    path,
                    file.try_clone()?,
                    &crate::browse::OpenOptions::new(),
                )?;
                let info = index.info();
                let mut input = file;
                input.rewind()?;
                if info.encrypted_entries != 0 || info.encrypted_headers {
                    // These manifests deliberately describe only ciphertext.
                    let archive = &reader.header().archive;
                    ExtractionDigest {
                        path: path.to_owned(),
                        size: archive.bytes,
                        digests: archive.digests.clone(),
                        key: None,
                    }
                    .verify_reader(input)?;
                    input.rewind()?;
                    return Ok(None);
                }
            }
            #[cfg(feature = "libarchive")]
            let zip_names = (reader.header().format == "zip").then(|| {
                let source = FileSource::open(file.as_deref()?.try_clone().ok()?).ok()?;
                crate::browse::zip_name_encoding(&source)
            });
            return Ok(Self::new(expected, &reader).map(|this| Self {
                #[cfg(feature = "libarchive")]
                zip_names,
                ..this
            }));
        }
        let Some(file) = file else {
            return Ok(None);
        };
        let mut prefix = [0; 8];
        let n = file.read_at(&mut prefix, 0)?;
        if Format::detect(&prefix[..n]) != Format::Tar(Filter::Zstd) {
            return Ok(None);
        }
        let this = match embedded_tar_zstd(file)? {
            Some(mut reader) => Self::new(ExpectedTree::read_members(&mut reader)?, &reader),
            None => None,
        };
        file.rewind()?;
        Ok(this)
    }

    /// None when only a key that is not here could check the digests. That is so for a tar.zst that
    /// was decrypted with another tool, which checked every byte of it.
    fn new<R>(expected: ExpectedTree, reader: &Reader<R>) -> Option<Self> {
        super::check_key(&reader.header.algorithms, None)
            .is_ok()
            .then_some(Self {
                expected,
                key: None,
                tar: reader.header.format.starts_with("tar"),
                #[cfg(feature = "libarchive")]
                zip_names: None,
            })
    }

    /// Check an age file against the manifest beside it, before any of it is decrypted. The records
    /// of its members are in the manifest inside.
    fn load_sealed(path: &Path, file: &File) -> Result<Option<Self>> {
        if let Some(sidecar) = detached(path)? {
            let reader = Reader::new(BufReader::new(sidecar))?;
            let archive = &reader.header().archive;
            let mut input = file;
            input.rewind()?;
            ExtractionDigest {
                path: path.to_owned(),
                size: archive.bytes,
                digests: archive.digests.clone(),
                key: None,
            }
            .verify_reader(input)?;
            input.rewind()?;
        }
        let sealed = Sealed::open(file)?;
        let Some(mut reader) = sealed.manifest()? else {
            return Ok(None);
        };
        Ok(Some(Self {
            tar: reader.header.format.starts_with("tar"),
            expected: ExpectedTree::read_members(&mut reader)?,
            key: Some(sealed.key),
            #[cfg(feature = "libarchive")]
            zip_names: None,
        }))
    }

    /// The normalized path of each record, by position.
    pub(crate) fn paths(&self) -> Result<Vec<PathBuf>> {
        (0..)
            .map_while(|position| self.expected.record(position))
            .map(|(member, _)| {
                let path = self.name(member.decoded_path()?);
                Ok(entry::stripped(&path, 0)?.unwrap_or_default())
            })
            .collect()
    }

    fn name(&self, path: PathBuf) -> PathBuf {
        #[cfg(feature = "libarchive")]
        if let Some(names) = &self.zip_names {
            return crate::browse::zip_name(path.as_os_str().as_encoded_bytes(), names.as_ref())
                .into();
        }
        if self.tar {
            return crate::browse::tar_path(&path).into_owned();
        }
        path
    }

    pub(crate) fn member(
        &self,
        position: usize,
        entry: &Entry,
    ) -> Result<Option<ExtractionDigest>> {
        let mismatch = || {
            Error::corrupt(format!(
                "archive member {} does not match its manifest record",
                entry.path.display()
            ))
            .at_member(&entry.path)
        };
        let (member, file) = self.expected.record(position).ok_or_else(mismatch)?;
        let (kind, link) = match &entry.kind {
            entry::Kind::File => (Kind::File, None),
            entry::Kind::Directory => (Kind::Directory, None),
            entry::Kind::Symlink(target) => (Kind::Symlink, Some(target)),
            entry::Kind::Hardlink(target) => (Kind::Hardlink, Some(target)),
            entry::Kind::Unsupported => (member.kind, None),
        };
        let expected_name = self.name(member.decoded_path()?);
        let expected_link = member
            .link
            .as_deref()
            .map(decode_path)
            .transpose()?
            .map(|path| self.name(path));
        if entry::stripped(&expected_name, 0)? != entry::stripped(&entry.path, 0)?
            || member.kind != kind
            || matches!(entry.kind, entry::Kind::Unsupported)
                && matches!(
                    kind,
                    Kind::File | Kind::Directory | Kind::Symlink | Kind::Hardlink
                )
            || expected_link.as_ref().map(|path| path.as_os_str())
                != link.map(|path| path.as_os_str())
            || kind == Kind::File && member.size != entry.size
        {
            return Err(mismatch());
        }
        Ok(file.map(|(_, member)| ExtractionDigest {
            path: entry.path.clone(),
            size: member.size,
            digests: member.digests.clone(),
            key: self.key.clone(),
        }))
    }

    pub(crate) fn end(&self, position: usize) -> Result<()> {
        if let Some((remaining, _)) = self.expected.record(position) {
            let path = remaining.decoded_path()?;
            return Err(Error::corrupt(format!(
                "archive ended before manifest member {}",
                path.display()
            ))
            .at_member(&path));
        }
        Ok(())
    }
}

/// The expected bytes for a regular member or its hardlink alias.
#[derive(Clone)]
#[doc(hidden)]
pub struct ExtractionDigest {
    path: PathBuf,
    size: u64,
    digests: Digests,
    key: Option<DigestKey>,
}

impl ExtractionDigest {
    fn hashers(&self) -> Hashers {
        let algorithms: Vec<_> = self.digests.keys().copied().collect();
        Hashers::keyed(&algorithms, self.key.as_ref())
    }

    fn check(&self, bytes: u64, actual: Digests) -> Result<()> {
        if bytes != self.size {
            return Err(Error::corrupt(format!(
                "manifest size mismatch for {}",
                self.path.display()
            ))
            .at_member(&self.path));
        }
        if let Some(algorithm) = self
            .digests
            .keys()
            .find(|key| actual.get(key) != self.digests.get(key))
        {
            return Err(Error::corrupt(format!(
                "{algorithm:?} manifest digest mismatch for {}",
                self.path.display()
            ))
            .at_member(&self.path));
        }
        Ok(())
    }

    pub(crate) fn verify_reader(&self, mut input: impl Read) -> Result<()> {
        let mut output = TapWriter::new(io::sink(), self.hashers());
        crate::copy(&mut input, &mut output)?;
        let (_, actual, bytes) = output.finish();
        self.check(bytes, actual)
    }
}

pub(crate) struct VerifiedContent<'a> {
    input: &'a mut dyn EntryContent,
    digest: &'a ExtractionDigest,
}

impl<'a> VerifiedContent<'a> {
    pub(crate) fn new(input: &'a mut dyn EntryContent, digest: &'a ExtractionDigest) -> Self {
        Self { input, digest }
    }
}

impl Read for VerifiedContent<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.input.read(bytes)
    }
}

impl EntryContent for VerifiedContent<'_> {
    fn extras(&self) -> crate::entry::Extras {
        self.input.extras()
    }

    fn take_attributes(&mut self) -> crate::tarball::Pax {
        self.input.take_attributes()
    }

    fn write_file_within(&mut self, file: &mut File, size: u64) -> io::Result<u64> {
        let mut hashers = self.digest.hashers();
        let bytes =
            (self.input).write_to(&mut FileOutput::observing_within(file, &mut hashers, size))?;
        self.digest
            .check(bytes, hashers.finish())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(bytes)
    }

    fn write_file(&mut self, file: &mut File) -> io::Result<u64> {
        let mut hashers = self.digest.hashers();
        let bytes = self
            .input
            .write_to(&mut FileOutput::observing(file, &mut hashers))?;
        self.digest
            .check(bytes, hashers.finish())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(bytes)
    }

    fn extraction_digest(&self) -> Option<&ExtractionDigest> {
        Some(self.digest)
    }
}
