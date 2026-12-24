//! The Mac's raw disk device, opened for writing (MAC-D6).

use std::fs::File;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

impl RawDisk {
    /// The size every write must be a multiple of; 4096 when the device doesn't say.
    pub fn block_size(&self) -> usize {
        // <sys/disk.h>: DKIOCGETBLOCKSIZE is _IOR('d', 24, uint32_t).
        const DKIOCGETBLOCKSIZE: libc::c_ulong = 0x4004_6418;
        let mut size = 0u32;
        // SAFETY: the call fills one u32, on a descriptor this struct owns.
        let got = unsafe {
            libc::ioctl(
                std::os::fd::AsRawFd::as_raw_fd(&self.0),
                DKIOCGETBLOCKSIZE,
                &mut size,
            )
        };
        if got == 0 && size.is_power_of_two() && size >= 512 {
            size as usize
        } else {
            4096
        }
    }
}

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
    open_for(device, true)
}

/// The same for reading only: nothing on the drive can be changed through what this gives.
pub fn open_for_reading(device: &Path) -> io::Result<RawDisk> {
    open_for(device, false)
}

/// Mount what is on the disk again.
pub fn mount_again(device: &Path) -> Result<(), String> {
    crate::drives::diskutil_run(&["mountDisk", &device.to_string_lossy()], None)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn open_for(device: &Path, write: bool) -> io::Result<RawDisk> {
    let device_text = device.to_string_lossy().into_owned();
    crate::drives::diskutil_run(&["unmountDisk", &device_text], None)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let raw = raw_device(device);
    let file = match File::options().read(true).write(write).open(&raw) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => authopen(&raw, write)?,
        Err(e) => return Err(e),
    };
    // Another copy of the app may be writing to it: Disk Imager runs beside xxplorer. Linux has
    // `O_EXCL` for this.
    match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        Err(rustix::io::Errno::WOULDBLOCK) => {
            return Err(io::Error::other("Another program is using this drive."));
        }
        Err(e) => tracing::warn!("no lock on {}: {e}", raw.display()),
        Ok(()) => {}
    }
    // Skip the cache for what is written and read back, so verify reads the stick.
    // SAFETY: a plain fcntl on a descriptor this function owns.
    unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&file), libc::F_NOCACHE, 1) };
    Ok(RawDisk(file))
}

/// `authopen -stdoutpipe -o FLAGS DEVICE`: macOS asks for an administrator, then passes the
/// descriptor back as `SCM_RIGHTS` on our end of a socket pair.
fn authopen(raw: &Path, write: bool) -> io::Result<File> {
    let flags = if write { libc::O_RDWR } else { libc::O_RDONLY };
    let (ours, theirs) = UnixStream::pair()?;
    let mut child = Command::new("/usr/libexec/authopen")
        .arg("-stdoutpipe")
        .args(["-o", &flags.to_string()])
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
    use super::super::read_snapshot;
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

    /// IMG-I5 on a Mac: an attached image that stands in for a stick is saved byte for byte,
    /// and what was mounted is mounted again.
    /// `cargo test -p xx-sys --lib saves_a_drive -- --ignored`.
    #[test]
    #[ignore = "attaches a disk image it makes"]
    fn saves_a_drive_to_an_image() {
        use super::super::{Failed, Save, save};
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        let stick = folder.join("stick.dmg");
        let stick = stick.to_str().unwrap();
        let hdiutil = |args: &[&str]| {
            let out = Command::new("/usr/bin/hdiutil").args(args).output();
            let out = out.unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        hdiutil(&[
            "create", "-quiet", "-size", "40m", "-fs", "MS-DOS", "-volname", "XXSAVE", stick,
        ]);
        let mounts = folder.to_str().unwrap();
        let said = hdiutil(&["attach", "-nobrowse", "-mountroot", mounts, stick]);
        let device = PathBuf::from(said.split_whitespace().next().unwrap());
        struct Detach(PathBuf);
        impl Drop for Detach {
            fn drop(&mut self) {
                let _ = Command::new("/usr/bin/hdiutil")
                    .args(["detach", "-force"])
                    .arg(&self.0)
                    .output();
            }
        }
        let _detach = Detach(device.clone());
        std::fs::write(folder.join("XXSAVE/hello.txt"), "hello from the stick").unwrap();

        let snapshot = read_snapshot().unwrap();
        let (targets, refused) = xx_image::targets::sort(&snapshot, None, None, Some(&folder));
        let target = targets.iter().find(|t| t.block.device == device);
        let target = target.unwrap_or_else(|| panic!("{refused:?}"));
        assert!(target.mounted());
        let out = folder.join("out.img");
        let go = AtomicBool::new(false);
        let to = |folder: PathBuf| Save {
            drive: target.identity(),
            folder,
            tests_in: Some(dir.path().canonicalize().unwrap()),
        };
        // Somewhere on the drive itself is no place for its image.
        let file = File::create_new(&out).unwrap();
        let refused = save(&to(folder.join("XXSAVE")), file, &go, &|_| {}).unwrap_err();
        assert!(matches!(refused, Failed::Untouched(_)), "{refused:?}");

        let file = File::options().read(true).write(true).open(&out).unwrap();
        let report = save(&to(folder.clone()), file, &go, &|_| {}).unwrap();
        assert_eq!(report.written, target.block.size);
        assert_eq!(std::fs::metadata(&out).unwrap().len(), target.block.size);
        let mounted = |snapshot: &xx_image::Snapshot| {
            snapshot.blocks.iter().any(|b| {
                b.partition_of.as_deref() == Some(target.block.object.as_str())
                    && !b.mount_points.is_empty()
            })
        };
        assert!(mounted(&read_snapshot().unwrap()), "it is mounted again");
        let saved = std::fs::read(&out).unwrap();
        let text = b"hello from the stick";
        assert!(saved.windows(text.len()).any(|part| part == text));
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
        assert_eq!(file.block_size(), 512);
        let second = open(&again.block.device).err().unwrap();
        assert!(second.to_string().contains("Another program"), "{second}");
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
