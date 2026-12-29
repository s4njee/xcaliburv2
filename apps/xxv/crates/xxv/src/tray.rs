//! The sharing status item runs independently of the launcher window.

#[cfg(target_os = "linux")]
pub use linux::run;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub use native::run;

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn run() -> std::io::Result<()> {
    Err(std::io::Error::other(
        "the xxv tray is unavailable on this platform",
    ))
}

use std::{
    fs::File,
    io,
    process::{Command, Stdio},
};
use xxv_core::sharing::{self, Status};

pub fn launch() {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    spawn(&["tray"], true);
}

fn spawn(args: &[&str], detached: bool) {
    if let Ok(executable) = std::env::current_exe() {
        let mut command = Command::new(executable);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if detached {
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                command.process_group(0);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const DETACHED_PROCESS: u32 = 0x0000_0008;
                command.creation_flags(DETACHED_PROCESS);
            }
        }
        if let Ok(mut child) = command.spawn() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

fn lock() -> io::Result<Option<File>> {
    let config = xxv_core::Appearance::config_path()
        .ok_or_else(|| io::Error::other("no xxv configuration directory"))?;
    let folder = config.parent().expect("configuration parent");
    std::fs::create_dir_all(folder)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join("xxv-tray.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

#[derive(Clone)]
enum Action {
    Open,
    Invite,
    Refuse(String),
    Disconnect,
    Pause,
    Resume,
}

impl Action {
    fn activate(&self) {
        let _ = match self {
            Self::Open => {
                spawn(&["--sharing"], true);
                Ok(())
            }
            Self::Invite => {
                spawn(&["--sharing", "--invite-guest"], true);
                Ok(())
            }
            Self::Refuse(fingerprint) => sharing::refuse_pending(fingerprint),
            Self::Disconnect => sharing::kick(),
            Self::Pause => sharing::pause(),
            Self::Resume => sharing::resume(),
        };
    }
}

fn entries(state: &Status) -> Vec<(String, Option<Action>)> {
    let mut entries = Vec::new();
    if let Status::On(status) = state {
        if let Some(pending) = &status.pending {
            entries.push((
                format!("{} wants to connect", pending.client_name),
                Some(Action::Open),
            ));
            entries.push((
                "Refuse".into(),
                Some(Action::Refuse(pending.fingerprint.clone())),
            ));
        }
        if let Some(viewer) = &status.viewer {
            entries.push((format!("{viewer} is connected"), None));
            entries.push(("Make it view only".into(), None));
            entries.push((format!("Disconnect {viewer}"), Some(Action::Disconnect)));
        }
        if status.paused_until.is_some() {
            entries.push(("Resume sharing".into(), Some(Action::Resume)));
        } else {
            entries.push(("Stop sharing for an hour".into(), Some(Action::Pause)));
            entries.push(("Invite a guest…".into(), Some(Action::Invite)));
        }
    }
    entries.push(("Open xxv".into(), Some(Action::Open)));
    entries
}

#[cfg(target_os = "linux")]
mod linux {
    use std::time::Duration;

    use ksni::blocking::TrayMethods;
    use ksni::{MenuItem, menu::StandardItem};

    use super::*;

    #[derive(Clone)]
    struct SharingTray(Status);

    impl ksni::Tray for SharingTray {
        fn id(&self) -> String {
            "dev.xxv.Xxv".into()
        }

        fn icon_name(&self) -> String {
            match &self.0 {
                Status::On(state) if state.viewer.is_some() => "preferences-desktop-remote-desktop",
                Status::On(state) if state.pending.is_some() => "dialog-question",
                Status::On(state) if state.paused_until.is_none() => "network-server",
                _ => "network-offline",
            }
            .into()
        }

        fn title(&self) -> String {
            self.0.label().into()
        }

        fn activate(&mut self, _: i32, _: i32) {
            Action::Open.activate();
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            entries(&self.0)
                .into_iter()
                .map(|(label, action)| {
                    StandardItem {
                        label,
                        enabled: action.is_some(),
                        activate: Box::new(move |_| {
                            if let Some(action) = &action {
                                action.activate();
                            }
                        }),
                        ..Default::default()
                    }
                    .into()
                })
                .collect()
        }
    }

    pub fn run() -> io::Result<()> {
        let Some(_lock) = lock()? else { return Ok(()) };
        let initial = sharing::status().unwrap_or(Status::Unknown);
        let tray = SharingTray(initial).spawn().map_err(io::Error::other)?;
        loop {
            let state = sharing::status().unwrap_or(Status::Unknown);
            if tray.update(|tray| tray.0 = state.clone()).is_none() {
                return Ok(());
            }
            if matches!(state, Status::On(_))
                && let Ok(events) = sharing::events()
            {
                while let Ok(state) = events.updates.recv_blocking() {
                    if tray
                        .update(|tray| tray.0 = Status::On(Box::new(state)))
                        .is_none()
                    {
                        return Ok(());
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native {
    use std::time::Duration;
    use tray_icon::{
        Icon, TrayIconBuilder,
        menu::{Menu, MenuEvent, MenuId, MenuItem},
    };

    use super::*;

    pub fn run() -> io::Result<()> {
        let Some(_lock) = lock()? else { return Ok(()) };
        let icon = icon()?;
        let (done, result) = std::sync::mpsc::channel();
        gpui_platform::application().run(move |cx| {
            #[cfg(target_os = "macos")]
            {
                use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
                let app = NSApplication::sharedApplication(
                    objc2::MainThreadMarker::new().expect("GPUI main thread"),
                );
                app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            }
            let mut builder = TrayIconBuilder::new()
                .with_id(xxv_core::APP_ID)
                .with_tooltip("xxv")
                .with_menu_on_left_click(true);
            #[cfg(target_os = "macos")]
            {
                builder = builder.with_icon_templated(icon);
            }
            #[cfg(target_os = "windows")]
            {
                builder = builder.with_icon(icon);
            }
            let tray = match builder.build() {
                Ok(tray) => tray,
                Err(error) => {
                    let _ = done.send(Err(io::Error::other(error)));
                    cx.quit();
                    return;
                }
            };
            cx.spawn(async move |cx| {
                let mut state = None;
                let mut menu_actions: Vec<(MenuId, Option<Action>)> = Vec::new();
                let mut revision = 0_u64;
                let mut next_poll = std::time::Instant::now();
                loop {
                    while let Ok(event) = MenuEvent::receiver().try_recv() {
                        if event.id == MenuId::new("quit") {
                            cx.update(|cx| cx.quit());
                            return;
                        }
                        if let Some((_, Some(action))) =
                            menu_actions.iter().find(|(id, _)| id == &event.id)
                        {
                            let action = action.clone();
                            cx.background_executor()
                                .spawn(async move { action.activate() })
                                .await;
                            next_poll = std::time::Instant::now();
                        }
                    }
                    if std::time::Instant::now() >= next_poll {
                        let updated = cx
                            .background_executor()
                            .spawn(async { sharing::status().unwrap_or(Status::Unknown) })
                            .await;
                        if state.as_ref() != Some(&updated) {
                            revision = revision.wrapping_add(1);
                            let menu = Menu::new();
                            let status = MenuItem::new(updated.label(), false, None);
                            let _ = menu.append(&status);
                            menu_actions = entries(&updated)
                                .into_iter()
                                .enumerate()
                                .map(|(index, (label, action))| {
                                    let id = MenuId::new(format!("{revision}-{index}"));
                                    let item = MenuItem::with_id(
                                        id.clone(),
                                        label,
                                        action.is_some(),
                                        None,
                                    );
                                    let _ = menu.append(&item);
                                    (id, action)
                                })
                                .collect();
                            let _ = menu.append(&MenuItem::with_id(
                                "quit",
                                "Quit sharing status item",
                                true,
                                None,
                            ));
                            let _ = tray.set_tooltip(Some(updated.label()));
                            tray.set_menu(Some(Box::new(menu)));
                            state = Some(updated);
                        }
                        next_poll = std::time::Instant::now() + Duration::from_secs(2);
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(125))
                        .await;
                }
            })
            .detach();
        });
        result.try_recv().unwrap_or(Ok(()))
    }

    fn icon() -> io::Result<Icon> {
        let bytes = include_bytes!("../../../assets/dev.xxv.Xxv.png");
        let image = png::Decoder::new(io::Cursor::new(bytes));
        let mut reader = image.read_info().map_err(io::Error::other)?;
        let mut rgba = vec![
            0;
            reader
                .output_buffer_size()
                .ok_or_else(|| io::Error::other("oversized tray icon"))?
        ];
        let info = reader.next_frame(&mut rgba).map_err(io::Error::other)?;
        rgba.truncate(info.buffer_size());
        Icon::from_rgba(rgba, info.width, info.height).map_err(io::Error::other)
    }
}
