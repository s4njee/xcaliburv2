//! Headers for single sites, such as the `Authorization` one that a private site asks for.
use std::collections::HashMap;
use std::sync::Mutex;

use ureq::http::{HeaderName, HeaderValue};
use url::{Host, Url};

/// Headers by site, for the downloads of every client that has it in its
/// [`Settings::sites`](crate::Settings::sites). They go to their own site only, over HTTPS or to
/// this computer, never after a redirect elsewhere, and are not part of what a partial download is
/// known by: a new token does not start it over. `Debug` names the sites and leaves the headers out.
#[derive(Default)]
pub struct SiteHeaders(Mutex<HashMap<String, Vec<(HeaderName, HeaderValue)>>>);

impl std::fmt::Debug for SiteHeaders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.lock().keys()).finish()
    }
}

impl SiteHeaders {
    /// Sets the headers of `site`, as [`site`] writes it, instead of the ones it had. An error
    /// leaves them as they were, and never holds a value.
    pub fn set(&self, site: &str, headers: &[(String, String)]) -> Result<(), String> {
        let headers = headers.iter().map(|(name, value)| site_header(name, value)).collect::<Result<Vec<_>, _>>()?;
        if headers.is_empty() {
            self.lock().remove(site);
        } else {
            self.lock().insert(site.into(), headers);
        }
        Ok(())
    }

    pub(crate) fn of(&self, url: &Url) -> Vec<(HeaderName, HeaderValue)> {
        if !private(url) {
            return Vec::new();
        }
        self.lock().get(site(url)).cloned().unwrap_or_default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<(HeaderName, HeaderValue)>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The site of a URL: its host, and its port unless that is the usual one.
pub fn site(url: &Url) -> &str {
    &url[url::Position::BeforeHost..url::Position::AfterPort]
}

/// Whether what is sent to `url` can't be read on the way.
pub fn private(url: &Url) -> bool {
    url.scheme() == "https"
        || match url.host() {
            Some(Host::Domain(name)) => name == "localhost",
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
}

/// Whether a download may send this header, and the header. The ones it manages itself are
/// refused. The value is marked as a secret, and no error repeats it.
pub fn site_header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue), String> {
    let name = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|_| "That isn't a header's name.")?;
    let managed = [
        "accept-encoding",
        "connection",
        "content-length",
        "host",
        "if-match",
        "if-range",
        "if-unmodified-since",
        "proxy-authorization",
        "range",
        "transfer-encoding",
    ];
    if managed.contains(&name.as_str()) {
        return Err(format!("Downloads set the {name} header themselves."));
    }
    let value = value.trim();
    if value.is_empty() {
        return Err("The header needs a value.".into());
    }
    let mut value = HeaderValue::from_str(value).map_err(|_| "The value has characters that a header can't hold.")?;
    value.set_sensitive(true);
    Ok((name, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_go_to_their_own_site_over_https_or_to_this_computer() {
        let sites = SiteHeaders::default();
        let token = [("Authorization".to_owned(), "Bearer hunter2".to_owned())];
        for site in ["example.com", "example.com:8443", "127.0.0.1:80", "[::1]"] {
            sites.set(site, &token).unwrap();
        }
        let sent = |url: &str| !sites.of(&Url::parse(url).unwrap()).is_empty();
        assert!(sent("https://EXAMPLE.com/a?b"));
        assert!(sent("https://example.com:8443/a"));
        assert!(sent("http://[::1]/a"));
        assert!(!sent("http://example.com/a"));
        assert!(!sent("https://example.com:8444/a"));
        assert!(!sent("https://www.example.com/a"));
        assert!(!sent("https://example.com.evil.net/a"));
        assert!(!format!("{sites:?}").contains("hunter2"));
        sites.set("example.com", &[]).unwrap();
        assert!(!sent("https://example.com/a"));
    }

    #[test]
    fn an_error_never_repeats_the_value() {
        let error = site_header("Authorization", "Bearer hunter2\r\nHost: x").unwrap_err();
        assert!(!error.contains("hunter2"), "{error}");
        assert!(site_header("Range", "bytes=0-").is_err());
        assert!(site_header("no good", "x").is_err());
        assert!(site_header("X-Token", "  ").is_err());
        assert!(!format!("{:?}", site_header("X-Token", "hunter2").unwrap()).contains("hunter2"));
    }
}
