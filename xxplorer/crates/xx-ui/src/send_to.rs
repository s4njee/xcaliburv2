//! What Send to can offer beyond the drives and panes (research.md "Send to"): KDE Connect
//! devices in reach, the Desktop folder and whether Plasma's Bluetooth sender and `xdg-email` are
//! installed, and on Windows its own Send to folder.
//! Read on a background thread at startup and again each time an item menu opens, so the
//! menu itself never waits on D-Bus or the disk.

use std::path::PathBuf;

use gpui::{App, AppContext, Global};
use xx_sys::send_to::Device;

#[derive(Default, Clone)]
pub struct SendTo {
    pub devices: Vec<Device>,
    pub desktop: Option<PathBuf>,
    pub bluetooth: bool,
    pub email: bool,
    #[cfg(windows)]
    pub own: Vec<xx_sys::send_to::Own>,
}
impl Global for SendTo {}

fn read() -> SendTo {
    let home = xx_desktop::xdg::home();
    #[cfg(unix)]
    let user_dirs =
        std::fs::read_to_string(xx_desktop::xdg::config_home().join("user-dirs.dirs")).ok();
    SendTo {
        #[cfg(unix)]
        devices: xx_sys::session_bus()
            .map(|bus| xx_sys::send_to::kdeconnect_devices(&bus))
            .unwrap_or_default(),
        #[cfg(windows)]
        devices: Vec::new(),
        #[cfg(unix)]
        desktop: xx_sys::send_to::desktop_dir(&home, user_dirs.as_deref()),
        #[cfg(windows)]
        desktop: Some(xx_desktop::places::own_folder(&home, "Desktop")).filter(|dir| dir.is_dir()),
        #[cfg(windows)]
        own: xx_sys::send_to::own().unwrap_or_else(|error| {
            tracing::warn!("reading the Send to folder: {error}");
            Vec::new()
        }),
        bluetooth: xx_desktop::address::installed("bluedevil-sendfile"),
        email: cfg!(target_os = "linux") && xx_desktop::address::installed("xdg-email"),
    }
}

pub fn init(cx: &mut App) {
    cx.set_global(SendTo::default());
    refresh(cx);
}

/// Re-read in the background; the next menu shows the result.
pub fn refresh(cx: &mut App) {
    let task = cx.background_spawn(async move { read() });
    cx.spawn(async move |cx| {
        let fresh = task.await;
        cx.update(|cx| cx.set_global(fresh));
    })
    .detach();
}

pub fn get(cx: &App) -> SendTo {
    cx.try_global::<SendTo>().cloned().unwrap_or_default()
}
