use zbus::blocking::Connection;

use super::*;

const KDECONNECT: &str = "org.kde.kdeconnect";
const DAEMON_PATH: &str = "/modules/kdeconnect";

fn device_path(id: &str) -> Option<String> {
    let path = format!("{DAEMON_PATH}/devices/{id}");
    zbus::zvariant::ObjectPath::try_from(path.as_str()).ok()?;
    Some(path)
}

#[test]
fn kdeconnect_device_path_requires_a_valid_object_path() {
    assert!(device_path("abc_123").is_some());
    assert!(device_path("../x").is_none());
}

/// KDE Connect devices that are paired, in reach, and have the share plugin; empty when
/// kdeconnectd isn't running.
pub fn kdeconnect_devices(conn: &Connection) -> Vec<Device> {
    let ids: Vec<String> = conn
        .call_method(
            Some(KDECONNECT),
            DAEMON_PATH,
            Some("org.kde.kdeconnect.daemon"),
            "devices",
            &(true, true),
        )
        .ok()
        .and_then(|reply| reply.body().deserialize().ok())
        .unwrap_or_default();
    let mut devices = Vec::new();
    for id in ids {
        let Some(path) = device_path(&id) else {
            continue;
        };
        let get = |name: &str| -> Option<String> {
            let reply = conn
                .call_method(
                    Some(KDECONNECT),
                    path.as_str(),
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &("org.kde.kdeconnect.device", name),
                )
                .ok()?;
            let value: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
            String::try_from(value).ok()
        };
        let shares = conn
            .call_method(
                Some(KDECONNECT),
                path.as_str(),
                Some("org.kde.kdeconnect.device"),
                "hasPlugin",
                &("kdeconnect_share",),
            )
            .ok()
            .and_then(|reply| reply.body().deserialize::<bool>().ok())
            .unwrap_or(false);
        if !shares {
            continue;
        }
        devices.push(Device {
            name: get("name").unwrap_or_else(|| id.clone()),
            kind: get("type").unwrap_or_default(),
            id,
        });
    }
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    devices
}

/// Send files to a KDE Connect device; kdeconnectd transfers them and shows its own
/// notifications.
pub fn kdeconnect_send(conn: &Connection, id: &str, paths: &[PathBuf]) -> zbus::Result<()> {
    let path = device_path(id).ok_or_else(|| zbus::Error::Failure("Bad device id".into()))?;
    let urls = file_urls(paths);
    conn.call_method(
        Some(KDECONNECT),
        format!("{path}/share").as_str(),
        Some("org.kde.kdeconnect.device.share"),
        "shareUrls",
        &(urls,),
    )?;
    Ok(())
}
