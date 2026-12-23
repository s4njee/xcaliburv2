//! When a device is plugged in (Mac backlog MAC-E8, backlog V23): do nothing, open it, or
//! start Import Photos…, as chosen for that device in its sidebar menu or in Settings. Nothing
//! happens for a device without a choice, and nothing for what was plugged in before the app
//! started.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Global};
use xx_core::plugged::{Device, OnPlug, Plugged};
use xx_sys::mounts::{Volume, VolumeKind};

/// How long a device that arrived unmounted may take to be mounted and still count as just
/// plugged in: macOS and Plasma mount it a moment later.
const MOUNT_WAIT: Duration = Duration::from_secs(30);

struct State {
    choices: Plugged,
    arrivals: Arrivals,
}

impl Global for State {}

/// Which devices are new, from one volume list to the next.
#[derive(Default)]
pub(crate) struct Arrivals {
    /// The devices in the last list; None before the first, whose devices were already there.
    seen: Option<HashSet<String>>,
    /// Arrived, not yet mounted.
    waiting: HashMap<String, Instant>,
}

/// A device with a UUID that can be plugged in: a drive that can be ejected, not a disk image
/// (which Finder and Dolphin open as they attach it) or the computer's own disk. Not while it
/// is locked: an encrypted drive's container has a UUID of its own, and the volume inside,
/// once unlocked, is the one that arrives.
pub(crate) fn device_id(v: &Volume) -> Option<&str> {
    let pluggable = v.kind == VolumeKind::Local
        && (v.removable || v.can_eject)
        && !v.image
        && !v.locked
        && v.pool.is_none();
    v.uuid.as_deref().filter(|_| pluggable)
}

impl Arrivals {
    /// The devices plugged in since the last list and now mounted.
    pub(crate) fn update(&mut self, list: &[Volume], now: Instant) -> Vec<Volume> {
        let ids: HashSet<String> = list
            .iter()
            .filter_map(device_id)
            .map(str::to_owned)
            .collect();
        let Some(seen) = self.seen.replace(ids.clone()) else {
            return Vec::new();
        };
        for id in ids.difference(&seen) {
            self.waiting.insert(id.clone(), now);
        }
        self.waiting
            .retain(|id, since| ids.contains(id) && now.duration_since(*since) < MOUNT_WAIT);
        let mut ready = Vec::new();
        for v in list {
            if let Some(id) = device_id(v)
                && v.mount_point.is_some()
                && self.waiting.remove(id).is_some()
            {
                ready.push(v.clone());
            }
        }
        ready
    }
}

fn file() -> std::path::PathBuf {
    crate::settings::config_file().with_file_name("devices.toml")
}

pub fn init(cx: &mut App) {
    cx.set_global(State {
        choices: Plugged::load(file()),
        arrivals: Arrivals::default(),
    });
}

/// What happens when the device `v` is on is plugged in; None for one that can't have a choice.
pub(crate) fn choice(v: &Volume, cx: &App) -> Option<OnPlug> {
    let id = device_id(v)?;
    Some(cx.try_global::<State>()?.choices.get(id))
}

/// The devices with a choice, for Settings.
pub(crate) fn devices(cx: &App) -> Vec<Device> {
    cx.try_global::<State>()
        .map(|state| state.choices.devices().to_vec())
        .unwrap_or_default()
}

/// Choose for the device `id` (named `name`) and save it in the background.
pub(crate) fn choose(id: &str, name: &str, plugged: OnPlug, cx: &mut App) {
    let Some(state) = cx.try_global::<State>() else {
        return;
    };
    let mut choices = state.choices.clone();
    if !choices.set(id, name, plugged) {
        return;
    }
    cx.global_mut::<State>().choices = choices.clone();
    cx.background_spawn(async move {
        if let Err(e) = choices.save() {
            tracing::warn!("saving {}: {e}", choices.file().display());
        }
    })
    .detach();
    cx.refresh_windows();
}

/// The volume list changed: act on the devices just plugged in.
pub(crate) fn volumes_changed(list: &[Volume], cx: &mut App) {
    if !cx.has_global::<State>() {
        return;
    }
    let arrived = (cx.global_mut::<State>().arrivals).update(list, Instant::now());
    for volume in arrived {
        let Some(plugged) = choice(&volume, cx) else {
            continue;
        };
        let import = match plugged {
            OnPlug::Nothing => continue,
            OnPlug::Open => false,
            // A card without photos this time is only opened.
            OnPlug::Import => crate::shell::photo_import::has_photos(&volume),
        };
        tracing::info!(
            "{} was plugged in: {}",
            volume.label,
            if import { "importing" } else { "opening" }
        );
        match crate::frontmost_workspace(cx) {
            Some(window) => {
                let _ = window.update(cx, |workspace, window, cx| {
                    workspace.open_plugged(volume, import, window, cx)
                });
            }
            None => {
                let Some(at) = volume.mount_point.clone() else {
                    continue;
                };
                match crate::open_window(at, cx) {
                    Ok(window) if import => {
                        let _ = window.update(cx, |workspace, window, cx| {
                            workspace.open_plugged(volume, true, window, cx)
                        });
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("opening a window for a plugged device: {e}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn stick(uuid: &str, mounted: bool) -> Volume {
        Volume {
            id: format!("/dev/{uuid}"),
            label: uuid.into(),
            kind: VolumeKind::Local,
            mount_point: mounted.then(|| PathBuf::from(format!("/media/{uuid}"))),
            fs_type: "exfat".into(),
            source: String::new(),
            usage: None,
            block: None,
            removable: true,
            can_unmount: true,
            can_eject: true,
            locked: false,
            drive: None,
            image: false,
            media: xx_sys::mounts::Media::Stick,
            read_only: false,
            uuid: Some(uuid.into()),
            pool: None,
        }
    }

    fn labels(volumes: Vec<Volume>) -> Vec<String> {
        volumes.into_iter().map(|v| v.label).collect()
    }

    #[test]
    fn only_devices_plugged_in_while_running_count_once_mounted() {
        let mut arrivals = Arrivals::default();
        let t = Instant::now();
        // What was there at start-up is left alone.
        assert!(arrivals.update(&[stick("OLD", true)], t).is_empty());
        // A new stick, mounted a moment later: once, when it is mounted.
        let list = [stick("OLD", true), stick("NEW", false)];
        assert!(arrivals.update(&list, t).is_empty());
        let list = [stick("OLD", true), stick("NEW", true)];
        assert_eq!(labels(arrivals.update(&list, t)), ["NEW"]);
        assert!(arrivals.update(&list, t).is_empty(), "not twice");
        // Unplugged and plugged in again: again.
        assert!(arrivals.update(&[stick("OLD", true)], t).is_empty());
        assert_eq!(
            labels(arrivals.update(&[stick("OLD", true), stick("NEW", true)], t)),
            ["NEW"]
        );
        // Mounted too late: by hand, later, it doesn't open by itself.
        let late = t + MOUNT_WAIT;
        assert!(
            arrivals
                .update(&[stick("NEW", true), stick("SLOW", false)], t)
                .is_empty()
        );
        assert!(
            arrivals
                .update(&[stick("NEW", true), stick("SLOW", true)], late)
                .is_empty()
        );
    }

    #[test]
    fn images_internal_disks_and_unnamed_filesystems_never_count() {
        let mut image = stick("IMG", true);
        image.image = true;
        let mut internal = stick("SSD", true);
        (internal.removable, internal.can_eject) = (false, false);
        let mut no_uuid = stick("ANON", true);
        no_uuid.uuid = None;
        let mut locked = stick("LUKS", false);
        locked.locked = true;
        for v in [&image, &internal, &no_uuid, &locked] {
            assert_eq!(device_id(v), None, "{}", v.label);
        }
        let mut arrivals = Arrivals::default();
        let t = Instant::now();
        arrivals.update(&[], t);
        assert!(
            arrivals
                .update(&[image, internal, no_uuid, locked], t)
                .is_empty()
        );
    }
}
