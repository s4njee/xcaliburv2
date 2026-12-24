//! B25: Plasma's activities against a fake activity manager on a private peer-to-peer D-Bus
//! connection.

#![cfg(target_os = "linux")]

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use xx_sys::plasma_activities::Activities;

type Log = Arc<Mutex<Vec<String>>>;

struct Manager;

#[zbus::interface(name = "org.kde.ActivityManager.Activities")]
impl Manager {
    fn current_activity(&self) -> String {
        "id-work".into()
    }
    fn list_activities_with_information(&self) -> Vec<(String, String, String, String, i32)> {
        let one = |id: &str, name: &str| {
            (
                id.into(),
                name.into(),
                String::new(),
                "activities".into(),
                2,
            )
        };
        vec![one("id-work", "work"), one("id-home", "Home")]
    }
}

struct Linking(Log);

#[zbus::interface(name = "org.kde.ActivityManager.ResourcesLinking")]
impl Linking {
    fn link_resource_to_activity(&self, agent: &str, resource: &str, activity: &str) {
        let line = format!("link {agent:?} {resource} {activity}");
        self.0.lock().unwrap().push(line);
    }
    fn unlink_resource_from_activity(&self, agent: &str, resource: &str, activity: &str) {
        let line = format!("unlink {agent:?} {resource} {activity}");
        self.0.lock().unwrap().push(line);
    }
}

// zbus 5.19 deprecates the std-socket form; this test-only fake keeps the plain socket pair,
// as tests/udisks_fake.rs does.
#[allow(deprecated)]
#[test]
fn activities_are_listed_and_files_linked() {
    let log = Log::default();
    let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
    let linking = Linking(log.clone());
    let server = std::thread::spawn(move || {
        zbus::blocking::connection::Builder::unix_stream(a)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at("/ActivityManager/Activities", Manager)
            .unwrap()
            .serve_at("/ActivityManager/Resources/Linking", linking)
            .unwrap()
            .build()
            .unwrap()
    });
    let client = zbus::blocking::connection::Builder::unix_stream(b)
        .p2p()
        .build()
        .unwrap();
    let _server = server.join().unwrap();

    let activities = Activities::with(client);
    assert_eq!(activities.current().unwrap(), "id-work");
    let list = activities.list().unwrap();
    let names: Vec<_> = list.iter().map(|a| (&*a.name, &*a.id)).collect();
    assert_eq!(names, [("Home", "id-home"), ("work", "id-work")]);

    // A name that can't be sent is reported, and doesn't stop the others.
    let odd = PathBuf::from(OsStr::from_bytes(b"/tmp/\xff"));
    let paths = [odd, PathBuf::from("/tmp/a b.txt")];
    assert!(activities.set_linked(&paths, "id-home", true).is_err());
    activities
        .set_linked(&paths[1..], "id-home", false)
        .unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        [
            "link \"\" /tmp/a b.txt id-home",
            "unlink \"\" /tmp/a b.txt id-home"
        ]
    );
}
