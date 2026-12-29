//! The item menu's Send to ▸ (research.md "Send to"): removable drives, the other pane, a
//! link on the Desktop, KDE Connect devices, Bluetooth and email. Which entries apply is decided by
//! `xx_sys::send_to::targets`; copies go through the job engine, links through Undo.

use std::path::PathBuf;

use gpui::{AppContext, Context, Window};
use mkit::context_menu::MenuItem;
use xx_sys::send_to::{Situation, Target};

use super::Shell;

impl Shell {
    /// The Send to submenu for the selection, or `None` when nothing applies. Remembers the
    /// entries so `send:N` picks run the right one.
    pub(super) fn send_to_menu(&mut self, cx: &mut Context<Self>) -> Option<MenuItem> {
        // Fresh devices for next time (tests set the global themselves).
        #[cfg(not(test))]
        crate::send_to::refresh(cx);
        if self.is_trash() {
            self.send_targets.clear();
            return None;
        }
        let extra = crate::send_to::get(cx);
        let volumes = crate::volumes::list(cx);
        let entries = self.listing.selected_entries();
        let only_files = !entries.is_empty() && entries.iter().all(|e| !e.is_dir);
        self.send_targets = xx_sys::send_to::targets(&Situation {
            volumes: &volumes,
            location: &self.location,
            split: self.in_split,
            desktop: extra.desktop.as_deref(),
            devices: &extra.devices,
            bluetooth: extra.bluetooth,
            email: extra.email,
            #[cfg(windows)]
            own: &extra.own,
            only_files,
        });
        if self.send_targets.is_empty() {
            return None;
        }
        let items = self
            .send_targets
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let icon = match t {
                    Target::Drive { .. } => "icons/drive.svg",
                    Target::OtherPane => "icons/columns.svg",
                    Target::DesktopLink { .. } => "icons/link.svg",
                    Target::Device(_) | Target::Bluetooth | Target::Email => "icons/send.svg",
                    #[cfg(windows)]
                    Target::Own(item) => match item.goes {
                        xx_sys::send_to::Goes::Folder(_) => "icons/folder.svg",
                        xx_sys::send_to::Goes::Shell(_) => "icons/send.svg",
                    },
                };
                MenuItem::new(format!("send:{i}"), t.label()).icon(icon)
            })
            .collect();
        Some(
            MenuItem::new("send-to", "Send to")
                .icon("icons/send.svg")
                .submenu(items),
        )
    }

    /// Run the Send to entry `index` on `targets`.
    pub(super) fn run_send_to(
        &mut self,
        index: usize,
        targets: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.send_targets.get(index).cloned() else {
            return;
        };
        if targets.is_empty() {
            return;
        }
        match target {
            Target::Drive { mount, .. } => {
                crate::operations::enqueue(targets, mount, xx_ops::Transfer::Copy, cx)
            }
            Target::OtherPane => {
                window.dispatch_action(Box::new(crate::workspace::CopyToOtherPane), cx)
            }
            #[cfg(unix)]
            Target::DesktopLink { desktop } => self.link_on_desktop(targets, desktop, cx),
            #[cfg(windows)]
            Target::DesktopLink { desktop } => self.make_aliases(targets, desktop, cx),
            #[cfg(windows)]
            Target::Own(item) => match item.goes {
                xx_sys::send_to::Goes::Folder(folder) => {
                    crate::operations::enqueue(targets, folder, xx_ops::Transfer::Copy, cx)
                }
                xx_sys::send_to::Goes::Shell(path) => {
                    let task =
                        cx.background_spawn(async move { xx_sys::send_to::send(&path, &targets) });
                    cx.spawn(async move |this, cx| {
                        if let Err(error) = task.await {
                            let _ = this.update(cx, |this, cx| {
                                this.status_notice(
                                    format!("Couldn't send to {}: {error}", item.name),
                                    cx,
                                )
                            });
                        }
                    })
                    .detach();
                }
            },
            #[cfg(windows)]
            Target::Device(_) => {}
            #[cfg(unix)]
            Target::Device(device) => {
                let count = targets.len();
                self.status_notice(format!("Sending {} to {}…", items(count), device.name), cx);
                let id = device.id.clone();
                let task = cx.background_spawn(async move {
                    let bus = xx_sys::session_bus()
                        .ok_or_else(|| zbus::Error::Failure("No session bus".into()))?;
                    xx_sys::send_to::kdeconnect_send(&bus, &id, &targets)
                });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    this.update(cx, |this, cx| match result {
                        // kdeconnectd shows the transfer's progress in its own notifications.
                        Ok(()) => this.status_confirm(
                            format!("Sent {} to {}", items(count), device.name),
                            cx,
                        ),
                        Err(e) => {
                            this.status_notice(format!("Couldn't send to {}: {e}", device.name), cx)
                        }
                    })
                    .ok();
                })
                .detach();
            }
            Target::Email => {
                let argv = xx_sys::send_to::email_command(&targets);
                let task = cx.background_spawn(async move {
                    let mut command = std::process::Command::new(&argv[0]);
                    command.args(&argv[1..]).stdin(std::process::Stdio::null());
                    command.output()
                });
                cx.spawn(async move |this, cx| {
                    // It may last as long as the email app is open.
                    let why = match task.await {
                        Ok(output) if output.status.success() => return,
                        Ok(_) => "is an email app set up?".to_owned(),
                        Err(error) => error.to_string(),
                    };
                    let _ = this.update(cx, |this, cx| {
                        this.status_notice(format!("Couldn't start an email: {why}"), cx)
                    });
                })
                .detach();
            }
            Target::Bluetooth => {
                let argv = xx_sys::send_to::bluetooth_command(&targets);
                let mut cmd = std::process::Command::new(&argv[0]);
                cmd.args(&argv[1..]);
                if let Err(e) = xx_desktop::launch::spawn_detached(cmd) {
                    self.status_notice(format!("Couldn't start the Bluetooth sender: {e}"), cx);
                }
            }
        }
    }

    /// One symbolic link per item on the Desktop, each undoable, never replacing a file there.
    #[cfg(unix)]
    fn link_on_desktop(&mut self, targets: Vec<PathBuf>, desktop: PathBuf, cx: &mut Context<Self>) {
        let count = targets.len();
        let task = cx.background_spawn(async move {
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            let mut made = 0;
            for target in &targets {
                let Some(name) = target.file_name() else {
                    continue;
                };
                let name = xx_sys::send_to::link_name(name, |n| {
                    desktop.join(n).symlink_metadata().is_ok()
                });
                history.make_link(&desktop, &name, target)?;
                made += 1;
            }
            Ok::<_, anyhow::Error>(made)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(made) => {
                    this.status_confirm(format!("Linked {} on the Desktop", items(made)), cx)
                }
                Err(e) => this.status_notice(
                    format!("Couldn't link {} on the Desktop: {e:#}", items(count)),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(unix)]
fn items(n: usize) -> String {
    if n == 1 {
        "1 item".into()
    } else {
        format!("{n} items")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xx_sys::mounts::{Volume, VolumeKind};
    use xx_sys::send_to::Device;

    #[gpui::test]
    fn the_menu_offers_what_applies(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (home, stick) = (dir.path().join("home"), dir.path().join("stick"));
        std::fs::create_dir_all(home.join("Desktop")).unwrap();
        std::fs::create_dir_all(home.join("docs/folder")).unwrap();
        std::fs::create_dir_all(&stick).unwrap();
        std::fs::write(home.join("docs/a.txt"), b"x").unwrap();
        let volume = Volume {
            id: "/blocks/sdz1".into(),
            label: "STICK".into(),
            kind: VolumeKind::Local,
            mount_point: Some(stick.clone()),
            fs_type: "exfat".into(),
            source: String::new(),
            usage: None,
            block: Some("/blocks/sdz1".into()),
            removable: true,
            can_unmount: true,
            can_eject: true,
            locked: false,
            drive: None,
            image: false,
            media: xx_sys::mounts::Media::Disk,
            read_only: false,
            uuid: None,
            pool: None,
        };
        let desktop = home.join("Desktop");
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
            cx.set_global(crate::volumes::Volumes {
                list: vec![volume],
                ..Default::default()
            });
            cx.set_global(crate::send_to::SendTo {
                devices: vec![Device {
                    id: "phone_1".into(),
                    name: "Pixel".into(),
                    kind: "phone".into(),
                }],
                desktop: Some(desktop),
                bluetooth: true,
                email: true,
                #[cfg(windows)]
                own: vec![xx_sys::send_to::Own {
                    name: "Mail recipient".into(),
                    goes: xx_sys::send_to::Goes::Shell("mail".into()),
                }],
            });
        });
        let docs = home.join("docs");
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(docs.clone(), cx));
        visual.run_until_parked();
        let labels = |pick: &str, visual: &mut gpui::VisualTestContext| {
            let pick = docs.join(pick);
            visual.update(|_, cx| {
                shell.update(cx, |s, cx| {
                    s.listing.select_path(&pick).expect("listed");
                    s.send_to_menu(cx).expect("a Send to menu");
                    s.send_targets.iter().map(Target::label).collect::<Vec<_>>()
                })
            })
        };
        const DESKTOP: &str =
            crate::words::on_windows("Desktop (create shortcut)", "Desktop (create link)");
        let own = cfg!(windows).then_some("Mail recipient");
        let with_own =
            |rest: &[&'static str]| -> Vec<_> { rest.iter().copied().chain(own).collect() };
        assert_eq!(
            labels("a.txt", visual),
            with_own(&["STICK", DESKTOP, "Pixel", "Bluetooth device…", "Email…"])
        );
        // A folder: no devices, Bluetooth or email (they take files only).
        assert_eq!(labels("folder", visual), with_own(&["STICK", DESKTOP]));
    }
}
