#![cfg(target_os = "linux")]

//! Send to ▸ KDE Connect against a fake kdeconnectd on a private peer-to-peer D-Bus
//! connection: which devices are offered, and what reaches the share plugin.

#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use xx_sys::send_to::{self, Device};

type Log = Arc<Mutex<Vec<String>>>;

struct Daemon;

#[zbus::interface(name = "org.kde.kdeconnect.daemon")]
impl Daemon {
    #[zbus(name = "devices")]
    fn devices(&self, only_reachable: bool, only_paired: bool) -> Vec<String> {
        assert!(
            only_reachable && only_paired,
            "only paired devices in reach"
        );
        vec!["phone_1".into(), "tv_2".into(), "laptop_3".into()]
    }
}

struct KdeDevice {
    name: &'static str,
    kind: &'static str,
    share: bool,
}

#[zbus::interface(name = "org.kde.kdeconnect.device")]
impl KdeDevice {
    #[zbus(property, name = "name")]
    fn name(&self) -> String {
        self.name.into()
    }
    #[zbus(property, name = "type")]
    fn kind(&self) -> String {
        self.kind.into()
    }
    #[zbus(name = "hasPlugin")]
    fn has_plugin(&self, plugin: &str) -> bool {
        plugin == "kdeconnect_share" && self.share
    }
}

struct Share {
    log: Log,
}

#[zbus::interface(name = "org.kde.kdeconnect.device.share")]
impl Share {
    #[zbus(name = "shareUrls")]
    fn share_urls(&self, urls: Vec<String>) {
        self.log.lock().unwrap().extend(urls);
    }
}

// zbus 5.19 deprecates the std-socket form; this test-only fake keeps the plain socket pair,
// as tests/udisks_fake.rs does.
#[allow(deprecated)]
fn fake() -> (zbus::blocking::Connection, Log, zbus::blocking::Connection) {
    let log: Log = Arc::default();
    let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
    let guid = zbus::Guid::generate();
    let l = log.clone();
    let server = std::thread::spawn(move || {
        let device = |name, kind, share| KdeDevice { name, kind, share };
        zbus::blocking::connection::Builder::unix_stream(a)
            .server(guid)
            .unwrap()
            .p2p()
            .serve_at("/modules/kdeconnect", Daemon)
            .unwrap()
            .serve_at(
                "/modules/kdeconnect/devices/phone_1",
                device("Pixel", "phone", true),
            )
            .unwrap()
            .serve_at(
                "/modules/kdeconnect/devices/phone_1/share",
                Share { log: l },
            )
            .unwrap()
            // A TV without the share plugin isn't offered.
            .serve_at(
                "/modules/kdeconnect/devices/tv_2",
                device("Living room", "tv", false),
            )
            .unwrap()
            .serve_at(
                "/modules/kdeconnect/devices/laptop_3",
                device("Atlas", "laptop", true),
            )
            .unwrap()
            .build()
            .unwrap()
    });
    let client = zbus::blocking::connection::Builder::unix_stream(b)
        .p2p()
        .build()
        .unwrap();
    let server = server.join().unwrap();
    (client, log, server)
}

#[test]
fn devices_with_the_share_plugin_are_offered_and_get_file_urls() {
    let (conn, log, _server) = fake();
    assert_eq!(
        send_to::kdeconnect_devices(&conn),
        [
            Device {
                id: "laptop_3".into(),
                name: "Atlas".into(),
                kind: "laptop".into()
            },
            Device {
                id: "phone_1".into(),
                name: "Pixel".into(),
                kind: "phone".into()
            },
        ]
    );
    send_to::kdeconnect_send(
        &conn,
        "phone_1",
        &[
            PathBuf::from("/home/me/a b.jpg"),
            PathBuf::from("/home/me/c.pdf"),
        ],
    )
    .unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        ["file:///home/me/a%20b.jpg", "file:///home/me/c.pdf"]
    );
}
