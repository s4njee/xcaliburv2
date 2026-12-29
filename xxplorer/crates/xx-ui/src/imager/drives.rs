//! The drives an image may go to, read off the UI thread: for the Flash view, and as a short
//! list the item menu's Flash to ▸ can show at once.

use std::path::PathBuf;

use gpui::{App, Global};
use xx_image::Image;
use xx_image::targets::{Refusal, Snapshot, Target};

/// A drive as the view and the confirmation show it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Listed {
    pub target: Target,
    pub parts: Vec<Content>,
}

/// A partition or volume on it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Content {
    pub label: String,
    pub size: u64,
    /// The part in use, when it is mounted.
    pub used: Option<f32>,
}

impl Listed {
    pub fn bus(&self) -> &'static str {
        match self.target.drive.bus.as_str() {
            "usb" => "USB",
            "mmc" | "sdio" => "SD card",
            "loop" => "disk image",
            _ => "removable",
        }
    }

    /// "Photos (28 GB, 61% used) · EFI (200 MB)".
    pub fn contents(&self) -> String {
        if self.parts.is_empty() {
            return "Nothing on it that can be read here".into();
        }
        self.parts
            .iter()
            .map(|part| {
                let used = part.used_text().map(|u| format!(", {u}"));
                format!(
                    "{} ({}{})",
                    part.label,
                    xx_core::format_size(part.size),
                    used.unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

impl Content {
    pub fn used_text(&self) -> Option<String> {
        self.used.map(|used| format!("{:.0}% used", used * 100.))
    }
}

/// What the drives are, and why others that a person may be looking for aren't among them.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Found {
    pub drives: Vec<Listed>,
    pub notes: Vec<String>,
}

pub(super) fn find(snapshot: &Snapshot, image: Option<&Image>) -> Found {
    let (targets, refused) = xx_sys::imager::drives_for(snapshot, image);
    let drives = targets
        .into_iter()
        .map(|target| {
            let parts = (target.parts.iter())
                // An APFS container's partition: its volumes are listed instead.
                .filter(|part| !(part.label.is_empty() && part.fs_type.to_lowercase() == "apfs"))
                .map(|part| Content {
                    label: match part.label.as_str() {
                        "" if part.fs_type.is_empty() => "Untitled".into(),
                        "" => part.fs_type.clone(),
                        label => label.to_owned(),
                    },
                    size: part.size,
                    used: (part.mount_point.as_deref())
                        .and_then(|at| xx_core::fs::free_space(at).ok())
                        .filter(|(_, total)| *total > 0)
                        .map(|(free, total)| (1. - free as f32 / total as f32).clamp(0., 1.)),
                })
                .collect();
            Listed { target, parts }
        })
        .collect();
    let notes = refused
        .iter()
        .filter_map(|(device, why)| {
            let why = match why {
                Refusal::TooSmall { have, .. } => {
                    format!("is too small ({})", xx_core::format_size(*have))
                }
                Refusal::HoldsImage => "holds the image itself".into(),
                Refusal::TimeMachine => "holds Time Machine backups".into(),
                _ => return None,
            };
            Some(format!("{} {why}.", drive_name(snapshot, device)))
        })
        .collect();
    Found { drives, notes }
}

fn drive_name(snapshot: &Snapshot, device: &std::path::Path) -> String {
    snapshot
        .blocks
        .iter()
        .find(|b| b.device == device)
        .and_then(|b| b.drive.as_ref())
        .and_then(|object| snapshot.drives.iter().find(|d| &d.object == object))
        .map(|d| format!("{} {}", d.vendor.trim(), d.model.trim()))
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| device.display().to_string())
}

/// Every disk's name and mount, cheap enough to ask for often: the full read, which runs
/// `diskutil` several times, waits until this changes.
pub(super) fn fingerprint() -> Vec<(String, Option<PathBuf>)> {
    #[cfg(target_os = "macos")]
    return xx_sys::drives::disks()
        .into_iter()
        .map(|disk| (disk.id, disk.mount_point))
        .collect();
    #[cfg(windows)]
    return xx_sys::imager::windows::fingerprint()
        .into_iter()
        .map(|disk| (disk, None))
        .collect();
    #[cfg(target_os = "linux")]
    return std::fs::read_dir("/sys/block")
        .into_iter()
        .flatten()
        .flatten()
        .map(|disk| {
            // The size changes when a card goes into a reader that stays plugged in.
            let size = std::fs::read_to_string(disk.path().join("size")).unwrap_or_default();
            let name = disk.file_name();
            (format!("{} {}", name.to_string_lossy(), size.trim()), None)
        })
        .collect();
}

/// The drives for the item menu: each whole disk's object, and "SanDisk Ultra · 32 GB".
#[derive(Default)]
struct Menu {
    drives: Vec<(String, String)>,
    seen: Vec<(String, Option<PathBuf>)>,
}
impl Global for Menu {}

pub(crate) fn menu(cx: &App) -> Vec<(String, String)> {
    cx.try_global::<Menu>()
        .map(|menu| menu.drives.clone())
        .unwrap_or_default()
}

/// Keep the menu's list, from the volume watcher's changes.
pub(crate) fn init(cx: &mut App) {
    if !xx_sys::imager::available() {
        return;
    }
    cx.set_global(Menu::default());
    refresh(cx);
    cx.observe_global::<crate::volumes::Volumes>(refresh)
        .detach();
}

fn refresh(cx: &mut App) {
    let seen = cx.global::<Menu>().seen.clone();
    let read = cx.background_executor().spawn(async move {
        let now = fingerprint();
        if now == seen {
            return None;
        }
        let snapshot = xx_sys::imager::read_snapshot().ok()?;
        let drives = xx_sys::imager::drives_for(&snapshot, None)
            .0
            .iter()
            .map(|t| {
                (
                    t.block.object.clone(),
                    format!("{} · {}", t.name(), xx_core::format_size(t.block.size)),
                )
            })
            .collect();
        Some(Menu { drives, seen: now })
    });
    cx.spawn(async move |cx| {
        if let Some(menu) = read.await {
            cx.update(|cx| cx.set_global(menu));
        }
    })
    .detach();
}
