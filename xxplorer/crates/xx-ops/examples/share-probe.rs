//! Share backlog N0: what a mounted folder supports of the job engine's contract, and how
//! fast it is. Prints one tab-separated line per check: name, `ok`/`no`/`err`, detail.
//!
//!     cargo run -p xx-ops --example share-probe -- MOUNTED_DIR SCRATCH_DIR [BIG_MIB] [SMALL_FILES]
//!
//! MOUNTED_DIR must be an empty folder on the share the probe may write into. SCRATCH_DIR is a
//! local folder for the job journal and the copy's source. On Windows the probe claims a new
//! fixture directory in each folder and leaves both for inspection. Nothing outside the two
//! fixture directories is written on Windows.
//!
//! `XX_PROBE_NO_INPLACE=1` skips the checks that open an existing file for writing without
//! truncating it (GVfs NFS hangs the whole mount on that open).
//! `XX_PROBE_REQUIRE_REMOTE=1` rejects a local Windows destination before creating fixtures.

#[cfg(target_os = "macos")]
fn main() {
    eprintln!("This probe uses Linux filesystems and system calls.");
}

#[cfg(windows)]
#[path = "share_probe/windows.rs"]
mod windows;

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    windows::run()
}

#[cfg(target_os = "linux")]
use std::ffi::OsString;
#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
#[cfg(target_os = "linux")]
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::time::Instant;

#[cfg(target_os = "linux")]
use rustix::fs::{self as rfs, CWD, OFlags, RenameFlags, XattrFlags};

#[cfg(target_os = "linux")]
fn line(name: &str, verdict: &str, detail: impl AsRef<str>) {
    println!("{name}\t{verdict}\t{}", detail.as_ref());
}

#[cfg(target_os = "linux")]
fn check(name: &str, result: io::Result<String>) {
    match result {
        Ok(detail) => line(name, "ok", detail),
        Err(e) => line(name, "err", e.to_string()),
    }
}

#[cfg(target_os = "linux")]
fn errno(r: rustix::io::Result<()>) -> String {
    match r {
        Ok(()) => "succeeded".into(),
        Err(e) => format!("{e:?}"),
    }
}

#[cfg(target_os = "linux")]
fn rename(from: &Path, to: &Path, flags: RenameFlags) -> rustix::io::Result<()> {
    rfs::renameat_with(CWD, from, CWD, to, flags)
}

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    anyhow::ensure!(
        args.len() >= 2,
        "usage: share-probe MOUNTED_DIR SCRATCH_DIR [BIG_MIB] [SMALL_FILES]"
    );
    let dir = PathBuf::from(&args[0]);
    let scratch = PathBuf::from(&args[1]);
    let big_mib: usize = args
        .get(2)
        .map_or(Ok(64), |a| a.to_string_lossy().parse())?;
    let small: usize = args
        .get(3)
        .map_or(Ok(500), |a| a.to_string_lossy().parse())?;
    fs::create_dir_all(&dir)?;
    fs::create_dir_all(&scratch)?;
    anyhow::ensure!(
        fs::read_dir(&dir)?.next().is_none(),
        "{} must be empty",
        dir.display()
    );

    let st = rfs::statfs(&dir)?;
    line(
        "statfs",
        "ok",
        format!("f_type={:#x} bsize={}", st.f_type, st.f_bsize),
    );

    // Basic writes.
    let a = dir.join("a.txt");
    check(
        "write+read",
        (|| {
            fs::write(&a, b"hello world")?;
            let back = fs::read(&a)?;
            Ok(format!(
                "read back {} bytes, equal={}",
                back.len(),
                back == b"hello world"
            ))
        })(),
    );
    let inplace = std::env::var_os("XX_PROBE_NO_INPLACE").is_none();
    if inplace {
        check(
            "pwrite+fsync",
            (|| {
                let mut f = fs::OpenOptions::new().write(true).open(&a)?;
                f.seek(SeekFrom::Start(6))?;
                f.write_all(b"there")?;
                let t = Instant::now();
                f.sync_all()?;
                Ok(format!(
                    "fsync {:?}, content {:?}",
                    t.elapsed(),
                    String::from_utf8_lossy(&fs::read(&a)?)
                ))
            })(),
        );
    } else {
        line("pwrite+fsync", "skip", "XX_PROBE_NO_INPLACE");
    }
    check(
        "fsync new file",
        (|| {
            let mut f = fs::File::create_new(dir.join("synced.txt"))?;
            f.write_all(b"synced")?;
            let t = Instant::now();
            f.sync_all()?;
            Ok(format!("fsync {:?}", t.elapsed()))
        })(),
    );
    check(
        "fsync dir",
        (|| {
            fs::File::open(&dir)?.sync_all()?;
            Ok("succeeded".into())
        })(),
    );
    if inplace {
        check(
            "ftruncate",
            (|| {
                fs::OpenOptions::new().write(true).open(&a)?.set_len(8)?;
                Ok(format!("len {}", fs::metadata(&a)?.len()))
            })(),
        );
    } else {
        line("ftruncate", "skip", "XX_PROBE_NO_INPLACE");
    }
    match fs::OpenOptions::new().write(true).create_new(true).open(&a) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => line("O_EXCL existing", "ok", "EEXIST"),
        Err(e) => line("O_EXCL existing", "no", e.to_string()),
        Ok(_) => line("O_EXCL existing", "no", "opened an existing file"),
    }
    check(
        "chmod 0640",
        (|| {
            fs::set_permissions(&a, fs::Permissions::from_mode(0o640))?;
            Ok(format!("mode now {:o}", fs::metadata(&a)?.mode() & 0o7777))
        })(),
    );
    check(
        "set mtime (ns)",
        (|| {
            let t = rfs::Timespec {
                tv_sec: 1_000_000_000,
                tv_nsec: 123_456_789,
            };
            let times = rfs::Timestamps {
                last_access: t,
                last_modification: t,
            };
            rfs::utimensat(CWD, &a, &times, rfs::AtFlags::empty())?;
            let m = fs::metadata(&a)?;
            Ok(format!("mtime {}.{:09}", m.mtime(), m.mtime_nsec()))
        })(),
    );
    check(
        "owner",
        (|| {
            let m = fs::metadata(&a)?;
            Ok(format!(
                "uid {} gid {} (probe runs as {})",
                m.uid(),
                m.gid(),
                rustix::process::getuid().as_raw()
            ))
        })(),
    );

    // Inodes and renames: what publishing depends on.
    let b = dir.join("b.txt");
    let ino = fs::metadata(&a)?.ino();
    check(
        "inode across rename",
        (|| {
            fs::rename(&a, &b)?;
            let after = fs::metadata(&b)?.ino();
            let _ = fs::read_dir(&dir)?.count();
            let later = fs::metadata(&b)?.ino();
            Ok(format!(
                "before {ino} after {after} relisted {later} stable={}",
                ino == after && after == later
            ))
        })(),
    );
    let c = dir.join("c.txt");
    fs::write(&c, b"other")?;
    let r = rename(&b, &c, RenameFlags::NOREPLACE);
    let kept = fs::read(&c).map(|d| d == b"other").unwrap_or(false);
    line(
        "RENAME_NOREPLACE onto existing",
        if r == Err(rustix::io::Errno::EXIST) && kept {
            "ok"
        } else {
            "no"
        },
        format!("{} (target kept: {kept})", errno(r)),
    );
    let d = dir.join("d.txt");
    let r = rename(&b, &d, RenameFlags::NOREPLACE);
    line(
        "RENAME_NOREPLACE onto new",
        if r.is_ok() { "ok" } else { "no" },
        errno(r),
    );
    let from = if d.exists() { d.clone() } else { b.clone() };
    let r = rename(&from, &c, RenameFlags::EXCHANGE);
    line(
        "RENAME_EXCHANGE",
        if r.is_ok() { "ok" } else { "no" },
        errno(r),
    );
    let r = fs::rename(&from, &c);
    line(
        "rename replacing",
        if r.is_ok() { "ok" } else { "no" },
        format!("{r:?}"),
    );

    // Hard links: the fallback publish candidate (link, then unlink the staged name).
    let e = dir.join("e.txt");
    fs::write(&e, b"e")?;
    let r = fs::hard_link(&e, dir.join("e-link.txt"));
    line(
        "link onto new",
        if r.is_ok() { "ok" } else { "no" },
        format!("{r:?}"),
    );
    let r = fs::hard_link(&e, &c);
    line(
        "link onto existing",
        match &r {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => "ok",
            _ => "no",
        },
        format!("{r:?}"),
    );

    check(
        "symlink",
        (|| {
            symlink("c.txt", dir.join("s"))?;
            Ok(format!("readlink {:?}", fs::read_link(dir.join("s"))?))
        })(),
    );
    let r = rfs::setxattr(&c, "user.xxplorer-probe", b"tag", XattrFlags::empty());
    line("user xattr", if r.is_ok() { "ok" } else { "no" }, errno(r));
    let r = rfs::open(
        &dir,
        OFlags::TMPFILE | OFlags::WRONLY,
        rfs::Mode::from_bits_truncate(0o600),
    );
    line(
        "O_TMPFILE",
        if r.is_ok() { "ok" } else { "no" },
        r.map(|_| "succeeded".into())
            .unwrap_or_else(|e| format!("{e:?}")),
    );
    check(
        "fallocate",
        (|| {
            let f = fs::File::create(dir.join("alloc"))?;
            rfs::fallocate(&f, rfs::FallocateFlags::empty(), 0, 1 << 20)?;
            Ok(format!("len {}", f.metadata()?.len()))
        })(),
    );

    // Names: case, characters Windows refuses, bytes that aren't UTF-8, long names.
    check(
        "case sensitive",
        (|| {
            fs::write(dir.join("Case.txt"), b"upper")?;
            let lower = dir.join("case.txt");
            Ok(match fs::metadata(&lower) {
                Ok(_) => "no: case.txt finds Case.txt".into(),
                Err(_) => "yes".into(),
            })
        })(),
    );
    for (label, name) in [
        ("name with :", OsString::from("a:b")),
        ("name with \\", OsString::from("a\\b")),
        ("name with ?", OsString::from("what?")),
        ("trailing dot", OsString::from("dot.")),
        ("trailing space", OsString::from("space ")),
        (
            "non-UTF-8 name",
            <OsString as std::os::unix::ffi::OsStringExt>::from_vec(b"caf\xe9".to_vec()),
        ),
        ("255-byte name", OsString::from("n".repeat(255))),
    ] {
        let path = dir.join(&name);
        let r = fs::write(&path, b"x").and_then(|()| {
            let listed = fs::read_dir(&dir)?.any(|e| e.is_ok_and(|e| e.file_name() == name));
            Ok(listed)
        });
        match r {
            Ok(true) => line(label, "ok", "created and listed under the same name"),
            Ok(false) => line(label, "no", "created but listed under another name"),
            Err(e) => line(label, "no", e.to_string()),
        }
    }

    // Unlinking an open file.
    check(
        "unlink while open",
        (|| {
            let p = dir.join("open.txt");
            fs::write(&p, b"still here")?;
            let mut f = fs::File::open(&p)?;
            fs::remove_file(&p)?;
            let mut s = String::new();
            let read = f.read_to_string(&mut s);
            let leftovers: Vec<_> = fs::read_dir(&dir)?
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with(".nfs") || n.starts_with(".fuse_hidden"))
                .collect();
            drop(f);
            Ok(format!(
                "read after unlink: {read:?}; hidden leftovers: {leftovers:?}"
            ))
        })(),
    );

    // The real job engine: a staged copy published without replace, then a second copy that
    // must not overwrite.
    let jobs = dir.join("jobs-target");
    fs::create_dir(&jobs)?;
    let source = scratch.join("job-source");
    let _ = fs::remove_dir_all(&source);
    fs::create_dir_all(source.join("nested"))?;
    fs::write(
        source.join("nested/data.bin"),
        vec![7u8; 3 * 1024 * 1024 + 17],
    )?;
    fs::write(source.join("top.txt"), b"top")?;
    // The link is copied as its own item: a share without links fails just that one.
    let link = scratch.join("job-link");
    let _ = fs::remove_file(&link);
    symlink("job-source/top.txt", &link)?;
    let quiet = |_| Ok::<(), io::Error>(());
    let job_dir = scratch.join("journal");
    let run = || -> anyhow::Result<xx_ops::JobOutcome> {
        let mut job = xx_ops::Job::create(
            &job_dir,
            std::slice::from_ref(&source),
            &jobs,
            xx_ops::Transfer::Copy,
            quiet,
        )?;
        job.run(quiet)
    };
    match xx_ops::Job::create(
        &job_dir,
        std::slice::from_ref(&link),
        &jobs,
        xx_ops::Transfer::Copy,
        quiet,
    )
    .and_then(|mut job| job.run(quiet))
    {
        Ok(o) if o.errors.is_empty() => line("xx-ops copy link", "ok", "published"),
        Ok(o) => line("xx-ops copy link", "no", format!("{:#}", o.errors[0].error)),
        Err(e) => line("xx-ops copy link", "err", format!("{e:#}")),
    }
    match run() {
        Ok(o) if o.errors.is_empty() => {
            let same = fs::read(jobs.join("job-source/nested/data.bin"))?
                == fs::read(source.join("nested/data.bin"))?;
            let leftovers = fs::read_dir(&jobs)?
                .filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
                .count();
            line(
                "xx-ops copy job",
                if same && leftovers == 0 { "ok" } else { "no" },
                format!(
                    "{} done, data equal={same}, staging leftovers={leftovers}, \
                     permissions dropped={}, cached writes={}",
                    o.completed, o.permissions_dropped, o.cached_writes
                ),
            );
        }
        Ok(o) => {
            let staging = fs::read_dir(&jobs)?
                .filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().starts_with(".xxpart"))
                .count();
            line(
                "xx-ops copy job",
                "no",
                format!(
                    "{:#}; staging folders left on the share: {staging}",
                    o.errors[0].error
                ),
            )
        }
        Err(e) => line("xx-ops copy job", "err", format!("{e:#}")),
    }
    match run() {
        Ok(o) if !o.errors.is_empty() && o.errors.iter().all(|e| e.conflict) => line(
            "xx-ops copy again refuses",
            "ok",
            format!("{} conflict(s), nothing overwritten", o.errors.len()),
        ),
        Ok(o) if !o.errors.is_empty() => line(
            "xx-ops copy again refuses",
            "no",
            format!("failed without a conflict: {:#}", o.errors[0].error),
        ),
        Ok(_) => line("xx-ops copy again refuses", "no", "second copy succeeded"),
        Err(e) => line("xx-ops copy again refuses", "ok", format!("{e:#}")),
    }

    // Throughput.
    check(
        "big write",
        (|| {
            let chunk = vec![0x5au8; 1 << 20];
            let t = Instant::now();
            let mut f = fs::File::create(dir.join("big.bin"))?;
            for _ in 0..big_mib {
                f.write_all(&chunk)?;
            }
            f.sync_all()?;
            let s = t.elapsed().as_secs_f64();
            Ok(format!(
                "{big_mib} MiB in {s:.2} s = {:.0} MiB/s",
                big_mib as f64 / s
            ))
        })(),
    );
    check(
        "big read",
        (|| {
            let t = Instant::now();
            let mut f = fs::File::open(dir.join("big.bin"))?;
            let mut buf = vec![0u8; 1 << 20];
            let mut total = 0usize;
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                total += n;
            }
            let s = t.elapsed().as_secs_f64();
            Ok(format!(
                "{} MiB in {s:.2} s = {:.0} MiB/s (may be cached)",
                total >> 20,
                (total >> 20) as f64 / s
            ))
        })(),
    );
    let many = dir.join("many");
    fs::create_dir(&many)?;
    let payload = vec![1u8; 4096];
    let t = Instant::now();
    let created = (0..small)
        .map(|i| fs::write(many.join(format!("f{i:05}")), &payload))
        .collect::<io::Result<Vec<_>>>();
    let s = t.elapsed().as_secs_f64();
    check(
        "small create",
        created.map(|_| {
            format!(
                "{small} × 4 KiB in {s:.2} s = {:.0} files/s",
                small as f64 / s
            )
        }),
    );
    let t = Instant::now();
    let listed = fs::read_dir(&many).and_then(|it| {
        it.map(|e| e.and_then(|e| e.metadata()))
            .collect::<io::Result<Vec<_>>>()
    });
    check(
        "small list+stat",
        listed.map(|v| format!("{} entries in {:.3} s", v.len(), t.elapsed().as_secs_f64())),
    );
    let t = Instant::now();
    check(
        "small delete",
        fs::remove_dir_all(&many).map(|()| format!("{:.2} s", t.elapsed().as_secs_f64())),
    );
    Ok(())
}
