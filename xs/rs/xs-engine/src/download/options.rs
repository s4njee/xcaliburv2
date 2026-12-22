use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
use ureq::http::{HeaderName, HeaderValue};
use url::Url;
use xs_download::{is_url, parse_url, Checksum, Request, Settings};

use crate::job_display::Mode;

/// The command line's choices: the downloads' settings and how the program runs them.
pub struct Options {
    pub settings: Settings,
    pub concurrent: usize,
    pub dry_run: bool,
    pub quiet: bool,
    pub progress: Mode,
}

impl Default for Options {
    fn default() -> Self {
        Self { settings: Settings::default(), concurrent: 4, dry_run: false, quiet: false, progress: Mode::Auto }
    }
}

fn safe_name(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && !matches!(bytes, b"." | b"..")
        && !bytes.contains(&b'/')
        && !bytes.contains(&b'\\')
        && !bytes.contains(&0)
}

fn file_name(url: &Url) -> Result<OsString, String> {
    let part = url.path().rsplit('/').next().unwrap_or_default();
    if part.is_empty() {
        return Ok("index.html".into());
    }
    // RFC 3986 path segments: a decoded slash must never become a path separator.
    let bytes: Vec<u8> = percent_encoding::percent_decode_str(part).collect();
    if !safe_name(&bytes) {
        return Err("unsafe URL filename; specify an output filename".into());
    }
    Ok(OsString::from_vec(bytes))
}

fn number(value: &str, name: &str, max: u64) -> Result<u64, String> {
    value.parse::<u64>().ok().filter(|n| (1..=max).contains(n)).ok_or_else(|| format!("{name} needs an integer from 1 to {max}"))
}

fn bytes(value: &str) -> Result<u64, String> {
    let (value, scale) = match value.as_bytes().last() {
        Some(b'k' | b'K') => (&value[..value.len() - 1], 1 << 10),
        Some(b'm' | b'M') => (&value[..value.len() - 1], 1 << 20),
        Some(b'g' | b'G') => (&value[..value.len() - 1], 1 << 30),
        _ => (value, 1),
    };
    value
        .parse::<u64>()
        .ok()
        .filter(|&n| n > 0)
        .and_then(|n| n.checked_mul(scale))
        .ok_or_else(|| "--min-split-size needs a positive size in bytes (optional K, M or G)".into())
}

fn boolean(value: Option<&OsStr>, name: &str) -> Result<bool, String> {
    match value.map(OsStr::as_bytes) {
        None | Some(b"true") => Ok(true),
        Some(b"false") => Ok(false),
        _ => Err(format!("{name} accepts true or false")),
    }
}

fn header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue), String> {
    let name = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|_| "invalid HTTP header name")?;
    if matches!(
        name.as_str(),
        "range"
            | "if-range"
            | "if-match"
            | "if-unmodified-since"
            | "host"
            | "accept-encoding"
            | "transfer-encoding"
            | "content-length"
            | "connection"
            | "proxy-authorization"
    ) {
        return Err(format!("{name} is managed by xs"));
    }
    let value = HeaderValue::from_str(value.trim()).map_err(|_| "invalid HTTP header value")?;
    Ok((name, value))
}

pub(super) fn parse(args: Vec<OsString>) -> Result<(Options, Vec<Request>), String> {
    let mut iter = args.into_iter();
    let mut opts = Options::default();
    let mut paths = Vec::new();
    let mut lists = Vec::new();
    let mut dir = None;
    let mut out = None;
    let mut positional = false;
    while let Some(arg) = iter.next() {
        let raw = arg.as_bytes();
        if positional || !raw.starts_with(b"-") || raw == b"-" {
            paths.push(arg);
            continue;
        }
        if raw == b"--" {
            positional = true;
            continue;
        }
        let (name, inline) = if raw.starts_with(b"--") {
            raw.iter().position(|&b| b == b'=').map_or((raw, None), |i| (&raw[..i], Some(OsStr::from_bytes(&raw[i + 1..]))))
        } else if raw.len() > 2 && matches!(raw[1], b'j' | b's' | b'x' | b'k' | b'd' | b'o' | b'i') {
            (&raw[..2], Some(OsStr::from_bytes(&raw[2..])))
        } else {
            (raw, None)
        };
        let name = std::str::from_utf8(name).map_err(|_| "invalid download option")?;
        let mut value = || inline.map(OsStr::to_owned).or_else(|| iter.next()).ok_or_else(|| format!("{name} needs a value"));
        let mut string = || value()?.into_string().map_err(|_| format!("{name} needs UTF-8"));
        match name {
            "--download" if inline.is_none() => {}
            "-j" | "--jobs" | "-s" | "--split" => opts.settings.connections = number(&string()?, name, 64)? as usize,
            "-x" | "--max-connection-per-server" => opts.settings.host_connections = Some(number(&string()?, name, 64)? as usize),
            "--max-concurrent-downloads" => opts.concurrent = number(&string()?, name, 32)? as usize,
            "-k" | "--min-split-size" => opts.settings.min_split = bytes(&string()?)?,
            "--max-tries" => opts.settings.tries = number(&string()?, name, 100)? as usize,
            "--retry-wait" => {
                opts.settings.retry_wait = Duration::from_secs(
                    string()?.parse::<u64>().ok().filter(|&n| n <= 3600).ok_or("--retry-wait needs seconds from 0 to 3600")?,
                )
            }
            "--timeout" => opts.settings.timeout = Duration::from_secs(number(&string()?, name, 3600)?),
            "--connect-timeout" => opts.settings.connect_timeout = Duration::from_secs(number(&string()?, name, 3600)?),
            "--user-agent" => {
                let user_agent = string()?;
                HeaderValue::from_str(&user_agent).map_err(|_| "invalid HTTP user agent")?;
                opts.settings.user_agent = user_agent;
            }
            "--referer" => opts.settings.headers.push(header("referer", &string()?)?),
            "--header" => {
                let text = string()?;
                let (key, value) = text.split_once(':').ok_or("--header needs 'Name: value'")?;
                opts.settings.headers.push(header(key, value)?);
            }
            "--checksum" => opts.settings.checksum = Some(Checksum::parse(&string()?)?),
            "-c" | "--continue" => opts.settings.resume = boolean(inline, name)?,
            "--no-continue" if inline.is_none() => opts.settings.resume = false,
            "--allow-overwrite" => opts.settings.overwrite = boolean(inline, name)?,
            "-d" | "--dir" => dir = Some(PathBuf::from(value()?)),
            "-o" | "--out" => out = Some(value()?),
            "-i" | "--input-file" => lists.push(value()?),
            "-q" | "--quiet" => opts.quiet = boolean(inline, name)?,
            "-n" | "--dry-run" => opts.dry_run = boolean(inline, name)?,
            "-P" | "--progress" => {
                opts.progress = Mode::parse(match inline {
                    Some(s) => s.to_str().ok_or("invalid --progress value")?,
                    None => "always",
                })?;
            }
            "--no-progress" if inline.is_none() => opts.progress = Mode::Never,
            _ => return Err(format!("{name}: unsupported download option")),
        }
    }

    let positional_dest = if paths.last().is_some_and(|p| !is_url(p)) { paths.pop() } else { None };
    if positional_dest.as_ref().is_some_and(|p| crate::cli::parse_remote(p).remote) {
        return Err("downloads require a local destination and HTTP(S) sources".into());
    }
    let mut urls: Vec<Url> =
        paths.into_iter().map(|arg| parse_url(arg.to_str().ok_or("URL must be UTF-8")?)).collect::<Result<_, _>>()?;
    for list in lists {
        let contents = if list == "-" { std::io::read_to_string(std::io::stdin()) } else { std::fs::read_to_string(&list) }
            .map_err(|e| format!("cannot read URL list: {e}"))?;
        for line in contents.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
            if line.chars().any(char::is_whitespace) {
                return Err("the input file takes one HTTP(S) URL per line".into());
            }
            urls.push(parse_url(line)?);
        }
    }
    if urls.is_empty() {
        return Err("expected at least one HTTP(S) URL".into());
    }
    if let Some(name) = &out {
        if !safe_name(name.as_bytes()) {
            return Err("--out takes a filename; use --dir for the folder".into());
        }
    }
    if urls.len() > 1 && (out.is_some() || opts.settings.checksum.is_some()) {
        return Err("--out and --checksum require a single URL".into());
    }
    if dir.is_some() && positional_dest.is_some() {
        return Err("use either --dir or a positional destination".into());
    }
    let dest = positional_dest.map(PathBuf::from);
    let dest_is_dir =
        dest.as_ref().is_some_and(|d| d.is_dir() || d.as_os_str().as_bytes().ends_with(b"/") || urls.len() > 1 || out.is_some());
    let exact = dest.as_ref().filter(|_| !dest_is_dir);
    let folder = dir.as_deref().or_else(|| dest.as_deref().filter(|_| dest_is_dir)).unwrap_or(Path::new("."));
    let mut seen = std::collections::HashSet::new();
    let jobs = urls
        .into_iter()
        .map(|url| {
            let path = if let Some(p) = exact {
                p.to_path_buf()
            } else if let Some(out) = &out {
                folder.join(out)
            } else {
                folder.join(file_name(&url)?)
            };
            if !seen.insert(path.clone()) {
                return Err(format!("multiple URLs would write {}", path.display()));
            }
            Ok(Request { url, path })
        })
        .collect::<Result<_, String>>()?;
    Ok((opts, jobs))
}
