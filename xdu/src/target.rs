//! What to scan: a folder here, or `HOST:PATH`.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};

#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    Local(PathBuf),
    Remote { host: String, path: PathBuf },
}

impl Target {
    /// As rsync and scp read it: a colon before the first slash separates a host from its path.
    pub fn parse(value: &OsStr) -> Result<Target> {
        let bytes = value.as_bytes();
        let slash = bytes.iter().position(|&b| b == b'/').unwrap_or(bytes.len());
        // An IPv6 address has colons of its own, in brackets.
        let colon = match bytes[..slash].windows(2).position(|b| b == b"]:") {
            Some(end) => Some(end + 1),
            None => bytes[..slash].iter().position(|&b| b == b':'),
        };
        let Some(colon) = colon else {
            return Ok(Target::Local(value.into()));
        };
        let host = std::str::from_utf8(&bytes[..colon]).context("a host name must be UTF-8")?;
        ensure!(
            !host.is_empty()
                && !host.starts_with('-')
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.@:[]%".contains(&b)),
            "{host:?} is not a host name; write ./{} for a local path with a colon",
            value.to_string_lossy()
        );
        // The session starts in the home folder there, so `~` is where it already is.
        let path = &bytes[colon + 1..];
        let path = match path.strip_prefix(b"~") {
            Some(b"" | b"/") => b"",
            Some([b'/', rest @ ..]) => rest,
            _ => path,
        };
        let path = if path.is_empty() { b"." } else { path };
        Ok(Target::Remote {
            host: host.replace(['[', ']'], ""),
            path: PathBuf::from(OsString::from_vec(path.to_vec())),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(host: &str, path: &str) -> Target {
        Target::Remote {
            host: host.into(),
            path: path.into(),
        }
    }

    #[test]
    fn a_colon_before_a_slash_names_a_host() {
        let parse = |text: &str| Target::parse(OsStr::new(text)).unwrap();
        for local in ["/mnt", ".", "./a:b", "/a:b", "dir/a:b"] {
            assert_eq!(parse(local), Target::Local(local.into()), "{local}");
        }
        assert_eq!(parse("apollo:/mnt"), remote("apollo", "/mnt"));
        assert_eq!(parse("me@nas:data/a:b"), remote("me@nas", "data/a:b"));
        assert_eq!(parse("[fe80::1%eth0]:/mnt"), remote("fe80::1%eth0", "/mnt"));
        for home in ["apollo:", "apollo:~", "apollo:~/"] {
            assert_eq!(parse(home), remote("apollo", "."), "{home}");
        }
        assert_eq!(parse("apollo:~/data"), remote("apollo", "data"));
        assert_eq!(parse("apollo:~bob"), remote("apollo", "~bob"));
        for bad in [":/mnt", "-oProxyCommand=x:/mnt", "a b:/mnt", "$(id):/mnt"] {
            assert!(Target::parse(OsStr::new(bad)).is_err(), "{bad}");
        }
    }
}
