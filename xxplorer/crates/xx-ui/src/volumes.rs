//! Volumes for the sidebar (plan §6.7): mounted filesystems from mountinfo merged with udisks2,
//! watched on a background thread. The UI thread never calls `statvfs` or D-Bus here, so a
//! hung network mount or a slow udisks2 can't freeze a window.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{App, AppContext, Global, Task};
use xx_sys::cloud::CloudPlace;
use xx_sys::mounts::{Volume, VolumeKind};

#[derive(Default)]
pub struct Volumes {
    pub list: Vec<Volume>,
    /// S32: what the sidebar lists only when Settings asks: system mounts (they have a mount
    /// point) and empty drives (they have none). Never in `list`, so a path is never said to
    /// be on `/home` rather than on the root disk.
    pub more: Vec<Volume>,
}
impl Global for Volumes {}

/// iCloud Drive and the other cloud folders, for the sidebar (MAC-C4).
#[derive(Default)]
pub struct CloudPlaces(pub Vec<CloudPlace>);
impl Global for CloudPlaces {}

/// The folders of apps in iCloud Drive, read only while the sidebar lists them, because macOS
/// asks the user's permission for it.
#[derive(Default)]
struct CloudApps(Vec<CloudPlace>);
impl Global for CloudApps {}

/// The providers' own icons, as files.
#[derive(Default)]
struct CloudIcons(HashMap<PathBuf, PathBuf>);
impl Global for CloudIcons {}

/// How often to re-read udisks2 (drives plugged in but not mounted don't touch mountinfo)
/// and refresh free space.
/// The Mac says when a drive comes or goes, so there only free space waits for it.
const REFRESH: Duration = Duration::from_secs(if cfg!(target_os = "macos") { 10 } else { 3 });

/// The volumes, then [`Volumes::more`].
fn scan(
    #[cfg(target_os = "linux")] udisks: Option<&xx_sys::udisks::UDisks>,
) -> (Vec<Volume>, Vec<Volume>) {
    let mut list = xx_sys::mounts::current_volumes();
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut more = Vec::new();
    #[cfg(target_os = "linux")]
    if let Some(u) = udisks
        && let Ok(s) = u.snapshot()
    {
        list = xx_sys::udisks::merge(list, &s);
        list = xx_sys::zfs::merge_pools(list, &s, &xx_sys::zfs::imported_members(&s));
        more.extend(xx_sys::udisks::empty_drives(&s));
    }
    #[cfg(target_os = "linux")]
    more.extend(xx_sys::mounts::current_system_mounts(&list));
    for v in list.iter_mut().chain(more.iter_mut()) {
        // Free space for local volumes only: statvfs on a dead network server can hang.
        if v.kind != VolumeKind::Network
            && let Some(m) = &v.mount_point
        {
            v.usage = xx_core::fs::free_space(m).ok();
        }
    }
    (list, more)
}

/// The computer's name (MAC-D3): the Mac's, as Finder shows it, once read; "My Computer" until
/// then and on Linux.
pub fn computer_label() -> String {
    COMPUTER_NAME
        .get()
        .cloned()
        .unwrap_or_else(|| "My Computer".into())
}

static COMPUTER_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// MAC-D10: the backups on connected Time Machine disks, and the data volume's name (the
/// folder its files are under in a backup). Read again whenever the volumes change.
#[cfg(target_os = "macos")]
static TIME_MACHINE: std::sync::Mutex<(Vec<xx_sys::timemachine::Backup>, String)> =
    std::sync::Mutex::new((Vec::new(), String::new()));

#[cfg(target_os = "macos")]
pub fn time_machine() -> (Vec<xx_sys::timemachine::Backup>, String) {
    TIME_MACHINE.lock().map(|t| t.clone()).unwrap_or_default()
}

/// The system's own disk, for before the disks have been looked at.
pub(crate) fn first() -> Volumes {
    #[cfg(unix)]
    let root = String::from("/");
    #[cfg(windows)]
    let root = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()) + r"\";
    Volumes {
        list: vec![Volume {
            id: root.clone(),
            label: "Root".into(),
            kind: VolumeKind::Root,
            mount_point: Some(PathBuf::from(root)),
            fs_type: String::new(),
            source: String::new(),
            usage: None,
            block: None,
            removable: false,
            can_unmount: false,
            can_eject: false,
            locked: false,
            drive: None,
            image: false,
            media: xx_sys::mounts::Media::Disk,
            read_only: false,
            uuid: None,
            pool: None,
        }],
        more: Vec::new(),
    }
}

pub fn init(cx: &mut App) {
    // Read before the first volume list arrives, which draws the sidebar again.
    #[cfg(target_os = "macos")]
    std::thread::spawn(|| {
        if let Some(name) = xx_sys::drives::computer_name() {
            let _ = COMPUTER_NAME.set(name);
        }
    });
    cx.set_global(first());
    let (tx, rx) = async_channel::unbounded::<((Vec<Volume>, Vec<Volume>), Vec<CloudPlace>)>();
    let spawned = std::thread::Builder::new()
        .name("xxplorer-volumes".into())
        .spawn(move || {
            #[cfg(target_os = "linux")]
            let udisks = xx_sys::udisks::UDisks::system()
                .map_err(|e| tracing::info!("udisks2 unavailable: {e}"))
                .ok();
            let home = xx_desktop::xdg::home();
            let mut last = None;
            loop {
                let started = Instant::now();
                #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
                let mut found = (
                    scan(
                        #[cfg(target_os = "linux")]
                        udisks.as_ref(),
                    ),
                    xx_sys::cloud::places(&home),
                );
                if last.as_ref() != Some(&found) {
                    last = Some(found.clone());
                    // A backup disk came or went (MAC-D10).
                    #[cfg(target_os = "macos")]
                    {
                        if let Ok(mut tm) = TIME_MACHINE.lock() {
                            *tm = (
                                xx_sys::timemachine::backups(),
                                xx_sys::timemachine::data_volume(),
                            );
                        }
                        mark_backup_disks(&mut found.0.0);
                        find_own_icons(&found.0.0);
                    }
                    if tx.send_blocking(found).is_err() {
                        return;
                    }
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
        while let Ok(((list, more), cloud)) = rx.recv().await {
            cx.update(|cx| {
                // MAC-E8: a device just plugged in, once the sidebar lists it.
                let plugged = list.clone();
                cx.set_global(Volumes { list, more });
                // Shares kept read-only may have come or gone (N17).
                crate::places::sync_read_only(cx);
                read_cloud_icons(&cloud, cx);
                cx.set_global(CloudPlaces(cloud));
                read_cloud_apps(cx).detach();
                cx.refresh_windows();
                crate::plugged::volumes_changed(&plugged, cx);
            });
        }
    })
    .detach();
}

/// MAC-E3: the mounted drives that have an icon of their own (`.VolumeIcon.icns`), looked for
/// when the volumes change.
#[cfg(target_os = "macos")]
static OWN_ICONS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

#[cfg(target_os = "macos")]
pub fn has_own_icon(mount_point: &std::path::Path) -> bool {
    OWN_ICONS
        .lock()
        .is_ok_and(|own| own.iter().any(|at| at == mount_point))
}

#[cfg(target_os = "macos")]
fn find_own_icons(list: &[Volume]) {
    let own = (list.iter())
        .filter(|v| v.kind == VolumeKind::Local)
        .filter_map(|v| v.mount_point.clone())
        .filter(|at| at.join(".VolumeIcon.icns").is_file())
        .collect();
    if let Ok(mut known) = OWN_ICONS.lock() {
        *known = own;
    }
}

/// MAC-E3: Time Machine disks get their own icon. Disk Arbitration doesn't say which they are,
/// so this asks `tmutil`, only when the volumes change.
#[cfg(target_os = "macos")]
fn mark_backup_disks(list: &mut [Volume]) {
    let mounted: Vec<PathBuf> = (list.iter())
        .filter(|v| v.kind == VolumeKind::Local)
        .filter_map(|v| v.mount_point.clone())
        .collect();
    let backups = xx_sys::diskutil::time_machine_disks(&mounted);
    for v in list {
        if v.mount_point.as_ref().is_some_and(|m| backups.contains(m)) {
            v.media = xx_sys::mounts::Media::Backup;
        }
    }
}

pub fn list(cx: &App) -> Vec<Volume> {
    cx.try_global::<Volumes>()
        .map(|v| v.list.clone())
        .unwrap_or_default()
}

/// The volumes the sidebar and My Computer list: without the datasets inside a listed ZFS pool
/// unless Settings → View → Sidebar asks for them, and with the system mounts and empty drives
/// it asks for (S32). [`list`] has the volumes alone.
pub fn listed(cx: &App) -> Vec<Volume> {
    let all = list(cx);
    let prefs = crate::settings::general(cx);
    let mut out: Vec<Volume> = if prefs.zfs_datasets {
        all
    } else {
        all.iter()
            .filter(|v| !xx_sys::mounts::is_nested_dataset(v, &all))
            .cloned()
            .collect()
    };
    let more = cx
        .try_global::<Volumes>()
        .map(|v| v.more.as_slice())
        .unwrap_or_default();
    out.extend(
        more.iter()
            .filter(|v| match v.mount_point {
                Some(_) => prefs.system_mounts,
                None => prefs.empty_drives,
            })
            .cloned(),
    );
    out
}

pub fn cloud_places(cx: &App) -> Vec<CloudPlace> {
    cx.try_global::<CloudPlaces>()
        .map(|places| places.0.clone())
        .unwrap_or_default()
}

pub fn cloud_apps(cx: &App) -> Vec<CloudPlace> {
    cx.try_global::<CloudApps>()
        .map(|apps| apps.0.clone())
        .unwrap_or_default()
}

/// Read the apps' folders again if the sidebar lists them. The answer is macOS's reason if it
/// refused.
pub fn read_cloud_apps(cx: &mut App) -> Task<Result<(), String>> {
    let listed = crate::settings::general(cx).cloud_apps;
    let has_drive =
        (cloud_places(cx).iter()).any(|place| place.name == xx_sys::cloud::ICLOUD_DRIVE);
    if !listed || !has_drive {
        return Task::ready(Ok(()));
    }
    let task = cx.background_spawn(async {
        xx_sys::cloud::app_folders(&xx_desktop::xdg::home()).map_err(|error| error.to_string())
    });
    cx.spawn(async move |cx| {
        let found = task.await?;
        cx.update(|cx| {
            if cloud_apps(cx) != found {
                cx.set_global(CloudApps(found));
                cx.refresh_windows();
            }
        });
        Ok(())
    })
}

pub fn cloud_icon(place: &Path, cx: &App) -> Option<PathBuf> {
    cx.try_global::<CloudIcons>()?.0.get(place).cloned()
}

/// Have macOS draw the icons of providers other than iCloud, once per run.
#[cfg(target_os = "macos")]
fn read_cloud_icons(places: &[CloudPlace], cx: &mut App) {
    let known = &cx.default_global::<CloudIcons>().0;
    let new: Vec<PathBuf> = (places.iter())
        .filter(|place| place.name != xx_sys::cloud::ICLOUD_DRIVE)
        .map(|place| place.path.clone())
        .filter(|path| !known.contains_key(path))
        .collect();
    if new.is_empty() {
        return;
    }
    let task = cx.background_spawn(async move {
        let folder = xx_desktop::xdg::cache_home().join("xxplorer/providers");
        std::fs::create_dir_all(&folder).ok()?;
        let icons = new.into_iter().filter_map(|place| {
            let png = xx_sys::cloud::provider_icon(&place, 64)?;
            let mut file = folder.join(place.file_name()?).into_os_string();
            file.push(".png");
            std::fs::write(&file, png).ok()?;
            Some((place, file.into()))
        });
        Some(icons.collect::<Vec<(PathBuf, PathBuf)>>())
    });
    cx.spawn(async move |cx| {
        if let Some(icons) = task.await {
            cx.update(|cx| {
                cx.default_global::<CloudIcons>().0.extend(icons);
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

#[cfg(not(target_os = "macos"))]
fn read_cloud_icons(_: &[CloudPlace], _: &mut App) {}

/// The volume holding `path` (longest mount point that contains it).
/// Where drives are mounted: `/Volumes`, or udisks2's `/run/media/$USER`.
pub fn media_folder() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return Some("/Volumes".into());
    }
    Some(Path::new("/run/media").join(std::env::var_os("USER")?))
}

/// The name of the drive `path` was on, if nothing is mounted there now (MAC-E2): a path in
/// the folder where drives are mounted, in a drive's folder that is gone.
pub fn unplugged_from(volumes: &[Volume], media: &Path, path: &Path) -> Option<String> {
    let name = path
        .strip_prefix(media)
        .ok()?
        .components()
        .next()?
        .as_os_str();
    let at = media.join(name);
    let mounted = volumes
        .iter()
        .any(|v| v.mount_point.as_deref() == Some(at.as_path()));
    (!mounted).then(|| name.to_string_lossy().into_owned())
}

/// The drive `path` was on, if it has been unplugged (MAC-E2).
pub fn unplugged(path: &Path, cx: &App) -> Option<String> {
    unplugged_from(&list(cx), &media_folder()?, path)
}

/// The drive `path` is on, if it is mounted read-only (MAC-E9). Never the Mac's sealed system
/// volume (`/`), whose folders are written through firmlinks.
pub fn read_only_drive<'a>(volumes: &'a [Volume], path: &Path) -> Option<&'a Volume> {
    containing(volumes, path).filter(|v| v.read_only && v.kind == VolumeKind::Local)
}

/// Why nothing on `v` can be changed, in a sentence or two.
pub fn read_only_text(v: &Volume) -> String {
    let name = &v.label;
    if crate::words::MAC && v.fs_type == "ntfs" {
        format!(
            "“{name}” is an NTFS drive, which macOS can read but not change. Copy files off it \
             instead."
        )
    } else if v.media == xx_sys::mounts::Media::Card {
        format!(
            "“{name}” is read-only. If the card has a lock switch, slide it up, then put the \
             card back in."
        )
    } else {
        format!("“{name}” is read-only: files can be copied off it, but nothing on it can change.")
    }
}

/// Why nothing can be written at `path`, if so: an NFS share xxplorer only reads (N6), a share
/// kept read-only in its options (N17), or a drive mounted read-only (MAC-E9).
pub fn read_only_reason(path: &Path, cx: &App) -> Option<String> {
    if let Some(why) = xx_core::shares::why_read_only(path) {
        return Some(why.to_string());
    }
    read_only_drive(&list(cx), path).map(read_only_text)
}

pub fn containing<'a>(volumes: &'a [Volume], path: &std::path::Path) -> Option<&'a Volume> {
    volumes
        .iter()
        .filter(|v| v.mount_point.as_ref().is_some_and(|m| path.starts_with(m)))
        .max_by_key(|v| v.mount_point.as_ref().map_or(0, |m| m.as_os_str().len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use xx_core::config::{Config, GeneralPrefs};

    #[test]
    fn a_path_on_a_drive_that_is_gone_names_the_drive() {
        let stick = Volume {
            id: "stick".into(),
            label: "STICK".into(),
            kind: VolumeKind::Local,
            mount_point: Some("/Volumes/STICK".into()),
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
            uuid: None,
            pool: None,
        };
        let media = Path::new("/Volumes");
        let gone =
            |path: &str| unplugged_from(std::slice::from_ref(&stick), media, Path::new(path));
        assert_eq!(gone("/Volumes/STICK/photos/a.jpg"), None);
        assert_eq!(gone("/Volumes/CARD/DCIM").as_deref(), Some("CARD"));
        assert_eq!(gone("/Users/me/photos"), None);
        assert_eq!(gone("/Volumes"), None);
    }

    #[test]
    fn a_read_only_drive_is_known_and_says_why() {
        let drive = |label: &str, at: &str, kind, read_only| Volume {
            id: at.into(),
            label: label.into(),
            kind,
            mount_point: Some(at.into()),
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
            media: xx_sys::mounts::Media::Card,
            read_only,
            uuid: None,
            pool: None,
        };
        let list = vec![
            // The Mac's sealed system volume is read-only, and its folders aren't.
            drive("Macintosh HD", "/", VolumeKind::Root, true),
            drive("CARD", "/Volumes/CARD", VolumeKind::Local, true),
            drive("STICK", "/Volumes/STICK", VolumeKind::Local, false),
        ];
        let on = |path: &str| read_only_drive(&list, Path::new(path)).map(|v| v.label.as_str());
        assert_eq!(on("/Users/me/Desktop"), None);
        assert_eq!(on("/Volumes/STICK/DCIM"), None);
        assert_eq!(on("/Volumes/CARD/DCIM/100CANON"), Some("CARD"));
        assert!(
            read_only_text(&list[1]).contains("lock switch"),
            "{}",
            read_only_text(&list[1])
        );
        let mut ntfs = list[1].clone();
        ntfs.fs_type = "ntfs".into();
        ntfs.media = xx_sys::mounts::Media::External;
        let text = read_only_text(&ntfs);
        assert_eq!(text.contains("NTFS"), crate::words::MAC, "{text}");
    }

    /// A pool's datasets are left out until the setting asks for them; what is on them is still
    /// known ([`containing`]).
    #[gpui::test]
    fn datasets_are_listed_only_when_asked_for(cx: &mut gpui::TestAppContext) {
        let dataset = |source: &str, at: &str| Volume {
            id: at.into(),
            label: source.into(),
            kind: VolumeKind::Local,
            mount_point: Some(at.into()),
            fs_type: "zfs".into(),
            source: source.into(),
            usage: None,
            block: None,
            removable: false,
            can_unmount: false,
            can_eject: false,
            locked: false,
            drive: None,
            image: false,
            media: xx_sys::mounts::Media::Disk,
            read_only: false,
            uuid: None,
            pool: None,
        };
        cx.update(|cx| {
            cx.set_global(Volumes {
                list: vec![
                    dataset("tank", "/mnt/raid6"),
                    dataset("tank/movies", "/mnt/raid6/movies"),
                ],
                // S32: a system mount and an empty drive, listed only when asked for.
                more: vec![
                    dataset("zpcachyos/ROOT/cos/home", "/home"),
                    Volume {
                        id: "empty:/drives/reader".into(),
                        label: "Card reader".into(),
                        mount_point: None,
                        ..dataset("", "/")
                    },
                ],
            });
            let labels = |cx: &App| -> Vec<String> {
                listed(cx).into_iter().map(|volume| volume.label).collect()
            };
            crate::settings::install(Config::default(), cx);
            assert_eq!(labels(cx), ["tank"]);
            let film = std::path::Path::new("/mnt/raid6/movies/film.mkv");
            let on = containing(&cx.global::<Volumes>().list, film);
            assert_eq!(on.map(|v| &v.label[..]), Some("tank/movies"));
            let general = GeneralPrefs {
                zfs_datasets: true,
                ..Default::default()
            };
            let config = Config {
                general,
                ..Default::default()
            };
            crate::settings::install(config, cx);
            assert_eq!(labels(cx), ["tank", "tank/movies"]);
            for (system_mounts, empty_drives, also) in [
                (true, false, &["zpcachyos/ROOT/cos/home"][..]),
                (false, true, &["Card reader"][..]),
            ] {
                let general = GeneralPrefs {
                    system_mounts,
                    empty_drives,
                    ..Default::default()
                };
                let config = Config {
                    general,
                    ..Default::default()
                };
                crate::settings::install(config, cx);
                let mut want = vec!["tank"];
                want.extend(also);
                assert_eq!(labels(cx), want);
            }
            // What is on /home is still on the root disk, as far as the list knows.
            let home = std::path::Path::new("/home/me/a.txt");
            assert!(containing(&cx.global::<Volumes>().list, home).is_none());
        });
    }
}
