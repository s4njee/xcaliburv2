//! Devices and Network in the sidebar (plan §6.7): one row per volume with free space, eject or
//! unmount, and a lock for LUKS containers. Every udisks2 call runs off the UI thread; mounting
//! opens the volume, a busy unmount names the programs holding it.

use std::path::PathBuf;

use crate::scale::px;
use gpui::{
    AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Role, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::*,
};
use xx_core::format_size;
use xx_sys::mounts::{Volume, VolumeKind};

use super::Shell;
use crate::theme::Palette;
use crate::widgets::{icon, inset_bar, stop};

impl Shell {
    pub(super) fn device_rows(
        &self,
        places: &xx_desktop::places::Places,
        show_all: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>) {
        let volumes = crate::volumes::list(cx);
        let here = crate::volumes::containing(&volumes, &self.location).map(|v| v.id.clone());
        let mut devices = Vec::new();
        let mut network = Vec::new();
        for (i, v) in volumes.into_iter().enumerate() {
            let seen = super::sidebar::volume_visibility(&v, places, show_all);
            if !seen.shown {
                continue;
            }
            let active = here.as_deref() == Some(v.id.as_str())
                && v.mount_point.as_deref() == Some(self.location.as_path());
            let row = seen
                .style(self.volume_row(i, v.clone(), active, p, cx))
                .into_any_element();
            match v.kind {
                VolumeKind::Network => network.push(row),
                VolumeKind::Root | VolumeKind::Local => devices.push(row),
            }
        }
        (devices, network)
    }

    /// The menu label for taking a volume away, if it can be: Eject, Unmount or Disconnect.
    /// Shares xxplorer or GVfs mounted disconnect; fstab shares unmount where fstab lets users
    /// (share backlog N8).
    pub(super) fn removal_label(&self, v: &Volume, cx: &gpui::App) -> Option<&'static str> {
        if v.can_eject {
            Some("Eject")
        } else if v.can_unmount {
            Some("Unmount")
        } else if xx_sys::mounts::is_gvfs_share(v)
            || v.mount_point
                .as_ref()
                .is_some_and(|path| super::network::can_disconnect(path, cx))
        {
            Some("Disconnect")
        } else {
            None
        }
    }

    fn volume_row(
        &self,
        i: usize,
        v: Volume,
        active: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let glyph = if v.locked {
            "lock"
        } else if v.kind == VolumeKind::Network {
            "globe"
        } else {
            "drive"
        };
        let removal = self.removal_label(&v, cx);
        let can_remove = removal.is_some();
        let label = SharedString::from(v.label.clone());
        let usage = v.usage;
        let mounted = v.mount_point.is_some();
        let open = v.clone();
        let eject = v.clone();
        let menu = v.clone();
        div()
            .id(("volume", i))
            .role(Role::Button)
            .aria_label(label.clone())
            .flex()
            .flex_none()
            .items_start()
            .gap(px(8.))
            .px(px(8.))
            .py(px(6.))
            .rounded(px(4.))
            .cursor_pointer()
            .when(active, |d| {
                d.bg(p.selected).shadow(vec![inset_bar(p.selection)])
            })
            .when(!active, |d| d.hover(|s| s.bg(p.muted)))
            .when(!mounted, |d| d.text_color(p.text_muted))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_volume(open.clone(), window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_sidebar_menu(
                        super::sidebar::SidebarItem::Volume(menu.clone()),
                        e.position,
                        window,
                        cx,
                    );
                }),
            )
            .child(icon(glyph, 16., if active { p.text } else { p.text_muted }).mt(px(2.)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(label.clone()),
                            )
                            .when(can_remove, |d| {
                                d.child(
                                    div()
                                        .id(("volume-eject", i))
                                        .role(Role::Button)
                                        .aria_label(format!(
                                            "{} {label}",
                                            removal.unwrap_or("Unmount")
                                        ))
                                        .size(px(20.))
                                        .flex_none()
                                        .rounded(px(4.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.bg(p.border))
                                        .on_mouse_down(MouseButton::Left, stop)
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, window, cx| {
                                                cx.stop_propagation();
                                                this.remove_volume(eject.clone(), window, cx)
                                            },
                                        ))
                                        .child(icon("eject", 14., p.text_muted)),
                                )
                            }),
                    )
                    .when_some(usage, |d, (avail, total)| {
                        let used = 1.0 - avail as f32 / total.max(1) as f32;
                        d.child(
                            div().h(px(4.)).rounded_full().bg(p.muted).child(
                                div()
                                    .h(px(4.))
                                    .rounded_full()
                                    .bg(p.text_muted)
                                    .w(gpui::relative(used.clamp(0., 1.))),
                            ),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(p.text_muted)
                                .child(format!(
                                    "{} free of {}",
                                    format_size(avail),
                                    format_size(total)
                                )),
                        )
                    }),
            )
    }

    /// Click on a volume: open it, mounting first if needed, or ask for the LUKS passphrase.
    pub(super) fn open_volume(&mut self, v: Volume, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = v.mount_point.clone() {
            self.navigate(m, cx);
            return;
        }
        if let Some(pool) = v.pool.clone() {
            self.import_pool(pool, cx);
            return;
        }
        let Some(block) = v.block.clone() else {
            return;
        };
        if v.locked {
            self.prompt_unlock(block, v.label.clone(), window, cx);
            return;
        }
        self.status_notice(format!("Mounting {}…", v.label), cx);
        let label = v.label.clone();
        let task = cx.background_spawn(async move {
            xx_sys::udisks::UDisks::system().and_then(|u| u.mount(&block))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(at) => {
                    this.notice = None;
                    this.navigate(at, cx)
                }
                Err(e) => this.status_notice(format!("Couldn't mount {label}: {}", short(&e)), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Unlock then mount; the passphrase goes straight to udisks2 and isn't kept.
    pub(super) fn unlock_volume(
        &mut self,
        block: String,
        label: String,
        passphrase: String,
        cx: &mut Context<Self>,
    ) {
        self.status_notice(format!("Unlocking {label}…"), cx);
        let task = cx.background_spawn(async move {
            xx_sys::udisks::UDisks::system().and_then(|u| u.unlock_and_mount(&block, &passphrase))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(at) => {
                    this.notice = None;
                    this.navigate(at, cx)
                }
                Err(e) => this.status_notice(format!("Couldn't unlock {label}: {}", short(&e)), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Set a drive's label through udisks2, checked first against its filesystem's rules
    /// (FAT32 labels become upper case). Filesystems whose tool won't relabel while mounted
    /// are unmounted and mounted again; a window inside follows to the new mount point.
    pub(super) fn rename_drive(
        &mut self,
        block: String,
        old: String,
        fs: xx_sys::format::Filesystem,
        mount: Option<PathBuf>,
        typed: &str,
        cx: &mut Context<Self>,
    ) {
        let label = match fs.check_label(typed) {
            Ok(label) if label == old => return,
            Ok(label) => label,
            Err(why) => {
                self.status_notice(format!("Couldn't rename {old}: {why}"), cx);
                return;
            }
        };
        self.status_notice(format!("Renaming {old}…"), cx);
        let mounted = mount.is_some();
        let task = cx.background_spawn({
            let label = label.clone();
            async move {
                xx_sys::udisks::UDisks::system().and_then(|u| u.relabel(&block, &label, mounted))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let busy = result.as_ref().err().is_some_and(xx_sys::udisks::is_busy);
            let holders = match (&mount, busy) {
                (Some(m), true) => xx_sys::udisks::busy_processes(m),
                _ => Vec::new(),
            };
            this.update(cx, |this, cx| match result {
                Ok(remounted) => {
                    if let (Some(new), Some(old_at)) = (remounted, &mount)
                        && let Ok(inside) = this.location.strip_prefix(old_at)
                    {
                        let to = new.join(inside);
                        this.navigate(to, cx);
                    }
                    this.status_confirm(format!("Renamed {old} to {label}"), cx)
                }
                Err(_) if busy => this.status_notice(
                    format!(
                        "{old} has to be unmounted to be renamed. {}",
                        busy_message(&old, &holders)
                    ),
                    cx,
                ),
                Err(e) => this.status_notice(format!("Couldn't rename {old}: {}", short(&e)), cx),
            })
            .ok();
        })
        .detach();
    }

    /// The eject button and Ctrl+E: eject the drive when possible, else unmount, else
    /// disconnect the share. Every tab inside it moves out first; jobs still running on it are
    /// asked about (share backlog N8). A busy volume names the programs holding it.
    pub(super) fn remove_volume(&mut self, v: Volume, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mount) = v.mount_point.clone() {
            let jobs = crate::operations::running_on(&mount, cx);
            if jobs > 0 {
                self.prompt_jobs_on_volume(v, mount, jobs, window, cx);
                return;
            }
        }
        self.remove_volume_now(v, cx);
    }

    pub(super) fn remove_volume_now(&mut self, v: Volume, cx: &mut Context<Self>) {
        if let Some(mount) = &v.mount_point {
            super::network::leave_volume(mount, cx);
        }
        if v.pool.is_some() {
            self.eject_pool(v, cx);
            return;
        }
        if let Some(path) = &v.mount_point
            && self.disconnect_server(path, &v.label, cx)
        {
            return;
        }
        if let Some(mount) = v.mount_point.clone()
            && v.block.is_none()
            && (xx_sys::mounts::is_gvfs_share(&v) || v.can_unmount)
        {
            self.unmount_share(
                v.label.clone(),
                mount,
                xx_sys::mounts::is_gvfs_share(&v),
                cx,
            );
            return;
        }
        let (Some(block), Some(mount)) = (v.block.clone(), v.mount_point.clone()) else {
            if let Some(m) = &v.mount_point {
                self.status_notice(
                    format!(
                        "{} isn't managed by udisks2; unmount it with umount {}",
                        v.label,
                        m.display()
                    ),
                    cx,
                );
            }
            return;
        };
        let label = v.label.clone();
        let eject = v.can_eject;
        let removable = v.removable || v.can_eject;
        self.status_notice(
            format!("{} {label}…", if eject { "Ejecting" } else { "Unmounting" }),
            cx,
        );
        let task = cx.background_spawn(async move {
            let u = xx_sys::udisks::UDisks::system()?;
            if eject {
                u.eject(&block)
            } else {
                u.unmount(&block)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let busy = result.as_ref().err().is_some_and(xx_sys::udisks::is_busy);
            let holders = if busy {
                xx_sys::udisks::busy_processes(&mount)
            } else {
                Vec::new()
            };
            this.update(cx, |this, cx| match result {
                Ok(()) => {
                    let done = format!(
                        "{label} {}",
                        if eject {
                            "can be removed safely"
                        } else {
                            "was unmounted"
                        }
                    );
                    // B5: a desktop notification too, as Plasma's device notifier gives, since
                    // the user is often already reaching for the drive.
                    if removable {
                        safe_to_remove_notice(done.clone(), cx);
                    }
                    this.status_notice(done, cx)
                }
                Err(_) if busy => this.status_notice(busy_message(&label, &holders), cx),
                Err(e) => {
                    this.status_notice(format!("Couldn't unmount {label}: {}", short(&e)), cx)
                }
            })
            .ok();
        })
        .detach();
    }
}

impl Shell {
    /// Disconnect a GVfs share or unmount an fstab `user` share (N8), off the UI thread.
    fn unmount_share(&mut self, label: String, mount: PathBuf, gvfs: bool, cx: &mut Context<Self>) {
        self.status_notice(format!("Disconnecting {label}…"), cx);
        let at = mount.clone();
        let task = cx.background_spawn(async move {
            if gvfs {
                xx_sys::network::unmount_gvfs(&at)
            } else {
                xx_sys::mounts::unmount_as_user(&at)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let holders = match &result {
                Err(e) if xx_sys::network::is_busy(e) => {
                    Some(xx_sys::udisks::busy_processes(&mount))
                }
                _ => None,
            };
            this.update(cx, |this, cx| match (result, holders) {
                (Ok(()), _) => this.status_notice(format!("Disconnected from {label}"), cx),
                (Err(_), Some(holders)) => this.status_notice(busy_message(&label, &holders), cx),
                (Err(e), None) => {
                    this.status_notice(format!("Couldn't disconnect from {label}: {e:#}"), cx)
                }
            })
            .ok();
        })
        .detach();
    }

    /// "1 job is still copying to media on nas": Cancel the job, or Keep connected.
    fn prompt_jobs_on_volume(
        &mut self,
        v: Volume,
        mount: PathBuf,
        jobs: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use mkit::button::{Button, Variant};
        let label = v.label.clone();
        let text = jobs_text(jobs, &label);
        let keep = cx.weak_entity();
        let cancel = cx.weak_entity();
        let dialog = cx.new(move |cx| {
            let mut dialog = mkit::dialog::Dialog::with_content("Disconnect", move || {
                let keep = keep.clone();
                let cancel = cancel.clone();
                let v = v.clone();
                let mount = mount.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(div().w(px(440.)).max_w_full().child(text.clone()))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("Keep connected")
                                    .id(0)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = keep.update(cx, |shell, cx| {
                                            shell.dismiss_network_dialog(window, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("Cancel the job")
                                    .id(1)
                                    .variant(Variant::Destructive)
                                    .on_activate(move |window, cx| {
                                        let v = v.clone();
                                        let mount = mount.clone();
                                        let _ = cancel.update(cx, |shell, cx| {
                                            shell.dismiss_network_dialog(window, cx);
                                            shell.cancel_jobs_then_remove(v, mount, cx);
                                        });
                                    }),
                            ),
                    )
            });
            dialog.set_open(true, cx);
            dialog
        });
        self.show_network_dialog(dialog, None, window, cx);
    }

    /// Cancel the jobs on `mount`, wait (up to 10 s) for them to stop, then remove the volume.
    fn cancel_jobs_then_remove(&mut self, v: Volume, mount: PathBuf, cx: &mut Context<Self>) {
        crate::operations::cancel_on(&mount, cx);
        self.status_notice(format!("Stopping the jobs on {}…", v.label), cx);
        cx.spawn(async move |this, cx| {
            for _ in 0..100 {
                let busy = cx.update(|cx| crate::operations::running_on(&mount, cx));
                if busy == 0 {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
            }
            this.update(cx, |this, cx| this.remove_volume_now(v, cx))
                .ok();
        })
        .detach();
    }

    /// Open a ZFS pool on a stick: import it (polkit asks for the administrator password) and
    /// go to where it mounted.
    fn import_pool(&mut self, pool: xx_sys::zfs::Pool, cx: &mut Context<Self>) {
        let name = pool.name.clone();
        if pool.imported {
            self.status_notice(
                format!("The ZFS pool {name} is imported, but nothing in it is mounted"),
                cx,
            );
            return;
        }
        self.status_notice(format!("Importing the ZFS pool {name}…"), cx);
        let task = cx.background_spawn(async move { xx_sys::zfs::import(&pool) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(Some(at)) => {
                    this.notice = None;
                    this.navigate(at, cx)
                }
                Ok(None) => {
                    this.status_notice(format!("Imported {name}; it has nothing set to mount"), cx)
                }
                Err(e) => this.status_notice(format!("Couldn't import {name}: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Eject a ZFS pool on removable drives: export it (polkit asks for the administrator
    /// password), then power the drive off. An exported pool's drive is just powered off.
    fn eject_pool(&mut self, v: Volume, cx: &mut Context<Self>) {
        let (Some(pool), Some(block)) = (v.pool.clone(), v.block.clone()) else {
            return;
        };
        if let Some(m) = &v.mount_point
            && self.location.starts_with(m)
        {
            self.navigate(xx_desktop::xdg::home(), cx);
        }
        let label = v.label.clone();
        let mount = v.mount_point.clone();
        let eject = v.can_eject;
        self.status_notice(format!("Ejecting {label}…"), cx);
        let task = cx.background_spawn(async move {
            if pool.imported {
                xx_sys::zfs::export(&pool).map_err(PoolRemoval::Pool)?;
            }
            if eject {
                xx_sys::udisks::UDisks::system()
                    .and_then(|u| u.eject(&block))
                    .map_err(PoolRemoval::Drive)?;
            }
            Ok::<_, PoolRemoval>(())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let holders = match (&result, &mount) {
                (Err(PoolRemoval::Pool(xx_sys::zfs::PoolError::Busy)), Some(m)) => {
                    xx_sys::udisks::busy_processes(m)
                }
                _ => Vec::new(),
            };
            this.update(cx, |this, cx| match result {
                Ok(()) => {
                    let done = if eject {
                        format!("{label} can be removed safely")
                    } else {
                        format!("{label} was exported")
                    };
                    safe_to_remove_notice(done.clone(), cx);
                    this.status_notice(done, cx)
                }
                Err(PoolRemoval::Pool(xx_sys::zfs::PoolError::Busy)) => {
                    this.status_notice(busy_message(&label, &holders), cx)
                }
                Err(PoolRemoval::Pool(e)) => {
                    this.status_notice(format!("Couldn't export {label}: {e}"), cx)
                }
                // Exported already: the pool is safe even though the drive stays powered.
                Err(PoolRemoval::Drive(e)) => this.status_notice(
                    format!(
                        "{label} was exported and can be removed, but the drive didn't power off: {}",
                        short(&e)
                    ),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }
}

enum PoolRemoval {
    Pool(xx_sys::zfs::PoolError),
    Drive(zbus::Error),
}

fn safe_to_remove_notice(summary: String, cx: &mut Context<Shell>) {
    let notice = xx_sys::notifications::Notice::new(summary, "").icon("drive-removable-media");
    cx.background_spawn(async move {
        if let Some(bus) = xx_sys::session_bus()
            && let Err(err) = xx_sys::notifications::notify(&bus, &notice)
        {
            tracing::debug!("notification not shown: {err}");
        }
    })
    .detach();
}

fn short(e: &zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(_, Some(msg), _) => msg.clone(),
        other => other.to_string(),
    }
}

/// What the Disconnect question says about jobs still running on a volume.
fn jobs_text(jobs: usize, label: &str) -> String {
    if jobs == 1 {
        format!(
            "A job is still using files on “{label}”. Cancel it and disconnect? It can be retried \
             later from its card."
        )
    } else {
        format!(
            "{jobs} jobs are still using files on “{label}”. Cancel them and disconnect? They can \
             be retried later from their cards."
        )
    }
}

pub(super) fn busy_message(label: &str, holders: &[(u32, String)]) -> String {
    if holders.is_empty() {
        return format!("{label} is in use; close the programs using it and try again");
    }
    let names: Vec<String> = holders
        .iter()
        .take(4)
        .map(|(pid, name)| format!("{name} ({pid})"))
        .collect();
    let more = holders.len().saturating_sub(4);
    format!(
        "{label} is in use by {}{}",
        names.join(", "),
        if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool_row(imported: bool) -> Volume {
        Volume {
            id: "zfs:7401:usb".into(),
            label: "usb".into(),
            kind: VolumeKind::Local,
            mount_point: None,
            fs_type: "zfs".into(),
            source: "usb".into(),
            usage: None,
            block: Some("/org/freedesktop/UDisks2/block_devices/sdq1".into()),
            removable: true,
            can_unmount: false,
            can_eject: true,
            locked: false,
            pool: Some(xx_sys::zfs::Pool {
                name: "usb".into(),
                guid: "7401".into(),
                imported,
            }),
        }
    }

    /// A pool row offers Eject; opening one that is imported with nothing mounted explains
    /// instead of running zpool (importing it again would fail).
    #[gpui::test]
    fn pool_rows_eject_and_explain(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::ShadcnDark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
            cx.set_global(crate::volumes::Volumes {
                list: vec![pool_row(true)],
            });
        });
        let path = dir.path().to_path_buf();
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path, cx));
        visual.update(|window, cx| {
            shell.update(cx, |s, cx| {
                assert_eq!(s.removal_label(&pool_row(true), cx), Some("Eject"));
                assert_eq!(s.removal_label(&pool_row(false), cx), Some("Eject"));
                s.open_volume(pool_row(true), window, cx);
                assert_eq!(
                    s.notice.as_deref(),
                    Some("The ZFS pool usb is imported, but nothing in it is mounted")
                );
            })
        });
    }

    /// Share backlog N8: GVfs shares offer Disconnect, fstab `user` shares Unmount, and other
    /// kernel shares (only root may unmount them) nothing.
    #[gpui::test]
    fn shares_offer_disconnect_or_unmount(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::ShadcnDark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
        });
        let gvfs = xx_sys::mounts::gvfs_share_at(
            std::path::Path::new("/run/user/1000/gvfs"),
            std::path::Path::new("/run/user/1000/gvfs/smb-share:server=nas,share=media"),
        )
        .unwrap();
        let kernel = |user: bool| Volume {
            id: "/mnt/nas".into(),
            label: "nas".into(),
            kind: VolumeKind::Network,
            mount_point: Some(PathBuf::from("/mnt/nas")),
            fs_type: "nfs4".into(),
            source: "nas:/export".into(),
            usage: None,
            block: None,
            removable: false,
            can_unmount: user,
            can_eject: false,
            locked: false,
            pool: None,
        };
        let path = dir.path().to_path_buf();
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path, cx));
        visual.update(|_, cx| {
            shell.update(cx, |s, cx| {
                assert_eq!(s.removal_label(&gvfs, cx), Some("Disconnect"));
                assert_eq!(s.removal_label(&kernel(true), cx), Some("Unmount"));
                assert_eq!(s.removal_label(&kernel(false), cx), None);
            })
        });
    }

    /// Rename… prompts with the current label for a filesystem udisks2 can relabel, and does
    /// nothing for one it can't (a ZFS pool's name isn't a label).
    #[gpui::test]
    fn rename_prompts_only_for_relabelable_drives(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::ShadcnDark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
        });
        let path = dir.path().to_path_buf();
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path, cx));
        let stick = Volume {
            fs_type: "exfat".into(),
            label: "E2E STICK".into(),
            pool: None,
            ..pool_row(false)
        };
        visual.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.prompt_rename_drive(&pool_row(false), window, cx);
                assert!(s.file_prompt.is_none());
                s.prompt_rename_drive(&stick, window, cx);
                assert!(s.file_prompt.is_some());
            })
        });
    }

    #[test]
    fn the_jobs_question_counts_them() {
        assert!(
            jobs_text(1, "media on nas")
                .starts_with("A job is still using files on “media on nas”")
        );
        assert!(jobs_text(3, "nas").starts_with("3 jobs are still"));
    }

    #[test]
    fn busy_messages() {
        assert_eq!(
            busy_message("STICK", &[(10, "bash".into()), (20, "vlc".into())]),
            "STICK is in use by bash (10), vlc (20)"
        );
        let many: Vec<_> = (1..=6).map(|i| (i, format!("p{i}"))).collect();
        assert!(busy_message("S", &many).ends_with("and 2 more"));
        assert!(busy_message("S", &[]).contains("close the programs"));
    }
}
