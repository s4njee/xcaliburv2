//! Spike I0 (plan-imager.md §13): open a USB stick through udisks2 `Block.OpenDevice`, check
//! the fd, and time writes three ways plus a read-back verify.
//!
//!   spike-imager SERIAL SIZE IMAGE
//!   spike-imager read SERIAL SIZE > drive.img    (read the whole drive to stdout; the
//!                                                 drive is opened read-only)
//!
//! SERIAL and SIZE name the drive (udisks2 `Drive.Serial`, `Drive.Size`); the spike refuses
//! anything that isn't a removable USB drive with nothing mounted. It rechecks before each
//! open. Everything on the drive is overwritten.

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::AsFd;
use std::time::Instant;

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedFd, OwnedObjectPath, OwnedValue, Value};

type Ifaces = HashMap<String, HashMap<String, OwnedValue>>;

const BUS: &str = "org.freedesktop.UDisks2";
const MIB: usize = 1 << 20;

fn prop<'a>(i: &'a Ifaces, iface: &str, name: &str) -> Option<&'a OwnedValue> {
    i.get(iface)?.get(name)
}
fn string(i: &Ifaces, iface: &str, name: &str) -> String {
    prop(i, iface, name)
        .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
        .unwrap_or_default()
}
fn boolean(i: &Ifaces, iface: &str, name: &str) -> bool {
    prop(i, iface, name)
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}
fn number(i: &Ifaces, iface: &str, name: &str) -> u64 {
    prop(i, iface, name)
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0)
}

/// The whole-disk block of the drive named by serial and size, after the safety checks.
fn find(conn: &Connection, serial: &str, size: u64) -> anyhow::Result<(String, u64, String)> {
    let reply = conn.call_method(
        Some(BUS),
        "/org/freedesktop/UDisks2",
        Some("org.freedesktop.DBus.ObjectManager"),
        "GetManagedObjects",
        &(),
    )?;
    let objects: HashMap<OwnedObjectPath, Ifaces> = reply.body().deserialize()?;
    let drive = objects
        .iter()
        .find(|(_, i)| {
            string(i, "org.freedesktop.UDisks2.Drive", "Serial") == serial
                && number(i, "org.freedesktop.UDisks2.Drive", "Size") == size
        })
        .map(|(p, i)| (p.to_string(), i))
        .ok_or_else(|| anyhow::anyhow!("no drive with serial {serial} and size {size}"))?;
    let (drive_path, di) = drive;
    let d = "org.freedesktop.UDisks2.Drive";
    anyhow::ensure!(
        string(di, d, "ConnectionBus") == "usb" && boolean(di, d, "Removable"),
        "not a removable USB drive"
    );
    let b = "org.freedesktop.UDisks2.Block";
    let mut whole = None;
    for (path, i) in &objects {
        let on_drive = prop(i, b, "Drive")
            .and_then(|v| OwnedObjectPath::try_from(v.try_clone().ok()?).ok())
            .is_some_and(|p| p.as_str() == drive_path);
        if !on_drive {
            continue;
        }
        anyhow::ensure!(!boolean(i, b, "HintSystem"), "{path} is a system block");
        if let Some(fs) = i.get("org.freedesktop.UDisks2.Filesystem") {
            let mounted = fs
                .get("MountPoints")
                .and_then(|v| Vec::<Vec<u8>>::try_from(v.try_clone().ok()?).ok())
                .is_some_and(|m| !m.is_empty());
            anyhow::ensure!(!mounted, "{path} is mounted");
        }
        if !i.contains_key("org.freedesktop.UDisks2.Partition") {
            let device = prop(i, b, "Device")
                .and_then(|v| Vec::<u8>::try_from(v.try_clone().ok()?).ok())
                .map(|mut v| {
                    v.retain(|&c| c != 0);
                    String::from_utf8_lossy(&v).into_owned()
                })
                .unwrap_or_default();
            whole = Some((path.to_string(), number(i, b, "DeviceNumber"), device));
        }
    }
    whole.ok_or_else(|| anyhow::anyhow!("no whole-disk block for the drive"))
}

fn open(conn: &Connection, block: &str, flags: i32) -> anyhow::Result<(OwnedFd, f64)> {
    open_mode(conn, block, "rw", flags)
}

fn open_mode(
    conn: &Connection,
    block: &str,
    mode: &str,
    flags: i32,
) -> anyhow::Result<(OwnedFd, f64)> {
    let start = Instant::now();
    let mut options: HashMap<&str, Value> = HashMap::new();
    options.insert("flags", Value::I32(flags));
    let reply = conn.call_method(
        Some(BUS),
        block,
        Some("org.freedesktop.UDisks2.Block"),
        "OpenDevice",
        &(mode, options),
    )?;
    let fd: OwnedFd = reply.body().deserialize()?;
    Ok((fd, start.elapsed().as_secs_f64()))
}

/// A 4 KiB-aligned buffer for O_DIRECT.
struct Aligned {
    ptr: *mut u8,
    len: usize,
}
impl Aligned {
    fn new(len: usize) -> Self {
        let layout = std::alloc::Layout::from_size_align(len, 4096).unwrap();
        // SAFETY: non-zero size, valid alignment; freed in Drop with the same layout.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        assert!(!ptr.is_null());
        Self { ptr, len }
    }
    fn slice(&mut self) -> &mut [u8] {
        // SAFETY: ptr is valid for len bytes for the buffer's lifetime.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}
impl Drop for Aligned {
    fn drop(&mut self) {
        let layout = std::alloc::Layout::from_size_align(self.len, 4096).unwrap();
        // SAFETY: allocated in `new` with this layout.
        unsafe { std::alloc::dealloc(self.ptr, layout) };
    }
}

fn write_all(fd: &impl AsFd, mut buf: &[u8]) -> std::io::Result<()> {
    while !buf.is_empty() {
        let n = rustix::io::write(fd, buf)?;
        buf = &buf[n..];
    }
    Ok(())
}

/// Write `image` to the device, `sync_every` MiB per fdatasync (0: only at the end). Prints
/// the speed of every 64 MiB as the progress bar would see it.
fn write(fd: &OwnedFd, image: &str, bs: usize, sync_every: usize) -> anyhow::Result<(f64, f64)> {
    rustix::fs::seek(fd, rustix::fs::SeekFrom::Start(0))?;
    let mut file = std::fs::File::open(image)?;
    let mut buf = Aligned::new(bs);
    let start = Instant::now();
    let mut done = 0usize;
    let mut last = (Instant::now(), 0usize);
    let mut samples = Vec::new();
    loop {
        let n = file.read(buf.slice())?;
        if n == 0 {
            break;
        }
        anyhow::ensure!(n == bs, "image size must be a multiple of the block size");
        write_all(fd, &buf.slice()[..n])?;
        done += n;
        if sync_every > 0 && done.is_multiple_of(sync_every * MIB) {
            rustix::fs::fdatasync(fd)?;
        }
        if done.is_multiple_of(64 * MIB) {
            let dt = last.0.elapsed().as_secs_f64();
            samples.push(((done - last.1) as f64 / MIB as f64) / dt);
            last = (Instant::now(), done);
        }
    }
    let shown = start.elapsed().as_secs_f64();
    rustix::fs::fsync(fd)?;
    let total = start.elapsed().as_secs_f64();
    let s: Vec<String> = samples.iter().map(|v| format!("{v:.0}")).collect();
    println!("    per-64MiB MiB/s as progress sees it: [{}]", s.join(" "));
    Ok((shown, total))
}

/// Read the device back with O_DIRECT and compare it with `image`.
fn verify(conn: &Connection, block: &str, image: &str, bs: usize) -> anyhow::Result<f64> {
    let (fd, _) = open(conn, block, libc_flags::O_EXCL | libc_flags::O_DIRECT)?;
    let mut file = std::fs::File::open(image)?;
    let mut dev = Aligned::new(bs);
    let mut want = vec![0u8; bs];
    let start = Instant::now();
    let mut offset = 0u64;
    loop {
        let n = file.read(&mut want)?;
        if n == 0 {
            break;
        }
        let got = rustix::io::read(&fd, dev.slice())?;
        anyhow::ensure!(got == n, "short read at {offset}");
        anyhow::ensure!(
            dev.slice()[..n] == want[..n],
            "mismatch in the block at {offset}"
        );
        offset += n as u64;
    }
    Ok(start.elapsed().as_secs_f64())
}

mod libc_flags {
    // x86_64 Linux values (open(2)).
    pub const O_EXCL: i32 = 0o200;
    pub const O_DIRECT: i32 = 0o40000;
}

/// Read the whole drive to stdout (16 MiB O_DIRECT reads), SHA-256 and progress on stderr.
fn read_drive(serial: &str, size: u64) -> anyhow::Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    let conn = Connection::system()?;
    let (block, devnum, device) = find(&conn, serial, size)?;
    eprintln!("reading {device} ({size} bytes) — a polkit prompt may appear");
    let (fd, secs) = open_mode(
        &conn,
        &block,
        "r",
        libc_flags::O_EXCL | libc_flags::O_DIRECT,
    )?;
    anyhow::ensure!(
        rustix::fs::fstat(&fd)?.st_rdev == devnum,
        "fd isn't the drive"
    );
    eprintln!("opened in {secs:.2} s");
    let mut buf = Aligned::new(16 * MIB);
    let mut out = std::io::stdout().lock();
    let mut hasher = Sha256::new();
    let mut done = 0u64;
    let start = Instant::now();
    let mut next_report = 1u64 << 30;
    while done < size {
        let want = ((size - done) as usize).min(16 * MIB);
        let slice = &mut buf.slice()[..want];
        let mut got = 0;
        while got < want {
            let n = rustix::io::read(&fd, &mut slice[got..])?;
            anyhow::ensure!(n > 0, "the drive ended at {}", done + got as u64);
            got += n;
        }
        hasher.update(&*slice);
        out.write_all(&*slice)?;
        done += want as u64;
        if done >= next_report || done == size {
            let t = start.elapsed().as_secs_f64();
            eprintln!(
                "{:6.2} GB of {:.2} GB · {:.0} MiB/s",
                done as f64 / 1e9,
                size as f64 / 1e9,
                done as f64 / MIB as f64 / t
            );
            next_report += 1 << 30;
        }
    }
    out.flush()?;
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    eprintln!("raw SHA-256 {hex}");
    Ok(())
}

pub(super) fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [mode, serial, size] = args.as_slice()
        && mode == "read"
    {
        return read_drive(serial, size.parse()?);
    }
    let [serial, size, image] = args.as_slice() else {
        anyhow::bail!("usage: spike-imager SERIAL SIZE IMAGE");
    };
    let size: u64 = size.parse()?;
    let conn = Connection::system()?;
    let image_mib = std::fs::metadata(image)?.len() as f64 / MIB as f64;

    let (block, devnum, device) = find(&conn, serial, size)?;
    println!("drive ok: {device} ({block}), device number {devnum:#x}");

    println!("1. OpenDevice (rw, O_EXCL) — a polkit prompt may appear");
    let (fd, secs) = open(&conn, &block, libc_flags::O_EXCL)?;
    let st = rustix::fs::fstat(&fd)?;
    println!(
        "   opened in {secs:.2} s; fstat st_rdev {:#x} {}",
        st.st_rdev,
        if st.st_rdev == devnum {
            "= the block's DeviceNumber"
        } else {
            "!= DeviceNumber"
        }
    );
    anyhow::ensure!(st.st_rdev == devnum, "the fd isn't the drive asked for");
    drop(fd);

    for (name, flags, bs, sync) in [
        (
            "O_DIRECT, 4 MiB",
            libc_flags::O_EXCL | libc_flags::O_DIRECT,
            4 * MIB,
            0,
        ),
        (
            "O_DIRECT, 16 MiB",
            libc_flags::O_EXCL | libc_flags::O_DIRECT,
            16 * MIB,
            0,
        ),
        (
            "buffered, fdatasync every 64 MiB",
            libc_flags::O_EXCL,
            4 * MIB,
            64,
        ),
        (
            "buffered, no sync until the end",
            libc_flags::O_EXCL,
            4 * MIB,
            0,
        ),
    ] {
        find(&conn, serial, size)?; // identity again before every open
        let (fd, open_secs) = open(&conn, &block, flags)?;
        anyhow::ensure!(
            rustix::fs::fstat(&fd)?.st_rdev == devnum,
            "fd changed device"
        );
        println!("2. {name}: reopened in {open_secs:.2} s");
        let (shown, total) = write(&fd, image, bs, sync)?;
        println!(
            "   write {image_mib:.0} MiB: progress reached 100 % at {shown:.1} s, really done at {total:.1} s → {:.1} MiB/s",
            image_mib / total
        );
        drop(fd);
        let v = verify(&conn, &block, image, 4 * MIB)?;
        println!(
            "   verify (O_DIRECT read-back, byte compare): ok in {v:.1} s → {:.1} MiB/s",
            image_mib / v
        );
    }
    let _ = conn.call_method(
        Some(BUS),
        block.as_str(),
        Some("org.freedesktop.UDisks2.Block"),
        "Rescan",
        &(HashMap::<&str, Value>::new(),),
    );
    println!("done; partition table rescanned");
    Ok(())
}
