//! Storage classes, and objects in cold storage. OpenDAL can write with a class
//! of S3 or Google, and nothing else of this.

use crate::object_lock::{self, Credentials};
use crate::remote::invalid;
use crate::requests::transport;
use opendal::reqsign_core::{ProvideCredential, ProvideCredentialChain, SignRequest};
use opendal::{Buffer, Operator};
use reqsign_azure_storage::{
    Credential, DefaultCredentialProvider, RequestSigner, StaticCredentialProvider,
};
use std::fmt;
use std::io::{self, ErrorKind};
use url::Url;
use xb_format::snapshot::{Archive, Cold, Speed, Thaw};

/// What an error is made of if the object is in cold storage.
#[derive(Debug)]
struct Frozen(String);

impl fmt::Display for Frozen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "it is in cold storage and cannot be read now. `xxbackup restore --thaw` asks for what \
             a restore needs ({})",
            self.0
        )
    }
}

impl std::error::Error for Frozen {}

/// The error for an answer of S3 or Azure that says so.
pub(crate) fn frozen(message: &str) -> Option<io::Error> {
    ["InvalidObjectState", "BlobArchived", "BlobBeingRehydrated"]
        .into_iter()
        .find(|code| message.contains(code))
        .map(|code| io::Error::new(ErrorKind::PermissionDenied, Frozen(code.into())))
}

/// Whether an object gets the storage class of the address. Everything but the
/// content of parts is needed by every command.
pub(crate) fn applies(name: &str) -> bool {
    crate::read_in_pieces(name)
}

/// The name of a storage class as it goes into a request.
pub(crate) fn class(name: &str) -> io::Result<&str> {
    let known = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_';
    if name.bytes().all(known) {
        Ok(name)
    } else {
        Err(invalid(
            "class is the name of a storage class, such as DEEP_ARCHIVE",
        ))
    }
}

pub(crate) fn tier(name: &str) -> io::Result<&'static str> {
    ["Hot", "Cool", "Cold", "Archive"]
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(name))
        .ok_or_else(|| invalid("class is Hot, Cool, Cold or Archive"))
}

fn header<'a>(headers: &'a http::HeaderMap, name: &str) -> &'a str {
    let value = headers.get(name).and_then(|value| value.to_str().ok());
    value.unwrap_or_default()
}

/// What S3 says about an object.
fn s3_state(headers: &http::HeaderMap) -> Option<Cold> {
    let archive = match (
        header(headers, "x-amz-storage-class"),
        header(headers, "x-amz-archive-status"),
    ) {
        ("GLACIER", _) | (_, "ARCHIVE_ACCESS") => Archive::Flexible,
        ("DEEP_ARCHIVE", _) | (_, "DEEP_ARCHIVE_ACCESS") => Archive::Deep,
        _ => return None,
    };
    let restore = header(headers, "x-amz-restore");
    if restore.contains("ongoing-request=\"false\"") {
        // There is a copy that can be read for some days.
        return None;
    }
    let asked = restore.contains("ongoing-request=\"true\"");
    Some(Cold { archive, asked })
}

pub(crate) async fn s3_cold(operator: &Operator, name: &str) -> io::Result<Option<Cold>> {
    Ok(s3_state(&object_lock::head(operator, name).await?))
}

pub(crate) async fn s3_thaw(
    operator: &Operator,
    credentials: &Credentials,
    name: &str,
    how: Thaw,
) -> io::Result<()> {
    let tier = match how.speed {
        Speed::Bulk => "Bulk",
        Speed::Standard => "Standard",
        Speed::Expedited => "Expedited",
    };
    // What Intelligent-Tiering has put away comes back for good.
    let headers = object_lock::head(operator, name).await?;
    let days = match header(&headers, "x-amz-archive-status") {
        "" => format!("<Days>{}</Days>", how.days.max(1)),
        _ => String::new(),
    };
    let body = format!(
        "<RestoreRequest xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{days}\
         <GlacierJobParameters><Tier>{tier}</Tier></GlacierJobParameters></RestoreRequest>"
    );
    let (status, said) = object_lock::ask(
        operator,
        credentials,
        name,
        http::Method::POST,
        "restore=",
        body,
    )
    .await?;
    // Another command asked meanwhile.
    if status.is_success() || said.contains("RestoreAlreadyInProgress") {
        return Ok(());
    }
    Err(io::Error::new(
        object_lock::kind(status),
        format!("S3 did not take the request for {name}: {status} {said}"),
    ))
}

/// Requests to Azure that OpenDAL does not have.
pub(crate) struct Azure {
    /// Of the directory with the repository, without a slash at the end.
    address: String,
    credentials: ProvideCredentialChain<Credential>,
    signer: RequestSigner,
    /// The class of new parts.
    class: Option<&'static str>,
}

impl Azure {
    pub(crate) fn new(
        address: String,
        account: &str,
        key: Option<&str>,
        class: Option<&'static str>,
    ) -> Self {
        let mut credentials =
            ProvideCredentialChain::new().push(DefaultCredentialProvider::builder().build());
        if let Some(key) = key {
            credentials =
                credentials.push_front(StaticCredentialProvider::new_shared_key(account, key));
        }
        Self {
            address,
            credentials,
            signer: RequestSigner::new(),
            class,
        }
    }

    async fn send(
        &self,
        method: http::Method,
        name: &str,
        query: Option<&str>,
        headers: &[(&'static str, &'static str)],
    ) -> io::Result<http::Response<Buffer>> {
        let mut address = Url::parse(&format!("{}/{name}", self.address)).map_err(other)?;
        address.set_query(query);
        let mut request = http::Request::builder()
            .method(method)
            .uri(address.as_str())
            .header("x-ms-version", "2021-12-02")
            .header(http::header::CONTENT_LENGTH, 0);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let (mut parts, body) = request.body(Buffer::new()).map_err(other)?.into_parts();
        let context = opendal::raw::reqsign_context()
            .with_file_read(reqsign_file_read_tokio::TokioFileRead)
            .with_env(opendal::reqsign_core::OsEnv)
            .with_command_execute(reqsign_command_execute_tokio::TokioCommandExecute);
        let credential = self
            .credentials
            .provide_credential(&context)
            .await
            .map_err(other)?;
        self.signer
            .sign_request(&context, &mut parts, credential.as_ref(), None)
            .await
            .map_err(other)?;
        transport()
            .send(http::Request::from_parts(parts, body))
            .await
            .map_err(other)
    }

    async fn set(&self, name: &str, headers: &[(&'static str, &'static str)]) -> io::Result<()> {
        let query = Some("comp=tier");
        let answer = self.send(http::Method::PUT, name, query, headers).await?;
        let status = answer.status();
        if status.is_success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&answer.into_body().to_vec()).into_owned();
        Err(io::Error::new(
            object_lock::kind(status),
            format!("Azure did not change the tier of {name}: {status} {said}"),
        ))
    }

    /// Give a new object the class of the address.
    pub(crate) async fn put_away(&self, name: &str) -> io::Result<()> {
        match self.class.filter(|_| applies(name)) {
            Some(class) => self.set(name, &[("x-ms-access-tier", class)]).await,
            None => Ok(()),
        }
    }

    pub(crate) async fn cold(&self, name: &str) -> io::Result<Option<Cold>> {
        let answer = self.send(http::Method::HEAD, name, None, &[]).await?;
        let status = answer.status();
        if !status.is_success() {
            return Err(io::Error::new(
                object_lock::kind(status),
                format!("Azure did not say in which tier {name} is: {status}"),
            ));
        }
        let archived = header(answer.headers(), "x-ms-access-tier") == "Archive";
        let asked = !header(answer.headers(), "x-ms-archive-status").is_empty();
        Ok(archived.then_some(Cold {
            archive: Archive::Azure,
            asked,
        }))
    }

    pub(crate) async fn thaw(&self, name: &str, how: Thaw) -> io::Result<()> {
        let priority = match how.speed {
            Speed::Bulk | Speed::Standard => "Standard",
            Speed::Expedited => "High",
        };
        let headers = [
            ("x-ms-access-tier", "Hot"),
            ("x-ms-rehydrate-priority", priority),
        ];
        self.set(name, &headers).await
    }
}

fn other(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::other(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s3_says_what_is_cold() {
        let state = |all: &[(&'static str, &'static str)]| {
            let headers = all.iter().map(|(name, value)| {
                (
                    http::HeaderName::from_static(name),
                    http::HeaderValue::from_static(value),
                )
            });
            s3_state(&headers.collect())
        };
        let cold = |archive, asked| Some(Cold { archive, asked });
        let class = "x-amz-storage-class";
        assert_eq!(state(&[]), None);
        assert_eq!(state(&[(class, "GLACIER_IR")]), None);
        assert_eq!(
            state(&[(class, "DEEP_ARCHIVE")]),
            cold(Archive::Deep, false)
        );
        let restore = "x-amz-restore";
        assert_eq!(
            state(&[(class, "GLACIER"), (restore, "ongoing-request=\"true\"")]),
            cold(Archive::Flexible, true)
        );
        let done = "ongoing-request=\"false\", expiry-date=\"Fri, 21 Dec 2012 00:00:00 GMT\"";
        assert_eq!(state(&[(class, "GLACIER"), (restore, done)]), None);
        assert_eq!(
            state(&[
                (class, "INTELLIGENT_TIERING"),
                ("x-amz-archive-status", "ARCHIVE_ACCESS")
            ]),
            cold(Archive::Flexible, false)
        );
    }

    #[test]
    fn only_the_content_of_parts_has_a_class() {
        assert!(applies("parts/ab/abc.tar.zst.age"));
        for name in ["parts/ab/abc.idx.zst", "config.json", "keys/a.age"] {
            assert!(!applies(name), "{name}");
        }
        assert!(class("DEEP_ARCHIVE").is_ok() && class("a\nb").is_err());
        assert_eq!(tier("archive").unwrap(), "Archive");
    }
}
