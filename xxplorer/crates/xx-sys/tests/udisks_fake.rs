#![cfg(target_os = "linux")]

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
    NotAuthorizedDismissed(String),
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

/// A block that hands out `opens` when it is opened, as udisks2 does a drive's device.
struct Whole {
    log: Log,
    opens: &'static str,
    /// Refuse `O_DIRECT`, as some drives do.
    no_direct: bool,
    authorized: bool,
}

#[zbus::interface(name = "org.freedesktop.UDisks2.Block")]
impl Whole {
    fn open_device(
        &self,
        mode: String,
        options: HashMap<String, OwnedValue>,
    ) -> Result<zbus::zvariant::OwnedFd, UError> {
        let flags = i32::try_from(options["flags"].try_clone().unwrap()).unwrap() as u32;
        let has = |f: rustix::fs::OFlags| flags & f.bits() != 0;
        assert!(has(rustix::fs::OFlags::EXCL), "nothing else may open it");
        let direct = has(rustix::fs::OFlags::DIRECT);
        self.log.lock().unwrap().push(format!(
            "open {mode}{}",
            if direct { " direct" } else { "" }
        ));
        if !self.authorized {
            return Err(UError::NotAuthorizedDismissed("dismissed".into()));
        }
        if direct && self.no_direct {
            return Err(UError::Failed("Error opening device: EINVAL".into()));
        }
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .open(self.opens)
            .unwrap();
        Ok(std::os::fd::OwnedFd::from(file).into())
    }

    fn rescan(&self, _options: HashMap<String, OwnedValue>) {
        self.log.lock().unwrap().push("rescan".into());
    }

    /// `/dev/null`'s, which stands in for the drive.
    #[zbus(property)]
    fn device_number(&self) -> u64 {
        rustix::fs::stat("/dev/null").unwrap().st_rdev
    }
}

struct Filesystem {
    name: &'static str,
    log: Log,
    busy: bool,
}

#[zbus::interface(name = "org.freedesktop.UDisks2.Filesystem")]
impl Filesystem {
    fn mount(&self, options: HashMap<String, OwnedValue>) -> String {
        let quietly = match options.contains_key("auth.no_user_interaction") {
            true => " quietly",
            false => "",
        };
        self.log
            .lock()
            .unwrap()
            .push(format!("mount {}{quietly}", self.name));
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
fn fake(busy: bool) -> (UDisks, Log, zbus::blocking::Connection) {
    fake_with(busy, "/dev/null", false, true)
}

#[allow(deprecated)]
fn fake_with(
    busy: bool,
    opens: &'static str,
    no_direct: bool,
    authorized: bool,
) -> (UDisks, Log, zbus::blocking::Connection) {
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
            .serve_at(
                "/org/freedesktop/UDisks2/block_devices/sdz",
                Whole {
                    log: l.clone(),
                    opens,
                    no_direct,
                    authorized,
                },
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
    // One nobody asked for just now never asks for a password.
    u.mount_quietly("/org/freedesktop/UDisks2/block_devices/sdz1")
        .unwrap();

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
            "mount DATA quietly",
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

/// The stick as the imager sees it: a mounted partition, and an unlocked container with a
/// mounted volume in it.
fn stick() -> (xx_image::targets::Snapshot, xx_image::targets::Target) {
    use xx_image::targets::{Block, Drive, Snapshot, sort};
    let at = |name: &str| format!("/org/freedesktop/UDisks2/block_devices/{name}");
    let drive = "/org/freedesktop/UDisks2/drives/stick".to_owned();
    let block = |name: &str| Block {
        object: at(name),
        device: format!("/dev/{name}").into(),
        drive: Some(drive.clone()),
        size: 8_000_000_000,
        ..Default::default()
    };
    let part = |name: &str| Block {
        partition_of: Some(at("sdz")),
        ..block(name)
    };
    let snapshot = Snapshot {
        drives: vec![Drive {
            object: drive.clone(),
            removable: true,
            bus: "usb".into(),
            ..Default::default()
        }],
        blocks: vec![
            block("sdz"),
            Block {
                mount_points: vec!["/run/media/me/DATA".into()],
                ..part("sdz1")
            },
            part("sdz2"),
            Block {
                crypto_backing: Some(at("sdz2")),
                mount_points: vec!["/run/media/me/vault".into()],
                ..block("dm_2d0")
            },
        ],
    };
    let target = sort(&snapshot, None, None, None).0.remove(0);
    (snapshot, target)
}

#[test]
fn a_drive_is_opened_for_an_image_once_nothing_on_it_is_in_use() {
    let (snapshot, target) = stick();
    let (u, log, _server) = fake(false);
    u.open_for_writing(&snapshot, &target).unwrap();
    u.rescan(&target.block.object).unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        [
            "unmount DATA",
            "unmount vault",
            "lock vault",
            "open rw direct",
            "rescan"
        ]
    );
}

/// IMG-I5: saved as an image, a drive is opened for reading only, and mounted again after.
#[test]
fn a_drive_is_opened_for_reading_only_and_mounted_again() {
    let (snapshot, target) = stick();
    let (u, log, _server) = fake(false);
    u.open_for_reading(&snapshot, &target).unwrap();
    u.mount_again(&snapshot, &target);
    assert_eq!(
        *log.lock().unwrap(),
        [
            "unmount DATA",
            "unmount vault",
            "lock vault",
            "open r direct",
            "mount DATA quietly"
        ]
    );
}

#[test]
fn a_drive_that_takes_no_direct_writes_is_opened_without() {
    let (snapshot, target) = stick();
    let (u, log, _server) = fake_with(false, "/dev/null", true, true);
    u.open_for_writing(&snapshot, &target).unwrap();
    assert!(
        log.lock()
            .unwrap()
            .ends_with(&["open rw direct".into(), "open rw".into()])
    );
}

#[test]
fn a_busy_a_refused_and_a_mixed_up_drive_are_not_written_to() {
    let (snapshot, target) = stick();
    let (u, log, _server) = fake(true);
    let why = u.open_for_writing(&snapshot, &target).unwrap_err();
    assert!(why.starts_with("/run/media/me/DATA is in use"), "{why}");
    assert!(log.lock().unwrap().is_empty(), "it isn't opened");

    // The password dialog was closed: asked once, not again without O_DIRECT.
    let (u, log, _server) = fake_with(false, "/dev/null", false, false);
    let why = u.open_for_writing(&snapshot, &target).unwrap_err();
    assert_eq!(why, "The system didn't give access to the drive.");
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .filter(|l| l.starts_with("open"))
            .count(),
        1
    );

    let (u, _log, _server) = fake_with(false, "/dev/zero", false, true);
    let why = u.open_for_writing(&snapshot, &target).unwrap_err();
    assert!(why.contains("another drive"), "{why}");
}
