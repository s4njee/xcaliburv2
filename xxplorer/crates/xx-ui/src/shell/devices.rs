//! Devices and Network in the sidebar (plan §6.7): one row per volume with a usage bar, eject or
//! unmount, and a lock for LUKS containers. Every call (`xx_sys::drives`) runs off the UI thread; mounting
//! opens the volume, a busy unmount names the programs holding it.

use std::path::PathBuf;

use crate::scale::px;
use gpui::{
    AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Role, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::*,
};
use xx_core::format_size;
use xx_sys::drives::DriveError;
use xx_sys::mounts::{Volume, VolumeKind};

use super::Shell;
use crate::theme::Palette;
use crate::widgets::{icon, stop};

impl Shell {
    pub(super) fn device_rows(
        &self,
        places: &xx_desktop::places::Places,
        show_all: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>) {
        let volumes = crate::volumes::listed(cx);
        let here = crate::volumes::containing(&volumes, &self.location).map(|v| v.id.clone());
        let mut devices = Vec::new();
        let mut network = Vec::new();
        let mut volumes: Vec<(usize, Volume)> = volumes.into_iter().enumerate().collect();
        // A Mac lists them as Finder does (MAC-D3): disks, external disks, images, then
        // servers, all under Locations, each kind as Settings chooses.
        let prefs = crate::settings::general(cx);
        if crate::words::MAC {
            volumes.retain(|(_, v)| match location_kind(v) {
                Location::Disk => prefs.locations_disks,
                Location::External => prefs.locations_external,
                Location::Image => prefs.locations_images,
                Location::Server => prefs.locations_servers,
            });
            volumes.sort_by_key(|(_, v)| (location_kind(v), v.kind != VolumeKind::Root));
        }
        for (i, v) in volumes {
            let seen = super::sidebar::volume_visibility(&v, places, show_all);
            if !seen.shown {
                continue;
            }
            let active = here.as_deref() == Some(v.id.as_str())
                && v.mount_point.as_deref() == Some(self.location.as_path());
            let row = seen.style(self.volume_row(i, v.clone(), active, p, cx));
            // UI-26: the bar's numbers, and the filesystem, on hover. Not while a menu is open:
            // the pointer is still on the row, and the tip would cover the menu's first item.
            let row = match volume_tip(&v) {
                Some(text) => crate::widgets::tip(text, row)
                    .id(("volume-tip", i))
                    .disabled(self.menu.is_some())
                    .into_any_element(),
                None => row.into_any_element(),
            };
            match v.kind {
                VolumeKind::Network if !crate::words::MAC => network.push(row),
                _ => devices.push(row),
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
            Some(crate::words::on_windows("Disconnect", "Unmount"))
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
        let glyph = volume_glyph(&v);
        let picture = own_icon(&v, cx);
        let apart = tell_apart(&v, &crate::volumes::listed(cx));
        let removal = self.removal_label(&v, cx);
        let can_remove = removal.is_some();
        let label = SharedString::from(v.label.clone());
        let usage = v.usage;
        let bars = crate::settings::general(cx).usage_bars;
        let mounted = v.mount_point.is_some();
        let open = v.clone();
        let eject = v.clone();
        let menu = v.clone();
        div()
            .id(("volume", i))
            .role(Role::Button)
            // The bar has no text beside it, so a screen reader gets the numbers here.
            .aria_label(match usage {
                Some((avail, total)) => SharedString::from(format!(
                    "{label}, {} free of {}",
                    format_size(avail),
                    format_size(total)
                )),
                None => label.clone(),
            })
            .flex()
            .flex_none()
            .items_start()
            .gap(px(8.))
            .px(px(8.))
            .py(px(6.))
            .cursor_pointer()
            .when(active, |d| d.bg(p.selected).shadow(p.bar()))
            .rounded(px(p.row_radius))
            .text_color(if active { p.text } else { p.name })
            .when(!active, |d| d.hover(|s| s.bg(p.hover)))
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
            .child(match picture {
                Some(picture) => gpui::img(picture)
                    .size(px(crate::theme::sidebar_icons().0))
                    .flex_none()
                    .mt(px(2.))
                    .into_any_element(),
                None => icon(
                    glyph,
                    crate::theme::sidebar_icons().0,
                    if active { p.text } else { p.text_muted },
                )
                .mt(px(2.))
                .into_any_element(),
            })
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
                            .when_some(apart, |d, apart| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.))
                                        .text_color(p.text_muted)
                                        .child(apart),
                                )
                            })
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
                                        .rounded(p.corner(4.))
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
                    .when_some(usage.filter(|_| bars), |d, (avail, total)| {
                        let used = 1.0 - avail as f32 / total.max(1) as f32;
                        d.child(
                            div().h(px(4.)).rounded(p.corner(2.)).bg(p.muted).child(
                                div()
                                    .h(px(4.))
                                    .rounded(p.corner(2.))
                                    .bg(p.text_muted)
                                    .w(gpui::relative(used.clamp(0., 1.))),
                            ),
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
        #[cfg(unix)]
        if let Some(pool) = v.pool.clone() {
            self.import_pool(pool, cx);
            return;
        }
        // S32: an empty card reader or disc drive has nothing to open.
        #[cfg(target_os = "linux")]
        if xx_sys::udisks::is_empty_drive(&v) {
            let what = match v.media {
                xx_sys::mounts::Media::Disc => "No disc",
                xx_sys::mounts::Media::Card => "No card",
                _ => "Nothing",
            };
            self.status_notice(format!("{what} in {}", v.label), cx);
            return;
        }
        if let Some(why) = xx_sys::drives::unreadable(&v) {
            self.status_notice(why, cx);
            return;
        }
        let Some(block) = v.block.clone() else {
            return;
        };
        if v.locked {
            #[cfg(target_os = "macos")]
            self.unlock_from_keychain(block, v.label.clone(), window, cx);
            #[cfg(target_os = "linux")]
            self.prompt_unlock(block, v.label.clone(), window, cx);
            #[cfg(windows)]
            {
                let _ = window;
                if let Err(e) = xx_sys::drives::ask_to_unlock(&block) {
                    self.status_notice(format!("Couldn't unlock {}: {e}", v.label), cx);
                }
            }
            return;
        }
        self.status_notice(format!("Mounting {}…", v.label), cx);
        let label = v.label.clone();
        let task = cx.background_spawn(async move { xx_sys::drives::mount(&block) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(at) => {
                    this.notice = None;
                    this.navigate(at, cx)
                }
                Err(e) => this.status_notice(format!("Couldn't mount {label}: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Put an item from a Time Machine backup back where it came from (MAC-D10), beside it
    /// as "name (restored DATE)" when that place is taken, then show it there.
    #[cfg(target_os = "macos")]
    pub(super) fn restore_from_backup(&mut self, copy: PathBuf, cx: &mut Context<Self>) {
        let (backups, data) = crate::volumes::time_machine();
        let Some((backup, original)) = xx_sys::timemachine::original_of(&backups, &copy, &data)
        else {
            return;
        };
        let to = xx_sys::timemachine::restore_target(&original, &backup.date, |p| {
            std::fs::symlink_metadata(p).is_ok()
        });
        let name = to
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.status_notice(format!("Restoring “{name}”…"), cx);
        let task = cx.background_spawn({
            let to = to.clone();
            async move { xx_sys::timemachine::restore(&copy, &to) }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => {
                    if let Some(parent) = to.parent() {
                        this.navigate_and_select(parent.to_path_buf(), vec![to.clone()], cx);
                    }
                    this.status_notice(format!("Restored “{name}”"), cx);
                }
                Err(why) => this.status_notice(format!("Couldn't restore “{name}”: {why}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Unlock then mount; the passphrase goes straight to the system and isn't kept.
    /// A locked volume on a Mac (MAC-D4): the password saved in the Keychain first, then ask.
    #[cfg(target_os = "macos")]
    fn unlock_from_keychain(
        &mut self,
        block: String,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use xx_sys::drives::Saved;
        self.status_notice(format!("Unlocking {label}…"), cx);
        let id = block.clone();
        let task = cx.background_spawn(async move { xx_sys::drives::unlock_with_saved(&id) });
        cx.spawn_in(window, async move |this, cx| {
            let saved = task.await;
            let _ = this.update_in(cx, |this, window, cx| match saved {
                Saved::Mounted(at) => {
                    this.notice = None;
                    this.navigate(at, cx);
                }
                Saved::None => {
                    this.notice = None;
                    this.prompt_unlock(block, label, window, cx);
                }
                Saved::Refused => {
                    this.prompt_unlock(block, label.clone(), window, cx);
                    this.status_notice(
                        format!("The password saved for {label} isn't right any more"),
                        cx,
                    );
                }
                Saved::Failed(e) => this.status_notice(format!("Couldn't unlock {label}: {e}"), cx),
            });
        })
        .detach();
    }

    pub(super) fn unlock_volume(
        &mut self,
        block: String,
        label: String,
        passphrase: String,
        remember: bool,
        cx: &mut Context<Self>,
    ) {
        self.status_notice(format!("Unlocking {label}…"), cx);
        let task = cx.background_spawn(async move {
            xx_sys::drives::unlock_and_remember(&block, &passphrase, remember)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(at) => {
                    this.notice = None;
                    this.navigate(at, cx)
                }
                Err(e) => this.status_notice(format!("Couldn't unlock {label}: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Set a drive's label, checked first against its filesystem's rules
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
        let task = cx.background_spawn({
            let (label, mount) = (label.clone(), mount.clone());
            async move { xx_sys::drives::rename(&block, &label, mount.as_deref()) }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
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
                Err(DriveError {
                    busy: Some(holders),
                    ..
                }) => this.status_notice(
                    format!(
                        "{old} has to be unmounted to be renamed. {}",
                        busy_message(&old, &holders)
                    ),
                    cx,
                ),
                Err(e) => this.status_notice(format!("Couldn't rename {old}: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// The eject button and Ctrl+E: eject the drive when possible, else unmount, else
    /// disconnect the share. Every tab inside it moves out first; jobs still running on it are
    /// asked about (share backlog N8). A busy volume names the programs holding it. Ejecting a
    /// drive takes every volume on it.
    pub(super) fn remove_volume(&mut self, v: Volume, window: &mut Window, cx: &mut Context<Self>) {
        let mounts = going_with(&v, cx);
        let jobs = crate::operations::running_on(&mounts, cx);
        if jobs > 0 {
            self.prompt_jobs_on_volume(v, mounts, jobs, window, cx);
            return;
        }
        self.remove_volume_now(v, cx);
    }

    pub(super) fn remove_volume_now(&mut self, v: Volume, cx: &mut Context<Self>) {
        let mounts = going_with(&v, cx);
        self.leave_first(mounts, cx, |this, cx| this.remove_left_volume(v, cx));
    }

    fn leave_first(
        &mut self,
        mounts: Vec<PathBuf>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        super::network::leave_volumes(mounts.clone(), cx);
        // A terminal's shell in it would keep it busy.
        let shells = crate::terminal_panel::leave(&mounts, cx);
        if shells.is_empty() {
            then(self, cx);
            return;
        }
        let left = cx.background_spawn(async move { shells.wait() });
        cx.spawn(async move |this, cx| {
            left.await;
            let _ = this.update(cx, |this, cx| then(this, cx));
        })
        .detach();
    }

    #[cfg(windows)]
    pub(super) fn format_in_windows(&mut self, volume: Volume, cx: &mut Context<Self>) {
        use xx_sys::drives::{Formatted, can_format_in_windows, format_dialog};

        if !can_format_in_windows(&volume) {
            return;
        }
        let (Some(block), Some(selected)) = (volume.block, volume.uuid) else {
            return;
        };
        let drive = PathBuf::from(format!("{block}\\"));
        let mounts = vec![drive.clone()];
        let label = volume.label;
        let busy = format!("Couldn't format {label}: a job is still using it");
        if crate::operations::running_on(&mounts, cx) != 0 {
            self.status_notice(busy, cx);
            return;
        }
        self.leave_first(mounts.clone(), cx, move |this, cx| {
            if crate::operations::running_on(&mounts, cx) != 0 {
                this.status_notice(busy, cx);
                return;
            }
            let task = cx.background_spawn(async move { format_dialog(&drive, &selected) });
            cx.spawn(async move |this, cx| {
                let message = match task.await {
                    Ok(Formatted::Done) => format!("{label} was formatted"),
                    Ok(Formatted::Not) => return,
                    Ok(Formatted::Refused) => format!("Windows can't format {label}"),
                    Err(error) => format!("Couldn't format {label}: {error}"),
                };
                let _ = this.update(cx, |this, cx| this.status_notice(message, cx));
            })
            .detach();
        });
    }

    fn remove_left_volume(&mut self, v: Volume, cx: &mut Context<Self>) {
        #[cfg(unix)]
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
        let mount = v.mount_point.clone();
        let (Some(block), true) = (v.block.clone(), mount.is_some() || v.can_eject) else {
            if let Some(m) = &v.mount_point {
                self.status_notice(
                    format!(
                        "{} isn't managed by {}; unmount it with umount {}",
                        v.label,
                        crate::words::on_linux(
                            "udisks2",
                            crate::words::on_windows("Windows", "Disk Utility")
                        ),
                        m.display()
                    ),
                    cx,
                );
            }
            return;
        };
        let label = v.label.clone();
        let eject = v.can_eject;
        // An image has nothing to unplug (MAC-D2).
        let image = v.image;
        #[cfg(unix)]
        let removable = (v.removable || v.can_eject) && !image;
        self.status_notice(
            format!("{} {label}…", if eject { "Ejecting" } else { "Unmounting" }),
            cx,
        );
        let task = cx.background_spawn(async move {
            match &mount {
                Some(mount) if !eject => xx_sys::drives::unmount(&block, mount),
                mount => xx_sys::drives::eject(&block, mount.as_deref()),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => {
                    let done = format!(
                        "{label} {}",
                        if image {
                            "was ejected"
                        } else if eject {
                            "can be removed safely"
                        } else {
                            "was unmounted"
                        }
                    );
                    // B5: a desktop notification too, as Plasma's device notifier gives, since
                    // the user is often already reaching for the drive.
                    #[cfg(unix)]
                    if removable {
                        safe_to_remove_notice(done.clone(), cx);
                    }
                    this.status_notice(done, cx)
                }
                Err(DriveError {
                    busy: Some(holders),
                    ..
                }) => this.status_notice(busy_message(&label, &holders), cx),
                Err(e) => this.status_notice(
                    format!(
                        "Couldn't {} {label}: {e}",
                        if eject { "eject" } else { "unmount" }
                    ),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }
}

impl Shell {
    /// Open a disk image as Finder does (MAC-D2), or for Mount on Linux (V9): attach it, then show what it mounted. A
    /// password is asked for in the system's dialog, or here where that can't show. The image
    /// is listed under Locations (Devices on Linux) from then on, with Eject.
    pub(super) fn open_disk_image(
        &mut self,
        image: PathBuf,
        password: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use xx_sys::images::AttachError;
        let name = image
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.status_notice(format!("Opening “{name}”…"), cx);
        let path = image.clone();
        #[cfg(not(target_os = "macos"))]
        let _ = password;
        #[cfg(not(target_os = "macos"))]
        let task = cx.background_spawn(async move { xx_sys::images::attach(&path) });
        #[cfg(target_os = "macos")]
        let task = cx.background_spawn(async move {
            match password {
                Some(password) => xx_sys::images::attach_with_password(&path, &password),
                None => xx_sys::images::attach(&path),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(folders) => {
                    let Some((first, rest)) = folders.split_first() else {
                        this.status_notice(
                            format!(
                                "“{name}” is attached, but has nothing macOS can open; eject \
                                 it under Locations"
                            ),
                            cx,
                        );
                        return;
                    };
                    this.notice = None;
                    this.navigate(first.clone(), cx);
                    // An image with several volumes: the others in tabs beside it.
                    if this.attached {
                        for path in rest {
                            cx.emit(super::PaneEvent::OpenTab {
                                path: path.clone(),
                                foreground: false,
                            });
                        }
                    }
                }
                Err(AttachError::Cancelled) => {
                    this.notice = None;
                    cx.notify();
                }
                Err(AttachError::NeedsPassword) => {
                    #[cfg(target_os = "macos")]
                    {
                        this.notice = None;
                        this.prompt_image_password(image, window, cx);
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        let _ = (&image, &window);
                        this.status_notice(
                            format!("“{name}” is encrypted; click it under Devices to unlock it"),
                            cx,
                        );
                    }
                }
                Err(AttachError::Failed(why)) => {
                    this.status_notice(format!("Couldn't open “{name}”: {why}"), cx)
                }
            });
        })
        .detach();
    }

    /// Disconnect a GVfs share, unmount an fstab `user` share (N8) or one the mount helper
    /// mounted (N16), off the UI thread.
    fn unmount_share(&mut self, label: String, mount: PathBuf, gvfs: bool, cx: &mut Context<Self>) {
        self.status_notice(format!("Disconnecting {label}…"), cx);
        #[cfg(unix)]
        let at = mount.clone();
        #[cfg(not(unix))]
        let at = mount;
        let task = cx.background_spawn(async move {
            #[cfg(target_os = "linux")]
            let helper = xx_sys::kernel_mount::is_helper_mount(
                &at,
                &std::env::var("USER").unwrap_or_default(),
            );
            #[cfg(not(target_os = "linux"))]
            let helper = false;
            if gvfs {
                xx_sys::network::unmount_gvfs(&at)
            } else if helper {
                #[cfg(target_os = "linux")]
                return xx_sys::kernel_mount::unmount(&at);
                #[cfg(not(target_os = "linux"))]
                unreachable!()
            } else {
                xx_sys::mounts::unmount_as_user(&at)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let holders: Option<Vec<(u32, String)>> = match &result {
                #[cfg(unix)]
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
        mounts: Vec<PathBuf>,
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
                let mounts = mounts.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(
                        div()
                            .w(px(440.))
                            .max_w_full()
                            .child(crate::widgets::read_aloud("question", text.clone())),
                    )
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
                                        let mounts = mounts.clone();
                                        let _ = cancel.update(cx, |shell, cx| {
                                            shell.dismiss_network_dialog(window, cx);
                                            shell.cancel_jobs_then_remove(v, mounts, cx);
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

    /// Cancel the jobs on `mounts`, wait (up to 10 s) for them to stop, then remove the volume.
    fn cancel_jobs_then_remove(&mut self, v: Volume, mounts: Vec<PathBuf>, cx: &mut Context<Self>) {
        crate::operations::cancel_on(&mounts, cx);
        self.status_notice(format!("Stopping the jobs on {}…", v.label), cx);
        cx.spawn(async move |this, cx| {
            for _ in 0..100 {
                let busy = cx.update(|cx| crate::operations::running_on(&mounts, cx));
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
    #[cfg(unix)]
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
    #[cfg(unix)]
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
                xx_sys::drives::eject(&block, None).map_err(PoolRemoval::Drive)?;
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
                        "{label} was exported and can be removed, but the drive didn't power off: {e}"
                    ),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(unix)]
enum PoolRemoval {
    Pool(xx_sys::zfs::PoolError),
    Drive(DriveError),
}

/// The mount points that go when `v` does: every volume on the drive when it is ejected.
/// What a volume is in the Mac's Locations section (MAC-D3), in the order listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Location {
    /// The startup disk and other internal disks (Finder's "Hard disks").
    Disk,
    External,
    Image,
    Server,
}

fn location_kind(v: &Volume) -> Location {
    match v.kind {
        VolumeKind::Network => Location::Server,
        _ if v.image => Location::Image,
        VolumeKind::Local if v.removable || v.can_eject => Location::External,
        _ => Location::Disk,
    }
}

fn going_with(v: &Volume, cx: &gpui::App) -> Vec<PathBuf> {
    let mut mounts: Vec<PathBuf> = v.mount_point.iter().cloned().collect();
    if v.can_eject && v.drive.is_some() {
        let others = crate::volumes::list(cx).into_iter();
        mounts.extend(
            others
                .filter(|other| other.drive == v.drive && other.mount_point != v.mount_point)
                .filter_map(|other| other.mount_point),
        );
    }
    mounts
}

#[cfg(unix)]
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

/// For a drive that is listed only to say so.
pub(super) const CANT_BE_READ: &str = if cfg!(windows) {
    "Windows can't read it"
} else {
    "Can't be read on a Mac"
};

/// A volume's icon: a lock while it is locked, a globe for a server, else its kind (MAC-E3).
pub(super) fn volume_glyph(v: &Volume) -> &'static str {
    if v.locked {
        "lock"
    } else if v.kind == VolumeKind::Network {
        "globe"
    } else {
        v.media.glyph()
    }
}

/// The drive's own icon (MAC-E3), where it has one (`.VolumeIcon.icns`), as macOS draws it.
#[cfg(target_os = "macos")]
pub(super) fn own_icon(v: &Volume, cx: &gpui::App) -> Option<std::sync::Arc<gpui::Image>> {
    let at = v.mount_point.as_ref()?;
    if !crate::volumes::has_own_icon(at) {
        return None;
    }
    let entry = xx_core::Entry::new(at.clone(), true, 0, None);
    crate::system_icons::get(&entry, crate::theme::sidebar_icons().0, false, false, cx)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn own_icon(_: &Volume, _: &gpui::App) -> Option<std::sync::Arc<gpui::Image>> {
    None
}

/// A word to tell `v` from a listed volume of the same name (MAC-E3): its kind, else its size,
/// else its disk's name. `None` when its name is its own.
pub(super) fn tell_apart(v: &Volume, all: &[Volume]) -> Option<String> {
    let twins: Vec<&Volume> = (all.iter())
        .filter(|other| other.label == v.label && other.id != v.id)
        .collect();
    if twins.is_empty() {
        return None;
    }
    if v.kind != VolumeKind::Network && twins.iter().all(|other| other.media != v.media) {
        return Some(v.media.label().to_owned());
    }
    let total = |v: &Volume| v.usage.map(|(_, total)| format_size(total));
    if let Some(size) = total(v)
        && twins
            .iter()
            .all(|other| total(other).as_ref() != Some(&size))
    {
        return Some(size);
    }
    let disk = (v.block.as_deref().or(Some(v.source.as_str())))
        .and_then(|block| block.rsplit('/').next())
        .filter(|name| !name.is_empty())?;
    Some(disk.to_owned())
}

/// "412 GB free of 2 TB · ext4" for the sidebar's tooltip (UI-26); "Not mounted · ext4"
/// before it is mounted; just the filesystem when the size isn't known.
fn volume_tip(v: &Volume) -> Option<String> {
    let tip = volume_tip_without_kind(v);
    if v.kind != VolumeKind::Local || v.media == xx_sys::mounts::Media::Disk {
        return tip;
    }
    let kind = v.media.label();
    Some(match tip {
        Some(tip) => format!("{kind} · {tip}"),
        None => kind.to_owned(),
    })
}

fn volume_tip_without_kind(v: &Volume) -> Option<String> {
    let fs = match v.fs_type.as_str() {
        "" => None,
        "vfat" => Some("FAT32"),
        "exfat" => Some("exFAT"),
        "ntfs" | "ntfs3" | "fuseblk" => Some("NTFS"),
        "apfs" => Some("APFS"),
        "hfs" => Some("Mac OS Extended"),
        "nfs" | "nfs4" => Some("NFS"),
        "cifs" | "smb3" | "smbfs" => Some("SMB"),
        "fuse.sshfs" => Some("SFTP"),
        "linux" => Some("Linux"),
        "crypto_LUKS" => Some("LUKS"),
        "LVM2_member" => Some("LVM"),
        other => Some(other),
    };
    let space = match (v.mount_point.is_some(), v.usage) {
        (false, _) if xx_sys::drives::unreadable(v).is_some() => Some(CANT_BE_READ.to_owned()),
        (false, _) if v.locked => Some("Locked".to_owned()),
        (false, _) => Some("Not mounted".to_owned()),
        (true, Some((avail, total))) => Some(format!(
            "{} free of {}",
            format_size(avail),
            format_size(total)
        )),
        (true, None) => None,
    };
    match (space, fs) {
        (Some(space), Some(fs)) => Some(format!("{space} · {fs}")),
        (Some(space), None) => Some(space),
        (None, fs) => fs.map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_says_what_kind_it_is_and_twins_are_told_apart() {
        use xx_sys::mounts::Media;
        let mut stick = pool_row(true);
        stick.media = Media::Stick;
        stick.fs_type = "exfat".into();
        stick.mount_point = Some("/Volumes/Untitled".into());
        assert_eq!(volume_glyph(&stick), "usb-stick");
        assert_eq!(
            super::volume_tip(&stick).as_deref(),
            Some("USB stick · exFAT")
        );
        stick.locked = true;
        assert_eq!(volume_glyph(&stick), "lock");
        stick.locked = false;

        let card = Volume {
            id: "card".into(),
            media: Media::Card,
            read_only: false,
            block: Some("disk5s1".into()),
            ..stick.clone()
        };
        let other = Volume {
            id: "other".into(),
            label: "Photos".into(),
            ..stick.clone()
        };
        let all = vec![stick.clone(), card.clone(), other.clone()];
        assert_eq!(tell_apart(&other, &all), None);
        assert_eq!(tell_apart(&stick, &all).as_deref(), Some("USB stick"));
        assert_eq!(tell_apart(&card, &all).as_deref(), Some("SD card"));

        // Two sticks: by size, else by disk.
        let mut small = Volume {
            id: "small".into(),
            block: Some("disk4s1".into()),
            usage: Some((1, 16_000_000_000)),
            ..stick.clone()
        };
        let mut big = Volume {
            id: "big".into(),
            block: Some("disk6s1".into()),
            usage: Some((1, 64_000_000_000)),
            ..stick.clone()
        };
        let pair = vec![small.clone(), big.clone()];
        assert_eq!(tell_apart(&small, &pair), Some(format_size(16_000_000_000)));
        big.usage = small.usage;
        small.usage = None;
        let pair = vec![small.clone(), big.clone()];
        assert_eq!(tell_apart(&small, &pair).as_deref(), Some("disk4s1"));
        assert_eq!(tell_apart(&big, &pair), Some(format_size(16_000_000_000)));
    }

    #[test]
    fn volume_tips_give_the_numbers_and_the_filesystem() {
        let mut v = pool_row(true);
        v.fs_type = "ext4".into();
        v.mount_point = Some("/data".into());
        v.usage = Some((412_000_000_000, 2_000_000_000_000));
        let numbers = format!(
            "{} free of {} · ext4",
            format_size(412_000_000_000),
            format_size(2_000_000_000_000)
        );
        assert_eq!(super::volume_tip(&v), Some(numbers));
        v.fs_type = "fuseblk".into();
        v.usage = None;
        assert_eq!(super::volume_tip(&v).as_deref(), Some("NTFS"));
        v.mount_point = None;
        let without = if cfg!(windows) {
            "Windows can't read it · NTFS"
        } else {
            "Not mounted · NTFS"
        };
        assert_eq!(super::volume_tip(&v).as_deref(), Some(without));
        v.fs_type.clear();
        v.locked = true;
        assert_eq!(super::volume_tip(&v).as_deref(), Some("Locked"));
    }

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
            drive: None,
            image: false,
            media: xx_sys::mounts::Media::Disk,
            read_only: false,
            uuid: None,
            pool: Some(xx_sys::zfs::Pool {
                name: "usb".into(),
                guid: "7401".into(),
                imported,
            }),
        }
    }

    /// Ejecting a drive takes every volume on it; unmounting a partition takes only that one.
    #[gpui::test]
    fn ejecting_leaves_every_volume_on_the_drive(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mounts = ["PHOTOS", "Backup", "Other"].map(|name| dir.path().join(name));
        for mount in &mounts {
            std::fs::create_dir(mount).unwrap();
        }
        let volume = |i: usize, drive: &str| Volume {
            id: mounts[i].display().to_string(),
            mount_point: Some(mounts[i].clone()),
            block: None,
            can_unmount: true,
            drive: Some(drive.into()),
            image: false,
            media: xx_sys::mounts::Media::Disk,
            read_only: false,
            uuid: None,
            pool: None,
            ..pool_row(false)
        };
        let stick = volume(0, "usb1");
        cx.update(|cx| {
            cx.set_global(crate::volumes::Volumes {
                list: vec![stick.clone(), volume(1, "usb1"), volume(2, "usb2")],
                ..Default::default()
            });
            assert_eq!(going_with(&stick, cx), mounts[..2]);
            let unmount = Volume {
                can_eject: false,
                ..stick
            };
            assert_eq!(going_with(&unmount, cx), mounts[..1]);
        });
    }

    /// A pool row offers Eject; opening one that is imported with nothing mounted explains
    /// instead of running zpool (importing it again would fail).
    #[cfg(unix)]
    #[gpui::test]
    fn pool_rows_eject_and_explain(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
            cx.set_global(crate::volumes::Volumes {
                list: vec![pool_row(true)],
                ..Default::default()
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

    #[cfg(windows)]
    #[gpui::test]
    fn a_letterless_zfs_disk_explains_why_it_cannot_be_opened(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = xx_core::paths::canonicalize(dir.path()).unwrap();
        let disk = Volume {
            id: "fixture-zfs".into(),
            label: "ZFS partition".into(),
            source: String::new(),
            block: None,
            can_eject: false,
            removable: false,
            image: true,
            media: xx_sys::mounts::Media::Image,
            read_only: true,
            pool: None,
            ..pool_row(false)
        };
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
            cx.set_global(crate::volumes::Volumes {
                list: vec![disk.clone()],
                ..Default::default()
            });
        });
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path.clone(), cx));
        visual.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                assert!(!xx_sys::drives::can_format_in_windows(&disk));
                shell.open_volume(disk, window, cx);
                assert_eq!(shell.location, path);
                let message = shell.notice.as_deref().unwrap();
                assert!(message.contains("partition type used by ZFS"));
                assert!(message.contains("did not mount or change it"));
            });
        });
    }

    /// Share backlog N8: GVfs shares offer Disconnect, fstab `user` shares Unmount, and other
    /// kernel shares (only root may unmount them) nothing.
    #[gpui::test]
    fn shares_offer_disconnect_or_unmount(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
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
            drive: None,
            image: false,
            media: xx_sys::mounts::Media::Disk,
            read_only: false,
            uuid: None,
            pool: None,
        };
        let path = dir.path().to_path_buf();
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path, cx));
        visual.update(|_, cx| {
            shell.update(cx, |s, cx| {
                assert_eq!(s.removal_label(&gvfs, cx), Some("Disconnect"));
                let own = crate::words::on_windows("Disconnect", "Unmount");
                assert_eq!(s.removal_label(&kernel(true), cx), Some(own));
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
                crate::theme::ThemeChoice::Dark,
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
            image: false,
            media: xx_sys::mounts::Media::Disk,
            read_only: false,
            uuid: None,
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

    /// MAC-D3: Locations lists disks (the startup disk first), external disks, images, then
    /// servers.
    #[test]
    fn locations_go_in_finders_order() {
        let volume = |label: &str, kind, removable, image| Volume {
            label: label.into(),
            kind,
            removable,
            can_eject: removable,
            image,
            media: xx_sys::mounts::Media::Disk,
            read_only: false,
            uuid: None,
            pool: None,
            ..pool_row(false)
        };
        let mut list = [
            volume("share", VolumeKind::Network, false, false),
            volume("D2 Test", VolumeKind::Local, true, true),
            volume("Stick", VolumeKind::Local, true, false),
            volume("Data", VolumeKind::Local, false, false),
            volume("Macintosh HD", VolumeKind::Root, false, false),
        ];
        list.sort_by_key(|v| (location_kind(v), v.kind != VolumeKind::Root));
        let order: Vec<&str> = list.iter().map(|v| v.label.as_str()).collect();
        assert_eq!(order, ["Macintosh HD", "Data", "Stick", "D2 Test", "share"]);
        assert_eq!(location_kind(&list[3]), Location::Image);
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
