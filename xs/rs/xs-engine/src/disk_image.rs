//! Local whole-device imaging. The wire protocol's rsync-compatible special
//! file handling is a separate path and never silently decompresses its input.

use crate::cli::Cli;
use crate::job_display::Mode;
use std::fs;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;

/// A wire transfer may still write raw bytes to special files. For block devices
/// the receiver enforces the same busy/removable policy without a force override.
pub(super) fn open_sync_device(path: &Path, bytes: u64) -> std::io::Result<fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let expected = fs::symlink_metadata(path)?;
    if expected.file_type().is_block_device() {
        #[cfg(target_os = "linux")]
        return linux::open_sync_block(path, &expected, bytes);
        #[cfg(not(target_os = "linux"))]
        return Err(std::io::Error::other("block-device writes are supported on Linux"));
    }
    let file = fs::OpenOptions::new().write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let opened = file.metadata()?;
    if !opened.file_type().is_char_device() || opened.rdev() != expected.rdev() {
        return Err(std::io::Error::other("device changed before it was opened"));
    }
    Ok(file)
}

pub(super) fn run(cli: &Cli) -> Option<i32> {
    let imaging = || -> Option<bool> {
        let [src, dest] = cli.paths.as_slice() else { return None };
        if cli.watch || cli.options.list_only || cli.paths.iter().any(|p| crate::cli::parse_remote(p).remote) {
            return None;
        }
        let block = |p: &Path| fs::metadata(p).is_ok_and(|m| m.file_type().is_block_device());
        if cli.options.write_devices && block(Path::new(dest)) {
            Some(true)
        } else if block(Path::new(src))
            && fs::metadata(dest).map_or_else(|e| e.kind() == std::io::ErrorKind::NotFound, |m| m.is_file())
            && xc_core::codec::Filter::from_suffix(Path::new(dest)).is_some()
        {
            Some(false)
        } else {
            None
        }
    };
    let Some(writing) = imaging() else {
        if cli.force_device || cli.no_verify {
            eprintln!("xs-rs: --force-device and --no-verify need a local block-device target with --write-devices");
            return Some(2);
        }
        return None;
    };
    if !writing && (cli.force_device || cli.no_verify) {
        eprintln!("xs-rs: --force-device and --no-verify are only for writing an image to a block device");
        return Some(2);
    }
    if cli.options.del || cli.options.files_from_set || cli.options.object_store {
        eprintln!("xs-rs: --delete, --files-from and object storage cannot be combined with device imaging");
        return Some(2);
    }
    #[cfg(target_os = "linux")]
    {
        crate::signals::cooperative_io();
        let mode = match (cli.progress, cli.progress_mode) {
            (Some(true), crate::progress::Mode::Json) => Mode::Json,
            (Some(true), _) => Mode::Always,
            (Some(false), _) => Mode::Never,
            (None, _) => Mode::Auto,
        };
        Some(linux::run(cli, writing, mode))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = Mode::Auto;
        eprintln!("xs-rs: whole-device imaging is supported on Linux");
        Some(3)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::job_display::Display;
    use crate::signals::IO_CANCELLED;
    use std::collections::BTreeSet;
    use std::fs::{File, Metadata, OpenOptions};
    use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::PathBuf;
    use std::sync::atomic::Ordering::Relaxed;
    use std::sync::Mutex;
    use xc_core::codec::Filter;
    use xx_image::{Device, Phase};

    const BLKGETSIZE64: libc::Ioctl = 0x8008_1272_u32 as libc::Ioctl;
    const BLKGETDISKSEQ: libc::Ioctl = 0x8008_1280_u32 as libc::Ioctl;

    type Dev = (u32, u32);

    fn dev_number(raw: u64) -> Dev {
        (libc::major(raw), libc::minor(raw))
    }

    fn parse_dev(s: &str) -> Option<Dev> {
        let (major, minor) = s.trim().split_once(':')?;
        Some((major.parse().ok()?, minor.parse().ok()?))
    }

    fn sys_dev(dev: Dev) -> PathBuf {
        PathBuf::from(format!("/sys/dev/block/{}:{}", dev.0, dev.1))
    }

    fn node_dev(node: &Path) -> io::Result<Dev> {
        parse_dev(&fs::read_to_string(node.join("dev"))?).ok_or_else(|| io::Error::other("invalid sysfs device number"))
    }

    fn attr(node: &Path, name: &str) -> Option<String> {
        fs::read_to_string(node.join(name)).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
    }

    fn size(node: &Path) -> io::Result<u64> {
        attr(node, "size")
            .and_then(|s| s.parse::<u64>().ok())
            .and_then(|n| n.checked_mul(512))
            .ok_or_else(|| io::Error::other("cannot determine the device capacity"))
    }

    fn children(node: &Path) -> io::Result<Vec<PathBuf>> {
        let mut parts = Vec::new();
        for entry in fs::read_dir(node)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && entry.path().join("partition").is_file() {
                parts.push(entry.path());
            }
        }
        parts.sort();
        Ok(parts)
    }

    fn affected(node: &Path, seen: &mut BTreeSet<Dev>) -> io::Result<()> {
        if !seen.insert(node_dev(node)?) {
            return Ok(());
        }
        for part in children(node)? {
            affected(&part, seen)?;
        }
        for holder in fs::read_dir(node.join("holders"))? {
            affected(&holder?.path().canonicalize()?, seen)?;
        }
        Ok(())
    }

    fn mounted_or_swap(devices: &BTreeSet<Dev>, mountinfo: &str, swaps: &str) -> Option<String> {
        for line in mountinfo.lines() {
            let fields: Vec<_> = line.split_ascii_whitespace().collect();
            let dev = fields.get(2).and_then(|s| parse_dev(s));
            let source = fields.iter().position(|&s| s == "-").and_then(|i| fields.get(i + 2));
            let backing = source.and_then(|s| named_devs(s).map(|d| d.0));
            if dev.is_some_and(|d| devices.contains(&d)) || backing.is_some_and(|d| devices.contains(&d)) {
                return Some(format!("mounted at {}", fields.get(4).unwrap_or(&"?")));
            }
        }
        for line in swaps.lines().skip(1) {
            if let Some(path) = line.split_ascii_whitespace().next() {
                if named_devs(path)
                    .is_some_and(|(file, rdev)| devices.contains(&file) || rdev.is_some_and(|r| devices.contains(&r)))
                {
                    return Some(format!("active swap at {path}"));
                }
            }
        }
        None
    }

    fn named_devs(escaped: &str) -> Option<(Dev, Option<Dev>)> {
        use std::os::unix::ffi::OsStrExt;
        let mut decoded = Vec::with_capacity(escaped.len());
        let mut input = escaped.as_bytes();
        while let Some((&c, rest)) = input.split_first() {
            if c == b'\\' && rest.len() >= 3 && rest[..3].iter().all(|&b| (b'0'..=b'7').contains(&b)) {
                let octal = (u16::from(rest[0] - b'0') << 6) | (u16::from(rest[1] - b'0') << 3) | u16::from(rest[2] - b'0');
                decoded.push(u8::try_from(octal).ok()?);
                input = &rest[3..];
            } else {
                decoded.push(c);
                input = rest;
            }
        }
        let meta = fs::metadata(std::ffi::OsStr::from_bytes(&decoded)).ok()?;
        if meta.file_type().is_block_device() {
            let dev = dev_number(meta.rdev());
            Some((dev, Some(dev)))
        } else {
            Some((dev_number(meta.dev()), None))
        }
    }

    fn file_on_device(file: &File, devices: &BTreeSet<Dev>) -> io::Result<bool> {
        if devices.contains(&dev_number(file.metadata()?.dev())) {
            return Ok(true);
        }
        // Filesystems such as btrfs can have a synthetic st_dev. Match the
        // mount's block source as well, using the already open fd.
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
        let id = info.lines().find_map(|line| line.strip_prefix("mnt_id:").map(str::trim));
        let mounts = fs::read_to_string("/proc/self/mountinfo")?;
        Ok(mounts
            .lines()
            .find(|line| line.split_whitespace().next() == id)
            .is_some_and(|line| mounted_or_swap(devices, line, "").is_some()))
    }

    struct Target {
        rdev: u64,
        diskseq: Option<u64>,
        size: u64,
        node: PathBuf,
        devices: BTreeSet<Dev>,
        model: String,
        parts: Vec<(String, u64)>,
        removable: bool,
    }

    impl Target {
        fn inspect(meta: &Metadata) -> io::Result<Self> {
            if !meta.file_type().is_block_device() {
                return Err(io::Error::other("not a block device"));
            }
            let node = sys_dev(dev_number(meta.rdev())).canonicalize()?;
            if node.join("partition").exists() {
                return Err(io::Error::other("choose the whole disk, not a partition"));
            }
            let mut devices = BTreeSet::new();
            affected(&node, &mut devices)?;
            let model = attr(&node, "device/model")
                .or_else(|| attr(&node, "device/name"))
                .or_else(|| attr(&node, "dm/name"))
                .unwrap_or_else(|| "unknown model".into());
            let parts = children(&node)?
                .into_iter()
                .map(|p| Ok((p.file_name().unwrap_or_default().to_string_lossy().into_owned(), size(&p)?)))
                .collect::<io::Result<Vec<_>>>()?;
            let removable = attr(&node, "removable").as_deref() == Some("1")
                || node.components().any(|c| {
                    let b = c.as_os_str().as_bytes();
                    b == b"mmc_host" || (b.starts_with(b"usb") && !b[3..].is_empty() && b[3..].iter().all(u8::is_ascii_digit))
                });
            Ok(Self {
                rdev: meta.rdev(),
                diskseq: attr(&node, "diskseq").and_then(|s| s.parse().ok()),
                size: size(&node)?,
                node,
                devices,
                model,
                parts,
                removable,
            })
        }

        fn check(&self, source: Option<&File>, force: bool) -> io::Result<()> {
            if self.size == 0 {
                return Err(io::Error::other("device has no media"));
            }
            if let Some(source) = source {
                if file_on_device(source, &self.devices)? {
                    return Err(io::Error::other("the target holds the source image"));
                }
            }
            if force {
                return Ok(());
            }
            if let Some(use_) =
                mounted_or_swap(&self.devices, &fs::read_to_string("/proc/self/mountinfo")?, &fs::read_to_string("/proc/swaps")?)
            {
                return Err(io::Error::other(use_));
            }
            if !self.removable {
                return Err(io::Error::other("device is not removable"));
            }
            Ok(())
        }

        fn open(&self, path: &Path, source: Option<&File>, force: bool) -> io::Result<File> {
            let open = |flags| OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK | flags).open(path);
            let file = match open(libc::O_EXCL) {
                Err(e) if force && e.raw_os_error() == Some(libc::EBUSY) => open(0)?,
                result => result?,
            };
            let meta = file.metadata()?;
            if !meta.file_type().is_block_device()
                || meta.rdev() != self.rdev
                || self.diskseq.is_some_and(|seq| ioctl_u64(&file, BLKGETDISKSEQ).ok() != Some(seq))
                || ioctl_u64(&file, BLKGETSIZE64)? != self.size
            {
                return Err(io::Error::other("device changed before it was opened"));
            }
            let fresh = Target::inspect(&meta)?;
            if fresh.node != self.node
                || fresh.size != self.size
                || fresh.diskseq != self.diskseq
                || fresh.devices != self.devices
                || fresh.parts != self.parts
            {
                return Err(io::Error::other("device layout or identity changed before writing"));
            }
            fresh.check(source, force)?;
            Ok(file)
        }
    }

    pub(super) fn open_sync_block(path: &Path, meta: &Metadata, bytes: u64) -> io::Result<File> {
        let target = Target::inspect(meta)?;
        target.check(None, false)?;
        if bytes > target.size {
            return Err(io::Error::other("data is larger than the target device"));
        }
        target.open(path, None, false)
    }

    fn ioctl_u64(file: &File, command: libc::Ioctl) -> io::Result<u64> {
        let mut result = 0u64;
        // SAFETY: both Linux ioctls above write a u64 to the argument.
        if unsafe { libc::ioctl(file.as_raw_fd(), command, &mut result) } == 0 {
            Ok(result)
        } else {
            Err(io::Error::last_os_error())
        }
    }

    struct BoundedDisk {
        file: File,
        size: u64,
        pos: u64,
    }

    impl Read for BoundedDisk {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            let n = self.file.read(bytes)?;
            self.pos += n as u64;
            Ok(n)
        }
    }
    impl Write for BoundedDisk {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() as u64 > self.size.saturating_sub(self.pos) {
                return Err(io::Error::from_raw_os_error(libc::ENOSPC));
            }
            let n = self.file.write(bytes)?;
            self.pos += n as u64;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.file.flush()
        }
    }
    impl Seek for BoundedDisk {
        fn seek(&mut self, at: SeekFrom) -> io::Result<u64> {
            self.pos = self.file.seek(at)?;
            Ok(self.pos)
        }
    }
    impl Device for BoundedDisk {
        fn sync(&mut self) -> io::Result<()> {
            self.file.sync_all()?;
            // Drop clean page-cache pages when supported so verification reads the device.
            // SAFETY: the descriptor is open and no pointer arguments are involved.
            unsafe { libc::posix_fadvise(self.file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
            Ok(())
        }
    }

    fn inspect_image(file: &mut File, path: &Path) -> io::Result<(Filter, Option<u64>)> {
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(io::Error::other("image must be a nonempty regular file"));
        }
        let mut head = Vec::with_capacity(8);
        (&mut *file).take(8).read_to_end(&mut head)?;
        file.rewind()?;
        let filter = Filter::detect(&head);
        if filter == Filter::Bzip3 || (filter == Filter::None && Filter::from_suffix(path).is_some()) {
            return Err(io::Error::other("invalid or unsupported compressed image"));
        }
        if filter == Filter::None
            && (head.starts_with(b"PK\x03\x04") || head.starts_with(b"7z\xbc\xaf\x27\x1c") || head.starts_with(b"Rar!"))
        {
            return Err(io::Error::other("extract the disk image from its archive before writing"));
        }
        Ok((filter, (filter == Filter::None).then_some(meta.len())))
    }

    fn image_writer(
        file: File,
        filter: Filter,
        total: Option<u64>,
        disk: &mut dyn Device,
        verify: bool,
        cancel: &std::sync::atomic::AtomicBool,
        progress: &(dyn Fn(xx_image::Progress) + Sync),
    ) -> Result<xx_image::Report, xx_image::engine::Error> {
        let options = xx_image::Options { verify, align: 1, ..Default::default() };
        xx_image::engine::write_from(
            move || filter.reader(BufReader::with_capacity(1 << 20, file)).map_err(io::Error::other),
            total,
            disk,
            &options,
            cancel,
            progress,
        )
    }

    fn flash(cli: &Cli, src: &Path, dest: &Path, display: &Mutex<Display>) -> Result<u64, (i32, String)> {
        let fail = |e: io::Error| (1, e.to_string());
        let refuse = |e: io::Error| (3, e.to_string());
        let mut source = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(src).map_err(fail)?;
        let (filter, total) = inspect_image(&mut source, src).map_err(fail)?;
        let target = Target::inspect(&dest.metadata().map_err(refuse)?).map_err(refuse)?;
        // Even quiet mode prints what is about to be erased. For JSON, keep the stream NDJSON.
        let mut description = format!("{} — {} ({})", dest.display(), target.model, x_term::fmt::size(target.size));
        if target.parts.is_empty() {
            description.push_str("; no partitions");
        } else {
            for (name, n) in &target.parts {
                description.push_str(&format!("\n  {name} ({})", x_term::fmt::size(*n)));
            }
        }
        display.lock().unwrap().notice("target", &description);
        target.check(Some(&source), cli.force_device).map_err(refuse)?;
        if total.is_some_and(|n| n > target.size) {
            return Err((3, "image is larger than the device".into()));
        }
        if cli.options.dry_run {
            return Ok(0);
        }
        if IO_CANCELLED.load(Relaxed) {
            return Err((20, "cancelled before writing".into()));
        }
        let file = target.open(dest, Some(&source), cli.force_device).map_err(refuse)?;
        let mut disk = BoundedDisk { file, pos: 0, size: target.size };
        let report = image_writer(source, filter, total, &mut disk, !cli.no_verify, &IO_CANCELLED, &|p| {
            let phase = match p.phase {
                Phase::Writing => "Writing",
                Phase::Syncing => "Syncing",
                Phase::Verifying => "Verifying",
            };
            display.lock().unwrap().progress(phase, p.done, p.total);
        })
        .map_err(|e| {
            let code = if matches!(e, xx_image::engine::Error::Cancelled { .. }) { 20 } else { 1 };
            (code, e.to_string())
        })?;
        if report.written == 0 {
            return Err((1, "image contains no data".into()));
        }
        Ok(report.written)
    }

    fn backup_data(
        input: &mut impl Read,
        output: &mut impl Write,
        format: Filter,
        length: u64,
        cancel: &std::sync::atomic::AtomicBool,
        notify: impl Fn(u64),
    ) -> io::Result<()> {
        let mut encoder = format.encoder(output, None).map_err(io::Error::other)?;
        let mut remaining = length;
        let mut buf = vec![0u8; 1 << 20];
        while remaining > 0 {
            if cancel.load(Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "backup cancelled"));
            }
            let n = remaining.min(buf.len() as u64) as usize;
            input.read_exact(&mut buf[..n])?;
            encoder.write_all(&buf[..n])?;
            remaining -= n as u64;
            notify(length - remaining);
        }
        encoder.finish()?.flush()
    }

    fn backup(cli: &Cli, src: &Path, dest: &Path, display: &Mutex<Display>) -> Result<u64, (i32, String)> {
        let fail = |e: io::Error| (if e.kind() == io::ErrorKind::Interrupted { 20 } else { 1 }, e.to_string());
        let format = Filter::from_suffix(dest)
            .filter(|f| *f != Filter::Bzip3)
            .ok_or_else(|| (2, "backup filename must end in .zst, .xz, .gz or .bz2".into()))?;
        match fs::symlink_metadata(dest) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(fail(e)),
            Ok(_) => return Err((3, "backup destination already exists".into())),
        }
        let mut input = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(src).map_err(fail)?;
        let meta = input.metadata().map_err(fail)?;
        if !meta.file_type().is_block_device() {
            return Err((3, "source is no longer a block device".into()));
        }
        let length = ioctl_u64(&input, BLKGETSIZE64).map_err(fail)?;
        if length == 0 {
            return Err((3, "source device has no media".into()));
        }
        let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        let parent_dir = File::open(parent).map_err(fail)?;
        let node = sys_dev(dev_number(meta.rdev())).canonicalize().map_err(fail)?;
        let mut devices = BTreeSet::new();
        affected(&node, &mut devices).map_err(fail)?;
        if file_on_device(&parent_dir, &devices).map_err(fail)? {
            return Err((3, "the backup destination is on the source device".into()));
        }
        if cli.options.dry_run {
            return Ok(0);
        }
        let mut temp = tempfile::Builder::new().prefix(".xs-image-").tempfile_in(parent).map_err(fail)?;
        backup_data(&mut input, temp.as_file_mut(), format, length, &IO_CANCELLED, |done| {
            display.lock().unwrap().progress("Backing up", done, Some(length));
        })
        .map_err(fail)?;
        temp.as_file().sync_all().map_err(fail)?;
        if IO_CANCELLED.load(Relaxed) {
            return Err((20, "backup cancelled".into()));
        }
        temp.persist_noclobber(dest).map_err(|e| fail(e.error))?;
        parent_dir.sync_all().map_err(fail)?;
        Ok(length)
    }

    pub(super) fn run(cli: &Cli, writing: bool, mode: Mode) -> i32 {
        let src = Path::new(&cli.paths[0]);
        let dest = Path::new(&cli.paths[1]);
        let operation = if writing { "write-image" } else { "back-up-device" };
        let display = Mutex::new(Display::new(mode, cli.quiet, operation, 1));
        let result = if writing { flash(cli, src, dest, &display) } else { backup(cli, src, dest, &display) };
        let mut display = display.into_inner().unwrap();
        let (code, bytes) = match result {
            Ok(bytes) => {
                if !cli.options.dry_run {
                    display.item(&dest.to_string_lossy(), bytes);
                }
                (0, bytes)
            }
            Err((code, error)) => {
                display.error(&dest.to_string_lossy(), &error);
                (code, 0)
            }
        };
        display.done(code, bytes);
        code
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::atomic::AtomicBool;

        #[test]
        fn every_supported_backup_format_streams_through_the_shared_imager() {
            let bytes: Vec<u8> = (0..145_127).map(|i| (i % 251) as u8).collect();
            for suffix in ["img", "img.xz", "img.zst", "img.gz", "img.bz2"] {
                let root = tempfile::tempdir().unwrap();
                let source = root.path().join(suffix);
                let mut encoded = File::create(&source).unwrap();
                let codec = Filter::from_suffix(&source).unwrap_or(Filter::None);
                let cancel = AtomicBool::new(false);
                backup_data(&mut bytes.as_slice(), &mut encoded, codec, bytes.len() as u64, &cancel, |_| {}).unwrap();
                let mut source = File::open(source).unwrap();
                let (filter, total) = inspect_image(&mut source, Path::new(suffix)).unwrap();
                assert_eq!(filter, codec);
                let mut disk = BoundedDisk { file: tempfile::tempfile().unwrap(), size: bytes.len() as u64, pos: 0 };
                let phases = Mutex::new(Vec::new());
                let report =
                    image_writer(source, filter, total, &mut disk, true, &cancel, &|p| phases.lock().unwrap().push(p.phase))
                        .unwrap();
                assert!(report.verified);
                assert!(phases.into_inner().unwrap().contains(&Phase::Verifying));
                disk.rewind().unwrap();
                let mut output = Vec::new();
                disk.read_to_end(&mut output).unwrap();
                assert_eq!(output, bytes);
            }
        }

        #[test]
        fn bounded_device_refuses_to_cross_its_capacity_and_no_verify_skips_readback() {
            let mut src = tempfile::tempfile().unwrap();
            src.write_all(b"12345678").unwrap();
            src.rewind().unwrap();
            let cancel = AtomicBool::new(false);
            let mut disk = BoundedDisk { file: tempfile::tempfile().unwrap(), size: 7, pos: 0 };
            let result = image_writer(src.try_clone().unwrap(), Filter::None, None, &mut disk, true, &cancel, &|_| {});
            assert!(matches!(result, Err(xx_image::engine::Error::TooLarge { written: 0 })));
            assert_eq!(disk.file.metadata().unwrap().len(), 0);
            src.rewind().unwrap();
            disk.size = 8;
            let result =
                image_writer(src, Filter::None, Some(8), &mut disk, false, &cancel, &|p| assert_ne!(p.phase, Phase::Verifying))
                    .unwrap();
            assert!(!result.verified);
        }

        #[test]
        fn device_graph_covers_partitions_and_their_holders() {
            let root = tempfile::tempdir().unwrap();
            let disk = root.path().join("disk");
            let part = disk.join("disk1");
            let holder = root.path().join("mapped");
            for (node, dev) in [(&disk, "8:0"), (&part, "8:1"), (&holder, "253:1")] {
                fs::create_dir_all(node.join("holders")).unwrap();
                fs::write(node.join("dev"), dev).unwrap();
            }
            fs::write(part.join("partition"), "1").unwrap();
            std::os::unix::fs::symlink(holder, part.join("holders/dm-1")).unwrap();
            let mut nodes = BTreeSet::new();
            affected(&disk, &mut nodes).unwrap();
            assert_eq!(nodes, BTreeSet::from([(8, 0), (8, 1), (253, 1)]));
            let mounts = "1 0 253:1 / / rw - ext4 none rw\n2 0 8:1 / /boot rw - vfat none rw\n";
            assert_eq!(mounted_or_swap(&nodes, mounts, "").as_deref(), Some("mounted at /"));
            assert!(mounted_or_swap(&BTreeSet::from([(8, 2)]), mounts, "").is_none());
            let target = Target {
                rdev: 0,
                diskseq: None,
                size: 64,
                node: disk,
                devices: nodes,
                model: String::new(),
                parts: vec![],
                removable: false,
            };
            assert!(target.check(None, false).is_err());
            assert!(target.check(None, true).is_ok());
        }
    }
}
