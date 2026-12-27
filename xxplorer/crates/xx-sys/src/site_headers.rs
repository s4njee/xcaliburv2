//! Headers that downloads send to one site each, such as the `Authorization` one of a private
//! site (DL-02.7).
//!
//! Which site has which header is a list in xxplorer's settings folder (`download-headers`, a
//! site and a header's name a line). The value is in the login Keychain, the Secret Service
//! or Windows' Credential Manager, and nowhere else: not in the list, an error, a log or a `Debug`.

use std::io;
use std::path::{Path, PathBuf};

/// A header kept for a site.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SiteHeader {
    /// Its host, and its port unless that is the usual one: `example.com`, `example.com:8443`.
    pub site: String,
    /// The header's name.
    pub name: String,
}

/// The list of headers, in `folder` (xxplorer's settings folder).
#[derive(Clone)]
pub struct SiteHeaders {
    file: PathBuf,
}

impl SiteHeaders {
    pub fn in_folder(folder: &Path) -> Self {
        Self {
            file: folder.join("download-headers"),
        }
    }

    /// The headers by site; a line that can't be read is left out.
    pub fn list(&self) -> Vec<SiteHeader> {
        self.read().unwrap_or_default()
    }

    fn read(&self) -> io::Result<Vec<SiteHeader>> {
        let text = match std::fs::read_to_string(&self.file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            other => other?,
        };
        let mut all: Vec<_> = (text.lines())
            .filter_map(|line| {
                let (site, name) = line.trim().split_once(' ')?;
                Some(SiteHeader {
                    site: site.into(),
                    name: name.trim().into(),
                })
            })
            .collect();
        all.sort();
        all.dedup();
        Ok(all)
    }

    /// Keep `value` for `header`, instead of the one it had.
    pub fn save(&self, keyring: &Keyring, header: &SiteHeader, value: &str) -> Result<(), String> {
        // Listed first: a value that nothing lists could be neither used nor removed.
        let before = self.read().map_err(|e| self.problem(&e))?;
        let mut all = before.clone();
        if !before.contains(header) {
            all.push(header.clone());
            self.write(&all).map_err(|e| self.problem(&e))?;
        }
        keyring.save(header, value).inspect_err(|_| {
            if !before.contains(header) {
                let _ = self.write(&before);
            }
        })
    }

    /// Forget `header` and its value.
    pub fn remove(&self, keyring: &Keyring, header: &SiteHeader) -> Result<(), String> {
        keyring.forget(header)?;
        let mut all = self.read().map_err(|e| self.problem(&e))?;
        all.retain(|other| other != header);
        self.write(&all).map_err(|e| self.problem(&e))
    }

    /// The headers to send to `site`, with their values. The keyring is only asked when the list
    /// has one, and may show a prompt. One whose value is gone is an error: sending nothing would
    /// only look like a wrong link.
    pub fn values(&self, keyring: &Keyring, site: &str) -> Result<Vec<(String, String)>, String> {
        let all = self.read().map_err(|e| self.problem(&e))?;
        (all.into_iter().filter(|header| header.site == site))
            .map(|header| match keyring.value(&header)? {
                Some(value) => Ok((header.name, value)),
                None => Err(format!(
                    "the value of {} is no longer in {KEYRING}",
                    header.name
                )),
            })
            .collect()
    }

    fn problem(&self, error: &io::Error) -> String {
        format!("the list {} failed: {error}", self.file.display())
    }

    /// Replaced whole, so a reader never sees half of it.
    fn write(&self, all: &[SiteHeader]) -> io::Result<()> {
        let text: String = (all.iter())
            .map(|header| format!("{} {}\n", header.site, header.name))
            .collect();
        if let Some(folder) = self.file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let partial = self.file.with_extension("partial");
        std::fs::write(&partial, text)?;
        std::fs::rename(&partial, &self.file)
    }
}

/// What the user calls the place the values are in.
#[cfg(target_os = "macos")]
pub const KEYRING: &str = "the Keychain";
#[cfg(target_os = "linux")]
pub const KEYRING: &str = "the keyring";
#[cfg(windows)]
pub const KEYRING: &str = "Credential Manager";

#[cfg(target_os = "macos")]
pub use keychain::Keyring;
#[cfg(target_os = "linux")]
pub use secret_service::Keyring;

#[cfg(windows)]
pub use credentials::Keyring;

#[cfg(windows)]
mod credentials {
    use xx_winapi::secrets;

    use super::{KEYRING, SiteHeader};

    /// The user's Credential Manager, with these words before each name.
    #[derive(Clone)]
    pub struct Keyring(String);

    impl Default for Keyring {
        fn default() -> Self {
            Self("XXplorer: download header".into())
        }
    }

    impl Keyring {
        /// Entries of a test's own.
        pub fn named(words: String) -> Self {
            Self(words)
        }

        pub(super) fn value(&self, header: &SiteHeader) -> Result<Option<String>, String> {
            let value = secrets::find(&self.entry(header)).map_err(problem)?;
            value
                .map(|value| {
                    String::from_utf8(value).map_err(|_| format!("{KEYRING}'s value isn't text"))
                })
                .transpose()
        }

        pub(super) fn save(&self, header: &SiteHeader, value: &str) -> Result<(), String> {
            if value.len() > secrets::LONGEST {
                let longest = secrets::LONGEST;
                return Err(format!("{KEYRING} takes {longest} characters at most"));
            }
            secrets::keep(&self.entry(header), value.as_bytes()).map_err(problem)
        }

        pub(super) fn forget(&self, header: &SiteHeader) -> Result<(), String> {
            secrets::forget(&self.entry(header)).map_err(problem)
        }

        fn entry(&self, header: &SiteHeader) -> String {
            format!("{} {} {}", self.0, header.site, header.name)
        }
    }

    fn problem(error: std::io::Error) -> String {
        format!("{KEYRING} said: {error}")
    }
}

#[cfg(target_os = "macos")]
mod keychain {
    use security_framework::os::macos::keychain::SecKeychain;
    use security_framework::os::macos::passwords::find_generic_password;

    use super::SiteHeader;

    /// The items' service; the account is the site and the header's name.
    const SERVICE: &str = "XXplorer: download header";
    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    /// The user's keychains, or one file (tests: they must not touch the login keychain).
    #[derive(Clone, Default)]
    pub struct Keyring(Option<SecKeychain>);

    impl Keyring {
        pub fn file(keychain: SecKeychain) -> Self {
            Self(Some(keychain))
        }

        pub(super) fn value(&self, header: &SiteHeader) -> Result<Option<String>, String> {
            let list = self.0.as_ref().map(std::slice::from_ref);
            match find_generic_password(list, SERVICE, &account(header)) {
                Ok((value, _)) => String::from_utf8(value.to_vec())
                    .map(Some)
                    .map_err(|_| "the Keychain's value isn't text".into()),
                Err(error) if error.code() == NOT_FOUND => Ok(None),
                Err(error) => Err(problem(&error)),
            }
        }

        pub(super) fn save(&self, header: &SiteHeader, value: &str) -> Result<(), String> {
            let keychain = match &self.0 {
                Some(keychain) => keychain.clone(),
                None => SecKeychain::default().map_err(|e| problem(&e))?,
            };
            keychain
                .set_generic_password(SERVICE, &account(header), value.as_bytes())
                .map_err(|e| problem(&e))
        }

        pub(super) fn forget(&self, header: &SiteHeader) -> Result<(), String> {
            let list = self.0.as_ref().map(std::slice::from_ref);
            match find_generic_password(list, SERVICE, &account(header)) {
                Ok((_, item)) => {
                    item.delete();
                    Ok(())
                }
                Err(error) if error.code() == NOT_FOUND => Ok(()),
                Err(error) => Err(problem(&error)),
            }
        }
    }

    fn account(header: &SiteHeader) -> String {
        format!("{} {}", header.site, header.name)
    }

    fn problem(error: &security_framework::base::Error) -> String {
        format!("the Keychain said: {error}")
    }
}

#[cfg(target_os = "linux")]
mod secret_service {
    //! The few calls of the Secret Service (KWallet, GNOME Keyring, KeePassXC) this needs. The
    //! values cross the user's own session bus unencrypted, as a "plain" session does.

    use std::collections::HashMap;

    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

    use super::SiteHeader;

    const SERVICE: &str = "org.freedesktop.secrets";
    const ROOT: &str = "/org/freedesktop/secrets";
    const DEFAULT: &str = "/org/freedesktop/secrets/aliases/default";

    /// (session, parameters, value, content type)
    type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

    /// The user's default keyring, on the session bus or on a connection (tests).
    #[derive(Clone, Default)]
    pub struct Keyring(Option<Connection>);

    impl Keyring {
        pub fn on(connection: Connection) -> Self {
            Self(Some(connection))
        }

        fn open(&self) -> zbus::Result<Open> {
            let bus = match &self.0 {
                Some(bus) => bus.clone(),
                None => Connection::session()?,
            };
            let service = proxy(&bus, ROOT, "org.freedesktop.Secret.Service")?;
            let (_, session): (OwnedValue, OwnedObjectPath) =
                service.call("OpenSession", &("plain", Value::from("")))?;
            Ok(Open {
                bus,
                service,
                session,
            })
        }

        pub(super) fn value(&self, header: &SiteHeader) -> Result<Option<String>, String> {
            let found = || -> zbus::Result<Option<Vec<u8>>> {
                let open = self.open()?;
                let Some(item) = open.items(header)?.into_iter().next() else {
                    return Ok(None);
                };
                let item = proxy(&open.bus, &item, "org.freedesktop.Secret.Item")?;
                let (_, _, value, _): Secret = item.call("GetSecret", &(&open.session,))?;
                Ok(Some(value))
            };
            let value = found().map_err(problem)?;
            value
                .map(|v| String::from_utf8(v).map_err(|_| "the keyring's value isn't text".into()))
                .transpose()
        }

        pub(super) fn save(&self, header: &SiteHeader, value: &str) -> Result<(), String> {
            let save = || -> zbus::Result<()> {
                let open = self.open()?;
                open.unlock(vec![ObjectPath::try_from(DEFAULT)?.into()])?;
                let label = format!("XXplorer: {} for {}", header.name, header.site);
                let properties: HashMap<&str, Value<'_>> = HashMap::from([
                    ("org.freedesktop.Secret.Item.Label", Value::from(label)),
                    (
                        "org.freedesktop.Secret.Item.Attributes",
                        Value::from(attributes(header)),
                    ),
                ]);
                let secret: Secret = (
                    open.session.clone(),
                    Vec::new(),
                    value.as_bytes().to_vec(),
                    "text/plain".into(),
                );
                let keyring = proxy(&open.bus, DEFAULT, "org.freedesktop.Secret.Collection")?;
                let (_, prompt): (OwnedObjectPath, OwnedObjectPath) =
                    keyring.call("CreateItem", &(properties, secret, true))?;
                open.answer(&prompt)
            };
            save().map_err(problem)
        }

        pub(super) fn forget(&self, header: &SiteHeader) -> Result<(), String> {
            let forget = || -> zbus::Result<()> {
                let open = self.open()?;
                for item in open.items(header)? {
                    let item = proxy(&open.bus, &item, "org.freedesktop.Secret.Item")?;
                    let prompt: OwnedObjectPath = item.call("Delete", &())?;
                    open.answer(&prompt)?;
                }
                Ok(())
            };
            forget().map_err(problem)
        }
    }

    struct Open {
        bus: Connection,
        service: Proxy<'static>,
        session: OwnedObjectPath,
    }

    impl Open {
        /// The header's items, unlocked.
        fn items(&self, header: &SiteHeader) -> zbus::Result<Vec<OwnedObjectPath>> {
            let (mut items, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
                (self.service).call("SearchItems", &(attributes(header),))?;
            self.unlock(locked.clone())?;
            items.extend(locked);
            Ok(items)
        }

        fn unlock(&self, what: Vec<OwnedObjectPath>) -> zbus::Result<()> {
            if what.is_empty() {
                return Ok(());
            }
            let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) =
                self.service.call("Unlock", &(what,))?;
            self.answer(&prompt)
        }

        /// Shows the service's prompt, if it needs one, and waits for the user.
        fn answer(&self, prompt: &OwnedObjectPath) -> zbus::Result<()> {
            if prompt.as_str() == "/" {
                return Ok(());
            }
            let prompt = proxy(&self.bus, prompt, "org.freedesktop.Secret.Prompt")?;
            let mut completed = prompt.receive_signal("Completed")?;
            prompt.call::<_, _, ()>("Prompt", &("",))?;
            let Some(done) = completed.next() else {
                return Err(zbus::Error::Failure("it went away".into()));
            };
            let (dismissed, _): (bool, OwnedValue) = done.body().deserialize()?;
            if dismissed {
                return Err(zbus::Error::Failure("it was not unlocked".into()));
            }
            Ok(())
        }
    }

    fn proxy(
        bus: &Connection,
        path: &str,
        interface: &'static str,
    ) -> zbus::Result<Proxy<'static>> {
        Proxy::new(bus, SERVICE, path.to_owned(), interface)
    }

    fn attributes(header: &SiteHeader) -> HashMap<&'static str, String> {
        HashMap::from([
            ("application", "dev.xxplorer.Xxplorer".into()),
            ("site", header.site.clone()),
            ("header", header.name.clone()),
        ])
    }

    fn problem(error: zbus::Error) -> String {
        format!("the keyring said: {error}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(site: &str, name: &str) -> SiteHeader {
        SiteHeader {
            site: site.into(),
            name: name.into(),
        }
    }

    #[test]
    fn the_list_skips_what_it_cannot_read() {
        let folder = tempfile::tempdir().unwrap();
        let list = SiteHeaders::in_folder(&folder.path().join("xxplorer"));
        assert_eq!(list.list(), []);
        list.write(&[header("b.org", "X-Token"), header("a.org:8443", "Cookie")])
            .unwrap();
        let file = folder.path().join("xxplorer/download-headers");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("{text}\nnonsense\nb.org X-Token\n")).unwrap();
        assert_eq!(
            list.list(),
            [header("a.org:8443", "Cookie"), header("b.org", "X-Token")]
        );
    }

    /// In entries of its own, which it removes.
    #[cfg(windows)]
    #[test]
    fn values_are_in_credential_manager_and_not_in_the_list() {
        let folder = tempfile::tempdir().unwrap();
        let keyring = Keyring::named(format!("XXplorer test {}", folder.path().display()));
        let list = SiteHeaders::in_folder(folder.path());
        let token = header("example.com:8443", "Authorization");
        assert_eq!(keyring.value(&token), Ok(None));
        list.save(&keyring, &token, "Bearer hunter1").unwrap();
        list.save(&keyring, &token, "Bearer hunter2 é").unwrap();
        assert_eq!(
            list.values(&keyring, "example.com:8443").unwrap(),
            [("Authorization".to_owned(), "Bearer hunter2 é".to_owned())]
        );
        assert_eq!(list.values(&keyring, "example.com").unwrap(), []);
        for entry in std::fs::read_dir(folder.path()).unwrap() {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            assert!(!bytes.windows(7).any(|w| w == b"hunter2"));
        }

        let long = header("example.com", "X-Long");
        let error = list.save(&keyring, &long, &"a".repeat(2561)).unwrap_err();
        assert!(error.contains("at most"), "{error}");
        assert_eq!(list.list(), std::slice::from_ref(&token));

        // Deleted in Credential Manager by hand: said, not skipped.
        keyring.forget(&token).unwrap();
        let error = list.values(&keyring, "example.com:8443").unwrap_err();
        assert!(error.contains("no longer in Credential Manager"), "{error}");
        list.remove(&keyring, &token).unwrap();
        assert_eq!(list.list(), []);
    }

    /// Against a keychain file of its own, never the login keychain.
    #[cfg(target_os = "macos")]
    #[test]
    fn values_are_in_the_keychain_and_not_in_the_list() {
        use security_framework::os::macos::keychain::CreateOptions;
        let folder = tempfile::tempdir().unwrap();
        let file = CreateOptions::new()
            .password("test")
            .create(folder.path().join("test.keychain"))
            .unwrap();
        let keyring = Keyring::file(file);
        let list = SiteHeaders::in_folder(folder.path());
        let token = header("example.com", "Authorization");
        list.save(&keyring, &token, "Bearer hunter1").unwrap();
        list.save(&keyring, &token, "Bearer hunter2").unwrap();
        list.save(&keyring, &header("example.com", "X-Team"), "blue")
            .unwrap();
        assert_eq!(
            list.values(&keyring, "example.com").unwrap(),
            [
                ("Authorization".to_owned(), "Bearer hunter2".to_owned()),
                ("X-Team".to_owned(), "blue".to_owned())
            ]
        );
        assert_eq!(list.values(&keyring, "www.example.com").unwrap(), []);
        for entry in std::fs::read_dir(folder.path()).unwrap() {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            assert!(!bytes.windows(7).any(|w| w == b"hunter2"));
        }

        // Taken out of the Keychain by hand: said, not skipped.
        keyring.forget(&token).unwrap();
        let error = list.values(&keyring, "example.com").unwrap_err();
        assert!(error.contains("no longer in the Keychain"), "{error}");
        list.remove(&keyring, &token).unwrap();
        assert_eq!(list.list(), [header("example.com", "X-Team")]);
    }
}
