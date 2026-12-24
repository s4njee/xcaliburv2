//! HTTPS archive input. Read only positioned ranges for ZIP and seekable
//! tar.zst. Other formats use a temporary file fed by one streaming GET.
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, Read, Seek, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use ureq::Agent;
use ureq::http::{Response, StatusCode, header};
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
) -> io::Result<Response<ureq::Body>> {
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

fn range(response: &Response<ureq::Body>) -> io::Result<(u64, u64, u64)> {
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

fn ensure_identity(response: &Response<ureq::Body>) -> io::Result<()> {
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

/// The address without what may be secret in it: a password, or the query of a signed link.
pub fn shown(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = host.rsplit('@').next().unwrap_or(host);
    format!("{scheme}://{host}{path}")
}

/// The name of the file at `url`, for a folder or file made from it.
pub fn file_name(url: &str) -> OsString {
    let shown = shown(url);
    let path = shown.split_once("://").map_or("", |(_, rest)| rest);
    let last = path.rsplit_once('/').map_or("", |(_, last)| last);
    let mut name = Vec::with_capacity(last.len());
    let mut bytes = last.as_bytes();
    while let Some((&byte, rest)) = bytes.split_first() {
        bytes = rest;
        let digits = rest.first_chunk::<2>();
        let decoded = digits
            .filter(|digits| byte == b'%' && digits.iter().all(u8::is_ascii_hexdigit))
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        if decoded.is_some() {
            bytes = &rest[2..];
        }
        name.push(decoded.unwrap_or(byte));
    }
    if matches!(&name[..], b"" | b"." | b".." | b"-") || name.iter().any(|b| matches!(b, b'/' | 0))
    {
        return "archive".into();
    }
    OsString::from_vec(name)
}

/// What is at a URL, as it arrives.
pub struct Body {
    reader: ureq::BodyReader<'static>,
    url: String,
    pub len: Option<u64>,
}

impl Read for Body {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buffer).map_err(|error| {
            if error.kind() == io::ErrorKind::Interrupted {
                return error;
            }
            let message = format!("downloading {} stopped: {error}", self.url);
            io::Error::other(message)
        })
    }
}

pub fn open(url: &str) -> Result<Body> {
    let agent = agent(url, false)?;
    let response = request(&agent, url, None, None)?;
    let shown = shown(url);
    match response.status() {
        StatusCode::OK => {}
        StatusCode::NOT_FOUND | StatusCode::GONE => {
            let error = io::Error::from_raw_os_error(libc::ENOENT);
            return Err(Error::from(error).context(format!("HTTP 404 opening {shown}")));
        }
        status => return Err(io::Error::other(format!("HTTP {status} opening {shown}")).into()),
    }
    ensure_identity(&response)?;
    let len = response.body().content_length();
    Ok(Body {
        reader: response.into_body().into_reader(),
        url: shown,
        len,
    })
}

fn agent(url: &str, short: bool) -> Result<Agent> {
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
    let wait = Some(Duration::from_secs(30));
    Ok(Agent::config_builder()
        .https_only(!loopback)
        .max_redirects(if loopback { 0 } else { 5 })
        .http_status_as_error(false)
        .timeout_connect(wait)
        .timeout_recv_response(wait)
        // A whole archive may take longer.
        .timeout_global(wait.filter(|_| short))
        .build()
        .new_agent())
}

pub fn index(path: &Path, progress: &Progress) -> Result<ArchiveIndex> {
    let url = path
        .to_str()
        .ok_or_else(|| Error::invalid_request("archive URL must be UTF-8"))?;
    let whole = agent(url, false)?;
    let agent = agent(url, true)?;
    let mut initial = request(&whole, url, Some((0, 7)), None)?;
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
        initial = request(&whole, url, None, etag.as_deref())?;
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
        return Err(
            io::Error::other(format!("HTTP {} opening {}", initial.status(), shown(url))).into(),
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_shown_without_secrets_and_gives_a_safe_name() {
        let url = "https://me:secret@host.example:8443/a%20b/x%20y.tar.gz?token=secret#there";
        assert_eq!(shown(url), "https://host.example:8443/a%20b/x%20y.tar.gz");
        assert_eq!(file_name(url), "x y.tar.gz");
        for (path, name) in [
            ("", "archive"),
            ("/", "archive"),
            ("/a/%2e%2e", "archive"),
            ("/a%2Fb", "archive"),
            ("/%00", "archive"),
            ("/-", "archive"),
            ("/50%.zip", "50%.zip"),
            ("/%zz", "%zz"),
            ("/x.tgz?f=/y", "x.tgz"),
        ] {
            assert_eq!(file_name(&format!("https://h{path}")), name, "{path}");
        }
    }
}
