//! Addresses of storage other than S3 that OpenDAL knows: Azure, Google Cloud,
//! B2, Swift and WebDAV. S3 is in `remote`.

use crate::key;
use crate::remote::{failed, invalid};
use opendal::{Operator, services};
use std::io;
use url::Url;

/// How storage takes an object that must not replace another.
pub(crate) enum Publish {
    /// It refuses to replace one if it is asked to.
    Conditional,
    /// It cannot, so there is a look first. The names that several computers
    /// could choose at the same time are random or made of the content.
    Look,
    /// Objects come under another name, whole, and get theirs after that.
    /// The operator is without a time limit, which depends on the size.
    Move {
        operator: Operator,
        /// Whether no two computers can get the same name at once.
        atomic: bool,
    },
}

const SCHEMES: [&str; 7] = [
    "azure://",
    "gs://",
    "b2://",
    "swift://",
    "webdav+https://",
    "webdav+http://",
    "s3://",
];

pub(crate) fn is_address(address: &str) -> bool {
    SCHEMES.iter().any(|scheme| address.starts_with(scheme))
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn needed(name: &str) -> io::Result<String> {
    variable(name).ok_or_else(|| invalid(format!("{name} is not set")))
}

/// `SCHEME://HOST/PATH?NAME=VALUE`, where only the settings in `names` are known.
struct Address {
    url: Url,
    host: String,
    path: String,
    settings: Vec<(String, String)>,
}

impl Address {
    fn parse(address: &str, names: &[&str]) -> io::Result<Self> {
        let url = Url::parse(address).map_err(|error| invalid(format!("{address}: {error}")))?;
        // They would end up in shell histories, logs and process lists.
        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid(
                "a repository address must not hold credentials; they come from the environment",
            ));
        }
        if url.fragment().is_some() {
            return Err(invalid("a repository address has no #"));
        }
        let host = url.host_str().unwrap_or_default().to_owned();
        if host.is_empty() {
            return Err(invalid(format!("{address} is not complete")));
        }
        let path = url.path().trim_matches('/').to_owned();
        let mut settings = Vec::new();
        for (name, value) in url.query_pairs() {
            if !names.contains(&&*name) {
                return Err(invalid(format!("unknown setting in the address: {name}")));
            }
            if value.is_empty() || settings.iter().any(|(known, _)| *known == *name) {
                return Err(invalid(format!("the address needs one value for {name}")));
            }
            settings.push((name.into_owned(), value.into_owned()));
        }
        Ok(Self {
            url,
            host,
            path,
            settings,
        })
    }

    fn setting(&self, name: &str) -> Option<&str> {
        let mut all = self.settings.iter();
        all.find(|(known, _)| known == name)
            .map(|(_, value)| value.as_str())
    }

    /// Another server than the usual one.
    fn endpoint(&self) -> io::Result<Option<&str>> {
        let Some(endpoint) = self.setting("endpoint") else {
            return Ok(None);
        };
        let url = Url::parse(endpoint).map_err(|error| invalid(format!("{endpoint}: {error}")))?;
        if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() {
            return Err(invalid("endpoint is an http or https address"));
        }
        Ok(Some(endpoint))
    }

    /// Of storage where a bucket is all that the host names.
    fn bucket(&self) -> io::Result<()> {
        if self.url.port().is_some() {
            return Err(invalid(
                "name another server with ?endpoint=https://HOST:PORT",
            ));
        }
        root(&self.path).map(|_| ())
    }
}

fn root(path: &str) -> io::Result<String> {
    if !path.is_empty() {
        key::check(path)?;
    }
    Ok(format!("/{path}"))
}

/// Everything but S3.
pub(crate) fn open(address: &str) -> io::Result<(Operator, Publish)> {
    let scheme = address.split("://").next().unwrap_or_default();
    let operator = match scheme {
        "azure" => azure(address)?,
        "gs" => google(address)?,
        "b2" => return Ok((b2(address)?, Publish::Look)),
        "swift" => return Ok((swift(address)?, Publish::Look)),
        "webdav+https" | "webdav+http" => {
            let (endpoint, path) = webdav(address)?;
            let (user, password) = (variable("XXB_WEBDAV_USER"), variable("XXB_WEBDAV_PASSWORD"));
            let operator = dav(
                &endpoint,
                &path,
                user.as_deref(),
                password.as_deref(),
                variable("XXB_WEBDAV_TOKEN").as_deref(),
            )?;
            let publish = Publish::Move {
                operator: operator.clone(),
                atomic: true,
            };
            return Ok((operator, publish));
        }
        _ => return Err(invalid(format!("{address} names no storage"))),
    };
    Ok((operator, Publish::Conditional))
}

/// `azure://ACCOUNT/CONTAINER/PREFIX`. Credentials come from where the Azure
/// tools look for them.
fn azure(address: &str) -> io::Result<Operator> {
    let address = Address::parse(address, &["endpoint"])?;
    address.bucket()?;
    let (container, prefix) = address.path.split_once('/').unwrap_or((&address.path, ""));
    if container.is_empty() {
        return Err(invalid(
            "the address names no container: azure://ACCOUNT/CONTAINER/PREFIX",
        ));
    }
    let usual = format!("https://{}.blob.core.windows.net", address.host);
    let mut builder = services::Azblob::default()
        .account_name(&address.host)
        .container(container)
        .root(&root(prefix)?)
        .endpoint(address.endpoint()?.unwrap_or(&usual));
    // The library wants the name of the account with it, which the address has.
    let key = variable("AZURE_STORAGE_ACCOUNT_KEY").or_else(|| variable("AZURE_STORAGE_KEY"));
    if let Some(key) = key {
        builder = builder.account_key(&key);
    }
    Operator::new(builder).map_err(failed)
}

/// `gs://BUCKET/PREFIX`. Credentials come from where the Google tools look for
/// them.
fn google(address: &str) -> io::Result<Operator> {
    let address = Address::parse(address, &["endpoint"])?;
    address.bucket()?;
    let mut builder = services::Gcs::default()
        .bucket(&address.host)
        .root(&root(&address.path)?);
    if let Some(endpoint) = address.endpoint()? {
        builder = builder.endpoint(endpoint);
    }
    // As for gcloud.
    if let Some(token) = variable("CLOUDSDK_AUTH_ACCESS_TOKEN") {
        builder = builder.token(token);
    }
    Operator::new(builder).map_err(failed)
}

/// `b2://BUCKET/PREFIX?id=BUCKET-ID`
fn b2(address: &str) -> io::Result<Operator> {
    let address = Address::parse(address, &["id"])?;
    address.bucket()?;
    let id = address.setting("id").ok_or_else(|| {
        invalid("the address needs the ID of the bucket: b2://BUCKET/PREFIX?id=BUCKET-ID")
    })?;
    let builder = services::B2::default()
        .bucket(&address.host)
        .bucket_id(id)
        .root(&root(&address.path)?)
        .application_key_id(&needed("B2_APPLICATION_KEY_ID")?)
        .application_key(&needed("B2_APPLICATION_KEY")?);
    Operator::new(builder).map_err(failed)
}

/// `swift://CONTAINER/PREFIX`, with the variables of the OpenStack tools.
fn swift(address: &str) -> io::Result<Operator> {
    let address = Address::parse(address, &[])?;
    address.bucket()?;
    let mut builder = services::Swift::default()
        .container(&address.host)
        .root(&root(&address.path)?);
    if let Some(endpoint) = variable("OS_STORAGE_URL") {
        builder = builder.endpoint(&endpoint);
    }
    builder = if let Some(token) = variable("OS_AUTH_TOKEN") {
        builder.token(&token)
    } else {
        builder
            .auth_url(&needed("OS_AUTH_URL")?)
            .username(&needed("OS_USERNAME")?)
            .password(&needed("OS_PASSWORD")?)
            .project_name(&needed("OS_PROJECT_NAME")?)
            .user_domain_name(&variable("OS_USER_DOMAIN_NAME").unwrap_or_default())
            .project_domain_name(&variable("OS_PROJECT_DOMAIN_NAME").unwrap_or_default())
    };
    Operator::new(builder).map_err(failed)
}

/// The server and the path in `webdav+https://HOST:PORT/PATH`.
fn webdav(address: &str) -> io::Result<(String, String)> {
    let parsed = Address::parse(address, &[])?;
    let path = &parsed.path;
    if path.is_empty() || path.contains('%') || path.split('/').any(str::is_empty) {
        return Err(invalid(
            "the address needs the path of a directory, without spaces and signs that need a %",
        ));
    }
    let scheme = parsed.url.scheme().trim_start_matches("webdav+");
    let port = parsed.url.port().map(|port| format!(":{port}"));
    let host = &parsed.host;
    Ok((
        format!("{scheme}://{host}{}", port.unwrap_or_default()),
        format!("/{path}"),
    ))
}

pub(crate) fn dav(
    endpoint: &str,
    path: &str,
    user: Option<&str>,
    password: Option<&str>,
    token: Option<&str>,
) -> io::Result<Operator> {
    let builder = services::Webdav::default()
        .endpoint(endpoint)
        .root(path)
        .username(user.unwrap_or_default())
        .password(password.unwrap_or_default())
        .token(token.unwrap_or_default())
        // Many servers refuse to list all that is below a directory.
        .disable_depth_infinity(true);
    Operator::new(builder).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked() {
        for good in [
            "azure://account/container",
            "azure://account/container/some/prefix",
            "azure://a/c/p?endpoint=http://127.0.0.1:10000/a",
            "gs://bucket",
            "gs://bucket/some/prefix?endpoint=http://127.0.0.1:4443",
            "webdav+https://cloud.example/remote.php/dav/files/me@example.org/backup",
            "webdav+http://127.0.0.1:8080/r/",
        ] {
            assert!(is_address(good));
            assert!(open(good).is_ok(), "{good}: {:?}", open(good).err());
        }
        for bad in [
            "azure://account",
            "azure://account/c//p",
            "azure://account:1/c",
            "gs://",
            "gs://bucket/p?region=x",
            "gs://bucket/p?endpoint=ftp://host",
            "b2://bucket/p",
            "swift://container/p?x=y",
            "webdav+https://host",
            "webdav+https://host/a%20b",
            "webdav+https://host/a//b",
            "webdav+https://host/a?x=y",
        ] {
            assert!(open(bad).is_err(), "{bad}");
        }
        for scheme in ["azure", "gs", "b2", "swift", "webdav+https"] {
            let bad = format!("{scheme}://me:hunter2@host/path/p");
            let error = open(&bad).err().unwrap().to_string();
            assert!(!error.contains("hunter2"), "{error}");
        }
        let (server, path) = webdav("webdav+https://h:8443/a/b/").unwrap();
        assert_eq!((&*server, &*path), ("https://h:8443", "/a/b"));
    }
}
