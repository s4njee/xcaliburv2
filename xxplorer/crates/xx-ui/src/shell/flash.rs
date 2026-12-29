//! Where the Flash view opens from (plan-imager.md §8): an image's Flash to ▸, a drive's menu in
//! the sidebar, My Computer's menu, and an image dropped on a drive's card.

use std::path::{Path, PathBuf};

use gpui::{AppContext as _, Context, Window};
use mkit::context_menu::MenuItem;
use xx_sys::mounts::Volume;

use super::{PaneEvent, Shell};
use crate::imager::Start;

/// Whether an image can go to this volume's drive, as far as the sidebar knows. The view
/// decides, from every rule of plan-imager.md §4.1.
pub(super) fn takes_images(volume: &Volume) -> bool {
    xx_sys::imager::available()
        && volume.block.is_some()
        && (volume.removable || volume.can_eject)
        && volume.pool.is_none()
        && (!volume.image || xx_sys::imager::allowed_loop_folder().is_some())
}

/// The one disk image among `paths`, by its name.
pub(super) fn image_in(paths: &[PathBuf]) -> Option<&Path> {
    let [path] = paths else { return None };
    let name = path.file_name()?.to_str()?;
    xx_image::is_image_name(name).then_some(path)
}

impl Shell {
    /// Mount, for one disk image on Linux (V9). A Mac's double-click does it.
    pub(super) fn mount_menu(&self, targets: &[PathBuf]) -> Option<MenuItem> {
        let [image] = targets else { return None };
        (cfg!(target_os = "linux")
            && !self.is_trash()
            && xx_sys::images::is_raw_image(image)
            && image.is_file())
        .then(|| MenuItem::new("mount-image", "Mount").icon("icons/disc.svg"))
    }

    /// Flash to ▸, for one disk image that is a local file.
    pub(super) fn flash_menu(&self, targets: &[PathBuf], cx: &Context<Self>) -> Option<MenuItem> {
        if !xx_sys::imager::available() || !self.attached || self.is_trash() {
            return None;
        }
        let image = image_in(targets)?;
        if image.is_dir() {
            return None;
        }
        let drives = crate::imager::menu(cx);
        let mut items: Vec<MenuItem> = drives
            .iter()
            .map(|(id, name)| {
                MenuItem::new(format!("flash-to:{id}"), name.clone()).icon("icons/usb-stick.svg")
            })
            .collect();
        if items.is_empty() {
            items.push(MenuItem::new("flash-none", "No USB drive plugged in").disabled(true));
        }
        items.push(MenuItem::separator());
        items.push(MenuItem::new("flash-to:", "Choose drive…"));
        Some(
            MenuItem::new("flash-to", "Flash to")
                .icon("icons/usb-stick.svg")
                .submenu(items),
        )
    }

    /// Create Image…: ask where, then save all of `volume`'s drive there (IMG-I5).
    pub(super) fn save_drive(
        &mut self,
        volume: &Volume,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(block) = volume.block.clone() else {
            return;
        };
        let on_drive = |folder: &Path| {
            (volume.mount_point.as_ref()).is_some_and(|mount| folder.starts_with(mount))
        };
        let folder = match self.location.is_dir() && !on_drive(&self.location) {
            true => self.location.clone(),
            false => xx_desktop::xdg::home(),
        };
        let name = crate::imager::save::suggested(&volume.label);
        let find = cx.background_spawn(async move { crate::imager::save::drive_of(&block) });
        cx.spawn_in(window, async move |this, cx| {
            let drive = match find.await {
                Ok(drive) => drive,
                Err(why) => {
                    let _ = this.update(cx, |this, cx| this.status_notice(why, cx));
                    return;
                }
            };
            let Ok(pick) = cx.update(|_, cx| cx.prompt_for_new_path(&folder, Some(&name))) else {
                return;
            };
            let output = match pick.await {
                Ok(Ok(Some(output))) => output,
                Ok(Err(why)) => {
                    let _ = this.update(cx, |this, cx| this.status_notice(why.to_string(), cx));
                    return;
                }
                _ => return,
            };
            let _ = this.update(cx, |this, cx| {
                let device = std::slice::from_ref(&drive.block.device);
                if crate::operations::running_on(device, cx) > 0 {
                    this.status_notice("Another job is using this drive".into(), cx);
                    return;
                }
                let request = crate::imager::save::SaveRequest { drive, output };
                crate::operations::enqueue_save_drive(request, cx);
            });
        })
        .detach();
    }

    pub(super) fn drop_image(
        &mut self,
        volume: &Volume,
        paths: &[PathBuf],
        cx: &mut Context<Self>,
    ) {
        match image_in(paths) {
            Some(image) => self.flash_volume(volume, Some(image.to_owned()), cx),
            None => self.status_notice(
                "Drop one disk image here to flash it, or open the drive to copy files".into(),
                cx,
            ),
        }
    }

    /// Open the Flash view on `volume`'s drive, with `image` when one was dropped on it.
    pub(super) fn flash_volume(
        &mut self,
        volume: &Volume,
        image: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(PaneEvent::Flash(Start {
            image,
            drive: volume.block.as_deref().map(xx_sys::imager::block_name),
        }));
    }
}
