//! Saved hosts (XV-204): the viewer's pinned servers, by name.
//!
//! They live in client-core's `hosts.json` under the viewer directory, so a pin made by a connection
//! is the same record `xv hosts` shows. A host's xv name is its `display_name` (set by
//! `xv hosts rename`), otherwise the name the server announced. Changing an address keeps the pin.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde::Serialize;
use streetlight_proto::control::{AppInfo, WakeTarget};
use xv_viewer::core::store::{KnownHost, KnownHosts};

use crate::exit::{Code, fail};

/// A saved host as xv shows it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Saved {
    pub name: String,
    /// What a connection to `name` uses: the address set with `set-address`, otherwise the last one.
    pub address: String,
    pub fingerprint: String,
    #[serde(skip)]
    pub key: Option<String>,
    /// Unix seconds.
    pub last_used: u64,
    /// Every address this host is known by: the one set with `set-address`, then the last one.
    #[serde(skip)]
    pub known: Vec<String>,
    #[serde(skip)]
    pub wake_targets: Vec<WakeTarget>,
    #[serde(skip)]
    pub apps: Vec<AppInfo>,
}

impl Saved {
    fn from(host: &KnownHost) -> Self {
        Self {
            name: name_of(host).to_string(),
            address: host
                .preferred_addr
                .clone()
                .unwrap_or_else(|| host.last_addr.clone()),
            fingerprint: host.fingerprint.clone(),
            key: certificate_public_key(&host.certificate_der, &host.fingerprint),
            last_used: host.last_used,
            wake_targets: host.wake_targets.clone(),
            apps: host.apps.clone(),
            known: host
                .preferred_addr
                .iter()
                .chain([&host.last_addr])
                .filter(|a| !a.is_empty())
                .cloned()
                .collect(),
        }
    }
}

fn name_of(host: &KnownHost) -> &str {
    host.display_name.as_deref().unwrap_or(&host.name)
}

pub struct Hosts {
    dir: std::path::PathBuf,
    known: KnownHosts,
}

impl Hosts {
    pub fn load(viewer_dir: &Path) -> Self {
        Self {
            dir: viewer_dir.to_path_buf(),
            known: KnownHosts::load(viewer_dir),
        }
    }

    /// Most recently used first.
    pub fn list(&self) -> Vec<Saved> {
        let mut all: Vec<Saved> = self.known.hosts.iter().map(Saved::from).collect();
        all.sort_by(|a, b| {
            b.last_used
                .cmp(&a.last_used)
                .then_with(|| a.name.cmp(&b.name))
        });
        all
    }

    /// The saved host called `name` (case-insensitive). `Ok(None)` when there is none.
    pub fn find(&self, name: &str) -> Result<Option<Saved>> {
        let matches: Vec<&KnownHost> = self
            .known
            .hosts
            .iter()
            .filter(|h| name_of(h).eq_ignore_ascii_case(name))
            .collect();
        match matches.as_slice() {
            [] => Ok(None),
            [one] => Ok(Some(Saved::from(one))),
            many => Err(fail(
                Code::Usage,
                format!(
                    "{} saved hosts are called \"{name}\"; rename one with `xv hosts rename`. Fingerprints: {}",
                    many.len(),
                    many.iter()
                        .map(|h| short_fingerprint(&h.fingerprint))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )),
        }
    }

    /// The saved host last reached at this address and port, if any.
    pub fn at_address(&self, addr: &str) -> Option<Saved> {
        let normalize = |address: &str| {
            let address = crate::addr::with_port(address, crate::cli::CONTROL_PORT);
            address
                .parse::<std::net::SocketAddr>()
                .map_or(address, |socket| socket.to_string())
        };
        let addr = normalize(addr);
        let matches = |address: &str| normalize(address).eq_ignore_ascii_case(&addr);
        self.known
            .hosts
            .iter()
            .find(|h| matches(&h.last_addr) || h.preferred_addr.as_deref().is_some_and(matches))
            .map(Saved::from)
    }

    pub fn rename(&mut self, old: &str, new: &str) -> Result<()> {
        let fp = self.require(old)?.fingerprint;
        if self.find(new)?.is_some_and(|h| h.fingerprint != fp) {
            return Err(fail(
                Code::Usage,
                format!("a saved host is already called \"{new}\""),
            ));
        }
        let host = self.known.get(&fp).cloned().expect("found above");
        if !self
            .known
            .edit(&fp, new, host.preferred_addr.as_deref().unwrap_or(""))
            || new.trim().is_empty()
        {
            return Err(fail(Code::Usage, format!("\"{new}\" is not a usable name")));
        }
        self.save()
    }

    pub fn set_address(&mut self, name: &str, addr: &str) -> Result<()> {
        let fp = self.require(name)?.fingerprint;
        let host = self.known.get(&fp).cloned().expect("found above");
        let addr = crate::addr::with_port(addr, crate::cli::CONTROL_PORT);
        if !self
            .known
            .edit(&fp, host.display_name.as_deref().unwrap_or(""), &addr)
        {
            return Err(fail(
                Code::Usage,
                format!("\"{addr}\" is not a usable address"),
            ));
        }
        self.save()
    }

    /// Forgets the host and its pinned identity; the next connection pairs again.
    pub fn remove(&mut self, name: &str) -> Result<Saved> {
        let saved = self.require(name)?;
        self.known.remove(&saved.fingerprint);
        self.save()?;
        Ok(saved)
    }

    /// After a connection: remember the address the user typed when it is a name, so DNS changes
    /// follow the host. Never touches the pin.
    pub fn note_typed_address(&mut self, fingerprint: &str, typed: &str) -> Result<()> {
        let Some(host) = self.known.get(fingerprint).cloned() else {
            return Ok(());
        };
        if host.preferred_addr.is_none() && !crate::addr::is_ip(typed) {
            self.known.edit(
                fingerprint,
                host.display_name.as_deref().unwrap_or(""),
                typed,
            );
            self.save()?;
        }
        Ok(())
    }

    /// Keep a newly paired iroh host under the name of its viewer profile.
    pub fn note_remote_alias(
        &mut self,
        fingerprint: &str,
        logical: &str,
        alias: &str,
    ) -> Result<()> {
        if let Some(host) = self.known.get(fingerprint)
            && host.last_addr == logical
            && host.display_name.is_none()
        {
            let preferred = host.preferred_addr.clone().unwrap_or_default();
            if self.known.edit(fingerprint, alias, &preferred) {
                self.save()?;
            }
        }
        Ok(())
    }

    pub fn remember_wake(&mut self, fingerprint: &str, targets: Vec<WakeTarget>) -> Result<()> {
        if let Some(host) = self
            .known
            .hosts
            .iter_mut()
            .find(|host| host.fingerprint == fingerprint)
            && host.wake_targets != targets
        {
            host.wake_targets = targets;
            self.save()?;
        }
        Ok(())
    }

    pub fn remember_apps(&mut self, fingerprint: &str, apps: &[AppInfo]) -> Result<()> {
        if let Some(host) = self
            .known
            .hosts
            .iter_mut()
            .find(|host| host.fingerprint == fingerprint)
            && host.apps != apps
        {
            host.apps = apps.to_vec();
            self.save()?;
        }
        Ok(())
    }

    fn require(&self, name: &str) -> Result<Saved> {
        self.find(name)?.ok_or_else(|| {
            fail(
                Code::Usage,
                format!("no saved host is called \"{name}\" (see `xv hosts`)"),
            )
        })
    }

    fn save(&self) -> Result<()> {
        crate::config::create_private_dir(&self.dir)?;
        self.known.save(&self.dir)?;
        Ok(())
    }
}

/// The shared display form of the pinned certificate digest.
pub fn short_fingerprint(fp: &str) -> String {
    x_term::fmt::peer_fingerprint(fp).unwrap_or_else(|| "-".into())
}

/// The complete DER SubjectPublicKeyInfo in hex, from the certificate matching the saved pin.
pub(crate) fn certificate_public_key(der: &[u8], pin: &str) -> Option<String> {
    if der.is_empty() {
        return None;
    }
    let digest = streetlight_proto::pair::fingerprint(der);
    if !streetlight_proto::pair::fingerprint_hex(&digest).eq_ignore_ascii_case(pin) {
        return None;
    }
    let (rest, certificate) = x509_parser::parse_x509_certificate(der).ok()?;
    rest.is_empty()
        .then(|| hex::encode(certificate.public_key().raw))
}

/// "just now", "5 min ago", "3 h ago", "2 days ago", or "never".
pub fn ago(unix_secs: u64) -> String {
    if unix_secs == 0 {
        return "never".into();
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    match now.saturating_sub(unix_secs) {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(dir: &Path) -> Hosts {
        let mut known = KnownHosts::default();
        known.insert("aa".repeat(32), "desk".into(), "192.168.1.20:47810".into());
        known.insert(
            "bb".repeat(32),
            "laptop".into(),
            "192.168.1.30:47810".into(),
        );
        known.hosts[0].last_used = 100;
        known.save(dir).unwrap();
        Hosts::load(dir)
    }

    #[test]
    fn rename_and_set_address_keep_the_pin() {
        let dir = tempfile::tempdir().unwrap();
        let mut hosts = saved(dir.path());
        assert_eq!(hosts.list()[0].name, "laptop", "most recent first");
        hosts.rename("DESK", "studio").unwrap();
        hosts.set_address("studio", "studio.lan").unwrap();
        let hosts = Hosts::load(dir.path());
        let studio = hosts.find("studio").unwrap().unwrap();
        assert_eq!(studio.fingerprint, "aa".repeat(32));
        assert_eq!(studio.address, "studio.lan:47810");
        assert!(hosts.find("desk").unwrap().is_none());
        assert_eq!(
            hosts.at_address("192.168.1.20:47810").unwrap().name,
            "studio"
        );
    }

    #[test]
    fn an_address_matches_only_the_saved_port() {
        let dir = tempfile::tempdir().unwrap();
        let mut hosts = saved(dir.path());
        hosts.set_address("laptop", "192.168.1.20:49110").unwrap();
        assert_eq!(hosts.at_address("192.168.1.20:47810").unwrap().name, "desk");
        assert_eq!(
            hosts.at_address("192.168.1.20:49110").unwrap().name,
            "laptop"
        );
        assert!(hosts.at_address("192.168.1.20:49888").is_none());
    }

    #[test]
    fn rename_refuses_a_taken_name_and_remove_forgets() {
        let dir = tempfile::tempdir().unwrap();
        let mut hosts = saved(dir.path());
        let err = hosts.rename("desk", "Laptop").unwrap_err();
        assert!(err.to_string().contains("already called"), "{err}");
        assert!(hosts.rename("nope", "x").is_err());
        hosts.remove("laptop").unwrap();
        assert_eq!(Hosts::load(dir.path()).list().len(), 1);
    }

    #[test]
    fn fingerprint_and_age_formatting() {
        assert_eq!(
            short_fingerprint(&"0123456789abcdef".repeat(4)),
            "xsh:0123-4567"
        );
        assert_eq!(ago(0), "never");
    }
}
