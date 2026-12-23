//! The Mac's services, Quick Actions and shortcuts for files (MAC-S7, S10): read in the
//! background at the start and again each time an item menu opens, so the menu never waits.

use gpui::{App, AppContext, Global};
use xx_sys::services::Service;

#[derive(Default)]
pub struct MacServices {
    pub services: Vec<Service>,
    pub shortcuts: Vec<String>,
    reading: bool,
}
impl Global for MacServices {}

pub fn init(cx: &mut App) {
    cx.set_global(MacServices::default());
    xx_sys::services::install();
    let reveal = xx_sys::scripting::install();
    cx.spawn(async move |cx| {
        while let Ok(path) = reveal.recv().await {
            cx.update(|cx| {
                let request = xx_sys::dbus::Request::Open {
                    // A folder is shown open, anything else selected in its folder.
                    select: !path.is_dir(),
                    paths: vec![path],
                    target: xx_sys::dbus::OpenTarget::Current,
                    activation_token: None,
                };
                crate::handle_request(request, cx);
            });
        }
    })
    .detach();
    // "Open in xxplorer" from Finder (MAC-H7): folders open, other items are shown selected.
    if let Some(opened) = xx_sys::open_service::install() {
        cx.spawn(async move |cx| {
            while let Ok(paths) = opened.recv().await {
                cx.update(|cx| {
                    let request = xx_sys::dbus::Request::Open {
                        select: !paths.iter().all(|path| path.is_dir()),
                        paths,
                        target: xx_sys::dbus::OpenTarget::Current,
                        activation_token: None,
                    };
                    crate::handle_request(request, cx);
                });
            }
        })
        .detach();
    }
    refresh(cx);
}

pub fn refresh(cx: &mut App) {
    let shared = cx.default_global::<MacServices>();
    if std::mem::replace(&mut shared.reading, true) {
        return;
    }
    let task =
        cx.background_spawn(async { (xx_sys::services::all(), xx_sys::services::shortcuts()) });
    cx.spawn(async move |cx| {
        let (services, shortcuts) = task.await;
        cx.update(|cx| {
            cx.set_global(MacServices {
                services,
                shortcuts,
                reading: false,
            })
        });
    })
    .detach();
}
