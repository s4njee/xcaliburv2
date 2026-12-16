//! The Disk Imager on a Mac (MAC-D6): the drives an image may go to, judged by
//! `xx_image::targets` from what `diskutil` says ([`crate::diskutil`]), and the raw device
//! (`/dev/rdiskN`) opened for writing.
//!
//! Rights: a device the user owns (a disk image they attached) is opened directly. Any other
//! goes through `/usr/libexec/authopen -stdoutpipe`, which asks for an administrator in the
//! system's own dialog and hands back the open descriptor over a socket; no root helper, and
//! the password never passes through here. That path couldn't be tried over ssh (spike notes in
//! `spikes/mac-imager/RESULTS.md`).

use std::fs::File;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use xx_image::targets::{Block, Drive, Snapshot};

/// The imager's view of the disks, from Format's: whole disks, their partitions, and APFS
/// volumes as cleartext on the partition that holds their container (so their mounts count).
pub fn snapshot(disks: &crate::format::Snapshot) -> Snapshot {
    Snapshot {
        drives: disks
            .drives
            .iter()
            .map(|d| Drive {
                object: d.object.clone(),
                vendor: d.vendor.clone(),
                model: d.model.clone(),
                serial: d.serial.clone(),
                wwn: d.wwn.clone(),
                size: d.size,
                removable: d.removable,
                media_removable: d.media_removable,
                bus: d.bus.clone(),
            })
            .collect(),
        blocks: disks
            .blocks
            .iter()
            .map(|b| Block {
                object: b.object.clone(),
                device: b.device.clone(),
                number: 0,
                drive: b.drive.clone(),
                partition_of: b.partition_of.clone(),
                crypto_backing: b.crypto_backing.clone(),
                size: b.size,
                label: b.label.clone(),
                fs_type: b.fs_type.clone(),
                mount_points: b.mount_points.clone(),
                swap_active: b.swap_active,
                hint_system: b.hint_system,
                loop_file: b.loop_file.clone(),
                time_machine: b.time_machine,
            })
            .collect(),
    }
}

/// Every disk, read now.
pub fn read_snapshot() -> Result<Snapshot, String> {
    crate::diskutil::read_snapshot().map(|s| snapshot(&s))
}

/// `/dev/rdisk4` for `/dev/disk4`: the raw device, without the buffer cache (spike: 4× faster).
pub fn raw_device(device: &Path) -> PathBuf {
    let name = device
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.strip_prefix("disk") {
        Some(rest) => device.with_file_name(format!("rdisk{rest}")),
        None => device.to_path_buf(),
    }
}

/// A raw disk for `xx_image::write`. Synced with `fsync`: `File::sync_all` asks for
/// `F_FULLFSYNC`, which a raw device refuses with ENOTTY (measured).
pub struct RawDisk(pub File);

impl io::Read for RawDisk {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl io::Write for RawDisk {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl io::Seek for RawDisk {
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        self.0.seek(pos)
    }
}

impl xx_image::Device for RawDisk {
    fn sync(&mut self) -> io::Result<()> {
        rustix::fs::fsync(&self.0).map_err(io::Error::from)
    }
}

/// Unmount every volume on the disk, then open its raw device for reading and writing.
pub fn open(device: &Path) -> io::Result<RawDisk> {
    let device_text = device.to_string_lossy().into_owned();
    crate::drives::diskutil_run(&["unmountDisk", &device_text], None)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let raw = raw_device(device);
    let file = match File::options().read(true).write(true).open(&raw) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => authopen(&raw)?,
        Err(e) => return Err(e),
    };
    // Skip the cache for what is written and read back, so verify reads the stick.
    // SAFETY: a plain fcntl on a descriptor this function owns.
    unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&file), libc::F_NOCACHE, 1) };
    Ok(RawDisk(file))
}

/// `authopen -stdoutpipe -o O_RDWR DEVICE`: macOS asks for an administrator, then passes the
/// descriptor back as `SCM_RIGHTS` on our end of a socket pair.
fn authopen(raw: &Path) -> io::Result<File> {
    let (ours, theirs) = UnixStream::pair()?;
    let mut child = Command::new("/usr/libexec/authopen")
        .arg("-stdoutpipe")
        .args(["-o", &libc::O_RDWR.to_string()])
        .arg(raw)
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(theirs))
        .stderr(Stdio::piped())
        .spawn()?;
    let fd = receive_fd(&ours);
    let status = child.wait()?;
    match fd {
        Some(fd) => Ok(File::from(fd)),
        None if status.code() == Some(255) || status.code() == Some(1) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "macOS didn't give access to the drive",
        )),
        None => Err(io::Error::other(format!("authopen ended with {status}"))),
    }
}

/// One descriptor sent as `SCM_RIGHTS` on `socket`.
fn receive_fd(socket: &UnixStream) -> Option<OwnedFd> {
    use std::os::fd::AsRawFd;
    let mut data = [0u8; 16];
    let mut iov = libc::iovec {
        iov_base: data.as_mut_ptr().cast(),
        iov_len: data.len(),
    };
    // Room for one int's control message.
    let mut control = [0u64; 4];
    // SAFETY: zeroed msghdr is valid; every pointer set below outlives the call.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = std::mem::size_of_val(&control) as libc::socklen_t;
    // SAFETY: msg points at buffers owned by this frame.
    let n = unsafe { libc::recvmsg(socket.as_raw_fd(), &mut msg, 0) };
    if n < 0 {
        return None;
    }
    // SAFETY: walking the control buffer the kernel filled, with its own macros.
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let fd = std::ptr::read_unaligned(libc::CMSG_DATA(cmsg).cast::<i32>());
                return (fd >= 0).then(|| OwnedFd::from_raw_fd(fd));
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn raw_devices() {
        assert_eq!(
            raw_device(Path::new("/dev/disk4")),
            Path::new("/dev/rdisk4")
        );
        assert_eq!(
            raw_device(Path::new("/dev/rdisk4")),
            Path::new("/dev/rdisk4")
        );
    }

    /// MAC-D6 on a Mac, with disk images standing in for USB sticks: an ISO made by hdiutil is
    /// written to a blank attached image's raw device and verified; the Mac's own disks and an
    /// image outside the test folder are refused.
    /// `cargo test -p xx-sys --lib writes_an_iso -- --ignored`.
    #[test]
    #[ignore = "attaches disk images it makes and writes to one"]
    fn writes_an_iso_to_an_image_and_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        let content = folder.join("content");
        std::fs::create_dir(&content).unwrap();
        std::fs::write(content.join("hello.txt"), vec![b'x'; 3 << 20]).unwrap();
        let iso = folder.join("test.iso");
        let made = Command::new("/usr/bin/hdiutil")
            .args(["makehybrid", "-quiet", "-iso", "-joliet", "-o"])
            .arg(&iso)
            .arg(&content)
            .status()
            .unwrap();
        assert!(made.success());
        let blank = folder.join("stick.dmg");
        let made = Command::new("/usr/bin/hdiutil")
            .args(["create", "-quiet", "-size", "32m", "-layout", "NONE"])
            .arg(&blank)
            .status()
            .unwrap();
        assert!(made.success());
        let out = Command::new("/usr/bin/hdiutil")
            .args(["attach", "-nomount", "-noverify"])
            .arg(&blank)
            .output()
            .unwrap();
        assert!(out.status.success());
        let device = PathBuf::from(
            String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .next()
                .unwrap(),
        );
        struct Detach(PathBuf);
        impl Drop for Detach {
            fn drop(&mut self) {
                let _ = Command::new("/usr/bin/hdiutil")
                    .arg("detach")
                    .arg("-force")
                    .arg(&self.0)
                    .output();
            }
        }
        let _detach = Detach(device.clone());

        let image = xx_image::inspect(&iso).unwrap();
        let snapshot = read_snapshot().unwrap();
        let (targets, refused) =
            xx_image::targets::sort(&snapshot, None, image.size, Some(&folder));
        assert_eq!(targets.len(), 1, "{targets:#?} {refused:#?}");
        let target = &targets[0];
        assert_eq!(target.block.device, device);
        let disk0 = refused.iter().find(|(d, _)| d == Path::new("/dev/disk0"));
        assert!(disk0.is_some(), "the internal disk is refused: {refused:?}");
        // Outside the test folder the same image is refused.
        let (none, _) = xx_image::targets::sort(&snapshot, None, image.size, None);
        assert!(none.is_empty());

        let again = xx_image::targets::recheck(
            &target.identity(),
            &read_snapshot().unwrap(),
            None,
            image.size,
            Some(&folder),
        )
        .unwrap();
        let mut file = open(&again.block.device).unwrap();
        let report = xx_image::write(
            &image,
            &mut file,
            &xx_image::Options {
                align: 512,
                ..Default::default()
            },
            &AtomicBool::new(false),
            &|_| {},
        )
        .unwrap();
        assert!(report.verified);
        assert_eq!(report.written, std::fs::metadata(&iso).unwrap().len());
        // What the stick holds now is the ISO, byte for byte.
        drop(file);
        let written = std::fs::read(&iso).unwrap();
        let mut back = vec![0u8; written.len()];
        use std::io::Read;
        File::open(raw_device(&device))
            .unwrap()
            .read_exact(&mut back)
            .unwrap();
        assert!(back == written);
    }
}
