//! A fake desktop portal Settings service on the session bus, for the polish B13 end-to-end
//! script: GPUI reads the light/dark preference (`org.freedesktop.appearance color-scheme`)
//! from it and follows its `SettingChanged` signal. Only ever run it on a private bus
//! (`dbus-run-session --config-file=scripts/e2e/session.conf`): it claims
//! `org.freedesktop.portal.Desktop`.
//!   fake_portal            then write `dark` or `light` lines to its stdin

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

fn main() -> anyhow::Result<()> {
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
        )?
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
