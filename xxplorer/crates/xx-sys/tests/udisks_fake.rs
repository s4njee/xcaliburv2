//! `UDisks` against a fake udisks2 on a private peer-to-peer D-Bus connection: the calls and
//! their order are checked without touching any real device.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use xx_sys::udisks::{self, UDisks};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

type Log = Arc<Mutex<Vec<String>>>;
type Props = HashMap<String, OwnedValue>;

fn ov(v: Value<'_>) -> OwnedValue {
    v.try_to_owned().unwrap()
}

fn path(p: &str) -> OwnedValue {
    ov(Value::from(ObjectPath::try_from(p).unwrap()))
}

#[derive(zbus::DBusError, Debug)]
#[zbus(prefix = "org.freedesktop.UDisks2.Error")]
enum UError {
    #[zbus(error)]
    ZBus(zbus::Error),
    DeviceBusy(String),
    Failed(String),
}

struct Manager;

#[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
impl Manager {
    fn get_managed_objects(&self) -> HashMap<OwnedObjectPath, HashMap<String, Props>> {
        let mut out = HashMap::new();
        let mut add = |p: &str, iface: &str, props: Vec<(&str, OwnedValue)>| {
            out.entry(OwnedObjectPath::try_from(p).unwrap())
                .or_insert_with(HashMap::new)
                .insert(
                    iface.to_string(),
                    props.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
                );
        };
        let drive = "/org/freedesktop/UDisks2/drives/stick";
        add(
            drive,
            "org.freedesktop.UDisks2.Drive",
            vec![
                ("Removable", ov(Value::from(true))),
                ("CanPowerOff", ov(Value::from(true))),
                ("ConnectionBus", ov(Value::from("usb"))),
            ],
        );
        let block = |label: &str,
                     extra: Vec<(&'static str, OwnedValue)>|
         -> Vec<(&'static str, OwnedValue)> {
            let mut v = vec![
                ("IdLabel", ov(Value::from(label))),
                ("Drive", path(drive)),
                ("Size", ov(Value::from(8_000_000_000u64))),
                ("Device", ov(Value::from(b"/dev/sdz1\0".to_vec()))),
            ];
            v.extend(extra);
            v
        };
        let b1 = "/org/freedesktop/UDisks2/block_devices/sdz1";
        add(b1, "org.freedesktop.UDisks2.Block", block("DATA", vec![]));
        add(
            b1,
            "org.freedesktop.UDisks2.Filesystem",
            vec![(
                "MountPoints",
                ov(Value::from(vec![b"/run/media/me/DATA\0".to_vec()])),
            )],
        );
        let b2 = "/org/freedesktop/UDisks2/block_devices/sdz2";
        add(b2, "org.freedesktop.UDisks2.Block", block("vault", vec![]));
        add(
            b2,
            "org.freedesktop.UDisks2.Encrypted",
            vec![(
                "CleartextDevice",
                path("/org/freedesktop/UDisks2/block_devices/dm_2d0"),
            )],
        );
        out
    }
}

struct Filesystem {
    name: &'static str,
    log: Log,
    busy: bool,
}

#[zbus::interface(name = "org.freedesktop.UDisks2.Filesystem")]
impl Filesystem {
    fn mount(&self, _options: HashMap<String, OwnedValue>) -> String {
        self.log
            .lock()
            .unwrap()
            .push(format!("mount {}", self.name));
        format!("/run/media/me/{}", self.name)
    }
    fn unmount(&self, _options: HashMap<String, OwnedValue>) -> Result<(), UError> {
        if self.busy {
            return Err(UError::DeviceBusy(
                "Error unmounting: target is busy".into(),
            ));
        }
        self.log
            .lock()
            .unwrap()
            .push(format!("unmount {}", self.name));
        Ok(())
    }
}

struct Encrypted {
    log: Log,
}

#[zbus::interface(name = "org.freedesktop.UDisks2.Encrypted")]
impl Encrypted {
    fn unlock(
        &self,
        passphrase: String,
        _options: HashMap<String, OwnedValue>,
    ) -> Result<OwnedObjectPath, UError> {
        if passphrase != "correct horse" {
            return Err(UError::Failed("Error unlocking: wrong passphrase".into()));
        }
        self.log.lock().unwrap().push("unlock vault".into());
        Ok(OwnedObjectPath::try_from("/org/freedesktop/UDisks2/block_devices/dm_2d0").unwrap())
    }
    fn lock(&self, _options: HashMap<String, OwnedValue>) {
        self.log.lock().unwrap().push("lock vault".into());
    }
}

struct Drive {
    log: Log,
}

#[zbus::interface(name = "org.freedesktop.UDisks2.Drive")]
impl Drive {
    fn power_off(&self, _options: HashMap<String, OwnedValue>) {
        self.log.lock().unwrap().push("power-off stick".into());
    }
}

// zbus 5.19 deprecates the std-socket form in favour of an async-io socket; this test-only
// fake keeps the plain std socket pair rather than adding async-io as a dependency.
#[allow(deprecated)]
fn fake(busy: bool) -> (UDisks, Log, zbus::blocking::Connection) {
    let log: Log = Arc::default();
    let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
    let guid = zbus::Guid::generate();
    let l = log.clone();
    let server = std::thread::spawn(move || {
        zbus::blocking::connection::Builder::unix_stream(a)
            .server(guid)
            .unwrap()
            .p2p()
            .serve_at(udisks::ROOT, Manager)
            .unwrap()
            .serve_at(
                "/org/freedesktop/UDisks2/block_devices/sdz1",
                Filesystem {
                    name: "DATA",
                    log: l.clone(),
                    busy,
                },
            )
            .unwrap()
            .serve_at(
                "/org/freedesktop/UDisks2/block_devices/dm_2d0",
                Filesystem {
                    name: "vault",
                    log: l.clone(),
                    busy: false,
                },
            )
            .unwrap()
            .serve_at(
                "/org/freedesktop/UDisks2/block_devices/sdz2",
                Encrypted { log: l.clone() },
            )
            .unwrap()
            .serve_at("/org/freedesktop/UDisks2/drives/stick", Drive { log: l })
            .unwrap()
            .build()
            .unwrap()
    });
    let client = zbus::blocking::connection::Builder::unix_stream(b)
        .p2p()
        .build()
        .unwrap();
    let server = server.join().unwrap();
    (UDisks::with(client), log, server)
}

#[test]
fn snapshot_mount_unlock_and_eject() {
    let (u, log, _server) = fake(false);
    let s = u.snapshot().unwrap();
    assert_eq!(s.blocks.len(), 2);
    assert_eq!(s.blocks[0].label, "DATA");
    assert_eq!(s.blocks[0].device, std::path::PathBuf::from("/dev/sdz1"));
    assert!(s.drives.values().any(|d| d.can_power_off));

    let at = u
        .mount("/org/freedesktop/UDisks2/block_devices/sdz1")
        .unwrap();
    assert_eq!(at, std::path::PathBuf::from("/run/media/me/DATA"));

    let wrong = u.unlock_and_mount("/org/freedesktop/UDisks2/block_devices/sdz2", "guess");
    assert!(wrong.is_err());
    let at = u
        .unlock_and_mount(
            "/org/freedesktop/UDisks2/block_devices/sdz2",
            "correct horse",
        )
        .unwrap();
    assert_eq!(at, std::path::PathBuf::from("/run/media/me/vault"));

    // Eject: unmount what's mounted on the drive, lock the unlocked container, power off.
    u.eject("/org/freedesktop/UDisks2/block_devices/sdz1")
        .unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        [
            "mount DATA",
            "unlock vault",
            "mount vault",
            "unmount DATA",
            "lock vault",
            "power-off stick"
        ]
    );
}

#[test]
fn busy_unmount_is_reported_and_nothing_powers_off() {
    let (u, log, _server) = fake(true);
    let err = u
        .unmount("/org/freedesktop/UDisks2/block_devices/sdz1")
        .unwrap_err();
    assert!(udisks::is_busy(&err), "{err:?}");
    let err = u
        .eject("/org/freedesktop/UDisks2/block_devices/sdz1")
        .unwrap_err();
    assert!(udisks::is_busy(&err));
    assert!(
        log.lock().unwrap().is_empty(),
        "no power-off after a failed unmount"
    );
}
