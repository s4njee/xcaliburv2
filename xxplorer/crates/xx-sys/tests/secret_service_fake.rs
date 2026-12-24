//! Download headers in a fake Secret Service on a private peer-to-peer connection: the user's own
//! keyring is never touched.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use xx_sys::site_headers::{Keyring, SiteHeader, SiteHeaders};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const ROOT: &str = "/org/freedesktop/secrets";
const DEFAULT: &str = "/org/freedesktop/secrets/aliases/default";
const PROMPT: &str = "/org/freedesktop/secrets/prompt/one";

type Attributes = HashMap<String, String>;
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

#[derive(Default)]
struct Kept {
    items: Vec<(OwnedObjectPath, Attributes, Vec<u8>)>,
    made: usize,
    locked: bool,
    /// What the user does with the prompt.
    dismiss: bool,
    prompts: usize,
}

type State = Arc<Mutex<Kept>>;

fn path(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path).unwrap()
}

struct Service(State);

#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl Service {
    fn open_session(&self, algorithm: String, _input: OwnedValue) -> (OwnedValue, OwnedObjectPath) {
        assert_eq!(algorithm, "plain");
        let none = Value::from("").try_to_owned().unwrap();
        (none, path("/org/freedesktop/secrets/session/one"))
    }

    fn search_items(&self, wanted: Attributes) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
        let kept = self.0.lock().unwrap();
        let found = (kept.items.iter())
            .filter(|(_, has, _)| wanted.iter().all(|(k, v)| has.get(k) == Some(v)))
            .map(|(path, ..)| path.clone())
            .collect();
        if kept.locked {
            (Vec::new(), found)
        } else {
            (found, Vec::new())
        }
    }

    fn unlock(&self, what: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        if self.0.lock().unwrap().locked {
            (Vec::new(), path(PROMPT))
        } else {
            (what, path("/"))
        }
    }
}

struct Prompt(State);

#[zbus::interface(name = "org.freedesktop.Secret.Prompt")]
impl Prompt {
    async fn prompt(&self, _window: String, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let dismissed = {
            let mut kept = self.0.lock().unwrap();
            kept.prompts += 1;
            kept.locked = kept.dismiss;
            kept.dismiss
        };
        let result = Value::from("").try_to_owned().unwrap();
        Self::completed(&emitter, dismissed, result).await.unwrap();
    }

    #[zbus(signal)]
    async fn completed(
        emitter: &SignalEmitter<'_>,
        dismissed: bool,
        result: OwnedValue,
    ) -> zbus::Result<()>;
}

struct Collection(State);

#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    async fn create_item(
        &self,
        properties: HashMap<String, OwnedValue>,
        secret: Secret,
        replace: bool,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> (OwnedObjectPath, OwnedObjectPath) {
        assert!(replace);
        let attributes = properties["org.freedesktop.Secret.Item.Attributes"].clone();
        let attributes: Attributes = attributes.try_into().unwrap();
        let (item, new) = {
            let mut kept = self.0.lock().unwrap();
            assert!(!kept.locked);
            if let Some(old) = kept.items.iter_mut().find(|(_, a, _)| *a == attributes) {
                old.2 = secret.2;
                (old.0.clone(), false)
            } else {
                kept.made += 1;
                let item = path(&format!("{ROOT}/collection/login/{}", kept.made));
                kept.items.push((item.clone(), attributes, secret.2));
                (item, true)
            }
        };
        if new {
            let object = Item(self.0.clone(), item.clone());
            server.at(&item, object).await.unwrap();
        }
        (item, path("/"))
    }
}

struct Item(State, OwnedObjectPath);

#[zbus::interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    fn get_secret(&self, session: OwnedObjectPath) -> Secret {
        let kept = self.0.lock().unwrap();
        assert!(!kept.locked);
        let item = kept.items.iter().find(|(path, ..)| *path == self.1);
        (
            session,
            Vec::new(),
            item.unwrap().2.clone(),
            "text/plain".into(),
        )
    }

    fn delete(&self) -> OwnedObjectPath {
        let mut kept = self.0.lock().unwrap();
        kept.items.retain(|(path, ..)| *path != self.1);
        path("/")
    }
}

fn fake() -> (Keyring, State, zbus::blocking::Connection) {
    let state = State::default();
    let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
    let kept = state.clone();
    let server = std::thread::spawn(move || {
        zbus::blocking::connection::Builder::async_io_unix_stream(a)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at(ROOT, Service(kept.clone()))
            .unwrap()
            .serve_at(DEFAULT, Collection(kept.clone()))
            .unwrap()
            .serve_at(PROMPT, Prompt(kept))
            .unwrap()
            .build()
            .unwrap()
    });
    let client = zbus::blocking::connection::Builder::async_io_unix_stream(b)
        .p2p()
        .build()
        .unwrap();
    (Keyring::on(client), state, server.join().unwrap())
}

#[test]
fn a_header_is_kept_changed_sent_and_forgotten() {
    let (keyring, state, _server) = fake();
    let folder = tempfile::tempdir().unwrap();
    let list = SiteHeaders::in_folder(folder.path());
    let header = SiteHeader {
        site: "example.com".into(),
        name: "Authorization".into(),
    };
    list.save(&keyring, &header, "Bearer hunter1").unwrap();
    list.save(&keyring, &header, "Bearer hunter2").unwrap();
    assert_eq!(state.lock().unwrap().items.len(), 1);
    let expected = [("Authorization".to_owned(), "Bearer hunter2".to_owned())];
    assert_eq!(list.values(&keyring, "example.com").unwrap(), expected);
    let text = std::fs::read_to_string(folder.path().join("download-headers")).unwrap();
    assert_eq!(text, "example.com Authorization\n");

    // Locked: the service asks the user, and the answer counts.
    state.lock().unwrap().locked = true;
    assert_eq!(list.values(&keyring, "example.com").unwrap(), expected);
    {
        let mut kept = state.lock().unwrap();
        assert_eq!(kept.prompts, 1);
        (kept.locked, kept.dismiss) = (true, true);
    }
    let error = list.values(&keyring, "example.com").unwrap_err();
    assert!(error.contains("not unlocked"), "{error}");
    // What could not be kept is not listed.
    let other = SiteHeader {
        site: "example.org".into(),
        ..header.clone()
    };
    assert!(list.save(&keyring, &other, "x").is_err());
    assert_eq!(list.list(), std::slice::from_ref(&header));

    state.lock().unwrap().locked = false;
    list.remove(&keyring, &header).unwrap();
    assert!(state.lock().unwrap().items.is_empty() && list.list().is_empty());
}
