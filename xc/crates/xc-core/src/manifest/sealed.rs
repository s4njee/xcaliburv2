//! Manifests of archives inside age (MF5). What is beside the archive describes only the encrypted
//! file. The records of the members are inside, and their digests take a key, so that the records
//! alone don't tell which known files are in the archive.

use super::{Algorithm, Archive, Hashers, Header, Member, MemberOptions, Reader, scan};
use crate::archive::Format;
use crate::browse::source::{Cursor, FileSource, Source};
use crate::codec::{Filter, ZstdSeekIndex};
use crate::envelope::{AgeSource, Scratch, Unlocked};
use crate::error::{Error, Result};
use crate::platform::FileReadAt;
use crate::stream::tap::{Tap, TapReader, TapWriter};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use zeroize::Zeroizing;

/// What a manifest beside an age file calls its format.
pub const SEALED_FORMAT: &str = "age";

/// The digests in a manifest inside an age file, unless the caller selects its own set.
pub const SEALED_ALGORITHMS: &[Algorithm] = &[Algorithm::Blake3Keyed];

const CONTEXT: &str = "xcalibur.xc 2026-12-24 manifest digests of members inside age";

/// The key of [`Algorithm::Blake3Keyed`], which follows from the key of an age file.
#[derive(Clone)]
pub struct DigestKey(Arc<Zeroizing<[u8; 32]>>);

impl DigestKey {
    pub(crate) fn derive(file_key: &[u8]) -> Self {
        Self(Arc::new(Zeroizing::new(blake3::derive_key(
            CONTEXT, file_key,
        ))))
    }

    pub(super) fn hasher(&self) -> blake3::Hasher {
        blake3::Hasher::new_keyed(&self.0)
    }
}

/// An archive inside age that one of this thread's identities opened.
pub(crate) struct Sealed {
    pub source: Arc<dyn Source>,
    pub key: DigestKey,
}

/// The records of a manifest inside an archive.
pub(crate) type SealedReader = Reader<BufReader<Cursor>>;

/// Whether `file` is a regular file that starts as an age file does.
pub(super) fn is_sealed(file: &File) -> Result<bool> {
    if !file.metadata()?.is_file() {
        return Ok(false);
    }
    let mut prefix = [0; 8];
    let count = file.read_at(&mut prefix, 0)?;
    Ok(crate::envelope::is_age(&prefix[..count]))
}

impl Sealed {
    pub(crate) fn open(file: &File) -> Result<Self> {
        Self::unlocked(Unlocked::open(FileSource::open(file.try_clone()?)?)?)
    }

    pub(crate) fn unlocked(unlocked: Unlocked) -> Result<Self> {
        let key = unlocked.digest_key();
        let source: Arc<AgeSource> = Arc::new(unlocked.seekable()?);
        Ok(Self { source, key })
    }

    /// The manifest inside, if there is one.
    pub(crate) fn manifest(&self) -> Result<Option<SealedReader>> {
        let mut prefix = [0; 8];
        let count = self.source.read_at(&mut prefix, 0)?;
        if Format::detect(&prefix[..count]) != Format::Tar(Filter::Zstd) {
            return Ok(None);
        }
        let Some(range) = crate::browse::manifest_range(&*self.source)? else {
            return Ok(None);
        };
        let records = Cursor::new(
            Arc::clone(&self.source),
            range.start,
            range.end - range.start,
        );
        let reader = Reader::new(BufReader::new(records))?;
        super::check_embedded(reader.header(), range.start)?;
        Ok(Some(reader))
    }

    /// What to record about members: `options`, or what the manifest inside has, or digests that
    /// take the key.
    pub(super) fn options<'a>(
        &'a self,
        options: Option<MemberOptions<'a>>,
        header: Option<&'a Header>,
    ) -> MemberOptions<'a> {
        options.unwrap_or_else(|| MemberOptions {
            algorithms: header.map_or(SEALED_ALGORITHMS, |header| &header.algorithms),
            outboard: false,
            key: Some(&self.key),
        })
    }
}

/// Describe the encrypted `file` and nothing that is in it.
pub fn describe_sealed(file: &File, algorithms: &[Algorithm]) -> Result<Header> {
    let mut hashes = Hashers::new(algorithms);
    let mut input = TapReader::new(
        Cursor::whole(FileSource::open(file.try_clone()?)?),
        &mut hashes,
    );
    crate::copy(&mut input, &mut std::io::sink())?;
    let bytes = TapReader::bytes(&input);
    Ok(sealed_header(Archive {
        bytes,
        digests: hashes.finish(),
    }))
}

/// The header, and all there is, of a manifest beside an age file with these bytes.
pub fn sealed_header(archive: Archive) -> Header {
    Header {
        algorithms: archive.digests.keys().copied().collect(),
        archive,
        format: SEALED_FORMAT.into(),
        settings: Default::default(),
        version: super::VERSION,
        extensions: Default::default(),
    }
}

/// New bytes for the records in an archive that gets another key, or None when they don't depend
/// on it. They are as long as the old ones and start at the offset given with them.
pub(crate) fn rekeyed(sealed: &Sealed, key: &DigestKey) -> Result<Option<(u64, u64, impl Read)>> {
    let Some(mut old) = sealed.manifest()? else {
        return Ok(None);
    };
    let mut header = old.header().clone();
    if !header.algorithms.contains(&Algorithm::Blake3Keyed) {
        return Ok(None);
    }
    let range = crate::browse::manifest_range(&*sealed.source)?.expect("it was just read");
    let options = MemberOptions {
        key: Some(key),
        ..header.member_options()
    };
    let differs = || Error::corrupt("the manifest inside does not describe the archive");
    let mut members = Scratch::new()?;
    let mut hashes = Hashers::keyed(&header.algorithms, Some(key));
    let prefix = Cursor::new(Arc::clone(&sealed.source), 0, header.archive.bytes);
    let mut prefix = TapReader::new(prefix, &mut hashes);
    let mut write = |mut member: Member| {
        let mut record = old.next_member()?.ok_or_else(differs)?;
        std::mem::swap(&mut record.digests, &mut member.digests);
        let digests = std::mem::take(&mut member.digests);
        let same = {
            member.digests.clone_from(&record.digests);
            member.extensions.clone_from(&record.extensions);
            member == record
        };
        if !same || digests.len() != record.digests.len() {
            return Err(differs().at_member(&record.decoded_path()?));
        }
        super::write_member(&mut members, &record, options.algorithms)
    };
    scan::scan_tar(Filter::Zstd, &mut prefix, options, &mut write)?;
    if old.next_member()?.is_some() || TapReader::bytes(&prefix) != header.archive.bytes {
        return Err(differs());
    }
    header.archive.digests = hashes.finish();
    let mut start = Vec::new();
    super::write_header(&mut start, &header)?;
    let (members, length) = members.finish()?;
    let length = start.len() as u64 + length;
    if length != range.end - range.start {
        return Err(differs());
    }
    Ok(Some((
        range.start,
        length,
        std::io::Cursor::new(start).chain(members),
    )))
}

/// The records of a manifest that go inside an archive, kept encrypted until they do.
pub struct SealedRecords(Scratch);

impl SealedRecords {
    pub fn new() -> Result<Self> {
        Ok(Self(Scratch::new()?))
    }

    /// Add the manifest that these records and `header` make to the archive that `index` lists.
    pub fn append(
        self,
        header: &Header,
        index: crate::codec::ZstdSeekIndex,
        output: &mut dyn Write,
    ) -> Result<crate::codec::ZstdSeekIndex> {
        let mut start = Vec::new();
        super::write_header(&mut start, header)?;
        let (members, length) = self.0.finish()?;
        let length = start.len() as u64 + length;
        Ok(index.with_manifest(
            output,
            &mut std::io::Cursor::new(start).chain(members),
            length,
        )?)
    }
}

/// What is written to it is there for a reader on another thread.
struct Feed(SyncSender<Vec<u8>>);

impl Tap for Feed {
    type Digest = ();

    fn update(&mut self, bytes: &[u8]) {
        // The reader is gone when it failed, and says why at the end.
        let _ = self.0.send(bytes.to_vec());
    }

    fn finish(self) {}
}

struct Fed {
    from: Receiver<Vec<u8>>,
    piece: std::io::Cursor<Vec<u8>>,
}

impl Read for Fed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let count = self.piece.read(buf)?;
            if count > 0 || buf.is_empty() {
                return Ok(count);
            }
            let Ok(piece) = self.from.recv() else {
                return Ok(0);
            };
            self.piece = std::io::Cursor::new(piece);
        }
    }
}

/// Write the tar.zst that `encode` makes to `output`, with a manifest in it, but for the table at
/// its end, which the returned index writes. The members are read back as they are written, and
/// nothing about them reaches the disk in the clear. `header` describes the archive.
pub fn write_with_manifest(
    output: &mut dyn Write,
    options: MemberOptions<'_>,
    encode: impl FnOnce(&mut dyn Write) -> Result<Option<ZstdSeekIndex>>,
    header: impl FnOnce(Archive) -> Header,
) -> Result<Option<ZstdSeekIndex>> {
    let mut records = SealedRecords::new()?;
    let mut writer = super::ArchiveWriter::with_options(output, options);
    let token = crate::cancel::current();
    let (feed, from) = sync_channel(16);
    let index = std::thread::scope(|scope| {
        let read = || {
            let mut input = Fed {
                from,
                piece: Default::default(),
            };
            scan::scan_tar(Filter::Zstd, &mut input, options, &mut |member| {
                super::write_member(&mut records, &member, options.algorithms)
            })?;
            // The table at the end isn't part of the tar.
            crate::copy(&mut input, &mut std::io::sink())?;
            Ok(())
        };
        let reader = scope.spawn(move || match token {
            Some(token) => crate::cancel::scope(&token, read),
            None => read(),
        });
        let mut both = BufWriter::with_capacity(128 << 10, TapWriter::new(&mut writer, Feed(feed)));
        let index = encode(&mut both).and_then(|index| {
            both.flush()?;
            Ok(index)
        });
        drop(both);
        let read: Result<()> = reader.join().expect("reading back does not panic");
        read.and(index)
    })?;
    let (output, archive) = writer.finish();
    let Some(index) = index else {
        return Err(Error::unsupported_format(
            "only a seekable tar.zst has room for a manifest",
        ));
    };
    records.append(&header(archive), index, output).map(Some)
}

impl Write for SealedRecords {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}
