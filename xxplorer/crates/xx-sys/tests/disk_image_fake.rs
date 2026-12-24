//! Mounting disk images (V9) against a fake udisks2 on a private connection: what is asked of
//! it, in what order, and that nothing stays attached when it shouldn't. No device is touched.
#![cfg(unix)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use xx_sys::udisks::{self, UDisks};
use zbus::zvariant::{ObjectPath, OwnedFd, OwnedObjectPath, OwnedValue, Value};

const LOOP: &str = "/org/freedesktop/UDisks2/block_devices/loop7";
const ONE: &str = "/org/freedesktop/UDisks2/block_devices/loop7p1";
const TWO: &str = "/org/freedesktop/UDisks2/block_devices/loop7p2";

type Props = HashMap<String, OwnedValue>;
type Objects = HashMap<OwnedObjectPath, HashMap<String, Props>>;

#[derive(zbus::DBusError, Debug)]
#[zbus(prefix = "org.freedesktop.UDisks2.Error")]
enum UError {
    #[zbus(error)]
    ZBus(zbus::Error),
    DeviceBusy(String),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Holds {
    /// A filesystem over the whole image, and partitions, as an installer's ISO.
    Iso,
    /// Two partitions, the second listed later.
    Disk,
    /// Only an encrypted volume.
    Encrypted,
    /// Nothing known.
    Noise,
}

struct State {
    holds: Holds,
    image: PathBuf,
    owner: u32,
    attached: bool,
    looks: usize,
    mounted: Vec<String>,
    refuse_mount: bool,
    busy: bool,
    log: Vec<String>,
}

type Shared = Arc<Mutex<State>>;

fn value(v: Value<'_>) -> OwnedValue {
    v.try_to_owned().unwrap()
}

fn object(path: &str) -> OwnedValue {
    value(Value::from(ObjectPath::try_from(path).unwrap()))
}

fn bytes(path: &Path) -> Vec<u8> {
    let mut bytes = path.as_os_str().as_encoded_bytes().to_vec();
    bytes.push(0);
    bytes
}

struct Manager(Shared);

#[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
impl Manager {
    fn get_managed_objects(&self) -> Objects {
        let mut s = self.0.lock().unwrap();
        let mut out = Objects::new();
        if !s.attached {
            return out;
        }
        s.looks += 1;
        let mut add = |path: &str, iface: &str, props: Vec<(&str, OwnedValue)>| {
            let props = props.into_iter().map(|(k, v)| (k.into(), v)).collect();
            out.entry(OwnedObjectPath::try_from(path).unwrap())
                .or_default()
                .insert(format!("org.freedesktop.UDisks2.{iface}"), props);
        };
        let block = |label: &str| {
            vec![
                ("IdLabel", value(Value::from(label))),
                ("HintSystem", value(Value::from(true))),
                ("Drive", object("/")),
            ]
        };
        let points = |path: &str| {
            let at: Vec<Vec<u8>> = (s.mounted.iter())
                .filter(|mounted| *mounted == path)
                .map(|path| bytes(Path::new(&folder(path))))
                .collect();
            vec![("MountPoints", value(Value::from(at)))]
        };
        add(LOOP, "Block", block("INSTALLER"));
        add(
            LOOP,
            "Loop",
            vec![
                ("BackingFile", value(Value::from(bytes(&s.image)))),
                ("SetupByUID", value(Value::from(s.owner))),
            ],
        );
        let part = || vec![("Table", object(LOOP))];
        match s.holds {
            Holds::Iso => {
                add(LOOP, "Filesystem", points(LOOP));
                add(ONE, "Block", block("EFI"));
                add(ONE, "Partition", part());
                add(ONE, "Filesystem", points(ONE));
            }
            Holds::Disk => {
                add(ONE, "Block", block("BOOT"));
                add(ONE, "Partition", part());
                if s.looks > 1 {
                    add(ONE, "Filesystem", points(ONE));
                }
                if s.looks > 2 {
                    add(TWO, "Block", block("DATA"));
                    add(TWO, "Partition", part());
                    add(TWO, "Filesystem", points(TWO));
                }
            }
            Holds::Encrypted => add(LOOP, "Encrypted", vec![("CleartextDevice", object("/"))]),
            Holds::Noise => {}
        }
        out
    }
}

fn folder(path: &str) -> String {
    format!("/run/media/me/{}", path.rsplit('/').next().unwrap())
}

struct Setup(Shared);

#[zbus::interface(name = "org.freedesktop.UDisks2.Manager")]
impl Setup {
    fn loop_setup(&self, fd: OwnedFd, options: Props) -> OwnedObjectPath {
        let mut text = String::new();
        let mut file = std::fs::File::from(std::os::fd::OwnedFd::from(fd));
        std::io::Read::read_to_string(&mut file, &mut text).unwrap();
        let read_only = bool::try_from(options["read-only"].try_clone().unwrap()).unwrap();
        let mut s = self.0.lock().unwrap();
        s.attached = true;
        s.log.push(format!("attach {text} read-only={read_only}"));
        OwnedObjectPath::try_from(LOOP).unwrap()
    }
}

struct Loop(Shared);

#[zbus::interface(name = "org.freedesktop.UDisks2.Loop")]
impl Loop {
    fn delete(&self, _options: Props) {
        let mut s = self.0.lock().unwrap();
        s.attached = false;
        s.log.push("delete".into());
    }
}

struct Filesystem(Shared, &'static str);

#[zbus::interface(name = "org.freedesktop.UDisks2.Filesystem")]
impl Filesystem {
    fn mount(&self, _options: Props) -> Result<String, UError> {
        let mut s = self.0.lock().unwrap();
        if s.refuse_mount {
            return Err(UError::Failed("wrong fs type".into()));
        }
        s.mounted.push(self.1.into());
        s.log.push(format!("mount {}", folder(self.1)));
        Ok(folder(self.1))
    }

    fn unmount(&self, _options: Props) -> Result<(), UError> {
        let mut s = self.0.lock().unwrap();
        if s.busy {
            return Err(UError::DeviceBusy("target is busy".into()));
        }
        s.mounted.retain(|path| path != self.1);
        s.log.push(format!("unmount {}", folder(self.1)));
        Ok(())
    }
}

struct Fake {
    udisks: UDisks,
    state: Shared,
    image: PathBuf,
    _server: zbus::blocking::Connection,
    _dir: tempfile::TempDir,
}

impl Fake {
    fn log(&self) -> Vec<String> {
        std::mem::take(&mut self.state.lock().unwrap().log)
    }
}

// The std-socket form is deprecated for an async-io one, which would be a new dependency.
#[allow(deprecated)]
fn fake(holds: Holds) -> Fake {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().canonicalize().unwrap().join("a.iso");
    std::fs::write(&image, "the image").unwrap();
    let state: Shared = Arc::new(Mutex::new(State {
        holds,
        image: image.clone(),
        owner: 1000,
        attached: false,
        looks: 0,
        mounted: Vec::new(),
        refuse_mount: false,
        busy: false,
        log: Vec::new(),
    }));
    let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
    let s = state.clone();
    let server = std::thread::spawn(move || {
        let mut builder = zbus::blocking::connection::Builder::unix_stream(a)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at(udisks::ROOT, Manager(s.clone()))
            .unwrap()
            .serve_at(format!("{}/Manager", udisks::ROOT), Setup(s.clone()))
            .unwrap()
            .serve_at(LOOP, Loop(s.clone()))
            .unwrap();
        for path in [LOOP, ONE, TWO] {
            builder = builder.serve_at(path, Filesystem(s.clone(), path)).unwrap();
        }
        builder.build().unwrap()
    });
    let client = zbus::blocking::connection::Builder::unix_stream(b)
        .p2p()
        .build()
        .unwrap();
    Fake {
        udisks: UDisks::with(client),
        state,
        image,
        _server: server.join().unwrap(),
        _dir: dir,
    }
}

#[test]
fn an_iso_mounts_read_only_once_and_eject_lets_go_of_it() {
    let f = fake(Holds::Iso);
    let first = f.udisks.attach_image(&f.image).unwrap();
    assert_eq!(first.folders, [PathBuf::from("/run/media/me/loop7")]);
    assert_eq!(
        f.log(),
        [
            "attach the image read-only=true",
            "mount /run/media/me/loop7"
        ]
    );
    assert_eq!(f.udisks.attach_image(&f.image).unwrap(), first);
    assert!(f.log().is_empty(), "attached and mounted already");

    // One row with Eject, though udisks2 hints that loop devices are the system's.
    let mounts = xx_sys::mounts::parse_mountinfo(
        b"1 0 7:7 / /run/media/me/loop7 ro - iso9660 /dev/loop7 ro\n",
    );
    let mounted = xx_sys::mounts::volumes_from_mounts(&mounts, "me", None, &[], &[]);
    let rows = udisks::merge(mounted, &f.udisks.snapshot().unwrap());
    let [iso] = &rows[..] else { panic!("{rows:?}") };
    assert_eq!(iso.label, "INSTALLER");
    assert!(iso.image && iso.can_eject && iso.can_unmount && !iso.removable);
    assert_eq!(iso.drive.as_deref(), Some(LOOP));

    // From any volume on it.
    f.udisks.eject(ONE).unwrap();
    assert_eq!(f.log(), ["unmount /run/media/me/loop7", "delete"]);
}

#[test]
fn every_partition_mounts_however_late_it_is_listed() {
    let f = fake(Holds::Disk);
    let attached = f.udisks.attach_image(&f.image).unwrap();
    assert_eq!(
        attached.folders,
        [ONE, TWO].map(|path| PathBuf::from(folder(path)))
    );
    f.log();
    f.state.lock().unwrap().busy = true;
    let err = f.udisks.eject(LOOP).unwrap_err();
    assert!(udisks::is_busy(&err), "{err:?}");
    assert!(f.log().is_empty(), "still in use, so still attached");
}

#[test]
fn an_encrypted_image_stays_to_be_unlocked() {
    let f = fake(Holds::Encrypted);
    let attached = f.udisks.attach_image(&f.image).unwrap();
    assert!(attached.locked && attached.folders.is_empty());
    assert_eq!(f.log(), ["attach the image read-only=true"]);
    let rows = udisks::merge(Vec::new(), &f.udisks.snapshot().unwrap());
    assert!(rows.len() == 1 && rows[0].locked && rows[0].image);
}

#[test]
fn an_image_that_cannot_be_opened_is_let_go() {
    for holds in [Holds::Noise, Holds::Iso] {
        let f = fake(holds);
        f.state.lock().unwrap().refuse_mount = true;
        let err = f.udisks.attach_image(&f.image).unwrap_err().to_string();
        let want = match holds {
            Holds::Noise => "nothing on it",
            _ => "wrong fs type",
        };
        assert!(err.contains(want), "{err}");
        assert_eq!(f.log(), ["attach the image read-only=true", "delete"]);
    }
    let f = fake(Holds::Iso);
    assert!(f.udisks.attach_image(Path::new("/nothing.iso")).is_err());
    assert!(f.log().is_empty());
}

/// Snap packages are loop devices too, attached by the system.
#[test]
fn the_systems_own_loop_devices_stay_hidden() {
    let f = fake(Holds::Iso);
    {
        let mut s = f.state.lock().unwrap();
        (s.attached, s.owner) = (true, 0);
    }
    assert!(udisks::merge(Vec::new(), &f.udisks.snapshot().unwrap()).is_empty());
}
