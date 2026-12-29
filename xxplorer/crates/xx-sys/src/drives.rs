//! What can be done with drives: mount, unlock, rename, unmount and eject (plan §6.7, MAC-D1).
//! udisks2 does it on Linux, `diskutil` on the Mac, which needs no administrator for external
//! drives. [`Volume::block`] names the drive on both: a udisks2 object path, or `disk4s1`.
//!
//! On the Mac, Disk Arbitration lists the disks and says when one comes, goes, mounts or
//! unmounts. `diskutil` carries out the changes because it names the program that refuses one.

use std::path::{Path, PathBuf};

use crate::mounts::{Media, MediaFacts, Volume, VolumeKind};

/// Why a drive couldn't be changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveError {
    pub message: String,
    /// Something is using it: the processes (id and name), as far as they are known.
    pub busy: Option<Vec<(u32, String)>>,
}

impl std::fmt::Display for DriveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DriveError {}

type Result<T> = std::result::Result<T, DriveError>;

#[cfg(windows)]
fn unavailable<T>() -> Result<T> {
    Err(DriveError {
        message: "Changing drives isn't available on Windows yet".into(),
        busy: None,
    })
}

#[cfg(windows)]
pub use xx_winapi::drive_dialogs::{Formatted, has_tools, tools as tools_dialog};

#[cfg(windows)]
pub fn format_dialog(drive: &Path, selected_name: &str) -> std::io::Result<Formatted> {
    let result = xx_winapi::drive_dialogs::format(drive, selected_name)?;
    if result == Formatted::Done {
        crate::mounts::CHANGED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(result)
}

#[cfg(windows)]
pub fn can_format_in_windows(volume: &Volume) -> bool {
    volume.kind == VolumeKind::Local
        && volume.can_eject
        && !volume.image
        && !volume.locked
        && !volume.read_only
        && volume.media != Media::Disc
        && volume.block.is_some()
        && volume.uuid.is_some()
}

/// Prefix in the block ID for a letterless USB disk.
#[cfg(windows)]
pub(crate) const NO_LETTER: &str = "usb:";

/// Drives by their letters, `E:`, or by a USB device ID.
#[cfg(windows)]
mod windows {
    use super::{DriveError, Result};
    use std::time::Duration;
    use xx_winapi::eject::{EjectTarget, Refused, eject_usb, hardware, holders};

    fn error(message: String) -> DriveError {
        DriveError {
            message,
            busy: None,
        }
    }

    fn letter(block: &str) -> Result<char> {
        match block.as_bytes() {
            [letter, b':'] if letter.is_ascii_alphabetic() => Ok(char::from(*letter)),
            _ => Err(error("It has no drive letter".into())),
        }
    }

    /// Asks for the password in a window of Windows' own, so that it never comes here.
    pub(super) fn ask_to_unlock(block: &str) -> Result<()> {
        let letter = letter(block)?;
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let program = std::path::Path::new(&windows).join(r"System32\bdeunlock.exe");
        let started = std::process::Command::new(program)
            .arg(format!("{letter}:"))
            .spawn();
        match started {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(error(
                "it is locked with BitLocker, which this Windows doesn't have".into(),
            )),
            Err(e) => Err(error(e.to_string())),
        }
    }

    pub(super) fn rename(block: &str, label: &str) -> Result<()> {
        xx_winapi::volumes::set_label(letter(block)?, label).map_err(|e| {
            error(match e.kind() {
                std::io::ErrorKind::PermissionDenied => {
                    "Windows lets only an administrator rename this drive".into()
                }
                _ => e.to_string(),
            })
        })?;
        crate::mounts::CHANGED.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    pub(super) fn eject(block: &str, volume: Option<&str>, drive: Option<&str>) -> Result<()> {
        if let Some(usb) = block.strip_prefix(super::NO_LETTER) {
            return eject_usb(usb).map_err(|refused| match refused {
                Refused::Busy => error("It is in use".into()),
                Refused::Failed(e) => error(e.to_string()),
            });
        }
        let letter = letter(block)?;
        let target =
            EjectTarget::capture(letter, volume, drive).map_err(|e| error(e.to_string()))?;
        for tried in 1.. {
            match target.eject() {
                Ok(()) => return Ok(()),
                Err(Refused::Failed(e)) => return Err(error(e.to_string())),
                // Often a program that only looks at each new file for a moment.
                Err(Refused::Busy) if tried < 5 => {
                    std::thread::sleep(Duration::from_millis(300));
                }
                Err(Refused::Busy) => break,
            }
        }
        target.verify().map_err(|e| error(e.to_string()))?;
        let folders: Vec<_> = (xx_winapi::volumes::drive_letters().into_iter())
            .filter(|drive| drive.volume.is_some())
            .filter(|drive| hardware(drive.letter).is_ok_and(|found| found.id == target.drive_id()))
            .map(|drive| format!("{}:\\", drive.letter).into())
            .collect();
        Err(DriveError {
            message: "It is in use".into(),
            busy: Some(holders(&folders, Duration::from_secs(5))),
        })
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn with<T>(
    mount: Option<&Path>,
    act: impl FnOnce(&crate::udisks::UDisks) -> zbus::Result<T>,
) -> Result<T> {
    crate::udisks::UDisks::system()
        .and_then(|udisks| act(&udisks))
        .map_err(|e| DriveError {
            busy: crate::udisks::is_busy(&e)
                .then(|| mount.map(crate::udisks::busy_processes).unwrap_or_default()),
            message: match e {
                zbus::Error::MethodError(_, Some(message), _) => message,
                other => other.to_string(),
            },
        })
}

/// Mount it and say where.
pub fn mount(block: &str) -> Result<PathBuf> {
    #[cfg(windows)]
    {
        let _ = block;
        unavailable()
    }
    #[cfg(target_os = "linux")]
    return with(None, |udisks| udisks.mount(block));
    #[cfg(target_os = "macos")]
    {
        diskutil(&["mount", block], None)?;
        macos::mounted_at(block)
    }
}

/// Let Windows ask for the password of a drive locked with BitLocker (WIN-H04).
#[cfg(windows)]
pub fn ask_to_unlock(block: &str) -> Result<()> {
    windows::ask_to_unlock(block)
}

/// Unlock an encrypted volume and mount it. The passphrase goes over a pipe, never in an argument.
pub fn unlock_and_mount(block: &str, passphrase: &str) -> Result<PathBuf> {
    #[cfg(windows)]
    {
        let _ = (block, passphrase);
        unavailable()
    }
    #[cfg(target_os = "linux")]
    return with(None, |udisks| udisks.unlock_and_mount(block, passphrase));
    #[cfg(target_os = "macos")]
    {
        let unlocked = diskutil(
            &["apfs", "unlockVolume", block, "-stdinpassphrase"],
            Some(passphrase),
        );
        match unlocked {
            // Another app was first.
            Err(e) if e.message.contains("is not locked") => diskutil(&["mount", block], None)?,
            other => other?,
        }
        macos::mounted_at(block)
    }
}

/// Set a volume's name. Returns where it is mounted now, if that changed.
pub fn rename(block: &str, label: &str, mount: Option<&Path>) -> Result<Option<PathBuf>> {
    #[cfg(windows)]
    {
        let _ = mount;
        windows::rename(block, label).map(|()| None)
    }
    #[cfg(target_os = "linux")]
    return with(mount, |udisks| {
        udisks.relabel(block, label, mount.is_some())
    });
    #[cfg(target_os = "macos")]
    {
        diskutil(&["rename", block, label], None)?;
        Ok(mount.and_then(|_| macos::mounted_at(block).ok()))
    }
}

/// Unmount this volume and leave the drive's others alone.
pub fn unmount(block: &str, mount: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        let _ = (block, mount);
        unavailable()
    }
    #[cfg(target_os = "linux")]
    return with(Some(mount), |udisks| udisks.unmount(block));
    #[cfg(target_os = "macos")]
    {
        let _ = mount;
        diskutil(&["unmount", block], None)
    }
}

/// Unmount everything on the drive and let go of it, so that it can be unplugged.
pub fn eject(block: &str, mount: Option<&Path>) -> Result<()> {
    #[cfg(windows)]
    {
        let _ = mount;
        windows::eject(block, None, None)
    }
    #[cfg(target_os = "linux")]
    return with(mount, |udisks| udisks.eject(block));
    #[cfg(target_os = "macos")]
    {
        let _ = mount;
        let drive = drive_of(&macos::disks(), block).unwrap_or_else(|| block.to_owned());
        diskutil(&["eject", &drive], None)
    }
}

/// Eject the device represented by the selected sidebar row.
pub fn eject_volume(volume: &Volume) -> Result<()> {
    let block = volume
        .block
        .as_deref()
        .filter(|_| volume.can_eject)
        .ok_or_else(|| DriveError {
            message: "This drive cannot be ejected".into(),
            busy: None,
        })?;
    #[cfg(windows)]
    {
        if !block.starts_with(NO_LETTER) && volume.uuid.is_none() && volume.drive.is_none() {
            return Err(DriveError {
                message: "Windows couldn't identify the selected volume".into(),
                busy: None,
            });
        }
        windows::eject(block, volume.uuid.as_deref(), volume.drive.as_deref())
    }
    #[cfg(unix)]
    eject(block, volume.mount_point.as_deref())
}

/// Passwords of encrypted volumes in the login Keychain (MAC-D4), by the volume's UUID, which
/// stays when its disk name changes. The password goes through the Security framework, never
/// a command line.
#[cfg(target_os = "macos")]
pub mod keychain {
    use security_framework::os::macos::keychain::SecKeychain;
    use security_framework::os::macos::passwords::find_generic_password;

    /// The Keychain item's service; its account is the volume's UUID.
    pub const SERVICE: &str = "XXplorer: encrypted volume";

    /// Where passwords are kept: the user's keychains, or one file (tests: the login
    /// keychain is locked over ssh).
    #[derive(Default)]
    pub struct Store(Option<SecKeychain>);

    impl Store {
        pub fn file(keychain: SecKeychain) -> Self {
            Store(Some(keychain))
        }

        pub fn password(&self, uuid: &str) -> Option<String> {
            let list = self.0.as_ref().map(std::slice::from_ref);
            let (password, _) = find_generic_password(list, SERVICE, uuid).ok()?;
            String::from_utf8(password.to_vec()).ok()
        }

        pub fn save(&self, uuid: &str, password: &str) -> Result<(), String> {
            let keychain = match &self.0 {
                Some(keychain) => keychain.clone(),
                None => SecKeychain::default().map_err(|e| e.to_string())?,
            };
            keychain
                .set_generic_password(SERVICE, uuid, password.as_bytes())
                .map_err(|e| e.to_string())
        }

        pub fn forget(&self, uuid: &str) {
            let list = self.0.as_ref().map(std::slice::from_ref);
            if let Ok((_, item)) = find_generic_password(list, SERVICE, uuid) {
                item.delete();
            }
        }
    }
}

/// The UUID of the volume on disk `id`, as Disk Arbitration knows it.
#[cfg(target_os = "macos")]
pub fn volume_uuid(id: &str) -> Option<String> {
    macos::disks().into_iter().find(|disk| disk.id == id)?.uuid
}

/// What unlocking with the password in the Keychain did (MAC-D4).
#[derive(Debug)]
pub enum Saved {
    /// None is saved for it: ask.
    None,
    Mounted(PathBuf),
    /// The saved one was refused, and is forgotten: ask.
    Refused,
    Failed(DriveError),
}

/// Unlock `block` with its password from the Keychain, if one is saved.
#[cfg(target_os = "macos")]
pub fn unlock_with_saved(block: &str) -> Saved {
    unlock_with_saved_in(&keychain::Store::default(), block)
}

#[cfg(target_os = "macos")]
fn unlock_with_saved_in(store: &keychain::Store, block: &str) -> Saved {
    let Some(uuid) = volume_uuid(block) else {
        return Saved::None;
    };
    let Some(password) = store.password(&uuid) else {
        return Saved::None;
    };
    match unlock_and_mount(block, &password) {
        Ok(at) => Saved::Mounted(at),
        Err(error) if error.message == WRONG_PASSWORD => {
            store.forget(&uuid);
            Saved::Refused
        }
        Err(error) => Saved::Failed(error),
    }
}

/// Unlock `block`, then keep the password in the Keychain if it worked and `remember` is set.
pub fn unlock_and_remember(block: &str, passphrase: &str, remember: bool) -> Result<PathBuf> {
    #[cfg(windows)]
    {
        let _ = (block, passphrase, remember);
        unavailable()
    }
    #[cfg(target_os = "macos")]
    return unlock_and_remember_in(&keychain::Store::default(), block, passphrase, remember);
    #[cfg(target_os = "linux")]
    {
        let _ = remember;
        unlock_and_mount(block, passphrase)
    }
}

#[cfg(target_os = "macos")]
fn unlock_and_remember_in(
    store: &keychain::Store,
    block: &str,
    passphrase: &str,
    remember: bool,
) -> Result<PathBuf> {
    let at = unlock_and_mount(block, passphrase)?;
    if remember
        && let Some(uuid) = volume_uuid(block)
        && let Err(error) = store.save(&uuid, passphrase)
    {
        tracing::warn!("keeping the volume's password in the Keychain: {error}");
    }
    Ok(at)
}

const WRONG_PASSWORD: &str = "That password isn't right";

/// The Mac's name as Finder shows it ("Sam's MacBook Pro"), from System Settings › General ›
/// Sharing (MAC-D3).
#[cfg(target_os = "macos")]
pub fn computer_name() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (output.status.success() && !name.is_empty()).then_some(name)
}

/// One disk, partition or APFS volume, as Disk Arbitration describes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Disk {
    /// `disk4s1`.
    pub id: String,
    /// Not a part of another disk. An APFS container counts as whole too.
    pub whole: bool,
    /// The piece of hardware (or disk image) it is on, if known.
    pub device: Option<String>,
    pub internal: bool,
    pub network: bool,
    /// The partition type.
    pub content: String,
    pub name: Option<String>,
    pub kind: String,
    pub mount_point: Option<PathBuf>,
    pub mountable: bool,
    /// Encrypted, and it needs its password before it can be mounted.
    pub locked: bool,
    /// On an attached disk image.
    pub image: bool,
    /// The volume's UUID, which stays when the disk's name (`disk4s1`) changes. Locked APFS
    /// volumes have one too.
    pub uuid: Option<String>,
    /// How the drive is connected: `USB`, `Secure Digital`, `Apple Fabric`… (MAC-E3).
    pub bus: String,
    /// `IOMedia`, `IOCDMedia`, `IODVDMedia` or `IOBDMedia`.
    pub medium: String,
    pub model: String,
    /// The medium comes out: a stick's or a card's. The Mac's own SD slot is internal, and
    /// its cards are not.
    pub removable_media: bool,
}

const APFS_CONTAINER: &str = "EF57347C-0000-11AA-AA11-00306543ECAC";
const EFI_PARTITION: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
/// Partitions macOS has no driver for (MAC-E9), by partition type (GPT, or MBR as Disk
/// Arbitration names it), and what they are called in [`Volume::fs_type`].
const UNREADABLE: [(&str, &str); 7] = [
    ("0FC63DAF-8483-4772-8E79-3D69D8477DE4", LINUX),
    ("Linux", LINUX),
    ("0x83", LINUX),
    ("CA7D7CCB-63ED-4C53-861C-1742536059CC", LUKS),
    ("E6D6D379-F507-44C2-A23C-238F2A3DF928", LVM),
    ("Linux_LVM", LVM),
    ("0x8E", LVM),
];
const LINUX: &str = "linux";
const LUKS: &str = "crypto_LUKS";
const LVM: &str = "LVM2_member";

/// Why macOS (MAC-E9) or Windows (WIN-H02) can't open `v`, if it is a drive listed only to say
/// so. It can still be ejected.
pub fn unreadable(v: &Volume) -> Option<String> {
    if v.mount_point.is_some() || v.kind != VolumeKind::Local {
        return None;
    }
    if cfg!(windows) {
        let made_for = match v.fs_type.as_str() {
            "zfs" => {
                "it has a partition type used by ZFS. Use a system with compatible ZFS support to inspect it"
            }
            LINUX => "it has a Linux partition",
            LUKS => "it has a partition marked as LUKS-encrypted",
            LVM => "it has a Linux volume group (LVM) partition",
            "apfs" | "hfs" => "it has a Mac partition",
            _ => "",
        };
        if !made_for.is_empty() {
            return Some(format!(
                "Windows can't open “{}”: {made_for}. XXplorer did not mount or change it.",
                v.label
            ));
        }
        return (!v.locked).then(|| {
            format!(
                "Windows can't read “{}”: it isn't formatted, or it was formatted for Linux or a Mac.",
                v.label
            )
        });
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let why = match v.fs_type.as_str() {
        LINUX => "is formatted for Linux (ext4, Btrfs or another Linux format)",
        LUKS => "is encrypted with LUKS, which is made for Linux",
        LVM => "is part of a Linux volume group (LVM)",
        _ => return None,
    };
    Some(format!(
        "macOS can't read “{}”: it {why}. Eject it, or open it on a Linux computer.",
        v.label
    ))
}

/// The volumes beside a macOS installation, which only the system uses.
const SYSTEM_VOLUMES: [&str; 4] = ["Preboot", "Recovery", "Update", "VM"];

/// The disk to eject for `id`: the hardware itself, so that every volume on it goes. APFS
/// volumes are on a made-up disk of their own.
pub fn drive_of(disks: &[Disk], id: &str) -> Option<String> {
    // Never two unknown ones as the same: another drive would be ejected.
    let device = disks.iter().find(|disk| disk.id == id)?.device.as_ref()?;
    disks
        .iter()
        .find(|disk| {
            disk.whole && disk.content != APFS_CONTAINER && disk.device.as_ref() == Some(device)
        })
        .map(|disk| disk.id.clone())
}

/// The whole disk `disk` is on, where the facts about the medium are.
fn whole_of<'a>(disks: &'a [Disk], disk: &'a Disk) -> &'a Disk {
    disk.device
        .as_ref()
        .and_then(|device| {
            disks.iter().find(|d| {
                d.whole && d.content != APFS_CONTAINER && d.device.as_ref() == Some(device)
            })
        })
        .unwrap_or(disk)
}

/// Something that is plugged in or put in, as opposed to the Mac's own disk.
fn external(disks: &[Disk], disk: &Disk) -> bool {
    let whole = whole_of(disks, disk);
    !disk.internal || whole.removable_media
}

/// What kind of drive `disk` is on (MAC-E3).
fn media_of(disks: &[Disk], disk: &Disk) -> Media {
    let whole = whole_of(disks, disk);
    Media::guess(&MediaFacts {
        bus: &whole.bus,
        media: &whole.medium,
        model: &whole.model,
        internal: !external(disks, disk),
        removable_media: whole.removable_media,
        optical: false,
        image: disk.image,
        backup: false,
    })
}

/// Add to the mounted `volumes` what can be done with them, and the external ones that aren't
/// mounted.
pub fn merge(mut volumes: Vec<Volume>, disks: &[Disk]) -> Vec<Volume> {
    for volume in &mut volumes {
        if volume.kind != VolumeKind::Local {
            continue;
        }
        let disk = (volume.source.strip_prefix("/dev/"))
            .and_then(|id| disks.iter().find(|disk| disk.id == id));
        if let Some(disk) = disk {
            volume.block = Some(disk.id.clone());
            let external = external(disks, disk);
            volume.removable = external;
            volume.can_eject = external;
            volume.media = media_of(disks, disk);
            volume.can_unmount = true;
            volume.drive.clone_from(&disk.device);
            volume.image = disk.image;
            volume.uuid.clone_from(&disk.uuid);
            if let Some(name) = &disk.name {
                volume.label.clone_from(name);
            }
        }
    }
    for disk in disks {
        // MAC-E9: a Linux drive is listed so that it can be ejected and explained.
        let unreadable = (UNREADABLE.iter())
            .find(|(content, _)| disk.content.eq_ignore_ascii_case(content))
            .map(|(_, kind)| *kind);
        if let Some(kind) = unreadable
            && disk.mount_point.is_none()
            && !disk.whole
            && external(disks, disk)
        {
            volumes.push(Volume {
                id: disk.id.clone(),
                label: match kind {
                    LUKS => "Encrypted Linux drive".into(),
                    _ => "Linux drive".into(),
                },
                kind: VolumeKind::Local,
                mount_point: None,
                fs_type: kind.into(),
                source: format!("/dev/{}", disk.id),
                usage: None,
                block: Some(disk.id.clone()),
                removable: true,
                can_unmount: false,
                can_eject: true,
                locked: false,
                drive: disk.device.clone(),
                image: disk.image,
                media: media_of(disks, disk),
                read_only: false,
                uuid: disk.uuid.clone(),
                pool: None,
            });
            continue;
        }
        // Mounted ones are listed above, or hidden because they aren't in /Volumes, as Xcode's
        // simulators are.
        if disk.mount_point.is_some() || !disk.mountable || !external(disks, disk) || disk.network {
            continue;
        }
        let Some(name) = &disk.name else { continue };
        let system = disk.kind == "apfs" && SYSTEM_VOLUMES.contains(&name.as_str());
        if system || disk.content.eq_ignore_ascii_case(EFI_PARTITION) {
            continue;
        }
        volumes.push(Volume {
            id: disk.id.clone(),
            label: name.clone(),
            kind: VolumeKind::Local,
            mount_point: None,
            fs_type: disk.kind.clone(),
            source: format!("/dev/{}", disk.id),
            usage: None,
            block: Some(disk.id.clone()),
            removable: true,
            can_unmount: false,
            can_eject: true,
            locked: disk.locked,
            drive: disk.device.clone(),
            image: disk.image,
            media: media_of(disks, disk),
            read_only: false,
            uuid: disk.uuid.clone(),
            pool: None,
        });
    }
    volumes
}

/// What `diskutil` says when it fails, without the parts about what it was doing.
pub fn diskutil_error(stdout: &str, stderr: &str) -> DriveError {
    let all = format!("{stderr}\n{stdout}");
    // "Unmount was dissented by PID 123 (/Applications/Preview.app/Contents/MacOS/Preview)"
    let holder = all.lines().find_map(|line| {
        let (pid, path) = line.split_once("dissented by PID ")?.1.split_once(" (")?;
        let path = path.trim_end().trim_end_matches(')');
        let app = path
            .split('/')
            .find_map(|part| part.strip_suffix(".app"))
            .or_else(|| path.rsplit('/').next())?;
        Some((pid.trim().parse().ok()?, app.to_owned()))
    });
    let busy = holder.is_some() || all.to_lowercase().contains("busy");
    let message = [stderr, stdout]
        .into_iter()
        .flat_map(str::lines)
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("diskutil failed");
    DriveError {
        message: match message.strip_prefix("Passphrase incorrect") {
            Some(_) => WRONG_PASSWORD.into(),
            None => message.trim_start_matches("Error: ").into(),
        },
        busy: busy.then(|| holder.into_iter().collect()),
    }
}

/// `diskutil` with these arguments, `input` on stdin; its error said plainly.
#[cfg(target_os = "macos")]
pub(crate) fn diskutil_run(args: &[&str], input: Option<&str>) -> Result<()> {
    diskutil(args, input)
}

#[cfg(target_os = "macos")]
fn diskutil(args: &[&str], input: Option<&str>) -> Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let failed = |e: std::io::Error| DriveError {
        message: format!("Couldn't run diskutil: {e}"),
        busy: None,
    };
    let mut child = Command::new("/usr/sbin/diskutil")
        .args(args)
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    if let (Some(mut pipe), Some(input)) = (child.stdin.take(), input) {
        // A refusal to read it shows in the result.
        let _ = pipe.write_all(input.as_bytes());
    }
    let output = child.wait_with_output().map_err(failed)?;
    if output.status.success() {
        return Ok(());
    }
    Err(diskutil_error(
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
    ))
}

#[cfg(target_os = "macos")]
pub use macos::{disks, wait_for_change};

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::{Cell, OnceCell};
    use std::ffi::{CString, c_void};
    use std::path::PathBuf;
    use std::ptr::{NonNull, null_mut};
    use std::time::{Duration, Instant};

    use objc2_core_foundation::{
        CFArray, CFBoolean, CFDictionary, CFRetained, CFRunLoop, CFRunLoopRunResult, CFString,
        CFType, CFURL, CFUUID, kCFRunLoopDefaultMode,
    };
    use objc2_disk_arbitration::{
        DADisk, DARegisterDiskAppearedCallback, DARegisterDiskDescriptionChangedCallback,
        DARegisterDiskDisappearedCallback, DASession,
    };

    use super::{Disk, DriveError, Result};

    thread_local! {
        static CHANGED: Cell<bool> = const { Cell::new(false) };
        static WATCH: OnceCell<Option<CFRetained<DASession>>> = const { OnceCell::new() };
    }

    unsafe extern "C-unwind" fn changed(_: NonNull<DADisk>, _: *mut c_void) {
        CHANGED.set(true);
    }

    unsafe extern "C-unwind" fn described(_: NonNull<DADisk>, _: NonNull<CFArray>, _: *mut c_void) {
        CHANGED.set(true);
    }

    /// A session that reports to this thread's run loop.
    fn watch() -> Option<CFRetained<DASession>> {
        // SAFETY: the callbacks take no context, match every disk, and run on this thread, in
        // the run loop that only `wait_for_change` runs.
        unsafe {
            let session = DASession::new(None)?;
            DARegisterDiskAppearedCallback(&session, None, Some(changed), null_mut());
            DARegisterDiskDisappearedCallback(&session, None, Some(changed), null_mut());
            DARegisterDiskDescriptionChangedCallback(
                &session,
                None,
                None,
                Some(described),
                null_mut(),
            );
            session.schedule_with_run_loop(&*CFRunLoop::current()?, kCFRunLoopDefaultMode?);
            Some(session)
        }
    }

    /// Wait until a disk comes, goes, mounts, unmounts or is renamed, or `timeout` passes.
    /// Returns whether one did. Call it from one thread: the first call starts watching there.
    pub fn wait_for_change(timeout: Duration) -> bool {
        let watching = WATCH.with(|session| session.get_or_init(watch).is_some());
        if !watching {
            std::thread::sleep(timeout);
            return false;
        }
        CHANGED.set(false);
        let end = Instant::now() + timeout;
        while !CHANGED.get() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            // SAFETY: a constant of the framework.
            let mode = unsafe { kCFRunLoopDefaultMode };
            let ran = CFRunLoop::run_in_mode(mode, left.as_secs_f64(), true);
            if ran == CFRunLoopRunResult::Finished {
                // Nothing to listen to.
                std::thread::sleep(left);
                return false;
            }
        }
        // One drive is several events: take those that are waiting with it.
        // SAFETY: as above.
        CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 0.05, false);
        true
    }

    /// Every disk, partition and APFS volume.
    pub fn disks() -> Vec<Disk> {
        // SAFETY: the default allocator.
        let Some(session) = (unsafe { DASession::new(None) }) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = std::fs::read_dir("/dev")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| name.starts_with("disk"))
            .collect();
        ids.sort();
        ids.iter().filter_map(|id| describe(&session, id)).collect()
    }

    fn describe(session: &DASession, id: &str) -> Option<Disk> {
        let name = CString::new(id).ok()?;
        // SAFETY: the name is NUL-terminated and copied by the call.
        let disk = unsafe {
            DADisk::from_bsd_name(None, session, NonNull::new(name.as_ptr().cast_mut())?)
        }?;
        // SAFETY: the description's keys are strings and its values are CF objects.
        let facts = unsafe {
            CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(disk.description()?)
        };
        let get = |key: &str| facts.get(&CFString::from_str(key));
        let text = |key: &str| {
            get(key).and_then(|value| Some(value.downcast_ref::<CFString>()?.to_string()))
        };
        let yes = |key: &str| {
            get(key).is_some_and(|value| {
                value
                    .downcast_ref::<CFBoolean>()
                    .is_some_and(CFBoolean::as_bool)
            })
        };
        Some(Disk {
            id: id.to_owned(),
            whole: yes("DAMediaWhole"),
            device: text("DADevicePath").filter(|path| !path.is_empty()),
            internal: yes("DADeviceInternal"),
            network: yes("DAVolumeNetwork"),
            content: text("DAMediaContent").unwrap_or_default(),
            name: text("DAVolumeName").filter(|name| !name.is_empty()),
            kind: text("DAVolumeKind").unwrap_or_default(),
            mount_point: get("DAVolumePath")
                .and_then(|value| value.downcast_ref::<CFURL>()?.to_file_path()),
            mountable: yes("DAVolumeMountable"),
            // An encrypted volume locks when it is unmounted.
            locked: yes("DAMediaEncrypted") && get("DAVolumePath").is_none(),
            // Every attached image is a disk of the disk image driver.
            image: text("DADevicePath").is_some_and(|path| path.contains("/IOHDIXController/")),
            uuid: ["DAVolumeUUID", "DAMediaUUID"].into_iter().find_map(|key| {
                let uuid = get(key)?;
                Some(CFUUID::new_string(None, Some(uuid.downcast_ref::<CFUUID>()?))?.to_string())
            }),
            bus: text("DADeviceProtocol").unwrap_or_default(),
            medium: text("DAMediaKind").unwrap_or_default(),
            model: text("DADeviceModel").unwrap_or_default().trim().to_owned(),
            removable_media: yes("DAMediaRemovable") || yes("DAMediaEjectable"),
        })
    }

    pub(super) fn mounted_at(id: &str) -> Result<PathBuf> {
        let source = format!("/dev/{id}");
        xx_core::fs::system_mounts()
            .unwrap_or_default()
            .into_iter()
            .find(|mount| mount.source == source)
            .map(|mount| mount.path)
            .ok_or_else(|| DriveError {
                message: "It was mounted, but not where xxplorer can find it".into(),
                busy: None,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(id: &str, device: &str, name: &str) -> Disk {
        Disk {
            id: id.into(),
            device: (!device.is_empty()).then(|| device.into()),
            name: (!name.is_empty()).then(|| name.into()),
            mountable: !name.is_empty(),
            kind: "apfs".into(),
            ..Disk::default()
        }
    }

    /// A stick with an APFS container and an exFAT partition, the Mac's own disk, and one of
    /// Xcode's simulators.
    fn sample() -> Vec<Disk> {
        vec![
            Disk {
                whole: true,
                internal: true,
                ..disk("disk0", "ssd", "")
            },
            Disk {
                internal: true,
                ..disk("disk3s4", "ssd", "Preboot")
            },
            Disk {
                internal: true,
                ..disk("disk0s9", "ssd", "Bootcamp")
            },
            Disk {
                whole: true,
                ..disk("disk4", "usb", "")
            },
            Disk {
                content: EFI_PARTITION.into(),
                kind: "msdos".into(),
                ..disk("disk4s1", "usb", "EFI")
            },
            Disk {
                kind: "exfat".into(),
                mount_point: Some("/Volumes/PHOTOS 1".into()),
                ..disk("disk4s3", "usb", "PHOTOS")
            },
            Disk {
                whole: true,
                content: APFS_CONTAINER.into(),
                ..disk("disk5", "usb", "")
            },
            disk("disk5s1", "usb", "Backup"),
            Disk {
                locked: true,
                ..disk("disk5s2", "usb", "Private")
            },
            disk("disk5s3", "usb", "Recovery"),
            Disk {
                mount_point: Some("/private/var/run/simulator".into()),
                ..disk("disk7s1", "image", "Simulator")
            },
        ]
    }

    fn mounted(source: &str, at: &str) -> Volume {
        Volume {
            id: at.into(),
            label: at.rsplit('/').next().unwrap().into(),
            kind: VolumeKind::Local,
            mount_point: Some(at.into()),
            fs_type: "exfat".into(),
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

    #[test]
    fn external_volumes_can_be_ejected_and_unmounted_ones_are_listed() {
        let volumes = merge(
            vec![
                mounted("/dev/disk4s3", "/Volumes/PHOTOS 1"),
                mounted("/dev/disk0s9", "/Volumes/Bootcamp"),
            ],
            &sample(),
        );
        let seen: Vec<_> = volumes
            .iter()
            .map(|v| (&*v.label, v.block.as_deref(), v.can_eject, v.locked))
            .collect();
        assert_eq!(
            seen,
            [
                ("PHOTOS", Some("disk4s3"), true, false),
                // Inside the Mac: it can be unmounted, not unplugged.
                ("Bootcamp", Some("disk0s9"), false, false),
                ("Backup", Some("disk5s1"), true, false),
                ("Private", Some("disk5s2"), true, true),
            ]
        );
        assert!(volumes[2].mount_point.is_none() && volumes[1].can_unmount);
        // Ejecting one takes the others on the stick with it.
        assert!(volumes[0].drive.is_some() && volumes[0].drive == volumes[2].drive);
        assert_ne!(volumes[0].drive, volumes[1].drive);
    }

    #[test]
    fn a_drive_macos_cant_read_is_listed_with_the_reason_and_can_be_ejected() {
        use crate::mounts::Media;
        let linux = |id: &str, device: &str, content: &str| Disk {
            content: content.into(),
            kind: String::new(),
            ..disk(id, device, "")
        };
        let disks = vec![
            Disk {
                whole: true,
                bus: "USB".into(),
                removable_media: true,
                ..disk("disk6", "stick", "")
            },
            linux("disk6s1", "stick", "0FC63DAF-8483-4772-8E79-3D69D8477DE4"),
            linux("disk6s2", "stick", "CA7D7CCB-63ED-4C53-861C-1742536059CC"),
            linux("disk6s3", "stick", "0657FD6D-A4AB-43C4-84E5-0933C84B4F4F"),
            // Asahi Linux on the Mac's own disk stays out of the list.
            Disk {
                internal: true,
                ..linux("disk0s5", "ssd", "0FC63DAF-8483-4772-8E79-3D69D8477DE4")
            },
            Disk {
                whole: true,
                internal: true,
                ..disk("disk0", "ssd", "")
            },
        ];
        let volumes = merge(Vec::new(), &disks);
        let seen: Vec<_> = volumes
            .iter()
            .map(|v| (&*v.label, &*v.fs_type, v.can_eject, v.locked, v.media))
            .collect();
        assert_eq!(
            seen,
            [
                ("Linux drive", "linux", true, false, Media::Stick),
                (
                    "Encrypted Linux drive",
                    "crypto_LUKS",
                    true,
                    false,
                    Media::Stick
                ),
            ]
        );
        assert_eq!(drive_of(&disks, "disk6s2").as_deref(), Some("disk6"));
        let why = unreadable(&volumes[1]);
        if cfg!(any(target_os = "macos", windows)) {
            assert!(why.unwrap().contains("LUKS"));
        } else {
            // On Linux a locked LUKS drive is unlocked, not explained.
            assert_eq!(why, None);
        }
    }

    #[test]
    fn ejecting_takes_the_whole_drive() {
        let disks = sample();
        assert_eq!(drive_of(&disks, "disk5s1").as_deref(), Some("disk4"));
        assert_eq!(drive_of(&disks, "disk4s3").as_deref(), Some("disk4"));
        assert_eq!(drive_of(&disks, "disk99"), None);
        let unknown = ["disk8", "disk9"].map(|id| Disk {
            whole: true,
            ..disk(id, "", "Stick")
        });
        assert_eq!(drive_of(&unknown, "disk9"), None);
    }

    #[test]
    fn diskutil_says_who_is_using_it() {
        let busy = diskutil_error(
            "",
            "Unmount of disk14 failed: at least one volume could not be unmounted\n\
             Unmount was dissented by PID 813 (/System/Applications/Preview.app/Contents/MacOS/Preview)\n\
             Dissenter parent PPID 1 (/sbin/launchd)\n",
        );
        assert_eq!(busy.busy, Some(vec![(813, "Preview".into())]));
        let shell = diskutil_error("Unmount was dissented by PID 9 (/bin/zsh)", "");
        assert_eq!(shell.busy, Some(vec![(9, "zsh".into())]));
        let wrong = diskutil_error(
            "Unlocking any cryptographic user on APFS Volume disk14s2\n",
            "Passphrase incorrect or user does not exist\n",
        );
        assert_eq!(wrong.to_string(), "That password isn't right");
        assert_eq!(wrong.busy, None);
    }
}

/// The real thing, on a disk image made for it: `cargo test -p xx-sys a_real_drive -- --ignored`.
#[cfg(all(test, target_os = "macos"))]
mod mac_tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    /// Takes the image away again however the test ends.
    struct Image {
        _dir: tempfile::TempDir,
    }

    impl Drop for Image {
        fn drop(&mut self) {
            if let Some(v) = listed("XX Drive Test") {
                let _ = Command::new("/usr/bin/hdiutil")
                    .args(["detach", "-force"])
                    .arg(v.source)
                    .output();
            }
        }
    }

    fn run(program: &str, args: &[&str]) {
        let out = Command::new(program).args(args).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{program} {args:?}: {said}");
    }

    fn listed(label: &str) -> Option<Volume> {
        crate::mounts::current_volumes()
            .into_iter()
            .find(|v| v.label == label)
    }

    /// MAC-D4: a locked volume unlocks with the password saved for its UUID; a saved one
    /// that is wrong is forgotten.
    #[test]
    #[ignore = "attaches a disk image and writes to the login Keychain"]
    fn a_locked_volume_unlocks_from_the_keychain() {
        let dir = tempfile::tempdir().unwrap();
        // A keychain of its own: the login one is locked over ssh.
        let mut file = security_framework::os::macos::keychain::CreateOptions::new()
            .password("test")
            .create(dir.path().join("test.keychain"))
            .unwrap();
        file.unlock(Some("test")).unwrap();
        let store = keychain::Store::file(file);
        let base = dir.path().join("keys");
        let args = "create -quiet -size 2g -type SPARSE -fs APFS -volname".split(' ');
        let args: Vec<_> = args
            .chain(["XX Key Test", base.to_str().unwrap()])
            .collect();
        run("/usr/bin/hdiutil", &args);
        let image = dir.path().join("keys.sparseimage");
        run(
            "/usr/bin/hdiutil",
            &["attach", "-nobrowse", image.to_str().unwrap()],
        );
        let _image = DetachOnDrop("/Volumes/XX Key Test");
        let plain = disks()
            .into_iter()
            .find(|d| d.name.as_deref() == Some("XX Key Test"))
            .unwrap();
        let container = plain.id.rsplit_once('s').unwrap().0.to_owned();
        let add = [
            "apfs",
            "addVolume",
            &container,
            "APFS",
            "XX Key Locked",
            "-stdinpassphrase",
        ];
        diskutil(&add, Some("right one")).unwrap();
        let locked = disks()
            .into_iter()
            .find(|d| d.name.as_deref() == Some("XX Key Locked"))
            .unwrap();
        let uuid = locked.uuid.clone().expect("a UUID");
        assert_eq!(volume_uuid(&locked.id).as_deref(), Some(uuid.as_str()));
        let lock = || diskutil(&["apfs", "lockVolume", &locked.id], None);
        let _ = lock();
        assert!(matches!(
            unlock_with_saved_in(&store, &locked.id),
            Saved::None
        ));

        // Remembered after a typed unlock, then used.
        unlock_and_remember_in(&store, &locked.id, "right one", true).unwrap();
        let saved = store.password(&uuid);
        lock().unwrap();
        let unlocked = unlock_with_saved_in(&store, &locked.id);
        // A wrong saved one is forgotten.
        lock().unwrap();
        store.save(&uuid, "wrong one").unwrap();
        let refused = unlock_with_saved_in(&store, &locked.id);
        let after = store.password(&uuid);
        store.forget(&uuid);
        assert_eq!(saved.as_deref(), Some("right one"));
        assert!(matches!(unlocked, Saved::Mounted(_)), "{unlocked:?}");
        assert!(matches!(refused, Saved::Refused), "{refused:?}");
        assert_eq!(after, None);
    }

    struct DetachOnDrop(&'static str);

    impl Drop for DetachOnDrop {
        fn drop(&mut self) {
            let _ = Command::new("/usr/sbin/diskutil")
                .args(["eject", self.0])
                .output();
        }
    }

    /// What Disk Arbitration says about every disk: `cargo test -p xx-sys --lib
    /// prints_the_disks -- --ignored --nocapture`.
    #[test]
    #[ignore = "prints"]
    fn prints_the_disks() {
        for disk in disks() {
            println!("{disk:?}");
        }
    }

    #[test]
    #[ignore = "attaches a disk image"]
    fn a_real_drive() {
        let (first, second) = ("XX Drive Test", "XX Private Test");
        assert!(listed(first).is_none() && listed(second).is_none());

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // The disks that are there already come first.
            while wait_for_change(Duration::from_secs(1)) {}
            tx.send(None).unwrap();
            let start = Instant::now();
            tx.send(wait_for_change(Duration::from_secs(120)).then(|| start.elapsed()))
                .unwrap();
        });
        assert_eq!(rx.recv().unwrap(), None);

        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("drive");
        let path = dir.path().join("drive.sparseimage");
        let args = "create -size 2g -type SPARSE -fs APFS -volname".split(' ');
        let args: Vec<_> = args.chain([first, base.to_str().unwrap()]).collect();
        run("/usr/bin/hdiutil", &args);
        run(
            "/usr/bin/hdiutil",
            &["attach", "-nobrowse", path.to_str().unwrap()],
        );
        let _image = Image { _dir: dir };
        assert!(rx.recv().unwrap().is_some(), "no event for the new drive");

        // -nobrowse keeps it out of Finder, and so out of the list, until it's mounted again.
        assert!(listed(first).is_none());
        run("/usr/bin/hdiutil", &["detach", "/Volumes/XX Drive Test"]);
        run("/usr/bin/hdiutil", &["attach", path.to_str().unwrap()]);
        let v = listed(first).expect("the drive is listed");
        assert!(v.can_eject && v.removable, "{v:?}");
        // MAC-E3: an image, whatever bus it pretends to be on.
        assert_eq!(v.media, crate::mounts::Media::Image, "{v:?}");
        let block = v.block.clone().unwrap();
        let container = block.rsplit_once('s').unwrap().0.to_owned();

        let password = "a passphrase";
        let add = [
            "apfs",
            "addVolume",
            &container,
            "APFS",
            second,
            "-stdinpassphrase",
        ];
        diskutil(&add, Some(password)).unwrap();
        let private = listed(second).expect("the second volume is listed");
        assert!(!private.locked && private.drive == v.drive);
        let private_block = private.block.unwrap();

        let start = Instant::now();
        let count = disks().len();
        println!("read {count} disks in {:?}", start.elapsed());

        // A mounted volume can be renamed, and moves with its name.
        let at = rename(&block, "XX Drivé", v.mount_point.as_deref()).unwrap();
        assert_eq!(at.as_deref(), Some(Path::new("/Volumes/XX Drivé")));
        rename(&block, first, at.as_deref()).unwrap();

        // Unmounting locks it.
        unmount(&private_block, Path::new("")).unwrap();
        let private = listed(second).expect("a locked volume is listed");
        assert!(private.locked && private.mount_point.is_none());
        let wrong = unlock_and_mount(&private_block, "nope").unwrap_err();
        assert_eq!(wrong.message, "That password isn't right");
        let at = unlock_and_mount(&private_block, password).unwrap();
        assert_eq!(at, Path::new("/Volumes/XX Private Test"));
        assert!(!listed(second).unwrap().locked);

        // Something on one volume keeps the whole drive in.
        let mut sleep = (Command::new("/bin/sleep").arg("60"))
            .current_dir(&at)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let busy = eject(&block, v.mount_point.as_deref()).unwrap_err();
        assert_eq!(
            busy.busy,
            Some(vec![(sleep.id(), "sleep".into())]),
            "{busy:?}"
        );
        sleep.kill().unwrap();
        sleep.wait().unwrap();

        eject(&block, v.mount_point.as_deref()).unwrap();
        assert!(listed(first).is_none() && listed(second).is_none());
        assert!(!Path::new("/dev").join(&block).exists());
    }
}
