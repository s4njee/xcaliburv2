//! HTTPS archive input. Read only positioned ranges for ZIP and seekable
//! tar.zst. Other formats use a temporary file fed by one streaming GET.
use std::collections::VecDeque;
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use ureq::http::{Response, StatusCode, header};
use ureq::{Agent, Body};
use xc_core::archive::Format;
use xc_core::browse::{ArchiveIndex, ArchiveSource, IndexCache, OpenOptions};
use xc_core::codec::Filter;
use xc_core::progress::Progress;
use xc_core::{Error, Result};

const BLOCK: u64 = 64 * 1024;

pub fn is_url(path: &Path) -> bool {
    path.to_str()
        .is_some_and(|url| url.starts_with("https://") || url.starts_with("http://"))
}

fn request(
    agent: &Agent,
    url: &str,
    range: Option<(u64, u64)>,
    tag: Option<&str>,
) -> io::Result<Response<Body>> {
    let mut last = None;
    for _ in 0..3 {
        xc_core::check_interrupt()?;
        let mut request = agent.get(url).header(header::ACCEPT_ENCODING, "identity");
        if let Some((start, end)) = range {
            request = request.header(header::RANGE, format!("bytes={start}-{end}"));
        }
        if let Some(tag) = tag {
            request = request.header(header::IF_MATCH, tag);
        }
        match request.call() {
            Ok(response)
                if !response.status().is_server_error()
                    && response.status() != StatusCode::TOO_MANY_REQUESTS =>
            {
                return Ok(response);
            }
            Ok(response) => last = Some(io::Error::other(format!("HTTP {}", response.status()))),
            Err(error) => last = Some(io::Error::other(error)),
        }
    }
    Err(last.expect("at least one request"))
}

fn range(response: &Response<Body>) -> io::Result<(u64, u64, u64)> {
    let attempt = (|| {
        let header = response
            .headers()
            .get(header::CONTENT_RANGE)?
            .to_str()
            .ok()?;
        let (span, total) = header.strip_prefix("bytes ")?.split_once('/')?;
        let (start, end) = span.split_once('-')?;
        let (start, end, total) = (start.parse().ok()?, end.parse().ok()?, total.parse().ok()?);
        (start <= end && end < total).then_some((start, end, total))
    })();
    attempt.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "server returned an invalid Content-Range",
        )
    })
}

fn range_required() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "the server does not support HTTP byte ranges for this archive; download it first",
    )
}

fn ensure_identity(response: &Response<Body>) -> io::Result<()> {
    if response
        .headers()
        .get(header::CONTENT_ENCODING)
        .is_some_and(|value| value != "identity")
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "server encoded the archive response; byte ranges require identity encoding",
        ));
    }
    Ok(())
}

struct HttpSource {
    agent: Agent,
    url: String,
    len: u64,
    etag: Option<String>,
    frame_exact: bool,
    cache: Mutex<VecDeque<(u64, Vec<u8>)>>,
}
impl std::fmt::Debug for HttpSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpSource")
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}
impl HttpSource {
    fn fetch(&self, start: u64, buf: &mut [u8]) -> io::Result<()> {
        let end = start + buf.len() as u64 - 1;
        for attempt in 0..3 {
            let mut response = request(
                &self.agent,
                &self.url,
                Some((start, end)),
                self.etag.as_deref(),
            )?;
            if response.status() == StatusCode::PRECONDITION_FAILED {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the remote archive changed during reading",
                ));
            }
            if response.status() != StatusCode::PARTIAL_CONTENT {
                return Err(range_required());
            }
            ensure_identity(&response)?;
            if range(&response)? != (start, end, self.len)
                || self.etag.as_deref().is_some_and(|tag| {
                    response
                        .headers()
                        .get(header::ETAG)
                        .and_then(|actual| actual.to_str().ok())
                        != Some(tag)
                })
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the server returned a range for a different archive",
                ));
            }
            match response.body_mut().as_reader().read_exact(buf) {
                Ok(()) => return Ok(()),
                Err(error) if attempt == 2 => return Err(error),
                Err(_) => xc_core::check_interrupt()?,
            }
        }
        unreachable!("range retried")
    }
}
impl ArchiveSource for HttpSource {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&self, out: &mut [u8], offset: u64) -> io::Result<usize> {
        let n = self.len.saturating_sub(offset).min(out.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        if self.frame_exact || n >= BLOCK as usize {
            self.fetch(offset, &mut out[..n])?;
            return Ok(n);
        }
        let start = offset / BLOCK * BLOCK;
        let at = (offset - start) as usize;
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| io::Error::other("archive range cache unavailable"))?;
        let chunk = if let Some((_, chunk)) = cache.iter().find(|(block, _)| *block == start) {
            chunk
        } else {
            let mut buf = vec![0; self.len.saturating_sub(start).min(BLOCK) as usize];
            self.fetch(start, &mut buf)?;
            if cache.len() == 6 {
                cache.pop_front();
            }
            cache.push_back((start, buf));
            &cache.back().unwrap().1
        };
        let n = n.min(chunk.len() - at);
        out[..n].copy_from_slice(&chunk[at..at + n]);
        Ok(n)
    }
}

pub fn index(path: &Path, progress: &Progress) -> Result<ArchiveIndex> {
    let url = path
        .to_str()
        .ok_or_else(|| Error::invalid_request("archive URL must be UTF-8"))?;
    // Plain HTTP is permitted only for a loopback server (for local use and
    // interoperability tests). Redirects from HTTPS may not downgrade TLS.
    let host = url
        .strip_prefix("http://")
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default();
    let loopback = ["127.0.0.1", "localhost", "[::1]"].iter().any(|name| {
        host == *name
            || host
                .strip_prefix(name)
                .and_then(|rest| rest.strip_prefix(':'))
                .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
    });
    if !url.starts_with("https://") && !loopback {
        return Err(Error::invalid_request("use an HTTPS archive URL"));
    }
    let agent = Agent::config_builder()
        .https_only(!loopback)
        .max_redirects(if loopback { 0 } else { 5 })
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .new_agent();
    let mut initial = request(&agent, url, Some((0, 7)), None)?;
    ensure_identity(&initial)?;
    let mut options = OpenOptions::new().progress(progress.clone());
    if let Some(dir) = IndexCache::default_location() {
        options = options.cache(IndexCache::new(dir));
    }
    if initial.status() == StatusCode::PARTIAL_CONTENT {
        let (start, end, len) = range(&initial)?;
        if start != 0 || end >= 8 {
            return Err(Error::invalid_request(
                "unexpected HTTP archive signature range",
            ));
        }
        let etag = initial
            .headers()
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok())
            .filter(|tag| tag.starts_with('"') && tag.ends_with('"'))
            .map(str::to_owned);
        let mut prefix = vec![0; (end + 1) as usize];
        initial.body_mut().as_reader().read_exact(&mut prefix)?;
        let source = Arc::new(HttpSource {
            agent: agent.clone(),
            url: url.to_owned(),
            len,
            etag: etag.clone(),
            frame_exact: Format::detect(&prefix) == Format::Tar(Filter::Zstd),
            cache: Mutex::default(),
        });
        let use_ranges = match Format::detect(&prefix) {
            Format::Zip => true,
            Format::Tar(Filter::Zstd) if len >= 4 => {
                let mut magic = [0; 4];
                source.fetch(len - 4, &mut magic)?;
                magic == [0xb1, 0xea, 0x92, 0x8f]
            }
            // A prefixed ZIP presents as an executable signature.
            _ => prefix.starts_with(b"MZ") || prefix.starts_with(b"\x7fELF"),
        };
        if use_ranges {
            return ArchiveIndex::open_source(path, source, etag.as_deref(), &options);
        }
        initial = request(&agent, url, None, etag.as_deref())?;
    } else if initial.status() == StatusCode::OK {
        let mut prefix = Vec::new();
        let mut body = initial.body_mut().as_reader();
        (&mut body).take(8).read_to_end(&mut prefix)?;
        if matches!(
            Format::detect(&prefix),
            Format::Zip | Format::Tar(Filter::Zstd)
        ) {
            return Err(range_required().into());
        }
        return spool(path, &mut io::Cursor::new(prefix).chain(body), &options);
    }
    if initial.status() != StatusCode::OK {
        return Err(io::Error::other(format!(
            "HTTP {} opening {}",
            initial.status(),
            path.display()
        ))
        .into());
    }
    ensure_identity(&initial)?;
    spool(path, &mut initial.body_mut().as_reader(), &options)
}
fn spool(path: &Path, data: &mut dyn Read, options: &OpenOptions) -> Result<ArchiveIndex> {
    let mut file = tempfile::tempfile()?;
    xc_core::copy(data, &mut file)?;
    file.flush()?;
    file.rewind()?;
    ArchiveIndex::open_file(path, file, options)
}
