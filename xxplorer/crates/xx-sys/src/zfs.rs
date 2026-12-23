//! ZFS pools on removable drives (plan §6.7, §11 "USB ZFS pools"): Format can make a one-disk
//! pool on a USB stick, so the sidebar has to take it away safely and bring it back.
//!
//! - An imported pool whose every disk is on a removable drive shows as one Devices row;
//!   Eject exports it (`pkexec zpool export`) and then powers the drive off through udisks2.
//! - A removable drive holding an exported pool (udisks2 `IdType` `zfs_member`, hidden by
//!   udisks2 itself) shows as an unmounted row; opening it imports the pool by GUID and mounts
//!   its datasets under `/run/media/$USER`, `nosuid,nodev`, as udisks2 mounts a stick.
//! - Pools with any disk on an internal drive are never shown, exported or imported here.
//!
//! zpool needs root, so both go through pkexec (polkit asks for the administrator password).
//! Every value reaches the shell as a positional parameter, and names read from a drive are
//! checked against zpool's own rules first.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::mounts::{Volume, VolumeKind};
use crate::udisks::{Snapshot, UBlock, can_eject, drive_of, is_removable, media_of};

/// The pool a sidebar row stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pool {
    pub name: String,
    /// The pool GUID (decimal), as blkid reports it in `IdUUID`; empty if unknown.
    pub guid: String,
    /// Imported now (Eject exports it) or exported (opening imports it).
    pub imported: bool,
}

const MEMBER: &str = "zfs_member";

fn on_removable(s: &Snapshot, b: &UBlock) -> bool {
    drive_of(s, b).is_some_and(is_removable)
}

/// Whether any ZFS member is on a removable drive: only then is `zpool` worth running.
pub fn has_removable_members(s: &Snapshot) -> bool {
    s.blocks
        .iter()
        .any(|b| b.id_type == MEMBER && on_removable(s, b))
}

/// Add the ZFS pools on removable drives to the sidebar's volumes. `imported` is (pool,
/// udisks2 block object) for every disk of every imported pool ([`imported_members`]).
///
/// An imported pool counts only when every one of its disks is a block on a removable drive,
/// so a pool with any internal disk (a NAS pool, root on ZFS) is left exactly as mountinfo
/// shows it. Of a removable pool's mounted datasets only the top one gets a row.
/// The drive a pool's row is on, and what kind (a stick, MAC-E3), from its first disk: Eject
/// powers that drive off, and the sidebar draws its icon.
fn on_drive(row: &mut Volume, s: &Snapshot, b: &UBlock) {
    let drive = drive_of(s, b);
    row.drive = drive.map(|d| d.path.clone());
    row.media = media_of(drive, b);
}

pub fn merge_pools(
    mut volumes: Vec<Volume>,
    s: &Snapshot,
    imported: &[(String, String)],
) -> Vec<Volume> {
    let block = |object: &str| s.blocks.iter().find(|b| b.path == object);
    let mut pools: BTreeMap<&str, Vec<&UBlock>> = BTreeMap::new();
    let mut unknown_disk: Vec<&str> = Vec::new();
    for (pool, object) in imported {
        match block(object) {
            Some(b) => pools.entry(pool.as_str()).or_default().push(b),
            None => unknown_disk.push(pool.as_str()),
        }
    }
    for (name, disks) in pools {
        if unknown_disk.contains(&name) || !disks.iter().all(|b| on_removable(s, b)) {
            continue;
        }
        let pool = Pool {
            name: name.to_owned(),
            guid: disks[0].uuid.clone(),
            imported: true,
        };
        let ejectable = disks.iter().all(|b| drive_of(s, b).is_some_and(can_eject));
        let of_pool = |v: &Volume| {
            v.fs_type == "zfs"
                && v.mount_point.is_some()
                && (v.source == name || v.source.starts_with(&format!("{name}/")))
        };
        let top = volumes
            .iter()
            .filter(|v| of_pool(v))
            .min_by_key(|v| v.mount_point.as_ref().map_or(0, |m| m.as_os_str().len()))
            .map(|v| v.id.clone());
        volumes.retain(|v| !of_pool(v) || Some(&v.id) == top.as_ref());
        let mut row = match top {
            Some(id) => {
                let at = volumes.iter().position(|v| v.id == id).expect("kept");
                volumes.remove(at)
            }
            // Imported with nothing mounted (canmount=off, mountpoint=none): still a row, so
            // it can be ejected.
            None => unmounted(name, disks[0]),
        };
        row.kind = VolumeKind::Local;
        row.block = Some(disks[0].path.clone());
        row.removable = true;
        row.can_unmount = row.mount_point.is_some();
        row.can_eject = ejectable;
        on_drive(&mut row, s, disks[0]);
        row.pool = Some(pool);
        volumes.push(row);
    }
    // Exported pools: one row per pool GUID, named by the label blkid read (the pool name).
    let imported_disks: Vec<&str> = imported.iter().map(|(_, o)| o.as_str()).collect();
    let mut seen = Vec::new();
    for b in &s.blocks {
        if b.id_type != MEMBER
            || imported_disks.contains(&b.path.as_str())
            || !on_removable(s, b)
            || seen.contains(&(&b.uuid, &b.label))
        {
            continue;
        }
        seen.push((&b.uuid, &b.label));
        let mut row = unmounted(&b.label, b);
        row.can_eject = drive_of(s, b).is_some_and(can_eject);
        on_drive(&mut row, s, b);
        row.pool = Some(Pool {
            name: b.label.clone(),
            guid: b.uuid.clone(),
            imported: false,
        });
        volumes.push(row);
    }
    volumes
}

fn unmounted(name: &str, disk: &UBlock) -> Volume {
    Volume {
        id: format!("zfs:{}:{name}", disk.uuid),
        label: if name.is_empty() {
            "ZFS Pool".into()
        } else {
            name.to_owned()
        },
        kind: VolumeKind::Local,
        mount_point: None,
        fs_type: "zfs".into(),
        source: name.to_owned(),
        usage: None,
        block: Some(disk.path.clone()),
        removable: true,
        can_unmount: false,
        can_eject: false,
        locked: false,
        drive: None,
        image: false,
        media: crate::mounts::Media::Disk,
        read_only: false,
        uuid: None,
        pool: None,
    }
}

/// (pool, device) for every disk of every imported pool, from `zpool list -v -H -P`: a pool
/// line has no leading tab; its devices (and `mirror-0`-style groups) do.
pub fn parse_zpool_vdevs(text: &str) -> Vec<(String, PathBuf)> {
    let mut pool = None;
    let mut out = Vec::new();
    for line in text.lines() {
        let name = line.trim_start().split('\t').next().unwrap_or_default();
        if !line.starts_with('\t') {
            pool = (!name.is_empty()).then(|| name.to_owned());
        } else if let Some(pool) = &pool
            && name.starts_with('/')
        {
            out.push((pool.clone(), PathBuf::from(name)));
        }
    }
    out
}

/// Every disk of every imported pool, as (pool, resolved device path); empty without ZFS.
pub fn imported_vdevs() -> Vec<(String, PathBuf)> {
    let Ok(out) = std::process::Command::new("zpool")
        .args(["list", "-v", "-H", "-P"])
        .output()
    else {
        return Vec::new();
    };
    parse_zpool_vdevs(&String::from_utf8_lossy(&out.stdout))
        .into_iter()
        .filter_map(|(pool, path)| Some((pool, std::fs::canonicalize(path).ok()?)))
        .collect()
}

/// [`imported_vdevs`] matched to udisks2 blocks: (pool, block object). Runs `zpool` only when
/// a removable drive holds a ZFS member.
pub fn imported_members(s: &Snapshot) -> Vec<(String, String)> {
    if !has_removable_members(s) {
        return Vec::new();
    }
    let vdevs = imported_vdevs();
    let mut out = Vec::new();
    for b in &s.blocks {
        let dev = std::fs::canonicalize(&b.device).unwrap_or_else(|_| b.device.clone());
        for (pool, path) in &vdevs {
            if *path == dev {
                out.push((pool.clone(), b.path.clone()));
            }
        }
    }
    out
}

/// Why exporting or importing didn't happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PoolError {
    /// A program has a file open or a working directory in the pool.
    Busy,
    /// The password prompt was cancelled or failed; nothing changed.
    NotAuthorised,
    /// The pool's name or GUID isn't one zpool could have made.
    BadName,
    Failed(String),
}

impl std::fmt::Display for PoolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PoolError::Busy => f.write_str("it is in use"),
            PoolError::NotAuthorised => f.write_str("not authorised; nothing was changed"),
            PoolError::BadName => f.write_str("the drive reports a pool name zpool can't use"),
            PoolError::Failed(why) => f.write_str(why),
        }
    }
}

/// `pkexec` scripts: `$1`… are the values, never part of the script text.
///
/// Export, then remove the folders its datasets were mounted on in the user's media folder
/// (`$2`), deepest first, as udisks2 does for the drives it mounts: `zfs mount` made them, and
/// export leaves them behind. Only empty folders go (`rmdir`), and only inside `$2`.
const EXPORT_SCRIPT: &str = r#"set -e
folders="$(zfs list -H -o mountpoint -r -t filesystem "$1" 2>/dev/null | sort -r)" || folders=
zpool export "$1"
printf '%s\n' "$folders" |
while IFS= read -r mp; do
  case "$mp" in
    */../*|*/..|*/./*|*/.) ;;
    "$2"/*) rmdir -- "$mp" 2>/dev/null || true ;;
  esac
done
"#;

/// Import by GUID without mounting, keeping the pool out of the boot-time cache file. If the
/// top dataset doesn't already mount inside the user's media folder (`$3`), import it again
/// with that folder as its altroot, so nothing on the drive can mount over a system path.
/// Then mount each dataset that would land inside that folder, nosuid and nodev.
const IMPORT_SCRIPT: &str = r#"set -e
zpool import -d /dev/disk/by-id -o cachefile=none -N "$1"
case "$(zfs get -H -o value mountpoint "$2")" in
  "$3"/*) ;;
  *) zpool export "$2"; zpool import -d /dev/disk/by-id -R "$3" -N "$1" ;;
esac
zfs list -H -o name,canmount,mountpoint -r -t filesystem "$2" |
while IFS="$(printf '\t')" read -r ds can mp; do
  if [ "$can" = on ]; then
    case "$mp" in
      "$3"/*) zfs mount -o nosuid,nodev "$ds" || echo "couldn't mount $ds" >&2 ;;
    esac
  fi
done"#;

/// The pkexec arguments to export `pool`.
/// The pkexec arguments to export `pool`, then tidy its folders in `media` away.
pub fn export_args(pool: &Pool, media: &Path) -> Result<Vec<String>, PoolError> {
    crate::format::check_pool_name(&pool.name).map_err(|_| PoolError::BadName)?;
    Ok(sh(EXPORT_SCRIPT, &[&pool.name, media_arg(media)?]))
}

/// The media folder as a script value: absolute, without a trailing slash.
fn media_arg(media: &Path) -> Result<&str, PoolError> {
    media
        .to_str()
        .filter(|m| m.starts_with('/') && !m.ends_with('/'))
        .ok_or(PoolError::BadName)
}

/// The pkexec arguments to import `pool` and mount it under `media` (`/run/media/$USER`).
pub fn import_args(pool: &Pool, media: &Path) -> Result<Vec<String>, PoolError> {
    crate::format::check_pool_name(&pool.name).map_err(|_| PoolError::BadName)?;
    if pool.guid.is_empty() || !pool.guid.bytes().all(|c| c.is_ascii_digit()) {
        return Err(PoolError::BadName);
    }
    Ok(sh(
        IMPORT_SCRIPT,
        &[&pool.guid, &pool.name, media_arg(media)?],
    ))
}

fn sh(script: &str, values: &[&str]) -> Vec<String> {
    let mut args = vec!["/bin/sh".into(), "-c".into(), script.into(), "sh".into()];
    args.extend(values.iter().map(|v| (*v).to_owned()));
    args
}

/// Read pkexec's outcome: 126/127 are a cancelled or failed password prompt.
pub fn outcome(code: Option<i32>, stderr: &str, what: &str) -> Result<(), PoolError> {
    match code {
        Some(0) => Ok(()),
        Some(126) | Some(127) => Err(PoolError::NotAuthorised),
        _ if stderr.contains("busy") => Err(PoolError::Busy),
        _ => {
            let why = stderr.lines().last().unwrap_or_default().trim();
            Err(PoolError::Failed(if why.is_empty() {
                format!("{what} failed")
            } else {
                format!("{what} failed: {why}")
            }))
        }
    }
}

fn pkexec(args: &[String], what: &str) -> Result<(), PoolError> {
    let out = std::process::Command::new("pkexec")
        .args(args)
        .output()
        .map_err(|e| PoolError::Failed(format!("Couldn't run pkexec: {e}")))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    tracing::info!(what, code = ?out.status.code(), stderr = %stderr.trim(), "pkexec");
    outcome(out.status.code(), &stderr, what)
}

/// Export the pool (unmounting its datasets); the password prompt comes from polkit.
pub fn export(pool: &Pool) -> Result<(), PoolError> {
    pkexec(&export_args(pool, &media_folder())?, "zpool export")
}

/// The folder removable media mount in for the user running the app.
pub fn media_folder() -> PathBuf {
    Path::new("/run/media").join(crate::format::current_user().name)
}

/// Import the pool and mount it; returns where its top dataset is mounted, if anywhere.
pub fn import(pool: &Pool) -> Result<Option<PathBuf>, PoolError> {
    pkexec(&import_args(pool, &media_folder())?, "zpool import")?;
    let text = std::fs::read("/proc/self/mountinfo").unwrap_or_default();
    Ok(crate::mounts::parse_mountinfo(&text)
        .into_iter()
        .find(|m| m.fs_type == "zfs" && m.source == pool.name)
        .map(|m| m.mount_point))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::udisks::UDrive;

    fn drive(path: &str, usb: bool) -> UDrive {
        UDrive {
            path: path.into(),
            removable: usb,
            can_power_off: usb,
            connection_bus: if usb { "usb".into() } else { "sata".into() },
            media: if usb { "thumb".into() } else { String::new() },
            ..Default::default()
        }
    }

    fn member(path: &str, drive: &str, pool: &str, guid: &str) -> UBlock {
        UBlock {
            path: path.into(),
            device: PathBuf::from(path.replace("/blocks/", "/dev/")),
            label: pool.into(),
            id_usage: "filesystem".into(),
            id_type: MEMBER.into(),
            uuid: guid.into(),
            hint_ignore: true,
            drive: Some(drive.into()),
            mount_points: Some(Vec::new()),
            ..Default::default()
        }
    }

    /// Internal `tank` on two SATA disks, `usb` imported from one stick, `old` exported on
    /// another stick, and `mixed` with one disk inside and one on a stick.
    fn snap() -> Snapshot {
        let mut s = Snapshot::default();
        for (d, usb) in [
            ("/drives/hgst1", false),
            ("/drives/hgst2", false),
            ("/drives/kingston", true),
            ("/drives/generic", true),
            ("/drives/other", true),
        ] {
            s.drives.insert(d.into(), drive(d, usb));
        }
        s.blocks = vec![
            member("/blocks/sda1", "/drives/hgst1", "tank", "1"),
            member("/blocks/sdb1", "/drives/hgst2", "tank", "1"),
            member("/blocks/sdq1", "/drives/kingston", "usb", "7401"),
            member("/blocks/sdr1", "/drives/generic", "old", "9"),
            member("/blocks/sdc1", "/drives/hgst1", "mixed", "5"),
            member("/blocks/sds1", "/drives/other", "mixed", "5"),
        ];
        s
    }

    fn zfs_mount(at: &str, source: &str) -> Volume {
        Volume {
            id: at.into(),
            label: Path::new(at).file_name().unwrap().to_string_lossy().into(),
            kind: VolumeKind::Local,
            mount_point: Some(at.into()),
            fs_type: "zfs".into(),
            source: source.into(),
            usage: None,
            block: None,
            removable: false,
            can_unmount: true,
            can_eject: false,
            locked: false,
            drive: None,
            image: false,
            media: crate::mounts::Media::Disk,
            read_only: false,
            uuid: None,
            pool: None,
        }
    }

    fn imported() -> Vec<(String, String)> {
        [
            ("tank", "/blocks/sda1"),
            ("tank", "/blocks/sdb1"),
            ("usb", "/blocks/sdq1"),
            ("mixed", "/blocks/sdc1"),
            ("mixed", "/blocks/sds1"),
        ]
        .map(|(p, o)| (p.to_owned(), o.to_owned()))
        .to_vec()
    }

    #[test]
    fn only_pools_wholly_on_removable_drives_are_taken_over() {
        let volumes = vec![
            zfs_mount("/mnt/raid6", "tank"),
            zfs_mount("/mnt/raid6/ebooks", "tank/ebooks"),
            zfs_mount("/run/media/me/usb", "usb"),
            zfs_mount("/run/media/me/usb/photos", "usb/photos"),
            zfs_mount("/run/media/me/mixed", "mixed"),
        ];
        let out = merge_pools(volumes, &snap(), &imported());
        let ids: Vec<&str> = out.iter().map(|v| v.id.as_str()).collect();
        // tank and mixed untouched (children included); usb collapsed to its top dataset;
        // the exported pool on the other stick added.
        assert_eq!(
            ids,
            [
                "/mnt/raid6",
                "/mnt/raid6/ebooks",
                "/run/media/me/mixed",
                "/run/media/me/usb",
                "zfs:9:old"
            ]
        );
        for v in &out[..3] {
            assert_eq!(v.pool, None, "{}", v.id);
            assert!(!v.can_eject && v.block.is_none());
        }
        let usb = &out[3];
        assert_eq!(
            usb.pool,
            Some(Pool {
                name: "usb".into(),
                guid: "7401".into(),
                imported: true
            })
        );
        assert_eq!(usb.block.as_deref(), Some("/blocks/sdq1"));
        assert!(usb.can_eject && usb.can_unmount && usb.removable);
        // On its stick, as a stick: Eject powers that drive off, and its icon is a stick's.
        assert_eq!(usb.drive.as_deref(), Some("/drives/kingston"));
        assert_eq!(usb.media, crate::mounts::Media::Stick);
        let old = &out[4];
        assert_eq!(old.label, "old");
        assert_eq!(old.mount_point, None);
        assert_eq!(old.block.as_deref(), Some("/blocks/sdr1"));
        assert!(old.can_eject && !old.can_unmount);
        assert_eq!(old.drive.as_deref(), Some("/drives/generic"));
        assert_eq!(old.media, crate::mounts::Media::Stick);
        assert_eq!(
            old.pool,
            Some(Pool {
                name: "old".into(),
                guid: "9".into(),
                imported: false
            })
        );
    }

    #[test]
    fn an_imported_pool_with_nothing_mounted_still_gets_a_row() {
        let out = merge_pools(Vec::new(), &snap(), &imported());
        let usb = out.iter().find(|v| v.label == "usb").unwrap();
        assert_eq!(usb.mount_point, None);
        assert!(usb.pool.as_ref().unwrap().imported && usb.can_eject && !usb.can_unmount);
        assert!(out.iter().all(|v| v.label != "tank" && v.label != "mixed"));
    }

    #[test]
    fn a_pool_with_a_disk_udisks_does_not_know_is_left_alone() {
        let mut members = imported();
        members.push(("usb".into(), "/blocks/gone".into()));
        let out = merge_pools(
            vec![zfs_mount("/run/media/me/usb", "usb")],
            &snap(),
            &members,
        );
        assert!(
            out.iter()
                .all(|v| v.pool.as_ref().is_none_or(|p| p.name != "usb"))
        );
    }

    #[test]
    fn no_zpool_call_without_a_member_on_a_removable_drive() {
        let mut s = snap();
        assert!(has_removable_members(&s));
        s.blocks.retain(|b| b.label == "tank");
        assert!(!has_removable_members(&s));
        assert!(imported_members(&s).is_empty());
    }

    #[test]
    fn exported_members_of_one_pool_make_one_row() {
        let mut s = snap();
        s.blocks
            .push(member("/blocks/sdt1", "/drives/other", "old", "9"));
        let out = merge_pools(Vec::new(), &s, &imported());
        assert_eq!(out.iter().filter(|v| v.label == "old").count(), 1);
    }

    #[test]
    fn scripts_take_values_as_parameters() {
        let usb = Pool {
            name: "usb".into(),
            guid: "7401".into(),
            imported: true,
        };
        let args = export_args(&usb, Path::new("/run/media/me")).unwrap();
        assert_eq!(
            args,
            ["/bin/sh", "-c", EXPORT_SCRIPT, "sh", "usb", "/run/media/me"]
        );
        assert!(!EXPORT_SCRIPT.contains("usb"));
        let args = import_args(&usb, Path::new("/run/media/me")).unwrap();
        assert_eq!(args[..4], ["/bin/sh", "-c", IMPORT_SCRIPT, "sh"]);
        assert_eq!(args[4..], ["7401", "usb", "/run/media/me"]);
        assert!(!IMPORT_SCRIPT.contains("usb") && !IMPORT_SCRIPT.contains("7401"));
        // Nothing a drive reports reaches zpool unchecked.
        for (name, guid) in [
            ("-f", "1"),
            ("usb;rm", "1"),
            ("$(x)", "1"),
            ("", "1"),
            ("usb", ""),
            ("usb", "12a"),
            ("usb", "-1"),
        ] {
            let bad = Pool {
                name: name.into(),
                guid: guid.into(),
                imported: false,
            };
            assert_eq!(
                import_args(&bad, Path::new("/run/media/me")),
                Err(PoolError::BadName),
                "{name} {guid}"
            );
        }
        assert_eq!(
            import_args(&usb, Path::new("run/media")),
            Err(PoolError::BadName)
        );
        let export_bad = Pool {
            name: "-a".into(),
            ..usb.clone()
        };
        assert_eq!(
            export_args(&export_bad, Path::new("/run/media/me")),
            Err(PoolError::BadName)
        );
        assert_eq!(
            export_args(&usb, Path::new("/run/media/me/")),
            Err(PoolError::BadName)
        );
    }

    /// The export script against stand-ins for zfs and zpool: the pool's empty folders in the
    /// media folder go, deepest first; a folder with something in it, one outside the media
    /// folder and one reached through `..` stay.
    #[cfg(unix)]
    #[test]
    fn export_removes_the_empty_folders_it_leaves_in_the_media_folder() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let media = root.join("media");
        let bin = root.join("bin");
        let outside = root.join("outside");
        for d in [
            media.join("usb/photos/2026"),
            media.join("usb/keep"),
            media.join("other"),
            outside.clone(),
            bin.clone(),
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(media.join("usb/keep/file"), b"x").unwrap();
        let m = media.display();
        let o = outside.display();
        let fake = |name: &str, body: String| {
            let p = bin.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        fake(
            "zfs",
            format!(
                "printf '%s\\n' {m}/usb {m}/usb/photos {m}/usb/photos/2026 {m}/usb/keep \\
                 {m}/usb/../other {o} none legacy"
            ),
        );
        fake(
            "zpool",
            format!("echo \"$@\" > {}/exported", root.display()),
        );
        let args = export_args(
            &Pool {
                name: "usb".into(),
                guid: "7401".into(),
                imported: true,
            },
            &media,
        )
        .unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let out = std::process::Command::new(&args[0])
            .args(&args[1..])
            .env("PATH", path)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            std::fs::read_to_string(root.join("exported")).unwrap(),
            "export usb\n"
        );
        assert!(!media.join("usb/photos").exists());
        assert!(media.join("usb/keep/file").exists());
        assert!(media.join("other").exists() && outside.exists());
    }

    #[test]
    fn pkexec_outcomes() {
        assert_eq!(outcome(Some(0), "", "zpool export"), Ok(()));
        assert_eq!(
            outcome(Some(126), "", "zpool export"),
            Err(PoolError::NotAuthorised)
        );
        assert_eq!(
            outcome(Some(127), "", "zpool export"),
            Err(PoolError::NotAuthorised)
        );
        assert_eq!(
            outcome(
                Some(1),
                "cannot unmount '/run/media/me/usb': pool or dataset is busy\n",
                "zpool export"
            ),
            Err(PoolError::Busy)
        );
        assert_eq!(
            outcome(
                Some(1),
                "cannot import 'usb': a pool with that name already exists\n",
                "zpool import"
            ),
            Err(PoolError::Failed(
                "zpool import failed: cannot import 'usb': a pool with that name already exists"
                    .into()
            ))
        );
        assert_eq!(
            outcome(None, "", "zpool import"),
            Err(PoolError::Failed("zpool import failed".into()))
        );
    }

    #[test]
    fn imported_pool_devices_are_read_from_zpool_list() {
        let text = "tank\t87T\t40T\t47T\t-\t-\t3%\t45%\t1.00x\tONLINE\t-\n\
                    \traidz2-0\t87T\t40T\t47T\t-\t-\t3%\t45.6%\t-\tONLINE\n\
                    \t/dev/disk/by-id/ata-HGST_1-part1\t5.46T\t-\t-\t-\t-\t-\t-\t-\tONLINE\n\
                    \t/dev/disk/by-id/ata-HGST_2-part1\t5.46T\t-\t-\t-\t-\t-\t-\t-\tONLINE\n\
                    usb\t29G\t420K\t29.0G\t-\t-\t0%\t0%\t1.00x\tONLINE\t-\n\
                    \t/dev/disk/by-id/usb-Kingston-part1\t29.3G\t-\t-\t-\t-\t-\t-\t-\tONLINE\n";
        assert_eq!(
            parse_zpool_vdevs(text),
            vec![
                (
                    "tank".into(),
                    PathBuf::from("/dev/disk/by-id/ata-HGST_1-part1")
                ),
                (
                    "tank".into(),
                    PathBuf::from("/dev/disk/by-id/ata-HGST_2-part1")
                ),
                (
                    "usb".into(),
                    PathBuf::from("/dev/disk/by-id/usb-Kingston-part1")
                ),
            ]
        );
        assert!(parse_zpool_vdevs("").is_empty());
    }
}
