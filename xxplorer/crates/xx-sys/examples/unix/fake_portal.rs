//! A fake desktop portal Settings service on the session bus, for the polish B13 end-to-end
//! script: GPUI reads the light/dark preference (`org.freedesktop.appearance color-scheme`)
//! from it and follows its `SettingChanged` signal. Only ever run it on a private bus
//! (`dbus-run-session --config-file=scripts/e2e/session.conf`): it claims
//! `org.freedesktop.portal.Desktop`.
//!   fake_portal            then write `dark` or `light` lines to its stdin
//!
//! With `FAKE_PORTAL_PRINT=DIR` it also serves `org.freedesktop.portal.Print` for the V16 script:
//! the "dialog" answers at once with A4 and 10 mm margins (or is cancelled while `DIR/cancel`
//! exists), and each document printed is written to `DIR/printed-N.pdf`.

use std::collections::HashMap;
use std::io::BufRead;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use zbus::interface;
use zbus::zvariant::{OwnedValue, Value};

const PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.portal.Settings";
const NAMESPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "color-scheme";
/// The portal's values: 1 prefers dark, 2 prefers light.
const DARK: u32 = 1;
const LIGHT: u32 = 2;

struct Settings {
    scheme: Arc<AtomicU32>,
}

impl Settings {
    fn value(&self, namespace: &str, key: &str) -> zbus::fdo::Result<OwnedValue> {
        if namespace == NAMESPACE && key == KEY {
            Ok(OwnedValue::from(self.scheme.load(Ordering::Relaxed)))
        } else {
            Err(zbus::fdo::Error::Failed(format!(
                "org.freedesktop.portal.Error.NotFound: {namespace} {key}"
            )))
        }
    }
}

#[interface(name = "org.freedesktop.portal.Settings")]
impl Settings {
    async fn read_one(&self, namespace: &str, key: &str) -> zbus::fdo::Result<OwnedValue> {
        self.value(namespace, key)
    }

    /// The version 1 call, which wraps the value in one more variant.
    async fn read(&self, namespace: &str, key: &str) -> zbus::fdo::Result<OwnedValue> {
        let inner = self.value(namespace, key)?;
        OwnedValue::try_from(Value::Value(Box::new(Value::from(inner))))
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }

    async fn read_all(
        &self,
        namespaces: Vec<String>,
    ) -> zbus::fdo::Result<HashMap<String, HashMap<String, OwnedValue>>> {
        let mut all = HashMap::new();
        if namespaces.is_empty() || namespaces.iter().any(|n| n == NAMESPACE) {
            all.insert(
                NAMESPACE.to_owned(),
                HashMap::from([(KEY.to_owned(), self.value(NAMESPACE, KEY)?)]),
            );
        }
        Ok(all)
    }

    #[zbus(property)]
    fn version(&self) -> u32 {
        2
    }
}

/// The token the fake dialog hands out; `Print` with another fails.
const PRINT_TOKEN: u32 = 7;

struct Print {
    out: std::path::PathBuf,
    printed: AtomicU32,
}

impl Print {
    /// Answers the request `handle_token` names with `code` and `results`.
    async fn respond(
        connection: &zbus::Connection,
        sender: Option<&str>,
        options: &HashMap<String, OwnedValue>,
        code: u32,
        results: HashMap<&str, Value<'_>>,
    ) -> zbus::fdo::Result<zbus::zvariant::OwnedObjectPath> {
        let token = options
            .get("handle_token")
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or("t")
            .to_owned();
        let sender = sender
            .unwrap_or("")
            .trim_start_matches(':')
            .replace('.', "_");
        let path = format!("{PATH}/request/{sender}/{token}");
        connection
            .emit_signal(
                None::<&str>,
                path.as_str(),
                "org.freedesktop.portal.Request",
                "Response",
                &(code, results),
            )
            .await?;
        zbus::zvariant::OwnedObjectPath::try_from(path)
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }
}

#[interface(name = "org.freedesktop.portal.Print")]
impl Print {
    #[allow(clippy::too_many_arguments)]
    async fn prepare_print(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        _parent: &str,
        _title: &str,
        _settings: HashMap<String, OwnedValue>,
        _page_setup: HashMap<String, OwnedValue>,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<zbus::zvariant::OwnedObjectPath> {
        let sender = header.sender().map(|s| s.to_string());
        if self.out.join("cancel").exists() {
            return Self::respond(connection, sender.as_deref(), &options, 1, HashMap::new()).await;
        }
        let page: HashMap<&str, Value<'_>> = HashMap::from([
            ("Width", Value::from(210.0)),
            ("Height", Value::from(297.0)),
            ("MarginTop", Value::from(10.0)),
            ("MarginBottom", Value::from(10.0)),
            ("MarginLeft", Value::from(10.0)),
            ("MarginRight", Value::from(10.0)),
            ("Orientation", Value::from("portrait")),
        ]);
        let results = HashMap::from([
            ("token", Value::from(PRINT_TOKEN)),
            ("settings", Value::from(HashMap::<&str, Value<'_>>::new())),
            ("page-setup", Value::from(page)),
        ]);
        Self::respond(connection, sender.as_deref(), &options, 0, results).await
    }

    async fn print(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        _parent: &str,
        _title: &str,
        fd: zbus::zvariant::OwnedFd,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<zbus::zvariant::OwnedObjectPath> {
        use std::io::Read;
        let sender = header.sender().map(|s| s.to_string());
        let token = options.get("token").and_then(|v| u32::try_from(v).ok());
        if token != Some(PRINT_TOKEN) {
            return Self::respond(connection, sender.as_deref(), &options, 2, HashMap::new()).await;
        }
        let mut file = std::fs::File::from(std::os::fd::OwnedFd::from(fd));
        let mut document = Vec::new();
        file.read_to_end(&mut document)
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        let n = self.printed.fetch_add(1, Ordering::Relaxed) + 1;
        std::fs::write(self.out.join(format!("printed-{n}.pdf")), document)
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Self::respond(connection, sender.as_deref(), &options, 0, HashMap::new()).await
    }

    #[zbus(property)]
    fn version(&self) -> u32 {
        4
    }
}

pub(super) fn main() -> anyhow::Result<()> {
    if !std::env::var("DBUS_SESSION_BUS_ADDRESS").is_ok_and(|a| a.contains("/tmp/dbus-")) {
        anyhow::bail!("refusing to run outside a private dbus-run-session bus");
    }
    let scheme = Arc::new(AtomicU32::new(DARK));
    let conn = zbus::blocking::connection::Builder::session()?
        .name("org.freedesktop.portal.Desktop")?
        .serve_at(
            PATH,
            Settings {
                scheme: scheme.clone(),
            },
        )?;
    let conn = match std::env::var_os("FAKE_PORTAL_PRINT") {
        Some(out) => conn.serve_at(
            PATH,
            Print {
                out: out.into(),
                printed: AtomicU32::new(0),
            },
        )?,
        None => conn,
    }
    .build()?;
    println!("ready");
    for line in std::io::stdin().lock().lines() {
        let value = match line?.trim() {
            "dark" => DARK,
            "light" => LIGHT,
            other => {
                eprintln!("fake_portal: unknown command {other}");
                continue;
            }
        };
        scheme.store(value, Ordering::Relaxed);
        conn.emit_signal(
            None::<&str>,
            PATH,
            INTERFACE,
            "SettingChanged",
            &(NAMESPACE, KEY, Value::from(value)),
        )?;
        println!("{} {value}", KEY);
    }
    Ok(())
}
