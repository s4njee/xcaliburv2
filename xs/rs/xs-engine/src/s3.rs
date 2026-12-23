//! A small client for S3-compatible object storage (F12): AWS Signature Version 4 on
//! `aws-lc-rs`, HTTPS through `ureq`. It does what objstore.rs needs and nothing more: list a
//! prefix, read an object or a range of one, write one (whole or in parts), and delete.
//!
//! Credentials come from the environment (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`,
//! `AWS_SESSION_TOKEN`) or the shared credentials file (`~/.aws/credentials`, profile
//! `AWS_PROFILE` or `default`). The region comes from `AWS_REGION`, `AWS_DEFAULT_REGION`
//! or `~/.aws/config`, and is corrected from the bucket's own answer. `AWS_ENDPOINT_URL_S3`
//! (or `AWS_ENDPOINT_URL`) names another S3-compatible service, addressed path-style.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::{digest, hmac};
use ureq::http;

/// Where a transfer reads or writes: `s3://BUCKET/PREFIX`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub bucket: String,
    /// The key prefix as written, without the leading slash; it may end in '/'.
    pub prefix: String,
}

impl Location {
    pub fn parse(url: &[u8]) -> Result<Location, String> {
        let text = std::str::from_utf8(url).map_err(|_| "an s3:// address must be UTF-8".to_string())?;
        let rest = text.strip_prefix("s3://").ok_or_else(|| format!("not an s3:// address: {text}"))?;
        let (bucket, prefix) = match rest.find('/') {
            Some(at) => (&rest[..at], &rest[at + 1..]),
            None => (rest, ""),
        };
        let valid = (3..=63).contains(&bucket.len())
            && bucket.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-' || b == b'_');
        if !valid {
            return Err(format!("not a bucket name: \"{bucket}\" (s3://BUCKET/PREFIX)"));
        }
        if prefix.split('/').any(|part| part == "." || part == "..") {
            return Err(format!("an object prefix may not contain . or .. ({text})"));
        }
        Ok(Location { bucket: bucket.to_string(), prefix: prefix.to_string() })
    }
}

#[derive(Clone)]
pub struct Credentials {
    pub access_key: String,
    pub secret_key: String,
    pub token: Option<String>,
}

/// One object of a listing.
#[derive(Clone, Debug, Default)]
pub struct Object {
    pub key: String,
    pub size: u64,
    pub etag: String,
    /// `LastModified`, in seconds since the epoch: when it was written, not the file's mtime.
    pub modified: i64,
}

/// An object's size, ETag and user metadata (`x-amz-meta-*`, without the prefix).
#[derive(Clone, Debug, Default)]
pub struct Head {
    pub size: u64,
    pub etag: String,
    pub modified: i64,
    pub meta: BTreeMap<String, String>,
}

struct Response {
    status: u16,
    headers: http::HeaderMap,
    body: Vec<u8>,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    fn etag(&self) -> String {
        self.header("etag").unwrap_or("").trim_matches('"').to_string()
    }
}

pub struct Client {
    agent: ureq::Agent,
    credentials: Credentials,
    region: String,
    /// `https` or `http` (a custom endpoint only).
    scheme: String,
    /// The host (and port) requests go to.
    host: String,
    /// Path-style: the bucket is the first path segment rather than part of the host name.
    path_style: bool,
    custom: bool,
    bucket: String,
}

const RETRIES: u32 = 6;

impl Client {
    /// Connect to `bucket`: find credentials and its region, and check it can be reached.
    pub fn connect(bucket: &str) -> Result<Client, String> {
        let credentials = load_credentials()?;
        let endpoint = env_value("AWS_ENDPOINT_URL_S3").or_else(|| env_value("AWS_ENDPOINT_URL"));
        let region = env_value("AWS_REGION")
            .or_else(|| env_value("AWS_DEFAULT_REGION"))
            .or_else(|| config_value("region"))
            .unwrap_or_else(|| "us-east-1".to_string());
        let config = ureq::Agent::config_builder()
            .tls_config(crate::transport::http_tls_config())
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(300)))
            // A connection that stops moving: some paths lose large packets, and the
            // connection stalls until the kernel gives up minutes later. A retry gets another.
            .timeout_per_read(Some(Duration::from_secs(30)))
            .timeout_per_write(Some(Duration::from_secs(30)))
            .max_idle_connections_per_host(64)
            .user_agent("xs")
            .build();
        let agent: ureq::Agent = config.into();
        let mut client = match endpoint {
            Some(url) => {
                let (scheme, host) = match url.split_once("://") {
                    Some((scheme, rest)) => (scheme.to_string(), rest.trim_end_matches('/').to_string()),
                    None => ("https".to_string(), url.trim_end_matches('/').to_string()),
                };
                if scheme != "https" && scheme != "http" {
                    return Err(format!("AWS_ENDPOINT_URL: unsupported scheme {scheme}"));
                }
                Client { agent, credentials, region, scheme, host, path_style: true, custom: true, bucket: bucket.to_string() }
            }
            None => {
                let mut client = Client {
                    agent,
                    credentials,
                    region: String::new(),
                    scheme: "https".to_string(),
                    host: String::new(),
                    path_style: false,
                    custom: false,
                    bucket: bucket.to_string(),
                };
                client.set_region(&region);
                client
            }
        };
        // HEAD on the bucket: it exists, these credentials may use it, and AWS names its region.
        for _ in 0..2 {
            let response = client.request("HEAD", "", &[], &[], &[], None).map_err(|error| error.to_string())?;
            match response.status {
                200 => return Ok(client),
                301 | 400 if !client.custom => match response.header("x-amz-bucket-region") {
                    Some(region) if region != client.region => {
                        let region = region.to_string();
                        client.set_region(&region);
                        continue;
                    }
                    _ => {}
                },
                403 => {
                    return Err(format!(
                        "access denied to bucket {bucket} (check the credentials, and that they may list the bucket)"
                    ))
                }
                404 => return Err(format!("no such bucket: {bucket}")),
                _ => {}
            }
            return Err(format!("bucket {bucket}: HTTP {}", response.status));
        }
        Err(format!("bucket {bucket}: could not find its region"))
    }

    fn set_region(&mut self, region: &str) {
        self.region = region.to_string();
        // A bucket name with dots does not match the wildcard certificate: path-style.
        self.path_style = self.bucket.contains('.');
        self.host = if self.path_style {
            format!("s3.{region}.amazonaws.com")
        } else {
            format!("{}.s3.{region}.amazonaws.com", self.bucket)
        };
    }

    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    /// One signed request, retried on network errors, throttling and server errors.
    fn request(
        &self,
        method: &str,
        key: &str,
        query: &[(&str, &str)],
        headers: &[(String, String)],
        body: &[u8],
        limit: Option<u64>,
    ) -> io::Result<Response> {
        let mut attempt = 0;
        loop {
            let result = self.request_once(method, key, query, headers, body, limit);
            if let (Err(error), true) = (&result, std::env::var_os("XS_S3_DEBUG").is_some()) {
                eprintln!("s3: {method} {key}: {error}");
            }
            let retry = match &result {
                Ok(response) => {
                    response.status >= 500
                        || response.status == 429
                        || (response.status == 400 && error_code(&response.body) == "RequestTimeout")
                        || (response.status == 403 && error_code(&response.body) == "RequestTimeTooSkewed")
                }
                Err(_) => true,
            };
            attempt += 1;
            if !retry || attempt >= RETRIES {
                return result;
            }
            std::thread::sleep(Duration::from_millis(200 << attempt.min(6)));
        }
    }

    fn request_once(
        &self,
        method: &str,
        key: &str,
        query: &[(&str, &str)],
        headers: &[(String, String)],
        body: &[u8],
        limit: Option<u64>,
    ) -> io::Result<Response> {
        let path = if self.path_style {
            format!("/{}/{}", self.bucket, uri_encode(key, false))
        } else {
            format!("/{}", uri_encode(key, false))
        };
        let query = canonical_query(query);
        let amz_date = amz_date(SystemTime::now());
        let payload = hex(digest::digest(&digest::SHA256, body).as_ref());
        let mut signed: Vec<(String, String)> = vec![
            ("host".to_string(), self.host.clone()),
            ("x-amz-content-sha256".to_string(), payload.clone()),
            ("x-amz-date".to_string(), amz_date.clone()),
        ];
        if let Some(token) = &self.credentials.token {
            signed.push(("x-amz-security-token".to_string(), token.clone()));
        }
        let mut unsigned = Vec::new();
        for (name, value) in headers {
            let name = name.to_ascii_lowercase();
            if name.starts_with("x-amz-") {
                signed.push((name, value.clone()));
            } else {
                unsigned.push((name, value.clone()));
            }
        }
        let authorization = authorization(method, &path, &query, &signed, &payload, &amz_date, &self.credentials, &self.region);
        let uri = if query.is_empty() {
            format!("{}://{}{}", self.scheme, self.host, path)
        } else {
            format!("{}://{}{}?{}", self.scheme, self.host, path, query)
        };
        let mut builder = http::Request::builder().method(method).uri(&uri);
        for (name, value) in signed.iter().chain(&unsigned) {
            if name != "host" {
                builder = builder.header(name.as_str(), value.as_str());
            }
        }
        builder = builder.header("authorization", authorization);
        let request = builder.body(body.to_vec()).map_err(|error| io::Error::other(format!("S3 request: {error}")))?;
        let debug = std::env::var_os("XS_S3_DEBUG").is_some();
        if debug {
            eprintln!("s3: {method} {uri} ({} bytes)", body.len());
        }
        let started = std::time::Instant::now();
        let response = self.agent.run(request).map_err(|error| io::Error::other(format!("{}: {error}", self.host)))?;
        let status = response.status().as_u16();
        if debug {
            eprintln!("s3: {method} {uri} -> {status} after {:.1}s", started.elapsed().as_secs_f64());
        }
        let headers = response.headers().clone();
        let body = if method == "HEAD" {
            Vec::new()
        } else {
            response
                .into_body()
                .with_config()
                .limit(limit.unwrap_or(64 << 20))
                .read_to_vec()
                .map_err(|error| io::Error::other(format!("{}: {error}", self.host)))?
        };
        Ok(Response { status, headers, body })
    }

    fn failed(&self, what: &str, key: &str, response: &Response) -> io::Error {
        let code = error_code(&response.body);
        let message = xml_value(&response.body, "Message").unwrap_or_default();
        let detail = match (code.is_empty(), message.is_empty()) {
            (true, _) => format!("HTTP {}", response.status),
            (false, true) => format!("HTTP {} {code}", response.status),
            (false, false) => format!("HTTP {} {code}: {message}", response.status),
        };
        let kind = match response.status {
            403 => io::ErrorKind::PermissionDenied,
            404 => io::ErrorKind::NotFound,
            _ => io::ErrorKind::Other,
        };
        io::Error::new(kind, format!("{what} s3://{}/{key}: {detail}", self.bucket))
    }

    /// Every object under `prefix`, in key order.
    pub fn list(&self, prefix: &str) -> io::Result<Vec<Object>> {
        let mut objects = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut query = vec![("list-type", "2"), ("encoding-type", "url"), ("prefix", prefix)];
            if let Some(token) = &token {
                query.push(("continuation-token", token));
            }
            let response = self.request("GET", "", &query, &[], &[], None)?;
            if response.status != 200 {
                return Err(self.failed("list", prefix, &response));
            }
            for item in xml_elements(&response.body, "Contents") {
                let key = url_decode(&xml_value(item, "Key").unwrap_or_default());
                let size = xml_value(item, "Size").and_then(|size| size.parse().ok()).unwrap_or(0);
                let etag = xml_value(item, "ETag").unwrap_or_default().trim_matches('"').to_string();
                let modified = xml_value(item, "LastModified").and_then(|time| parse_iso8601(&time)).unwrap_or(0);
                objects.push(Object { key, size, etag, modified });
            }
            let truncated = xml_value(&response.body, "IsTruncated").is_some_and(|value| value == "true");
            token = xml_value(&response.body, "NextContinuationToken");
            if !truncated || token.is_none() {
                break;
            }
        }
        Ok(objects)
    }

    /// An object's size, ETag and metadata; `None` when there is no such object.
    pub fn head(&self, key: &str) -> io::Result<Option<Head>> {
        let response = self.request("HEAD", key, &[], &[], &[], None)?;
        match response.status {
            200 => {
                let mut meta = BTreeMap::new();
                for (name, value) in &response.headers {
                    if let (Some(name), Ok(value)) = (name.as_str().strip_prefix("x-amz-meta-"), value.to_str()) {
                        meta.insert(name.to_string(), value.to_string());
                    }
                }
                Ok(Some(Head {
                    size: response.header("content-length").and_then(|size| size.parse().ok()).unwrap_or(0),
                    etag: response.etag(),
                    modified: response.header("last-modified").and_then(parse_http_date).unwrap_or(0),
                    meta,
                }))
            }
            404 => Ok(None),
            _ => Err(self.failed("head", key, &response)),
        }
    }

    /// `length` bytes of an object from `offset`, as long as its ETag is still `etag`.
    pub fn get_range(&self, key: &str, etag: &str, offset: u64, length: u64) -> io::Result<Vec<u8>> {
        let mut headers = Vec::new();
        if length > 0 {
            headers.push(("range".to_string(), format!("bytes={offset}-{}", offset + length - 1)));
        }
        if !etag.is_empty() {
            headers.push(("if-match".to_string(), format!("\"{etag}\"")));
        }
        let response = self.request("GET", key, &[], &headers, &[], Some(length + 1024))?;
        match response.status {
            200 | 206 => Ok(response.body),
            412 => Err(io::Error::other(format!("s3://{}/{key} changed while it was read", self.bucket))),
            // An empty object has no range to satisfy.
            416 if offset == 0 => Ok(Vec::new()),
            _ => Err(self.failed("read", key, &response)),
        }
    }

    /// A whole object, or `None` when there is none.
    pub fn get(&self, key: &str) -> io::Result<Option<Vec<u8>>> {
        let response = self.request("GET", key, &[], &[], &[], Some(1 << 30))?;
        match response.status {
            200 => Ok(Some(response.body)),
            404 => Ok(None),
            _ => Err(self.failed("read", key, &response)),
        }
    }

    /// Write a whole object; its ETag.
    pub fn put(&self, key: &str, body: &[u8], meta: &[(String, String)]) -> io::Result<String> {
        let response = self.request("PUT", key, &[], meta, body, None)?;
        if response.status != 200 {
            return Err(self.failed("write", key, &response));
        }
        Ok(response.etag())
    }

    pub fn create_multipart(&self, key: &str, meta: &[(String, String)]) -> io::Result<String> {
        let response = self.request("POST", key, &[("uploads", "")], meta, &[], None)?;
        if response.status != 200 {
            return Err(self.failed("write", key, &response));
        }
        xml_value(&response.body, "UploadId")
            .ok_or_else(|| io::Error::other(format!("write s3://{}/{key}: no upload id in the answer", self.bucket)))
    }

    pub fn upload_part(&self, key: &str, upload: &str, number: u32, body: &[u8]) -> io::Result<String> {
        let number = number.to_string();
        let response = self.request("PUT", key, &[("partNumber", &number), ("uploadId", upload)], &[], body, None)?;
        if response.status != 200 {
            return Err(self.failed("write", key, &response));
        }
        Ok(response.etag())
    }

    /// Join the parts, given by number and ETag in order; the object's ETag.
    pub fn complete_multipart(&self, key: &str, upload: &str, parts: &[(u32, String)]) -> io::Result<String> {
        let mut body = String::from("<CompleteMultipartUpload>");
        for (number, etag) in parts {
            body.push_str(&format!("<Part><PartNumber>{number}</PartNumber><ETag>\"{etag}\"</ETag></Part>"));
        }
        body.push_str("</CompleteMultipartUpload>");
        let response = self.request("POST", key, &[("uploadId", upload)], &[], body.as_bytes(), None)?;
        // A 200 may still carry an error, sent once the parts were found not to fit.
        if response.status != 200 || !xml_elements(&response.body, "Error").is_empty() {
            return Err(self.failed("write", key, &response));
        }
        Ok(xml_value(&response.body, "ETag").unwrap_or_default().trim_matches('"').to_string())
    }

    pub fn abort_multipart(&self, key: &str, upload: &str) {
        let _ = self.request("DELETE", key, &[("uploadId", upload)], &[], &[], None);
    }

    pub fn delete(&self, key: &str) -> io::Result<()> {
        let response = self.request("DELETE", key, &[], &[], &[], None)?;
        if response.status != 204 && response.status != 200 && response.status != 404 {
            return Err(self.failed("delete", key, &response));
        }
        Ok(())
    }
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn aws_file(variable: &str, name: &str) -> Option<PathBuf> {
    env_value(variable)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".aws").join(name)))
}

fn profile() -> String {
    env_value("AWS_PROFILE").unwrap_or_else(|| "default".to_string())
}

/// `key = value` of `section` in an INI file.
fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') || line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            inside = name.trim() == section;
            continue;
        }
        if inside {
            if let Some((name, value)) = line.split_once('=') {
                if name.trim() == key {
                    return Some(value.trim().to_string());
                }
            }
        }
    }
    None
}

fn config_value(key: &str) -> Option<String> {
    let text = std::fs::read_to_string(aws_file("AWS_CONFIG_FILE", "config")?).ok()?;
    let profile = profile();
    let section = if profile == "default" { profile.clone() } else { format!("profile {profile}") };
    ini_value(&text, &section, key)
}

fn load_credentials() -> Result<Credentials, String> {
    if let (Some(access_key), Some(secret_key)) = (env_value("AWS_ACCESS_KEY_ID"), env_value("AWS_SECRET_ACCESS_KEY")) {
        return Ok(Credentials { access_key, secret_key, token: env_value("AWS_SESSION_TOKEN") });
    }
    let profile = profile();
    let from_file = |text: &str, section: &str| -> Option<Credentials> {
        Some(Credentials {
            access_key: ini_value(text, section, "aws_access_key_id")?,
            secret_key: ini_value(text, section, "aws_secret_access_key")?,
            token: ini_value(text, section, "aws_session_token"),
        })
    };
    if let Some(text) = aws_file("AWS_SHARED_CREDENTIALS_FILE", "credentials").and_then(|path| std::fs::read_to_string(path).ok())
    {
        if let Some(credentials) = from_file(&text, &profile) {
            return Ok(credentials);
        }
    }
    // Static keys may sit in the config file too.
    if let Some(text) = aws_file("AWS_CONFIG_FILE", "config").and_then(|path| std::fs::read_to_string(path).ok()) {
        let section = if profile == "default" { profile.clone() } else { format!("profile {profile}") };
        if let Some(credentials) = from_file(&text, &section) {
            return Ok(credentials);
        }
    }
    Err(format!(
        "no S3 credentials: set AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY, or add profile \"{profile}\" to ~/.aws/credentials"
    ))
}

// --- Signature Version 4 ---

/// RFC 3986 encoding as SigV4 wants it: unreserved characters stay, '/' too in a path.
pub fn uri_encode(text: &str, slash: bool) -> String {
    let mut out = String::with_capacity(text.len() * 3 / 2);
    for &byte in text.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') || (byte == b'/' && !slash) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn canonical_query(query: &[(&str, &str)]) -> String {
    let mut pairs: Vec<(String, String)> = query.iter().map(|(k, v)| (uri_encode(k, true), uri_encode(v, true))).collect();
    pairs.sort();
    pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hmac_sign(key: &[u8], data: &[u8]) -> Vec<u8> {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data).as_ref().to_vec()
}

/// The `Authorization` header for a request whose `headers` are all signed.
#[allow(clippy::too_many_arguments)]
fn authorization(
    method: &str,
    path: &str,
    query: &str,
    headers: &[(String, String)],
    payload: &str,
    amz_date: &str,
    credentials: &Credentials,
    region: &str,
) -> String {
    let mut headers: Vec<(String, String)> =
        headers.iter().map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_string())).collect();
    headers.sort();
    let canonical_headers: String = headers.iter().map(|(name, value)| format!("{name}:{value}\n")).collect();
    let signed_headers = headers.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(";");
    let canonical = format!("{method}\n{path}\n{query}\n{canonical_headers}\n{signed_headers}\n{payload}");
    let date = &amz_date[..8];
    let scope = format!("{date}/{region}/s3/aws4_request");
    let to_sign =
        format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", hex(digest::digest(&digest::SHA256, canonical.as_bytes()).as_ref()));
    let mut key = hmac_sign(format!("AWS4{}", credentials.secret_key).as_bytes(), date.as_bytes());
    for part in [region, "s3", "aws4_request"] {
        key = hmac_sign(&key, part.as_bytes());
    }
    let signature = hex(&hmac_sign(&key, to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        credentials.access_key
    )
}

// --- Time ---

/// Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month = i64::from(month);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn amz_date(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (year, month, day) = civil(secs.div_euclid(86_400));
    let rest = secs.rem_euclid(86_400);
    format!("{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z", rest / 3600, rest / 60 % 60, rest % 60)
}

/// `2026-12-08T10:11:12.000Z`, as listings give `LastModified`.
fn parse_iso8601(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let days = days_from_civil(number(0..4)?, number(5..7)? as u32, number(8..10)? as u32);
    Some(days * 86_400 + number(11..13)? * 3600 + number(14..16)? * 60 + number(17..19)?)
}

/// `Tue, 08 Dec 2026 10:11:12 GMT`, as HEAD gives `Last-Modified`.
fn parse_http_date(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() < 5 {
        return None;
    }
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let day: u32 = parts[1].parse().ok()?;
    let month = MONTHS.iter().position(|name| *name == parts[2])? as u32 + 1;
    let year: i64 = parts[3].parse().ok()?;
    let clock: Vec<i64> = parts[4].split(':').filter_map(|part| part.parse().ok()).collect();
    if clock.len() != 3 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + clock[0] * 3600 + clock[1] * 60 + clock[2])
}

// --- XML, just enough for S3's answers ---

/// The contents of each `<tag>...</tag>` in `xml`, outermost only.
fn xml_elements<'a>(xml: &'a [u8], tag: &str) -> Vec<&'a [u8]> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(start) = find(&xml[at..], open.as_bytes()).map(|i| at + i + open.len()) {
        let Some(end) = find(&xml[start..], close.as_bytes()).map(|i| start + i) else {
            break;
        };
        found.push(&xml[start..end]);
        at = end + close.len();
    }
    found
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// The text of the first `<tag>`, with entities replaced.
fn xml_value(xml: &[u8], tag: &str) -> Option<String> {
    xml_elements(xml, tag).first().map(|text| xml_unescape(&String::from_utf8_lossy(text)))
}

fn error_code(body: &[u8]) -> String {
    xml_value(body, "Code").unwrap_or_default()
}

fn xml_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';') else {
            break;
        };
        let entity = &rest[1..end];
        let replaced = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                .and_then(char::from_u32),
        };
        match replaced {
            Some(ch) => {
                out.push(ch);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// A key from a listing made with `encoding-type=url`: percent escapes, '+' for a space.
fn url_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                match std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_the_documented_get_object_example() {
        // "Example: GET Object" in AWS's Signature Version 4 documentation for S3.
        let credentials = Credentials {
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            token: None,
        };
        let empty = hex(digest::digest(&digest::SHA256, b"").as_ref());
        assert_eq!(empty, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        let headers = vec![
            ("host".to_string(), "examplebucket.s3.amazonaws.com".to_string()),
            ("range".to_string(), "bytes=0-9".to_string()),
            ("x-amz-content-sha256".to_string(), empty.clone()),
            ("x-amz-date".to_string(), "20130524T000000Z".to_string()),
        ];
        let header = authorization("GET", "/test.txt", "", &headers, &empty, "20130524T000000Z", &credentials, "us-east-1");
        assert_eq!(
            header,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, \
             SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, \
             Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    #[test]
    fn encodes_keys_and_queries_as_sigv4_wants() {
        assert_eq!(uri_encode("a b/c+d~é", false), "a%20b/c%2Bd~%C3%A9");
        assert_eq!(uri_encode("a/b", true), "a%2Fb");
        assert_eq!(
            canonical_query(&[("prefix", "x/y"), ("list-type", "2"), ("uploads", "")]),
            "list-type=2&prefix=x%2Fy&uploads="
        );
    }

    #[test]
    fn dates_round_trip() {
        assert_eq!(amz_date(UNIX_EPOCH + Duration::from_secs(1_369_353_600)), "20130524T000000Z");
        assert_eq!(parse_iso8601("2013-05-24T00:00:00.000Z"), Some(1_369_353_600));
        assert_eq!(parse_http_date("Fri, 24 May 2013 00:00:01 GMT"), Some(1_369_353_601));
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
    }

    #[test]
    fn reads_listings() {
        let xml = b"<ListBucketResult><IsTruncated>true</IsTruncated><Contents><Key>a+b%2Bc/%C3%A9</Key>\
            <LastModified>2013-05-24T00:00:00.000Z</LastModified><ETag>&quot;abc&quot;</ETag><Size>12</Size></Contents>\
            <NextContinuationToken>t&amp;1</NextContinuationToken></ListBucketResult>";
        let items = xml_elements(xml, "Contents");
        assert_eq!(items.len(), 1);
        assert_eq!(url_decode(&xml_value(items[0], "Key").unwrap()), "a b+c/é");
        assert_eq!(xml_value(items[0], "ETag").unwrap(), "\"abc\"");
        assert_eq!(xml_value(xml, "NextContinuationToken").unwrap(), "t&1");
        assert_eq!(xml_unescape("&#65;&#x42;&bogus;"), "AB&bogus;");
    }

    #[test]
    fn parses_locations() {
        assert_eq!(
            Location::parse(b"s3://my-bucket/a/b/").unwrap(),
            Location { bucket: "my-bucket".into(), prefix: "a/b/".into() }
        );
        assert_eq!(Location::parse(b"s3://my-bucket").unwrap().prefix, "");
        assert!(Location::parse(b"s3://My_Bucket!/x").is_err());
        assert!(Location::parse(b"s3://bucket/a/../b").is_err());
        assert_eq!(
            ini_value("[default]\nregion = eu-west-1\n[profile x]\nregion=us-east-2\n", "profile x", "region").unwrap(),
            "us-east-2"
        );
    }
}
