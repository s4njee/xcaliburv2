//! Work and allocation limits for reading archives during extraction.

use crate::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::io::{self, Read};
use std::path::Path;
use std::rc::Rc;

/// Extraction limits apply before payload allocation and while bytes are
/// decoded. Use `Engine::with_extraction_limits` to choose a policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct ExtractionLimits {
    /// Total declared logical bytes across members, including sparse holes.
    pub total_bytes: u64,
    /// Maximum actual decoded bytes when reading a compressed stream,
    /// including container headers, padding and metadata.
    pub decoded_bytes: u64,
    /// Maximum logical size of any one member.
    pub member_bytes: u64,
    /// Maximum member count across the archive.
    pub entries: u64,
    /// Maximum expansion relative to the compressed or archived size.
    pub expansion_ratio: u64,
    /// Maximum bytes in a stored member path or link target.
    pub path_bytes: usize,
    /// Maximum normal components in a member path or link target.
    pub path_depth: usize,
    /// Maximum archives opened below the outermost archive.
    pub nesting_depth: u32,
    /// Maximum logical bytes held temporarily, including staged members and spools.
    pub temporary_bytes: u64,
    /// Maximum working memory for decoders with a configurable dictionary or window.
    pub decoder_memory_bytes: u64,
}

impl Default for ExtractionLimits {
    fn default() -> Self {
        Self {
            total_bytes: 256 << 30,
            decoded_bytes: 272 << 30,
            member_bytes: 128 << 30,
            entries: 2_000_000,
            // Zstandard and LZMA can legitimately reach tens of thousands
            // to one on repeated data. Absolute limits still bound them.
            expansion_ratio: 65_536,
            path_bytes: 4096,
            path_depth: 128,
            nesting_depth: 8,
            temporary_bytes: 128 << 30,
            decoder_memory_bytes: 256 << 20,
        }
    }
}

thread_local! {
    static ACTIVE: Cell<Option<ExtractionLimits>> = const { Cell::new(None) };
}

pub(crate) fn active() -> Option<ExtractionLimits> {
    ACTIVE.get()
}

pub(crate) fn scope<T>(limits: ExtractionLimits, run: impl FnOnce() -> T) -> T {
    struct Reset(Option<ExtractionLimits>);
    impl Drop for Reset {
        fn drop(&mut self) {
            ACTIVE.set(self.0);
        }
    }
    let _reset = Reset(ACTIVE.replace(Some(limits)));
    run()
}

pub(crate) fn with_defaults<T>(run: impl FnOnce() -> T) -> T {
    scope(active().unwrap_or_default(), run)
}

pub(crate) fn exceeded(limit: &str, maximum: u64) -> Error {
    Error::new(
        ErrorKind::LimitExceeded {
            limit: limit.into(),
        },
        format!("archive exceeds the {limit} limit of {maximum}"),
    )
}

pub(crate) fn check(value: u64, maximum: u64, limit: &str) -> Result<()> {
    if value > maximum {
        return Err(exceeded(limit, maximum));
    }
    Ok(())
}

pub(crate) fn path(path: &Path, limits: &ExtractionLimits) -> Result<()> {
    check(
        path.as_os_str().len() as u64,
        limits.path_bytes as u64,
        "path bytes",
    )?;
    let depth = path
        .components()
        .filter(|part| {
            matches!(
                part,
                std::path::Component::Normal(_) | std::path::Component::ParentDir
            )
        })
        .count();
    check(depth as u64, limits.path_depth as u64, "path depth")
}

pub(crate) struct Budget {
    limits: ExtractionLimits,
    archive_bytes: Option<u64>,
    entries: u64,
    bytes: u64,
}

impl Budget {
    pub(crate) fn for_archive(archive_bytes: Option<u64>) -> Option<Self> {
        active().map(|limits| Self {
            limits,
            archive_bytes,
            entries: 0,
            bytes: 0,
        })
    }

    pub(crate) fn next_path(&self, member: &Path) -> Result<()> {
        check(
            self.entries.saturating_add(1),
            self.limits.entries,
            "member count",
        )?;
        path(member, &self.limits).map_err(|error| error.at_member(member))
    }

    pub(crate) fn add(&mut self, member: &Path, bytes: u64) -> Result<()> {
        self.next_path(member)?;
        check(bytes, self.limits.member_bytes, "member bytes")
            .map_err(|error| error.at_member(member))?;
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .ok_or_else(|| exceeded("total expanded bytes", self.limits.total_bytes))?;
        check(self.bytes, self.limits.total_bytes, "total expanded bytes")?;
        if let Some(archive_bytes) = self.archive_bytes {
            ratio(self.bytes, archive_bytes, self.limits.expansion_ratio)?;
        }
        self.entries += 1;
        Ok(())
    }
}

pub(crate) fn ratio(expanded: u64, packed: u64, ratio: u64) -> Result<()> {
    if expanded > packed.saturating_mul(ratio) {
        return Err(exceeded("expansion ratio", ratio));
    }
    Ok(())
}

/// Cap streaming output without returning the byte that would exceed the
/// budget. At the boundary, ask for one byte to distinguish EOF from excess.
pub(crate) struct Bounded<R> {
    inner: R,
    allowance: u64,
    maximum: u64,
    limit: &'static str,
}

impl<R> Bounded<R> {
    pub(crate) fn new(inner: R, maximum: u64, limit: &'static str) -> Self {
        Self {
            inner,
            allowance: maximum,
            maximum,
            limit,
        }
    }
}

impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.allowance == 0 {
            return match self.inner.read(&mut [0u8; 1])? {
                0 => Ok(0),
                _ => Err(io::Error::other(exceeded(self.limit, self.maximum))),
            };
        }
        let limit = self.allowance.min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..limit])?;
        self.allowance -= n as u64;
        Ok(n)
    }
}

pub(crate) type InputCount = Rc<Cell<u64>>;
pub(crate) struct CountInput<R>(pub R, pub InputCount);

impl<R: Read> Read for CountInput<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1.set(self.1.get().saturating_add(n as u64));
        Ok(n)
    }
}

pub(crate) struct StreamRatio<R> {
    inner: R,
    input: InputCount,
    expanded: u64,
    allowed: u64,
}

impl<R> StreamRatio<R> {
    pub(crate) fn new(inner: R, input: InputCount, allowed: u64) -> Self {
        Self {
            inner,
            input,
            expanded: 0,
            allowed,
        }
    }
}

impl<R: Read> Read for StreamRatio<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.expanded = self.expanded.saturating_add(n as u64);
        ratio(self.expanded, self.input.get(), self.allowed).map_err(io::Error::other)?;
        Ok(n)
    }
}

pub(crate) fn decoder_memory(default: u64) -> u64 {
    active().map_or(default, |limits| limits.decoder_memory_bytes.min(default))
}

pub(crate) fn zstd_window() -> u32 {
    decoder_memory(1 << 27).checked_ilog2().unwrap_or(0).max(10)
}

pub(crate) fn decoder_error(error: io::Error, maximum: u64) -> io::Error {
    let memory_limit = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<xz2::stream::Error>())
        .is_some_and(|inner| matches!(inner, xz2::stream::Error::MemLimit))
        || error.to_string().contains("too much memory for decoding");
    if memory_limit {
        let limit = exceeded("decoder memory", maximum);
        return io::Error::other(Error::new(
            limit.kind().clone(),
            format!("{limit}: {error}"),
        ));
    }
    error
}

pub(crate) struct DecoderMemory<R>(pub R, pub u64);

impl<R: Read> Read for DecoderMemory<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0
            .read(buffer)
            .map_err(|error| decoder_error(error, self.1))
    }
}

pub(crate) fn zstd_decoder<R: Read>(reader: R) -> Result<impl Read> {
    let window = zstd_window();
    if let Some(limits) = active() {
        check(1 << window, limits.decoder_memory_bytes, "decoder memory")?;
    }
    let mut decoder = zstd::stream::read::Decoder::new(reader)?;
    decoder.window_log_max(window)?;
    Ok(DecoderMemory(decoder, 1 << window))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_limit_stops_before_yielding_excess_bytes() {
        let mut bounded = Bounded::new(&b"abcd"[..], 3, "member bytes");
        let mut output = Vec::new();
        let error = bounded.read_to_end(&mut output).unwrap_err();
        assert_eq!(output, b"abc");
        assert_eq!(
            Error::from(error).kind(),
            &ErrorKind::LimitExceeded {
                limit: "member bytes".into()
            }
        );
        let mut exact = Bounded::new(&b"abc"[..], 3, "member bytes");
        assert_eq!(exact.read_to_end(&mut Vec::new()).unwrap(), 3);
    }
}
