//! Read the sources from a snapshot of their file system, so that all files
//! are from one moment (BAK-9). The file system's own tools make it, and it
//! is removed when the backup ends, in whatever way.

use crate::backup::Source;
use crate::job::{Error, Result};
use crate::process;
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(120);
/// What every snapshot of ours is called, with the process and a random part.
pub(crate) const NAME: &str = ".xxbackup-";
/// The inode of the top of a btrfs subvolume.
const BTRFS_TOP: u64 = 256;

/// Whether empty directories with this inode in a snapshot stand for a
/// subvolume. Elsewhere the number has no meaning, and ext4 begins with it.
pub(crate) fn empty_inode(snapshot: &Path) -> io::Result<Option<u64>> {
    #[cfg(target_os = "linux")]
    {
        const MAGIC: i64 = 0x9123_683E;
        const EMPTY: u64 = 2;
        #[allow(clippy::unnecessary_cast)]
        let kind = rustix::fs::statfs(snapshot)?.f_type as i64;
        Ok((kind == MAGIC).then_some(EMPTY))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = snapshot;
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    /// Whatever the file system has. Without one the files are read as they
    /// are, with a warning.
    Auto,
    Btrfs,
    Zfs,
    /// Thin volumes only, which need no space set aside.
    Lvm,
}

impl std::str::FromStr for Provider {
    type Err = String;
    fn from_str(text: &str) -> std::result::Result<Self, String> {
        match text {
            "auto" => Ok(Self::Auto),
            "btrfs" => Ok(Self::Btrfs),
            "zfs" => Ok(Self::Zfs),
            "lvm" => Ok(Self::Lvm),
            _ => Err("expected auto, btrfs, zfs or lvm".into()),
        }
    }
}

/// A line of `/proc/self/mountinfo`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Mount {
    point: PathBuf,
    kind: String,
    /// The device, or the dataset.
    source: OsString,
    /// The directory of the file system that is mounted.
    root: PathBuf,
}

fn mounts(text: &[u8]) -> Vec<Mount> {
    let unescape = |field: &[u8]| {
        let mut out = Vec::with_capacity(field.len());
        let mut rest = field;
        while let Some((&byte, after)) = rest.split_first() {
            let octal = (byte == b'\\')
                .then(|| after.get(..3))
                .flatten()
                .and_then(|digits| str::from_utf8(digits).ok())
                .and_then(|digits| u8::from_str_radix(digits, 8).ok());
            match octal {
                Some(value) => {
                    out.push(value);
                    rest = &after[3..];
                }
                None => {
                    out.push(byte);
                    rest = after;
                }
            }
        }
        OsString::from_vec(out)
    };
    text.split(|&byte| byte == b'\n')
        .filter_map(|line| {
            let mut fields = line.split(|&byte| byte == b' ');
            let root = unescape(fields.nth(3)?).into();
            let point = unescape(fields.next()?).into();
            fields.find(|field| *field == b"-")?;
            let kind = String::from_utf8_lossy(fields.next()?).into_owned();
            let source = unescape(fields.next()?);
            Some(Mount {
                point,
                kind,
                source,
                root,
            })
        })
        .collect()
}

/// The mount that holds a path without symlinks. The last of several on one
/// directory hides the others.
fn mount_of<'a>(mounts: &'a [Mount], path: &Path) -> Option<&'a Mount> {
    mounts
        .iter()
        .filter(|mount| path.starts_with(&mount.point))
        .max_by_key(|mount| mount.point.components().count())
}

/// Something that a snapshot does not have.
pub(crate) struct Missing {
    pub path: PathBuf,
    pub message: String,
    /// Whether this backup is worse for it.
    pub partial: bool,
}

/// The snapshots of one backup.
#[derive(Default)]
pub(crate) struct Snapshots {
    undo: Vec<Undo>,
    /// Which directory is at which place in a snapshot.
    made: Vec<(PathBuf, PathBuf)>,
    pub missing: Vec<Missing>,
}

enum Undo {
    Run(Vec<OsString>),
    RemoveDir(PathBuf),
}

impl Undo {
    fn run(self) -> Result<()> {
        match self {
            Self::Run(command) => run(&command, &|| Ok(())).map(drop),
            Self::RemoveDir(path) => Ok(fs::remove_dir(path)?),
        }
    }
}

fn run(command: &[OsString], cancelled: &dyn Fn() -> Result<()>) -> Result<String> {
    let (program, arguments) = command.split_first().expect("a command has a name");
    let name = command
        .iter()
        .take(3)
        .map(|word| word.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    process::output(
        Command::new(program).args(arguments).env("LC_ALL", "C"),
        &name,
        TIMEOUT,
        cancelled,
    )
}

fn words<const N: usize>(words: [&dyn AsRef<OsStr>; N]) -> Vec<OsString> {
    words.iter().map(|word| word.as_ref().to_owned()).collect()
}

fn joined(parts: &[&OsStr]) -> OsString {
    parts.iter().copied().collect()
}

impl Snapshots {
    /// Freeze the file systems of the sources and make them read from there.
    pub fn take(
        &mut self,
        provider: Provider,
        sources: &mut [Source],
        cancelled: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        if !cfg!(target_os = "linux") {
            return Err(Error::invalid_request(
                "file system snapshots work on Linux only",
            ));
        }
        let mounts = mounts(&fs::read("/proc/self/mountinfo")?);
        for source in sources {
            let meta = match source.disk.symlink_metadata() {
                Ok(meta) if meta.is_file() || meta.is_dir() => meta,
                // The scan tells what is wrong, or stores the symlink.
                _ => continue,
            };
            let real = source.disk.canonicalize()?;
            let mount = mount_of(&mounts, &real)
                .ok_or_else(|| Error::invalid_request("cannot find a mounted file system"))?;
            let made = self.freeze(provider, mount, &real, meta.dev(), cancelled);
            match made {
                Ok(from) => {
                    self.find_mounts(&mounts, &real, &source.disk);
                    source.from = Some(from);
                }
                Err(error) => {
                    cancelled()?;
                    if provider != Provider::Auto {
                        return Err(error);
                    }
                    self.missing.push(Missing {
                        path: source.disk.clone(),
                        message: format!("the files are read as they change: {error}"),
                        partial: true,
                    });
                }
            }
        }
        Ok(())
    }

    /// What is mounted below a source is not in its snapshot.
    fn find_mounts(&mut self, mounts: &[Mount], real: &Path, disk: &Path) {
        const WITHOUT_FILES: [&str; 22] = [
            "autofs",
            "binfmt_misc",
            "bpf",
            "cgroup",
            "cgroup2",
            "configfs",
            "debugfs",
            "devpts",
            "devtmpfs",
            "efivarfs",
            "fusectl",
            "hugetlbfs",
            "mqueue",
            "nsfs",
            "proc",
            "pstore",
            "ramfs",
            "rpc_pipefs",
            "securityfs",
            "sysfs",
            "tmpfs",
            "tracefs",
        ];
        for mount in mounts {
            if let Ok(rest) = mount.point.strip_prefix(real)
                && !rest.as_os_str().is_empty()
                && !WITHOUT_FILES.contains(&mount.kind.as_str())
            {
                self.missing.push(Missing {
                    path: disk.join(rest),
                    message: NOT_INSIDE.into(),
                    partial: true,
                });
            }
        }
    }

    /// Returns where the snapshot has `path`.
    fn freeze(
        &mut self,
        provider: Provider,
        mount: &Mount,
        path: &Path,
        device: u64,
        cancelled: &dyn Fn() -> Result<()>,
    ) -> Result<PathBuf> {
        let provider = match provider {
            Provider::Auto => match mount.kind.as_str() {
                "btrfs" => Provider::Btrfs,
                "zfs" => Provider::Zfs,
                _ => Provider::Lvm,
            },
            given => given,
        };
        let top = match provider {
            Provider::Btrfs => btrfs_top(mount, path)?,
            _ => mount.point.clone(),
        };
        let rest = path.strip_prefix(&top).map_err(io::Error::other)?;
        let known = self.made.iter().find(|(known, _)| *known == top);
        let base = match known {
            Some((_, base)) => base.clone(),
            None => {
                self.warn_of_old(provider, &top);
                let name = format!("{NAME}{}-{}", std::process::id(), random()?);
                let base = match provider {
                    Provider::Btrfs => self.btrfs(&top, &name, cancelled)?,
                    Provider::Zfs => self.zfs(mount, &name, cancelled)?,
                    _ => self.lvm(mount, &name, device, cancelled)?,
                };
                self.made.push((top.clone(), base.clone()));
                base
            }
        };
        // Joining nothing would add a slash.
        Ok(if rest.as_os_str().is_empty() {
            base
        } else {
            base.join(rest)
        })
    }

    /// Do something that `undo` takes back. It is known before the command
    /// runs, because a command that fails can have done a part.
    fn make(
        &mut self,
        command: &[OsString],
        undo: Vec<OsString>,
        cancelled: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        self.undo.push(Undo::Run(undo));
        run(command, cancelled).map(drop).inspect_err(|_| {
            if let Some(undo) = self.undo.pop() {
                let _ = undo.run();
            }
        })
    }

    fn btrfs(
        &mut self,
        top: &Path,
        name: &str,
        cancelled: &dyn Fn() -> Result<()>,
    ) -> Result<PathBuf> {
        let base = top.join(name);
        self.make(
            &words([&"btrfs", &"subvolume", &"snapshot", &"-r", &top, &base]),
            words([&"btrfs", &"subvolume", &"delete", &base]),
            cancelled,
        )?;
        Ok(base)
    }

    fn zfs(
        &mut self,
        mount: &Mount,
        name: &str,
        cancelled: &dyn Fn() -> Result<()>,
    ) -> Result<PathBuf> {
        if mount.kind != "zfs" {
            return Err(not_on(mount, "ZFS"));
        }
        // ZFS names do not begin with a dot.
        let name = &name[1..];
        let snapshot = joined(&[&mount.source, "@".as_ref(), name.as_ref()]);
        self.make(
            &words([&"zfs", &"snapshot", &snapshot]),
            words([&"zfs", &"destroy", &snapshot]),
            cancelled,
        )?;
        Ok(mount.point.join(".zfs/snapshot").join(name))
    }

    fn lvm(
        &mut self,
        mount: &Mount,
        name: &str,
        device: u64,
        cancelled: &dyn Fn() -> Result<()>,
    ) -> Result<PathBuf> {
        if !mount.source.as_bytes().starts_with(b"/dev/") {
            return Err(not_on(mount, "btrfs, ZFS or an LVM volume"));
        }
        let number = format!(
            "{}:{}",
            rustix::fs::major(device as _),
            rustix::fs::minor(device as _)
        );
        let volumes = run(
            &words([
                &"lvs",
                &"--noheadings",
                &"--separator",
                &"|",
                &"-o",
                &"lv_kernel_major,lv_kernel_minor,vg_name,lv_name,pool_lv",
            ]),
            cancelled,
        )?;
        let (group, volume) = thin_volume(&volumes, &number)?;
        // LVM names do not begin with a dot either.
        let name = &name[1..];
        let origin = format!("{group}/{volume}");
        let snapshot = format!("{group}/{name}");
        self.make(
            &words([
                &"lvcreate",
                &"--snapshot",
                &"--setactivationskip",
                &"n",
                &"--name",
                &name,
                &origin,
            ]),
            words([&"lvremove", &"--yes", &snapshot]),
            cancelled,
        )?;
        let point = tempfile::Builder::new()
            .prefix("xxbackup-lvm-")
            .tempdir()?
            .keep();
        self.undo.push(Undo::RemoveDir(point.clone()));
        // XFS does not mount two file systems with one UUID.
        let options = if mount.kind == "xfs" {
            "ro,nodev,nosuid,noexec,nouuid"
        } else {
            "ro,nodev,nosuid,noexec"
        };
        let device = Path::new("/dev").join(&snapshot);
        self.make(
            &words([
                &"mount",
                &"-t",
                &mount.kind,
                &"-o",
                &options,
                &device,
                &point,
            ]),
            words([&"umount", &point]),
            cancelled,
        )?;
        // A bind mount shows only a part of the volume.
        Ok(match mount.root.strip_prefix("/") {
            Ok(root) if !root.as_os_str().is_empty() => point.join(root),
            _ => point,
        })
    }

    /// A backup that was killed cannot clean up.
    fn warn_of_old(&mut self, provider: Provider, top: &Path) {
        let (place, prefix) = match provider {
            Provider::Btrfs => (top.to_owned(), NAME),
            Provider::Zfs => (top.join(".zfs/snapshot"), &NAME[1..]),
            _ => return,
        };
        for entry in fs::read_dir(&place).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let owner = name
                .to_str()
                .and_then(|name| name.strip_prefix(prefix))
                .and_then(|rest| rest.split_once('-'))
                .and_then(|(pid, _)| pid.parse().ok())
                .and_then(rustix::process::Pid::from_raw);
            let gone = owner.is_some_and(|pid| {
                rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH)
            });
            if gone {
                self.missing.push(Missing {
                    path: entry.path(),
                    message: "an earlier backup was killed and left this snapshot of the file \
                              system. It takes space until you delete it"
                        .into(),
                    partial: false,
                });
            }
        }
    }

    /// Remove all, the last first. Returns what went wrong.
    pub fn remove(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        while let Some(undo) = self.undo.pop() {
            if let Err(error) = undo.run() {
                errors.push(format!(
                    "a snapshot of the file system is still there: {error}"
                ));
            }
        }
        errors
    }
}

impl Drop for Snapshots {
    fn drop(&mut self) {
        self.remove();
    }
}

pub(crate) const NOT_INSIDE: &str =
    "this is another file system, which the snapshot does not have. Name it as a source too";

fn not_on(mount: &Mount, wanted: &str) -> Error {
    Error::invalid_request(format!(
        "{} is {} and not {wanted}",
        mount.point.display(),
        mount.kind
    ))
}

fn random() -> io::Result<String> {
    let mut bytes = [0; 6];
    io::Read::read_exact(&mut fs::File::open("/dev/urandom")?, &mut bytes)?;
    Ok(hex::encode(bytes))
}

/// The top of the subvolume that holds a path.
fn btrfs_top(mount: &Mount, path: &Path) -> Result<PathBuf> {
    if mount.kind != "btrfs" {
        return Err(not_on(mount, "btrfs"));
    }
    for directory in path.ancestors() {
        if directory.metadata()?.ino() == BTRFS_TOP {
            return Ok(directory.to_owned());
        }
        if directory == mount.point {
            break;
        }
    }
    Err(Error::invalid_request(format!(
        "{} shows only a part of a btrfs subvolume",
        mount.point.display()
    )))
}

/// Find a volume by its device number in what `lvs` prints.
fn thin_volume(lines: &str, number: &str) -> Result<(String, String)> {
    for line in lines.lines() {
        let fields: Vec<_> = line.trim().split('|').collect();
        if let [major, minor, group, volume, pool] = fields[..]
            && format!("{major}:{minor}") == number
        {
            if pool.is_empty() {
                return Err(Error::invalid_request(format!(
                    "{group}/{volume} is not a thin LVM volume"
                )));
            }
            return Ok((group.into(), volume.into()));
        }
    }
    Err(Error::invalid_request("the device is not an LVM volume"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTS: &[u8] = b"22 1 0:20 / / rw,relatime shared:1 - btrfs /dev/sda2 rw,subvol=/@\n\
        30 22 0:30 / /proc rw - proc proc rw\n\
        31 22 0:41 / /tank/my\\040data rw,noatime shared:5 master:2 - zfs tank/my\\040data rw\n\
        32 22 253:3 /sub /srv rw - xfs /dev/mapper/vg-srv rw\n\
        33 22 0:50 / /srv rw - ext4 /dev/sdb1 rw\n\
        broken line\n";

    #[test]
    fn paths_find_their_mounts() {
        let mounts = mounts(MOUNTS);
        assert_eq!(mounts.len(), 5);
        let kind = |path: &str| mount_of(&mounts, Path::new(path)).unwrap().kind.clone();
        assert_eq!(kind("/home/me"), "btrfs");
        assert_eq!(kind("/tank/my data/x"), "zfs");
        assert_eq!(kind("/tank/my database"), "btrfs");
        // The later one hides the other.
        assert_eq!(kind("/srv/x"), "ext4");
        assert_eq!(mounts[2].source, "tank/my data");
        assert_eq!(mounts[3].root, Path::new("/sub"));
    }

    #[test]
    fn only_file_systems_with_files_are_missed() {
        let mut snapshots = Snapshots::default();
        snapshots.find_mounts(&mounts(MOUNTS), Path::new("/"), Path::new("/"));
        let paths: Vec<_> = snapshots.missing.iter().map(|m| m.path.clone()).collect();
        let expected = ["/tank/my data", "/srv", "/srv"].map(PathBuf::from);
        assert_eq!(paths, expected);
    }

    #[test]
    fn thin_volumes_are_found_by_number() {
        let lines = "  253|3|vg|srv|pool\n  253|4|vg|thick|\n  -1|-1|vg|off|pool\n";
        let found = thin_volume(lines, "253:3").unwrap();
        assert_eq!(found, ("vg".to_owned(), "srv".to_owned()));
        assert!(thin_volume(lines, "253:4").is_err());
        assert!(thin_volume(lines, "8:1").is_err());
    }

    #[test]
    fn what_a_failed_command_did_is_taken_back() {
        let temp = tempfile::tempdir().unwrap();
        let (a, b) = (temp.path().join("a"), temp.path().join("b"));
        let mut snapshots = Snapshots::default();
        let sh = |script: String| words([&"sh", &"-c", &script]);
        let make = |path: &Path| sh(format!("mkdir '{}'", path.display()));
        let undo = |path: &Path| words([&"rmdir", &path]);
        snapshots.make(&make(&a), undo(&a), &|| Ok(())).unwrap();
        let broken = sh(format!("mkdir '{}'; exit 1", b.display()));
        assert!(snapshots.make(&broken, undo(&b), &|| Ok(())).is_err());
        assert!(a.exists() && !b.exists());
        drop(snapshots);
        assert!(!a.exists());
    }
}
