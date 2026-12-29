//! The line-oriented archive manifest specified in `xc/docs/manifest.md`.

mod compare;
mod dupes;
mod export;
mod extraction;
mod outboard;
mod scan;
mod sealed;
mod tap;
mod tree;
mod verify;
pub use compare::{Changed, Comparison, Difference, Renamed, compare};
pub use dupes::{DuplicateGroup, Duplicates, Source, duplicates, read_members, stored_members};
pub use export::{ExportFormat, export_archive, export_manifest, write_checksum_line};
#[doc(hidden)]
pub use extraction::{ExtractionDigest, reject_manifest_for_raw_stream};
pub(crate) use extraction::{ExtractionVerifier, VerifiedContent};
pub use outboard::{OUTBOARD_EXTENSION, copy_verified};
pub use scan::{
    generate, generate_inside, generate_with_algorithms, generate_with_options,
    write_native_members, write_staged_members,
};
pub use sealed::{
    DigestKey, SEALED_ALGORITHMS, SEALED_FORMAT, SealedRecords, describe_sealed, sealed_header,
    write_with_manifest,
};
pub(crate) use sealed::{Sealed, rekeyed};
pub use tap::ArchiveWriter;
pub(crate) use tap::{Hashers, MemberHashing};
pub use tree::{TreeProblem, TreeProblemCode, TreeVerification, verify_tree};
pub use verify::{ArchiveCheck, FrameDamage, MemberChecks, MemberProblem, Verification, verify};

use crate::archive::Format;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Take, Write};
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::codec::seekable::MANIFEST_PREFIX_LEN;
use crate::error::{Result, require};
use crate::{Error, ErrorKind};

/// The current manifest wire version.
pub const VERSION: u64 = 1;

/// Maximum record size, including its newline.
pub const MAX_RECORD_BYTES: usize = 1024 * 1024;

const PATH_PREFIX: &str = "base64:";

/// A content digest algorithm, ordered by its wire spelling.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Algorithm {
    /// BLAKE3 with its standard 256-bit output.
    Blake3,
    /// BLAKE3 with a [`DigestKey`], for the records inside an age file.
    #[serde(rename = "blake3-keyed")]
    Blake3Keyed,
    /// SHA-256.
    Sha256,
    /// SHA3-256.
    #[serde(rename = "sha3-256")]
    Sha3_256,
    /// SHA-512.
    Sha512,
}

/// Algorithms for a new manifest unless the caller selects its own set.
pub const DEFAULT_ALGORITHMS: &[Algorithm] = &[Algorithm::Blake3];

/// Members larger than this use BLAKE3's parallel tree update when workers fit.
pub const PARALLEL_MEMBER_THRESHOLD: u64 = 64 << 20;

/// Member integrity fields to record when writing a manifest.
#[derive(Clone, Copy)]
pub struct MemberOptions<'a> {
    pub algorithms: &'a [Algorithm],
    pub outboard: bool,
    /// The key of [`Algorithm::Blake3Keyed`].
    pub key: Option<&'a DigestKey>,
}

impl MemberOptions<'_> {
    pub fn validate(self) -> Result<()> {
        if self.algorithms.is_empty() || !self.algorithms.windows(2).all(|p| p[0] < p[1]) {
            return Err(Error::invalid_request("invalid manifest algorithm set"));
        }
        check_key(self.algorithms, self.key)?;
        if self.outboard && !self.algorithms.contains(&Algorithm::Blake3) {
            return Err(Error::invalid_request(
                "--outboard requires the blake3 manifest hash",
            ));
        }
        Ok(())
    }
}

/// Refuse digests that can't be computed.
fn check_key(algorithms: &[Algorithm], key: Option<&DigestKey>) -> Result<()> {
    if algorithms.contains(&Algorithm::Blake3Keyed) && key.is_none() {
        return Err(Error::invalid_request(
            "this manifest came out of an encrypted archive, and only the key of that archive gives its digests; check the archive itself, or make a manifest with --plain-hashes",
        ));
    }
    Ok(())
}

impl Algorithm {
    fn hex_len(self) -> usize {
        if self == Self::Sha512 { 128 } else { 64 }
    }
}

/// Lowercase hexadecimal digests indexed by algorithm.
pub type Digests = BTreeMap<Algorithm, String>;

/// The digested prefix of the archive byte stream.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Archive {
    /// Length of the digested prefix in bytes.
    pub bytes: u64,
    /// Digests of that prefix, including compression and any seek index.
    pub digests: Digests,
}

/// The first record of a manifest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    /// Algorithms in wire order, without duplicates.
    pub algorithms: Vec<Algorithm>,
    /// Length and digests of the archive.
    pub archive: Archive,
    /// Archive format identifier.
    pub format: String,
    /// Creation settings known to the writer.
    pub settings: BTreeMap<String, Value>,
    /// Manifest version, currently `1`.
    pub version: u64,
    /// Optional, nonessential extension fields.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, Value>,
}

impl Header {
    pub fn member_options(&self) -> MemberOptions<'_> {
        MemberOptions {
            algorithms: &self.algorithms,
            outboard: self.extensions.get(OUTBOARD_EXTENSION) == Some(&Value::Bool(true)),
            key: None,
        }
    }

    /// The header of a manifest of a new archive, which records how it was written.
    #[doc(hidden)]
    pub fn describing(
        format: Format,
        level: Option<u32>,
        epoch: Option<filetime::FileTime>,
        archive: Archive,
        outboard: bool,
    ) -> Self {
        let mut settings = BTreeMap::new();
        if let Some(level) = level {
            settings.insert("level".into(), level.into());
        }
        if let Some(epoch) = epoch {
            settings.insert("source_date_epoch".into(), epoch.unix_seconds().into());
        }
        let mut header = Self {
            algorithms: archive.digests.keys().copied().collect(),
            archive,
            format: format.suffixes()[0][1..].into(),
            settings,
            version: VERSION,
            extensions: Default::default(),
        };
        header.record_outboard_policy(outboard);
        header
    }

    pub fn record_outboard_policy(&mut self, outboard: bool) {
        if outboard {
            self.extensions
                .insert(OUTBOARD_EXTENSION.into(), Value::Bool(true));
        }
    }
}

/// The timestamp of a member, or `None` when the format has no timestamp.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Timestamp {
    /// Whole seconds since the Unix epoch, rounded down.
    pub seconds: i64,
    /// Nanoseconds since the start of that second.
    pub nanos: u32,
}

/// The stored member type.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A regular file, including a sparse file.
    File,
    /// A directory.
    Directory,
    /// A symbolic link.
    Symlink,
    /// A hard link.
    Hardlink,
    /// A named pipe.
    Fifo,
    /// A character device.
    CharacterDevice,
    /// A block device.
    BlockDevice,
    /// A format-specific member type with no logical file bytes.
    Other,
}

/// One stored member in archive order.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    /// Access timestamp, if stored.
    pub atime: Option<Timestamp>,
    /// Status-change timestamp, if stored.
    pub ctime: Option<Timestamp>,
    /// Digests of a regular file's logical bytes. Empty for other types.
    pub digests: Digests,
    /// Optional, nonessential extension fields.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, Value>,
    /// Stored numeric group ID, if any.
    pub gid: Option<u64>,
    /// The member's type as stored.
    pub kind: Kind,
    /// Link target in the same encoding as `path`.
    pub link: Option<String>,
    /// Unix permissions and special bits, if stored.
    pub mode: Option<u32>,
    /// Modification timestamp, if stored.
    pub mtime: Option<Timestamp>,
    /// Member name in its canonical wire encoding.
    pub path: String,
    /// Logical regular-file length. Zero for other member types.
    pub size: u64,
    /// Stored numeric user ID, if any.
    pub uid: Option<u64>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "record", rename_all = "snake_case")]
enum Record<T> {
    Header(T),
    Member(T),
}

/// Encode an archive path or link target without losing bytes.
pub fn encode_path(path: &OsStr) -> String {
    if let Some(text) = path.to_str().filter(|text| !text.starts_with(PATH_PREFIX)) {
        return text.to_owned();
    }
    format!("{PATH_PREFIX}{}", STANDARD.encode(path_bytes(path)))
}

fn path_bytes(path: &OsStr) -> Cow<'_, [u8]> {
    #[cfg(windows)]
    if path.to_str().is_none() {
        use std::{
            ffi::OsString,
            os::windows::ffi::{OsStrExt, OsStringExt},
        };
        let mut bytes = Vec::new();
        for value in char::decode_utf16(path.encode_wide()) {
            match value {
                Ok(character) => bytes.extend(character.encode_utf8(&mut [0; 4]).as_bytes()),
                Err(error) => match error.unpaired_surrogate() {
                    // The Windows archive name decoder escapes legacy non-UTF-8 bytes this way.
                    unit @ 0xdc80..=0xdcff => bytes.push((unit - 0xdc00) as u8),
                    unit => bytes.extend(OsString::from_wide(&[unit]).as_encoded_bytes()),
                },
            }
        }
        return Cow::Owned(bytes);
    }
    Cow::Borrowed(path.as_encoded_bytes())
}

/// Decode a canonically encoded archive path or link target.
pub fn decode_path(text: &str) -> Result<PathBuf> {
    let bytes = match text.strip_prefix(PATH_PREFIX) {
        Some(data) => STANDARD
            .decode(data)
            .map_err(|_| Error::corrupt("invalid base64 in a manifest path"))?,
        None => text.as_bytes().to_vec(),
    };
    if bytes.is_empty() || bytes.contains(&0) {
        return Err(Error::corrupt("empty or NUL-containing manifest path"));
    }
    let path = PathBuf::from(crate::platform::os_string(&bytes));
    if encode_path(path.as_os_str()) != text {
        return Err(Error::corrupt("noncanonical manifest path encoding"));
    }
    Ok(path)
}

impl Member {
    /// Decode the stored member name.
    pub fn decoded_path(&self) -> Result<PathBuf> {
        decode_path(&self.path)
    }

    /// Encode the stored member name for constructing or editing a record.
    pub fn set_path(&mut self, path: &Path) {
        self.path = encode_path(path.as_os_str());
    }

    fn validate(&self, algorithms: &[Algorithm]) -> Result<()> {
        self.decoded_path()?;
        if let Some(link) = &self.link {
            decode_path(link)?;
        }
        if self.link.is_some() != matches!(self.kind, Kind::Symlink | Kind::Hardlink) {
            return Err(Error::corrupt("only manifest links must specify a target"));
        }
        if self.mode.is_some_and(|mode| mode > 0o7777)
            || [self.atime, self.ctime, self.mtime]
                .into_iter()
                .flatten()
                .any(|time| time.nanos >= 1_000_000_000)
        {
            return Err(Error::corrupt("invalid mode or timestamp in manifest"));
        }
        if self.kind == Kind::File {
            validate_digests(&self.digests, algorithms)
        } else if self.size == 0 && self.digests.is_empty() {
            Ok(())
        } else {
            Err(Error::corrupt("non-file manifest record has file data"))
        }
    }
}

impl Header {
    fn validate(&self) -> Result<()> {
        require!(
            self.version == VERSION,
            ErrorKind::UnsupportedFormat,
            "unsupported xc manifest version {}",
            self.version
        );
        if self.format.is_empty()
            || self.algorithms.is_empty()
            || !self.algorithms.windows(2).all(|pair| pair[0] < pair[1])
            // One hash of the contents next to the other would undo it.
            || self.algorithms.contains(&Algorithm::Blake3Keyed) && self.algorithms.len() != 1
        {
            return Err(Error::corrupt("invalid manifest format or algorithm order"));
        }
        validate_digests(&self.archive.digests, &self.algorithms)
    }
}

fn validate_digests(digests: &Digests, algorithms: &[Algorithm]) -> Result<()> {
    if !digests.keys().copied().eq(algorithms.iter().copied())
        || digests.iter().any(|(algorithm, digest)| {
            digest.len() != algorithm.hex_len()
                || !digest
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
    {
        return Err(Error::corrupt("invalid or missing manifest digest"));
    }
    Ok(())
}

fn check_values(value: &Value, level: usize) -> Result<()> {
    if level > 64 {
        return Err(Error::corrupt("manifest JSON exceeds 64 levels"));
    }
    match value {
        Value::Number(number) if !(number.is_i64() || number.is_u64()) => {
            Err(Error::corrupt("manifest numbers must be integers"))
        }
        Value::Array(values) => values
            .iter()
            .try_for_each(|value| check_values(value, level + 1)),
        Value::Object(values) => values
            .values()
            .try_for_each(|value| check_values(value, level + 1)),
        _ => Ok(()),
    }
}

fn canonical(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut value = serde_json::to_value(value).context("encoding manifest record")?;
    check_values(&value, 1)?;
    value.sort_all_objects();
    let mut data = serde_json::to_vec(&value).context("encoding manifest record")?;
    data.push(b'\n');
    if data.len() > MAX_RECORD_BYTES {
        return Err(Error::corrupt("manifest record exceeds 1 MiB"));
    }
    Ok(data)
}

fn decode<T: DeserializeOwned + Serialize>(line: &[u8]) -> Result<T> {
    let record: T = serde_json::from_slice(line)
        .map_err(|error| Error::corrupt(format!("invalid manifest JSON: {error}")))?;
    if canonical(&record)? != line {
        return Err(Error::corrupt("noncanonical JSON in manifest"));
    }
    Ok(record)
}

fn read_line(input: &mut impl BufRead, line: &mut Vec<u8>) -> Result<bool> {
    line.clear();
    let length = input
        .take(MAX_RECORD_BYTES as u64 + 1)
        .read_until(b'\n', line)?;
    if length > MAX_RECORD_BYTES {
        return Err(Error::corrupt("manifest record exceeds 1 MiB"));
    }
    if length != 0 && !line.ends_with(b"\n") {
        return Err(Error::corrupt(
            "manifest record is missing its final newline",
        ));
    }
    Ok(length != 0)
}

/// A streaming reader that validates the header and at most one member at a time.
pub struct Reader<R> {
    input: R,
    header: Header,
    line: Vec<u8>,
}

impl<R: BufRead> Reader<R> {
    /// Read and validate the versioned header.
    pub fn new(mut input: R) -> Result<Self> {
        let mut line = Vec::new();
        if !read_line(&mut input, &mut line)? {
            return Err(Error::corrupt("manifest header is missing"));
        }
        let Record::Header(header) = decode::<Record<Header>>(&line)? else {
            return Err(Error::corrupt("manifest must start with a header record"));
        };
        header.validate()?;
        Ok(Self {
            input,
            header,
            line,
        })
    }

    /// Return the validated header.
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// Read and validate the next member. A malformed record is an error.
    pub fn next_member(&mut self) -> Result<Option<Member>> {
        if !read_line(&mut self.input, &mut self.line)? {
            return Ok(None);
        }
        let Record::Member(member) = decode::<Record<Member>>(&self.line)? else {
            return Err(Error::corrupt("unexpected header record in manifest"));
        };
        member.validate(&self.header.algorithms)?;
        Ok(Some(member))
    }
}

/// A reader limited to the manifest records inside a seekable tar.zst.
pub type EmbeddedReader<'a> = Reader<BufReader<Take<&'a mut File>>>;

/// Open the embedded manifest of a seekable tar.zst, when present.
/// Validates the frame layout and manifest header. Callers verify the digests separately.
pub fn embedded_tar_zstd(file: &mut File) -> Result<Option<EmbeddedReader<'_>>> {
    let Some(range) = crate::browse::embedded_manifest_range(file)? else {
        return Ok(None);
    };
    file.seek(SeekFrom::Start(range.start))?;
    let reader = Reader::new(BufReader::new(file.take(range.end - range.start)))?;
    check_embedded(reader.header(), range.start)?;
    Ok(Some(reader))
}

/// Check that a manifest whose records start at `start` describes the archive before it.
fn check_embedded(header: &Header, start: u64) -> Result<()> {
    if header.format != "tar.zst" || header.archive.bytes != start - MANIFEST_PREFIX_LEN as u64 {
        return Err(Error::corrupt(
            "embedded manifest describes a different archive prefix",
        ));
    }
    Ok(())
}

/// Encode and write a versioned manifest header.
pub fn write_header(mut output: impl Write, header: &Header) -> Result<()> {
    header.validate()?;
    output.write_all(&canonical(&Record::Header(header))?)?;
    Ok(())
}

/// Encode and write one member record using the header's algorithms.
pub fn write_member(
    mut output: impl Write,
    member: &Member,
    algorithms: &[Algorithm],
) -> Result<()> {
    member.validate(algorithms)?;
    output.write_all(&canonical(&Record::Member(member))?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const VECTOR: &[u8] = include_bytes!("../tests/fixtures/manifest/v1.jsonl");

    #[test]
    fn published_vector_is_canonical_and_byte_preserving() {
        let mut reader = Reader::new(VECTOR).unwrap();
        let header = reader.header().clone();
        let mut out = Vec::new();
        write_header(&mut out, &header).unwrap();
        let mut names = Vec::new();
        while let Some(member) = reader.next_member().unwrap() {
            names.push(member.decoded_path().unwrap().into_os_string());
            write_member(&mut out, &member, &header.algorithms).unwrap();
        }
        assert_eq!(names[0], "hello-雪");
        assert_eq!(path_bytes(&names[1]).as_ref(), b"raw\xff");
        assert_eq!(names[2], "base64:x");
        assert_eq!(out, VECTOR);
    }

    #[test]
    fn rejects_noncanonical_and_invalid_records() {
        let text = std::str::from_utf8(VECTOR).unwrap();
        for invalid in [
            text.replace("\"threads\":1", "\"threads\":1.0"),
            text.replace("\"threads\":1", "\"threads\":1,\"threads\":1"),
            text.replace("\"level\":3,\"threads\":1", "\"threads\":1,\"level\":3"),
            text.replace("\"path\":\"hello-雪\"", "\"path\":\"base64:aGk=\""),
            text.replace("\"kind\":\"directory\"", "\"kind\":\"hardlink\""),
            text.replace("\"mode\":493", "\"mode\":4096"),
            text.replace("ba7816bf", "BA7816BF"),
            text.trim_end_matches('\n').to_owned(),
        ] {
            let parsed = Reader::new(invalid.as_bytes()).and_then(|mut reader| {
                while reader.next_member()?.is_some() {}
                Ok(())
            });
            assert!(parsed.is_err(), "accepted {invalid}");
        }
    }

    #[test]
    fn unsupported_versions_and_oversized_records_fail() {
        let future = std::str::from_utf8(VECTOR)
            .unwrap()
            .replace("\"version\":1", "\"version\":2");
        let error = Reader::new(future.as_bytes()).err().unwrap();
        assert!(matches!(error.kind(), ErrorKind::UnsupportedFormat));
        let oversized = vec![b' '; MAX_RECORD_BYTES + 1];
        let mut input = Cursor::new(oversized);
        assert!(Reader::new(&mut input).is_err());
        assert_eq!(input.position(), MAX_RECORD_BYTES as u64 + 1);
    }
}
