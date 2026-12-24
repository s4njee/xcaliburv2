//! Plasma's Activities (B25), from its activity manager: which there are, which is current, and
//! linking files to them, as Dolphin's Activities menu does. What is linked already is in the
//! manager's database, which `xx_desktop::recent` reads.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use zbus::blocking::Connection;

const BUS: &str = "org.kde.ActivityManager";
/// The menu waits for the list, so a manager that hangs must not keep it.
const PATIENCE: Duration = Duration::from_millis(150);
/// How the manager calls every app, for links that aren't for one app only.
const ANY_APP: &str = "";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activity {
    pub id: String,
    pub name: String,
}

pub struct Activities(Connection);

/// Those of this session. None if no activity manager runs; it is never started for this.
pub fn session() -> Option<Activities> {
    static BUS_LINK: LazyLock<Option<Connection>> = LazyLock::new(|| {
        zbus::blocking::connection::Builder::session()
            .ok()?
            .method_timeout(PATIENCE)
            .build()
            .ok()
    });
    let link = BUS_LINK.clone()?;
    let reply = link.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "NameHasOwner",
        &BUS,
    );
    let runs: bool = reply.ok()?.body().deserialize().ok()?;
    runs.then_some(Activities(link))
}

impl Activities {
    pub fn with(link: Connection) -> Self {
        Self(link)
    }

    /// By name.
    pub fn list(&self) -> zbus::Result<Vec<Activity>> {
        let reply = self.activities("ListActivitiesWithInformation")?;
        let body = reply.body();
        // Id, name, description, icon and an unused number. The manager's own description of
        // the call says that there are two.
        type One = (String, String, String, String, i32);
        type Two = (String, String, String, String, i32, i32);
        let mut list: Vec<Activity> = match body.deserialize::<Vec<One>>() {
            Ok(list) => (list.into_iter())
                .map(|(id, name, ..)| Activity { id, name })
                .collect(),
            Err(_) => (body.deserialize::<Vec<Two>>()?.into_iter())
                .map(|(id, name, ..)| Activity { id, name })
                .collect(),
        };
        list.sort_by_key(|activity| activity.name.to_lowercase());
        Ok(list)
    }

    /// The current one's id.
    pub fn current(&self) -> zbus::Result<String> {
        self.activities("CurrentActivity")?.body().deserialize()
    }

    fn activities(&self, method: &str) -> zbus::Result<zbus::Message> {
        self.0.call_method(
            Some(BUS),
            "/ActivityManager/Activities",
            Some("org.kde.ActivityManager.Activities"),
            method,
            &(),
        )
    }

    /// Link `paths` to the activity `id`, or take them off it. All that can be done is done;
    /// the first failure is returned.
    pub fn set_linked(&self, paths: &[PathBuf], id: &str, linked: bool) -> zbus::Result<()> {
        let method = match linked {
            true => "LinkResourceToActivity",
            false => "UnlinkResourceFromActivity",
        };
        let mut result = Ok(());
        for path in paths {
            let done = self.call(method, path, id);
            if result.is_ok() {
                result = done;
            }
        }
        result
    }

    fn call(&self, method: &str, path: &Path, id: &str) -> zbus::Result<()> {
        // The manager keeps names as text.
        let Some(path) = path.to_str() else {
            return Err(zbus::Error::Failure("its name isn't valid text".into()));
        };
        self.0.call_method(
            Some(BUS),
            "/ActivityManager/Resources/Linking",
            Some("org.kde.ActivityManager.ResourcesLinking"),
            method,
            &(ANY_APP, path, id),
        )?;
        Ok(())
    }
}
