//! Volumes for the sidebar (plan §6.7): mounted filesystems from mountinfo merged with udisks2,
//! watched on a background thread. The UI thread never calls `statvfs` or D-Bus here, so a
//! hung network mount or a slow udisks2 can't freeze a window.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{App, Global};
use xx_sys::mounts::{Volume, VolumeKind};

#[derive(Default)]
pub struct Volumes {
    pub list: Vec<Volume>,
}
impl Global for Volumes {}

/// How often to re-read udisks2 (drives plugged in but not mounted don't touch mountinfo)
/// and refresh free space.
const REFRESH: Duration = Duration::from_secs(3);

fn scan(udisks: Option<&xx_sys::udisks::UDisks>) -> Vec<Volume> {
    let mut list = xx_sys::mounts::current_volumes();
    if let Some(u) = udisks
        && let Ok(s) = u.snapshot()
    {
        list = xx_sys::udisks::merge(list, &s);
        list = xx_sys::zfs::merge_pools(list, &s, &xx_sys::zfs::imported_members(&s));
    }
    for v in &mut list {
        // Free space for local volumes only: statvfs on a dead network server can hang.
        if v.kind != VolumeKind::Network
            && let Some(m) = &v.mount_point
        {
            v.usage = xx_core::fs::free_space(m).ok();
        }
    }
    list
}

pub fn init(cx: &mut App) {
    cx.set_global(Volumes {
        list: vec![Volume {
            id: "/".into(),
            label: "Root".into(),
            kind: VolumeKind::Root,
            mount_point: Some(PathBuf::from("/")),
            fs_type: String::new(),
            source: String::new(),
            usage: None,
            block: None,
            removable: false,
            can_unmount: false,
            can_eject: false,
            locked: false,
            pool: None,
        }],
    });
    let (tx, rx) = async_channel::unbounded::<Vec<Volume>>();
    let spawned = std::thread::Builder::new()
        .name("xxplorer-volumes".into())
        .spawn(move || {
            let udisks = xx_sys::udisks::UDisks::system()
                .map_err(|e| tracing::info!("udisks2 unavailable: {e}"))
                .ok();
            let mut last: Option<Vec<Volume>> = None;
            loop {
                let started = Instant::now();
                let list = scan(udisks.as_ref());
                if last.as_ref() != Some(&list) {
                    if tx.send_blocking(list.clone()).is_err() {
                        return;
                    }
                    last = Some(list);
                }
                let left = REFRESH.saturating_sub(started.elapsed());
                xx_sys::mounts::wait_for_change(left);
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("volume watcher not started: {e}");
        return;
    }
    cx.spawn(async move |cx| {
        while let Ok(list) = rx.recv().await {
            cx.update(|cx| {
                cx.set_global(Volumes { list });
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

pub fn list(cx: &App) -> Vec<Volume> {
    cx.try_global::<Volumes>()
        .map(|v| v.list.clone())
        .unwrap_or_default()
}

/// The volume holding `path` (longest mount point that contains it).
pub fn containing<'a>(volumes: &'a [Volume], path: &std::path::Path) -> Option<&'a Volume> {
    volumes
        .iter()
        .filter(|v| v.mount_point.as_ref().is_some_and(|m| path.starts_with(m)))
        .max_by_key(|v| v.mount_point.as_ref().map_or(0, |m| m.as_os_str().len()))
}
