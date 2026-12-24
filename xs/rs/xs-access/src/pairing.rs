//! Letting a new device in: the server's owner has a code shown, the device sends it back, and its
//! ID joins the devices that the server knows.
//!
//! The code goes from `xs-helper pair` to the server that runs beside it through a file that only
//! their user can read. Who paired is kept in `paired.toml` beside `serve.toml`, which is never
//! written to. Both are read when a device connects, so the server need not start again.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iroh::{EndpointId, SecretKey};
use xs_wire::{DecodeError, Decoder, Encoder};

use crate::server::{Config, Known};
use crate::{Code, Error, Invitation, PairingCode, Result};

/// How long a code can be used.
pub const VALID: Duration = Duration::from_secs(600);
const LONGEST_NAME: usize = 64;

/// Write `path` whole or not at all, for its owner's eyes only.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut new = path.as_os_str().to_owned();
    new.push(".new");
    let _ = std::fs::remove_file(&new);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(&new, path)
}

#[derive(serde::Deserialize)]
struct Paired {
    #[serde(default)]
    clients: BTreeMap<String, Known>,
}

/// A code that waits for its device.
struct Waiting {
    code: PairingCode,
    until: u64,
    roots: Vec<String>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

impl Waiting {
    fn put(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.raw(&self.code.0).var(self.until);
        for root in &self.roots {
            e.str(root);
        }
        e.into_bytes()
    }

    fn get(bytes: &[u8]) -> std::result::Result<Waiting, DecodeError> {
        let mut d = Decoder::new(bytes);
        let mut waiting = Waiting { code: PairingCode::get(&mut d)?, until: d.var()?, roots: Vec::new() };
        while !d.is_empty() {
            waiting.roots.push(d.text()?);
        }
        Ok(waiting)
    }

    /// The code in use at `path`, if there is one and it is not too old.
    fn read(path: &Path) -> Option<Waiting> {
        let waiting = Waiting::get(&std::fs::read(path).ok()?).ok()?;
        // Not from a clock that was set back since, either.
        (now()..=now() + VALID.as_secs()).contains(&waiting.until).then_some(waiting)
    }
}

/// `text` as a TOML string.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out + "\""
}

impl Config {
    fn waiting(&self) -> Option<PathBuf> {
        Some(self.state_folder()?.join("pairing"))
    }

    /// Whether a device that is not known may try a code.
    pub(crate) fn expects_a_device(&self) -> bool {
        self.waiting().is_some_and(|path| Waiting::read(&path).is_some())
    }

    fn read_paired(&self) -> std::result::Result<BTreeMap<String, Known>, String> {
        let Some(path) = &self.paired else { return Ok(BTreeMap::new()) };
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(toml::from_str::<Paired>(&text).map_err(|why| format!("{}: {why}", path.display()))?.clients),
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(why) => Err(format!("{}: {why}", path.display())),
        }
    }

    /// What this device is known as and gets, if it is known.
    pub(crate) fn device(&self, id: &EndpointId) -> std::result::Result<Option<Known>, String> {
        if let Some(known) = self.clients.get(id) {
            return Ok(Some(known.clone()));
        }
        // By the ID itself, however it is spelled.
        Ok(self.read_paired()?.into_iter().find(|(written, _)| written.parse().ok() == Some(*id)).map(|(_, known)| known))
    }

    /// Make a code with which one device gets `roots` from server `server`. It replaces the last.
    pub fn invite(&self, server: EndpointId, roots: &[String]) -> std::result::Result<Invitation, String> {
        if self.paired.is_none() {
            return Err("there is no place for the devices that pair".into());
        }
        if roots.is_empty() {
            return Err("name at least one root for the device".into());
        }
        if let Some(root) = roots.iter().find(|root| !self.roots.contains_key(*root)) {
            return Err(format!("{root} is not in [roots]"));
        }
        // A file that cannot be read is better found now than when the device is there.
        self.read_paired()?;
        let path = self.waiting().ok_or("HOME is not set")?;
        // Sixteen random bytes: nobody guesses them in ten minutes, or ever.
        let random = SecretKey::generate().to_bytes();
        let code = PairingCode(random[..16].try_into().expect("sixteen bytes"));
        let waiting = Waiting { code: code.clone(), until: now() + VALID.as_secs(), roots: roots.to_vec() };
        write_private(&path, &waiting.put()).map_err(|why| format!("{}: {why}", path.display()))?;
        Ok(Invitation { server, code })
    }

    /// Whether `invitation` can still be used.
    pub fn is_waiting(&self, invitation: &Invitation) -> bool {
        self.waiting().and_then(|path| Waiting::read(&path)).is_some_and(|waiting| waiting.code == invitation.code)
    }

    /// Take `invitation` back, unless it was used or replaced.
    pub fn withdraw(&self, invitation: &Invitation) {
        if let Some(path) = self.waiting().filter(|_| self.is_waiting(invitation)) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Let `id` in for `code`, which can be used once. Returns its name as noted.
    pub(crate) fn pair(&self, id: EndpointId, code: &PairingCode, name: &str) -> Result<String> {
        let refused = || Error::new(Code::Denied, "the code is not right, was used, or is too old: have a new one shown");
        let failed = |why: String| Error::new(Code::Failed, format!("the server cannot note the device: {why}"));
        let path = self.waiting().ok_or_else(refused)?;
        let waiting = Waiting::read(&path).filter(|waiting| waiting.code == *code).ok_or_else(refused)?;
        if self.clients.contains_key(&id) {
            return Err(Error::new(Code::BadRequest, "the server's serve.toml already says what this device gets"));
        }
        let paired = self.paired.as_ref().ok_or_else(refused)?;
        let mut clients = self.read_paired().map_err(failed)?;
        // Of two devices with one code, only one can remove it.
        std::fs::remove_file(&path).map_err(|_| refused())?;

        let name: String = name.trim().chars().filter(|c| !c.is_control()).take(LONGEST_NAME).collect();
        let name = if name.is_empty() { "unnamed".to_string() } else { name };
        clients.retain(|written, _| written.parse().ok() != Some(id));
        clients.insert(id.to_string(), Known { name: name.clone(), roots: waiting.roots });
        let mut text = "# Devices that paired with xs-helper serve, which writes this file. Take a line out to shut\n# a device out from its next connection on.\n[clients]\n".to_string();
        for (id, known) in &clients {
            let roots: Vec<_> = known.roots.iter().map(|root| quoted(root)).collect();
            text += &format!("{} = {{ name = {}, roots = [{}] }}\n", quoted(id), quoted(&known.name), roots.join(", "));
        }
        write_private(paired, text.as_bytes()).map_err(|why| failed(why.to_string()))?;
        Ok(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_lets_one_device_in_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("serve.toml");
        std::fs::write(
            &file,
            format!(
                "state = \"{}\"\n[roots]\ntv = {{ path = \"/tv\" }}\nfilms = {{ path = \"/films\" }}\n",
                dir.path().display()
            ),
        )
        .unwrap();
        let config = Config::read(&file).unwrap();
        let id = || SecretKey::generate().public();
        let (server, tablet, phone) = (id(), id(), id());
        assert!(
            !config.expects_a_device()
                && config.invite(server, &["books".into()]).is_err()
                && config.invite(server, &[]).is_err()
        );

        let first = config.invite(server, &["tv".into()]).unwrap();
        assert!(!format!("{first:?}").contains(&first.to_string()[first.to_string().len() - 32..]), "a code is not for logs");
        assert_eq!(first.to_string().parse::<Invitation>().unwrap(), first);
        let second = config.invite(server, &["films".into()]).unwrap();
        assert!(!config.is_waiting(&first) && config.is_waiting(&second) && config.expects_a_device());
        assert_eq!(config.pair(tablet, &first.code, "tablet").unwrap_err().code, Code::Denied);
        assert!(config.device(&tablet).unwrap().is_none());
        let name = "my \"tablet\" \\ \u{7}\n x = 1";
        assert_eq!(config.pair(tablet, &second.code, name).unwrap(), "my \"tablet\" \\  x = 1");
        assert_eq!(config.pair(phone, &second.code, "phone").unwrap_err().code, Code::Denied);
        let known = config.device(&tablet).unwrap().unwrap();
        assert_eq!((known.name.as_str(), &known.roots[..]), ("my \"tablet\" \\  x = 1", &["films".to_string()][..]));

        // A second device stays beside the first, and pairing again replaces what a device gets.
        for (device, root) in [(phone, "tv"), (tablet, "tv")] {
            let code = config.invite(server, &[root.into()]).unwrap().code;
            config.pair(device, &code, "again").unwrap();
        }
        assert!([tablet, phone].iter().all(|id| config.device(id).unwrap().unwrap().roots == ["tv"]));

        // Too old, from a clock ahead, and taken back.
        let path = config.waiting().unwrap();
        for until in [now() - 1, now() + 2 * VALID.as_secs()] {
            let code = PairingCode([7; 16]);
            write_private(&path, &Waiting { code: code.clone(), until, roots: vec!["tv".into()] }.put()).unwrap();
            assert!(!config.expects_a_device() && config.pair(id(), &code, "late").is_err());
        }
        let last = config.invite(server, &["tv".into()]).unwrap();
        config.withdraw(&last);
        assert!(!config.expects_a_device());
        // A file that someone broke is not written over.
        let last = config.invite(server, &["tv".into()]).unwrap();
        std::fs::write(dir.path().join("paired.toml"), "[clients").unwrap();
        assert_eq!(config.pair(id(), &last.code, "x").unwrap_err().code, Code::Failed);
        assert!(config.is_waiting(&last) && config.device(&tablet).is_err());
    }
}
