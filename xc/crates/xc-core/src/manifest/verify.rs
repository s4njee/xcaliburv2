//! Fast archive digest checks and an optional pass over logical member bytes.

use super::{
    Archive, DigestKey, Digests, Header, Member, MemberOptions, Reader, Sealed, embedded_tar_zstd,
    encode_path,
};
use crate::archive::{Format, decode_tar, tar_error};
use crate::browse::VerificationReader;
use crate::browse::source::{Cursor, FileSource, Source};
use crate::codec::Filter;
use crate::error::{Error, ErrorKind, Result};
use crate::platform::file_metadata;
use crate::progress::{Phase, Progress};
use crate::stream::tap::TapWriter;
use crate::{entry, tarball};
use serde::Serialize;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, sink};
use std::ops::Range;
use std::sync::Arc;

#[derive(Serialize)]
pub struct ArchiveCheck {
    /// Total physical length, including any embedded manifest and terminal table.
    pub file_bytes: u64,
    /// Expected prefix length. The SHA-256 sidecar does not specify one.
    pub expected_bytes: Option<u64>,
    pub hashed_bytes: u64,
    pub expected: Digests,
    pub actual: Digests,
    pub layout_error: Option<String>,
}

impl ArchiveCheck {
    pub fn matches(&self) -> bool {
        self.layout_error.is_none()
            && self
                .expected_bytes
                .is_none_or(|size| size == self.hashed_bytes)
            && self.actual == self.expected
    }
}

#[derive(Serialize)]
pub struct FrameDamage {
    /// Zero-based frame number in the seek table.
    pub frame: usize,
    pub compressed: Range<u64>,
    pub decoded: Range<u64>,
    pub message: String,
}

#[derive(Serialize)]
pub struct MemberProblem {
    /// Path in the manifest's lossless encoding.
    pub path: String,
    /// Zero-based record position in the manifest, when there is a record.
    pub index: Option<usize>,
    pub code: &'static str,
    pub message: String,
}

#[derive(Default, Serialize)]
pub struct MemberChecks {
    pub expected: usize,
    pub checked: usize,
    pub problems: Vec<MemberProblem>,
    pub frames: Vec<FrameDamage>,
    /// Decoded offsets of invalid tar headers found while recovering.
    pub tar_headers: Vec<u64>,
    pub scan_error: Option<String>,
}

impl MemberChecks {
    pub fn matches(&self) -> bool {
        self.checked == self.expected
            && self.problems.is_empty()
            && self.frames.is_empty()
            && self.tar_headers.is_empty()
            && self.scan_error.is_none()
    }
}

#[derive(Serialize)]
pub struct Verification {
    pub archive: ArchiveCheck,
    pub members: Option<MemberChecks>,
}

impl Verification {
    pub fn matches(&self) -> bool {
        self.archive.matches() && self.members.as_ref().is_none_or(MemberChecks::matches)
    }
}

/// Verify the declared archive digest before optionally reading every member.
/// Returns None if there is neither a detached nor an embedded manifest.
pub fn verify(
    file: &mut File,
    sidecar: Option<File>,
    members: bool,
    progress: &Progress,
) -> Result<Option<Verification>> {
    if super::sealed::is_sealed(file)? {
        return verify_sealed(file, sidecar, members, progress);
    }
    let before = file_metadata(file)?;
    if !before.is_file() {
        return Err(Error::invalid_request(
            "verification needs a regular archive file",
        ));
    }
    let sidecar_before = sidecar.as_ref().map(file_metadata).transpose()?;
    let mut declared = sidecar
        .as_ref()
        .map(|file| Reader::new(BufReader::new(file)))
        .transpose()?;
    let embedded = embedded_tar_zstd(file).map(|value| value.map(|reader| reader.header().clone()));
    let (embedded, mut layout_error) = match embedded {
        Ok(embedded) => (embedded, None),
        Err(error) if declared.is_some() && damage_kind(&error) => (None, Some(error.message())),
        Err(error) => return Err(error),
    };
    let Some(header) = declared
        .as_ref()
        .map(Reader::header)
        .or(embedded.as_ref())
        .cloned()
    else {
        return Ok(None);
    };

    super::check_key(&header.algorithms, None)?;

    let known_prefix = embedded.as_ref().map(|header| header.archive.bytes);
    let file_bytes = before.len();
    if file_bytes > header.archive.bytes && known_prefix != Some(header.archive.bytes) {
        layout_error
            .get_or_insert_with(|| "unexpected bytes after the manifest's archive prefix".into());
    }
    if known_prefix.is_some_and(|prefix| prefix != header.archive.bytes) {
        layout_error.get_or_insert_with(|| {
            "sidecar and embedded manifest describe different archive lengths".into()
        });
    }

    if embedded.is_some() && !crate::browse::is_padding_empty(file)? {
        layout_error.get_or_insert_with(|| "the padding after the manifest is not empty".into());
    }

    file.rewind()?;
    let archive = check_archive(
        &mut *file,
        &header,
        None,
        (file_bytes, layout_error),
        progress,
    )?;

    let members = if members {
        let expected = match &mut declared {
            Some(reader) => expected_members(reader)?,
            None => expected_members(
                &mut embedded_tar_zstd(file)?
                    .ok_or_else(|| Error::source_changed("the embedded manifest disappeared"))?,
            )?,
        };
        file.rewind()?;
        progress.begin(None, Phase::Reading);
        Some(verify_members(
            FileSource::open(file.try_clone()?)?,
            Some(file),
            &header,
            None,
            expected,
            !archive.matches(),
            progress,
        )?)
    } else {
        None
    };
    if !entry::unchanged_file(&before, &file_metadata(file)?) {
        return Err(Error::source_changed("archive changed during verification"));
    }
    if let Some((sidecar, before)) = sidecar.as_ref().zip(sidecar_before)
        && !entry::unchanged_file(&before, &file_metadata(sidecar)?)
    {
        return Err(Error::source_changed(
            "manifest changed during verification",
        ));
    }
    Ok(Some(Verification { archive, members }))
}

fn check_archive(
    input: impl Read,
    header: &Header,
    key: Option<&DigestKey>,
    (file_bytes, layout_error): (u64, Option<String>),
    progress: &Progress,
) -> Result<ArchiveCheck> {
    let Archive { bytes, digests } = &header.archive;
    progress.begin(Some(*bytes), Phase::Reading);
    let mut hashes = TapWriter::new(sink(), super::Hashers::keyed(&header.algorithms, key));
    crate::copy(&mut progress.reader(input.take(*bytes)), &mut hashes)?;
    let (_, actual, hashed_bytes) = hashes.finish();
    Ok(ArchiveCheck {
        file_bytes,
        expected_bytes: Some(*bytes),
        hashed_bytes,
        expected: digests.clone(),
        actual,
        layout_error,
    })
}

/// Check an age file against the manifest beside it, without its key. With `members` or without
/// that manifest, check what is inside against the manifest there.
fn verify_sealed(
    file: &mut File,
    sidecar: Option<File>,
    members: bool,
    progress: &Progress,
) -> Result<Option<Verification>> {
    let before = file_metadata(file)?;
    if !before.is_file() {
        return Err(Error::invalid_request(
            "verification needs a regular archive file",
        ));
    }
    let outer = match &sidecar {
        Some(sidecar) => {
            let before_sidecar = file_metadata(sidecar)?;
            let header = Reader::new(BufReader::new(sidecar))?.header().clone();
            super::check_key(&header.algorithms, None)?;
            let len = before.len();
            let layout_error = (len > header.archive.bytes)
                .then(|| "unexpected bytes after the manifest's archive prefix".into());
            let mut input = &*file;
            input.rewind()?;
            let check = check_archive(input, &header, None, (len, layout_error), progress)?;
            if !entry::unchanged_file(&before_sidecar, &file_metadata(sidecar)?) {
                return Err(Error::source_changed(
                    "manifest changed during verification",
                ));
            }
            Some(check)
        }
        None if members => None,
        None => return Ok(None),
    };
    // Nothing of a changed file is decrypted.
    let members = if members && outer.as_ref().is_none_or(ArchiveCheck::matches) {
        let sealed = Sealed::open(file)?;
        let Some(mut reader) = sealed.manifest()? else {
            return Err(Error::invalid_request(
                "there is no manifest inside the encrypted archive; xc create --manifest puts one in a tar.zst",
            ));
        };
        let header = reader.header().clone();
        let expected = expected_members(&mut reader)?;
        drop(reader);
        let inner = check_archive(
            Cursor::whole(Arc::clone(&sealed.source)),
            &header,
            Some(&sealed.key),
            (sealed.source.len(), None),
            progress,
        )?;
        progress.begin(None, Phase::Reading);
        let members = verify_members(
            Arc::clone(&sealed.source),
            None,
            &header,
            Some(&sealed.key),
            expected,
            !inner.matches(),
            progress,
        )?;
        Some((inner, members))
    } else {
        None
    };
    if !entry::unchanged_file(&before, &file_metadata(file)?) {
        return Err(Error::source_changed("archive changed during verification"));
    }
    let (inner, members) = members.unzip();
    let archive = match (outer, inner) {
        (_, Some(inner)) if !inner.matches() => inner,
        (Some(check), _) | (None, Some(check)) => check,
        (None, None) => return Ok(None),
    };
    Ok(Some(Verification { archive, members }))
}

fn expected_members(reader: &mut Reader<impl BufRead>) -> Result<Vec<Option<Member>>> {
    let mut expected = Vec::new();
    while let Some(mut member) = reader.next_member()? {
        member.extensions.clear();
        expected.push(Some(member));
    }
    Ok(expected)
}

fn damage_kind(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Corrupt { .. } | ErrorKind::Truncated | ErrorKind::NotAnArchive
    )
}

fn verify_members(
    source: Arc<dyn Source>,
    file: Option<&File>,
    header: &Header,
    key: Option<&DigestKey>,
    mut expected: Vec<Option<Member>>,
    recover: bool,
    progress: &Progress,
) -> Result<MemberChecks> {
    let format = Format::ALL
        .into_iter()
        .find(|format| format.suffixes()[0].strip_prefix('.') == Some(&header.format))
        .unwrap_or(Format::ReadOnly);
    let options = MemberOptions {
        algorithms: &header.algorithms,
        outboard: false,
        key,
    };
    let mut report = MemberChecks {
        expected: expected.len(),
        ..Default::default()
    };
    let mut paths: HashMap<String, VecDeque<usize>> = HashMap::new();
    for (index, member) in expected.iter().flatten().enumerate() {
        paths
            .entry(member.path.clone())
            .or_default()
            .push_back(index);
    }
    let frames = RefCell::new(Vec::<FrameDamage>::new());
    let tar_headers = RefCell::new(Vec::new());
    let mut next_index = 0;
    let mut compare = |entry: &entry::Entry, actual: Result<Member>, span: Range<u64>| {
        progress.file(&entry.path, Some(entry.size));
        let result = (|| {
            let path = encode_path(entry.path.as_os_str());
            let index = paths.get_mut(&path).and_then(VecDeque::pop_front);
            let problem = match actual {
                Err(error) if damage_kind(&error) => Some(("unreadable", error.message())),
                Err(error) => return Err(error.at_member(&entry.path)),
                Ok(mut actual) => {
                    report.checked += usize::from(index.is_some());
                    if let Some(index) = index {
                        let wanted = expected[index]
                            .take()
                            .expect("one observed member per record");
                        // Older ZIP manifests left unavailable owner IDs unspecified.
                        if format == Format::Zip && wanted.uid.is_none() {
                            actual.uid = None;
                        }
                        if format == Format::Zip && wanted.gid.is_none() {
                            actual.gid = None;
                        }
                        let in_order = index >= next_index;
                        next_index = next_index.max(index + 1);
                        difference(wanted, actual, in_order, &span, &frames.borrow())
                    } else {
                        Some(("unexpected", "member is absent from the manifest".into()))
                    }
                }
            };
            if let Some((code, message)) = problem {
                if let Some(index) = index {
                    expected[index] = None;
                }
                report.problems.push(MemberProblem {
                    path,
                    index,
                    code,
                    message,
                });
            }
            Ok(())
        })();
        progress.file_done();
        result
    };

    let scan = match format {
        Format::Tar(filter) => {
            let events = |event: tarball::ReadEvent<'_>| {
                if let tarball::ReadEvent::Skip(block) = event {
                    tar_headers
                        .borrow_mut()
                        .push(block.saturating_sub(1).saturating_mul(512));
                }
                Ok(())
            };
            let settings = tarball::ReadOptions {
                // Framed recovery can replace a corrupt header with a zero block.
                ignore_zeros: recover,
                recover_headers: recover,
                events: recover.then_some(&events as &tarball::ReadEvents<'_>),
                ..Default::default()
            };
            let framed = if filter == Filter::Zstd {
                VerificationReader::open(Arc::clone(&source), &frames)?
            } else {
                None
            };
            if let Some(reader) = framed {
                super::scan::visit_tar_members(reader, options, settings, &mut compare)
            } else {
                decode_tar(filter, Cursor::whole(source).take(header.archive.bytes)).and_then(
                    |mut input| {
                        super::scan::visit_tar_members(&mut input, options, settings, &mut compare)
                            .map_err(|error| tar_error(filter, error, &mut input))
                    },
                )
            }
        }
        format => super::scan::visit_native_members(
            file.ok_or_else(|| {
                Error::corrupt("a manifest inside an encrypted archive is only for a tar.zst")
            })?
            .try_clone()?,
            format,
            options,
            |entry, member| compare(entry, member, 0..0),
        )
        .map(|_| ()),
    };
    if let Err(error) = scan {
        if !damage_kind(&error) {
            return Err(error);
        }
        report.scan_error = Some(error.message());
    }
    report.frames = frames.into_inner();
    report.tar_headers = tar_headers.into_inner();
    for (index, member) in expected.into_iter().enumerate() {
        if let Some(member) = member {
            report.problems.push(MemberProblem {
                path: member.path,
                index: Some(index),
                code: "unreadable",
                message: "manifest member was missing or could not be read".into(),
            });
        }
    }
    Ok(report)
}

fn difference(
    expected: Member,
    mut actual: Member,
    in_order: bool,
    span: &Range<u64>,
    frames: &[FrameDamage],
) -> Option<(&'static str, String)> {
    let overlapping = frames.partition_point(|damage| damage.decoded.end <= span.start);
    if let Some(damage) = frames
        .get(overlapping)
        .filter(|damage| damage.decoded.start < span.end)
    {
        return Some((
            "damaged_frame",
            format!("member overlaps damaged zstd frame {}", damage.frame),
        ));
    }
    if expected.digests != actual.digests {
        return Some(("digest_mismatch", "member digest did not match".into()));
    }
    actual.extensions.clear();
    if expected != actual {
        return Some(("metadata_mismatch", "member metadata did not match".into()));
    }
    if !in_order {
        return Some((
            "out_of_order",
            "member order did not match the manifest".into(),
        ));
    }
    None
}
