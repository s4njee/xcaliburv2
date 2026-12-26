//! S3 Object Lock: storage that refuses to delete an object before a date.
//!
//! OpenDAL cannot ask for it, so this adds the headers to its uploads and
//! signs them again.

use crate::requests::transport;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use jiff::{Timestamp, ToSpan};
use md5::{Digest, Md5};
use opendal::reqsign_core::{self, Context, ProvideCredential, SignRequest};
use opendal::services::reqsign_aws_v4::{Credential, DefaultCredentialProvider, RequestSigner};
use opendal::{Buffer, HttpBody, HttpTransport, Operator};
use std::io::{self, ErrorKind};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use url::Url;
use xb_format::snapshot::{LockMode, ObjectLock};

/// How long a signed address for a request that follows at once is good.
const SIGNED: Duration = Duration::from_secs(600);

/// Whether an object is locked. Leases, checkpoints and ledgers are only for
/// running commands, which remove them, and no restore needs them.
pub(crate) fn applies(name: &str) -> bool {
    match name.split_once('/') {
        Some(("locks" | "pending-deletes", _)) => false,
        // Checkpoints lie beside the directories of snapshots.
        Some(("snapshots", rest)) => rest.contains('/'),
        Some(_) => true,
        None => !name.starts_with("probe-"),
    }
}

fn other(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::other(error)
}

fn mode(lock: ObjectLock) -> &'static str {
    match lock.mode {
        LockMode::Governance => "GOVERNANCE",
        LockMode::Compliance => "COMPLIANCE",
    }
}

fn until(lock: ObjectLock) -> io::Result<Timestamp> {
    let hours = i64::from(lock.days) * 24;
    Timestamp::now()
        .checked_add(hours.hours())
        .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "the retention time is too long"))
}

fn written(time: Timestamp) -> String {
    time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The usual credentials, remembered for the second signature.
#[derive(Clone, Debug)]
pub(crate) struct Credentials {
    source: Arc<DefaultCredentialProvider>,
    last: Arc<Mutex<Option<Credential>>>,
}

impl Credentials {
    pub(crate) fn new() -> Self {
        Self {
            source: Arc::new(DefaultCredentialProvider::new()),
            last: Arc::default(),
        }
    }

    /// Sign for the region that the first signature names.
    async fn sign(&self, parts: &mut http::request::Parts, region: &str) -> io::Result<()> {
        let credential = self.last.lock().unwrap().clone();
        let credential = credential.ok_or_else(|| other("there are no S3 credentials"))?;
        for name in ["authorization", "x-amz-date", "x-amz-security-token"] {
            parts.headers.remove(name);
        }
        RequestSigner::new("s3", region)
            .sign_request(
                &opendal::raw::reqsign_context(),
                parts,
                Some(&credential),
                None,
            )
            .await
            .map_err(other)
    }
}

impl ProvideCredential for Credentials {
    type Credential = Credential;

    async fn provide_credential(
        &self,
        context: &Context,
    ) -> reqsign_core::Result<Option<Credential>> {
        let credential = self.source.provide_credential(context).await?;
        self.last.lock().unwrap().clone_from(&credential);
        Ok(credential)
    }
}

/// The region in `KEY/DATE/REGION/s3/aws4_request`.
fn region(scope: &str) -> Option<&str> {
    scope.split('/').rev().nth(2)
}

/// Sends uploads with a retention date.
pub(crate) struct Locking {
    pub(crate) credentials: Credentials,
    pub(crate) lock: Arc<OnceLock<ObjectLock>>,
}

impl Locking {
    async fn add(&self, parts: &mut http::request::Parts) -> io::Result<()> {
        let query = parts.uri.query().unwrap_or_default();
        // Parts of an upload take the date of the request that began it.
        let begins = match parts.method {
            http::Method::PUT => !query.contains("uploadId="),
            http::Method::POST => query.split('&').any(|name| name.starts_with("uploads")),
            _ => false,
        };
        let Some(lock) = self.lock.get().copied().filter(|_| begins) else {
            return Ok(());
        };
        let signed = parts
            .headers
            .get(http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split_once("Credential=")?.1.split(',').next())
            .and_then(region)
            .ok_or_else(|| other("the request to S3 has no signature"))?
            .to_owned();
        for (name, value) in [
            ("x-amz-object-lock-mode", mode(lock)),
            (
                "x-amz-object-lock-retain-until-date",
                &written(until(lock)?),
            ),
        ] {
            let value = http::HeaderValue::from_str(value).map_err(other)?;
            parts.headers.insert(name, value);
        }
        self.credentials.sign(parts, &signed).await
    }
}

impl HttpTransport for Locking {
    async fn fetch(
        &self,
        request: http::Request<Buffer>,
    ) -> opendal::Result<http::Response<HttpBody>> {
        let (mut parts, body) = request.into_parts();
        self.add(&mut parts).await.map_err(|error| {
            opendal::Error::new(opendal::ErrorKind::Unexpected, "cannot lock the object")
                .set_source(error)
        })?;
        transport()
            .fetch(http::Request::from_parts(parts, body))
            .await
    }
}

/// The headers that S3 has for an object. OpenDAL does not give all of them.
pub(crate) async fn head(operator: &Operator, name: &str) -> io::Result<http::HeaderMap> {
    let signed = operator.presign_stat(name, SIGNED).await.map_err(other)?;
    let mut request = http::Request::head(signed.uri().clone());
    for (name, value) in signed.header() {
        request = request.header(name, value);
    }
    let request = request.body(Buffer::new()).map_err(other)?;
    let response = transport().send(request).await.map_err(other)?;
    let status = response.status();
    if !status.is_success() {
        return Err(io::Error::new(
            kind(status),
            format!("S3 did not say how it keeps {name}: {status}"),
        ));
    }
    Ok(response.headers().clone())
}

pub(crate) fn kind(status: http::StatusCode) -> ErrorKind {
    match status.as_u16() {
        401 | 403 => ErrorKind::PermissionDenied,
        404 => ErrorKind::NotFound,
        _ => ErrorKind::Other,
    }
}

/// Send a request about an object that OpenDAL does not have, and return what
/// S3 says.
pub(crate) async fn ask(
    operator: &Operator,
    credentials: &Credentials,
    name: &str,
    method: http::Method,
    query: &str,
    body: String,
) -> io::Result<(http::StatusCode, String)> {
    // This has the address, with the bucket and the prefix, and the region.
    let signed = operator.presign_stat(name, SIGNED).await.map_err(other)?;
    let mut address = Url::parse(&signed.uri().to_string()).map_err(other)?;
    let region = address
        .query_pairs()
        .find(|(name, _)| name == "X-Amz-Credential")
        .and_then(|(_, scope)| region(&scope).map(str::to_owned))
        .ok_or_else(|| other("the address of the object has no signature"))?;
    address.set_query(Some(query));
    let (mut parts, body) = http::Request::builder()
        .method(method)
        .uri(address.as_str())
        .header(http::header::CONTENT_LENGTH, body.len())
        // S3 demands it for these requests.
        .header(
            "content-md5",
            BASE64_STANDARD.encode(Md5::digest(body.as_bytes())),
        )
        .body(Buffer::from(body))
        .map_err(other)?
        .into_parts();
    credentials.sign(&mut parts, &region).await?;
    let response = transport()
        .send(http::Request::from_parts(parts, body))
        .await
        .map_err(other)?;
    let status = response.status();
    let said = String::from_utf8_lossy(&response.into_body().to_vec()).into_owned();
    Ok((status, said))
}

/// Until when storage keeps an object.
pub(crate) async fn retained(operator: &Operator, name: &str) -> io::Result<Option<Timestamp>> {
    let headers = head(operator, name).await?;
    let Some(date) = headers.get("x-amz-object-lock-retain-until-date") else {
        return Ok(None);
    };
    let date = date.to_str().map_err(other)?;
    date.parse().map(Some).map_err(other)
}

/// Lock an object for the full time from now on.
pub(crate) async fn extend(
    operator: &Operator,
    credentials: &Credentials,
    lock: ObjectLock,
    name: &str,
) -> io::Result<()> {
    let body = format!(
        "<Retention xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Mode>{}</Mode>\
         <RetainUntilDate>{}</RetainUntilDate></Retention>",
        mode(lock),
        written(until(lock)?)
    );
    let put = http::Method::PUT;
    let (status, said) = ask(operator, credentials, name, put, "retention=", body).await?;
    if status.is_success() {
        return Ok(());
    }
    Err(io::Error::new(
        kind(status),
        format!("S3 did not lock {name}: {status} {said}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_restore_needs_is_locked() {
        for name in [
            "config.json",
            "FORMAT.md",
            "keys/1.age",
            "parts/ab/abc.tar",
            "snapshots/20261219T000000Z-0123456789abcdef/snapshot.json",
        ] {
            assert!(applies(name), "{name}");
        }
        for name in [
            "locks/a.json",
            "pending-deletes/a.json",
            "probe-0123",
            "snapshots/20261219T000000Z-0123456789abcdef.checkpoint.1.json.zst",
        ] {
            assert!(!applies(name), "{name}");
        }
    }

    #[test]
    fn regions_come_from_signatures() {
        assert_eq!(
            region("AKID/20261224/eu-west-1/s3/aws4_request"),
            Some("eu-west-1")
        );
        assert_eq!(region("AKID"), None);
    }
}
