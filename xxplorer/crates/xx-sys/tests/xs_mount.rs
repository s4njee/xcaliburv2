//! The xs mount end to end: a browse session served in-process, mounted through the real FUSE,
//! and read with ordinary file calls, as the rest of xxplorer reads it.
#![cfg(target_os = "linux")]

use std::fs;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, symlink};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;

use xs_browse::Client;

fn fuse_available() -> bool {
    Path::new("/dev/fuse").exists()
        && std::env::var_os("XDG_RUNTIME_DIR").is_some()
        && which("fusermount3")
}

fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|d| d.join(program).is_file()))
}

fn transfers() -> xx_sys::network::xs::Transfers {
    xx_sys::network::xs::Transfers {
        rsh: "false".into(),
        host: "nowhere".into(),
    }
}

fn session() -> Client {
    session_that(false)
}

fn session_that(writes: bool) -> Client {
    let (near, far) = UnixStream::pair().unwrap();
    let far_out = far.try_clone().unwrap();
    thread::spawn(move || {
        let _ = xs_browse::server::serve_with(far, far_out, writes);
    });
    let near_out = near.try_clone().unwrap();
    Client::over(near, near_out, "loopback").unwrap()
}

#[test]
fn a_remote_folder_reads_like_a_local_one_and_refuses_changes() {
    if !fuse_available() {
        eprintln!("skipped: no FUSE here");
        return;
    }
    let remote = tempfile::tempdir().unwrap();
    let root = remote.path().join("share");
    fs::create_dir_all(root.join("docs/deep")).unwrap();
    fs::write(root.join("docs/note.txt"), b"remote words").unwrap();
    let big: Vec<u8> = (0..(11 << 20) + 77).map(|i| (i * 7 % 253) as u8).collect();
    fs::write(root.join("big.bin"), &big).unwrap();
    for i in 0..500 {
        fs::write(root.join("docs/deep").join(format!("f{i:03}")), [i as u8]).unwrap();
    }
    symlink("docs/note.txt", root.join("inside")).unwrap();
    symlink("/etc/hostname", root.join("outside")).unwrap();
    symlink("../../escape", root.join("docs/up")).unwrap();

    let mounts = tempfile::tempdir_in(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).unwrap();
    let mount = xx_sys::network::xs::mount(
        session(),
        Some(root.as_os_str().as_encoded_bytes().to_vec()),
        "loopback/share",
        mounts.path(),
        transfers(),
    )
    .unwrap();
    let at = mount.path().to_path_buf();

    let mut names: Vec<String> = fs::read_dir(&at)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["big.bin", "docs", "inside", "outside"]);
    assert_eq!(fs::read(at.join("docs/note.txt")).unwrap(), b"remote words");
    assert_eq!(
        fs::metadata(at.join("big.bin")).unwrap().len(),
        big.len() as u64
    );
    // The remote user's files read as this user's.
    assert_eq!(
        fs::metadata(at.join("docs")).unwrap().uid(),
        rustix::process::getuid().as_raw()
    );

    // A folder's 500 files, each stat'ed as a view does.
    let started = std::time::Instant::now();
    let deep = at.join("docs/deep");
    let mut count = 0;
    for item in fs::read_dir(&deep).unwrap() {
        let item = item.unwrap();
        assert_eq!(fs::symlink_metadata(item.path()).unwrap().len(), 1);
        count += 1;
    }
    assert_eq!(count, 500);
    eprintln!("500 entries listed and stat'ed in {:?}", started.elapsed());

    // Reads: whole, from the middle, and backwards.
    let started = std::time::Instant::now();
    assert_eq!(fs::read(at.join("big.bin")).unwrap(), big);
    eprintln!("11 MiB read in {:?}", started.elapsed());
    let mut file = fs::File::open(at.join("big.bin")).unwrap();
    let mut chunk = vec![0u8; 5000];
    file.seek(SeekFrom::Start(6_000_001)).unwrap();
    file.read_exact(&mut chunk).unwrap();
    assert_eq!(chunk, big[6_000_001..6_005_001]);
    file.seek(SeekFrom::Start(10)).unwrap();
    file.read_exact(&mut chunk).unwrap();
    assert_eq!(chunk, big[10..5010]);
    drop(file);

    // Links stay inside the mounted folder.
    assert_eq!(fs::read(at.join("inside")).unwrap(), b"remote words");
    assert_eq!(
        fs::read_link(at.join("inside")).unwrap(),
        Path::new("docs/note.txt")
    );
    assert!(
        fs::read_link(at.join("outside")).is_err(),
        "never this machine's /etc"
    );
    assert!(fs::read_link(at.join("docs/up")).is_err());

    // Read-only.
    let refused = fs::write(at.join("new.txt"), b"x").unwrap_err();
    assert_eq!(refused.raw_os_error(), Some(30), "EROFS: {refused}");
    let refused = fs::OpenOptions::new()
        .write(true)
        .open(at.join("docs/note.txt"))
        .unwrap_err();
    assert_eq!(refused.raw_os_error(), Some(30));
    assert!(fs::remove_file(at.join("docs/note.txt")).is_err());
    assert!(fs::create_dir(at.join("folder")).is_err());
    assert_eq!(
        fs::read(root.join("docs/note.txt")).unwrap(),
        b"remote words"
    );

    // Missing names, and space.
    assert_eq!(
        fs::metadata(at.join("docs/.directory")).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    let space = rustix::fs::statvfs(&at).unwrap();
    assert!(space.f_blocks > 0);

    // Something changed on the remote side shows within a listing's freshness.
    fs::write(root.join("later.txt"), b"new").unwrap();
    thread::sleep(xx_sys::network::xs::FRESH + std::time::Duration::from_millis(200));
    assert!(
        fs::read_dir(&at)
            .unwrap()
            .any(|e| e.unwrap().file_name() == "later.txt")
    );
    assert_eq!(fs::read(at.join("later.txt")).unwrap(), b"new");

    mount.disconnect().unwrap();
}

/// A real machine: `XS_MOUNT_COMMAND` is the command line that starts `xs --browse` there
/// (for example `ssh host xs --browse`). A manual check; it mounts the remote home folder.
#[test]
#[ignore]
fn a_real_host() {
    let Ok(line) = std::env::var("XS_MOUNT_COMMAND") else {
        return;
    };
    let words: Vec<&str> = line.split_whitespace().collect();
    let mut command = std::process::Command::new(words[0]);
    command.args(&words[1..]);
    let started = std::time::Instant::now();
    let client = Client::spawn(command, "real").unwrap();
    let mounts = tempfile::tempdir_in(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).unwrap();
    let mount =
        xx_sys::network::xs::mount(client, None, "real", mounts.path(), transfers()).unwrap();
    eprintln!("mounted in {:?}", started.elapsed());
    let at = mount.path().to_path_buf();
    let started = std::time::Instant::now();
    let mut files = Vec::new();
    let mut count = 0;
    for item in fs::read_dir(&at).unwrap() {
        let item = item.unwrap();
        let meta = fs::symlink_metadata(item.path()).unwrap();
        if meta.is_file() && meta.len() > 0 {
            files.push((item.path(), meta.len()));
        }
        count += 1;
    }
    eprintln!(
        "home: {count} items listed and stat'ed in {:?}",
        started.elapsed()
    );
    if let Some((path, len)) = files.iter().max_by_key(|(_, len)| *len).cloned() {
        let started = std::time::Instant::now();
        let mut file = fs::File::open(&path).unwrap();
        let mut buffer = vec![0u8; 1 << 20];
        let mut read = 0u64;
        while read < len.min(64 << 20) {
            let n = file.read(&mut buffer).unwrap();
            if n == 0 {
                break;
            }
            read += n as u64;
        }
        let took = started.elapsed();
        eprintln!(
            "read {read} bytes of {} in {took:?} ({:.0} MB/s)",
            path.file_name().unwrap().to_string_lossy(),
            read as f64 / took.as_secs_f64() / 1e6
        );
        drop(file);
    }
    mount.disconnect().unwrap();
}

/// Copies onto and off a mount run as xs transfers. The "remote" is this machine: a stand-in
/// for ssh runs the command it is given here, with the xs under test first on the PATH.
#[test]
fn copies_onto_and_off_a_mount_run_as_xs_transfers() {
    use std::os::unix::fs::PermissionsExt;
    use xx_sys::network::xs::{self, copy};

    if !fuse_available() {
        eprintln!("skipped: no FUSE here");
        return;
    }
    let Some(program) = copy::program() else {
        eprintln!("skipped: no xs here (set XXPLORER_XS_RS)");
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let rsh = work.path().join("fake-ssh");
    fs::write(
        &rsh,
        format!(
            "#!/bin/sh\n# HOST COMMAND...: run COMMAND here, as ssh would there.\nshift\n\
             PATH='{}':\"$PATH\" exec /bin/sh -c \"$*\"\n",
            program.parent().unwrap().display()
        ),
    )
    .unwrap();
    fs::set_permissions(&rsh, fs::Permissions::from_mode(0o755)).unwrap();

    let remote = work.path().join("remote");
    fs::create_dir_all(remote.join("album")).unwrap();
    let big: Vec<u8> = (0..(3 << 20) + 5).map(|i| (i % 251) as u8).collect();
    fs::write(remote.join("album/big.raw"), &big).unwrap();
    fs::write(remote.join("album/b c.txt"), b"spaces").unwrap();
    fs::write(remote.join("solo.txt"), b"solo").unwrap();
    let local = work.path().join("local");
    fs::create_dir_all(local.join("x:y")).unwrap();
    fs::write(local.join("x:y/p.txt"), b"pushed").unwrap();
    fs::write(local.join("solo.txt"), b"already here").unwrap();

    let mounts = tempfile::tempdir_in(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).unwrap();
    let mount = xs::mount(
        session(),
        Some(remote.as_os_str().as_encoded_bytes().to_vec()),
        "loopback",
        mounts.path(),
        xs::Transfers {
            rsh: rsh.clone().into_os_string(),
            host: "loopback".into(),
        },
    )
    .unwrap();
    let at = mount.path().to_path_buf();
    assert_eq!(xs::remote_of(&at.join("album")).unwrap().root, remote);
    assert!(copy::plan(&[local.join("x:y")], &local.join("elsewhere")).is_none());

    // Pull a folder off the mount.
    let pulled = work.path().join("pulled");
    fs::create_dir(&pulled).unwrap();
    let plan = copy::plan(&[at.join("album")], &pulled).unwrap().unwrap();
    assert_eq!(plan.direction, copy::Direction::Pull);
    let mut seen = Vec::new();
    let copied = copy::run(&plan, &program, &|| false, &mut |p| seen.push(p))
        .unwrap()
        .unwrap();
    assert_eq!(copied.files, 2);
    assert_eq!(fs::read(pulled.join("album/big.raw")).unwrap(), big);
    assert_eq!(fs::read(pulled.join("album/b c.txt")).unwrap(), b"spaces");
    assert!(
        seen.iter().any(|p| p.bytes_total == big.len() as u64 + 6),
        "{seen:?}"
    );

    // Push onto it; the mount shows what arrived.
    let plan = copy::plan(&[local.join("x:y")], &at.join("album"))
        .unwrap()
        .unwrap();
    assert_eq!(plan.direction, copy::Direction::Push);
    copy::run(&plan, &program, &|| false, &mut |_| {})
        .unwrap()
        .unwrap();
    assert_eq!(fs::read(remote.join("album/x:y/p.txt")).unwrap(), b"pushed");
    assert_eq!(fs::read(at.join("album/x:y/p.txt")).unwrap(), b"pushed");

    // Never replaces. A name already there is refused before anything runs where only xs could
    // copy, and left to the job engine, which asks, where it can.
    assert!(copy::plan(&[at.join("solo.txt")], &local).is_none());
    let refused = copy::plan(&[local.join("solo.txt")], &at)
        .unwrap()
        .unwrap_err();
    assert!(refused.contains("already in"), "{refused}");
    assert_eq!(fs::read(local.join("solo.txt")).unwrap(), b"already here");

    // A failure says where it happened, in a sentence.
    let gone = copy::plan(&[at.join("album")], &local.join("solo.txt/deeper")).unwrap();
    let error = copy::run(&gone.unwrap(), &program, &|| false, &mut |_| {}).unwrap_err();
    assert!(
        format!("{error:#}").starts_with("Copying from loopback failed: "),
        "{error:#}"
    );

    // Cancelled: stops, says so.
    let plan = copy::plan(&[at.join("album")], &local).unwrap().unwrap();
    assert!(
        copy::run(&plan, &program, &|| true, &mut |_| {})
            .unwrap()
            .is_none()
    );

    mount.disconnect().unwrap();
    assert!(xs::remote_of(&at).is_none(), "a gone mount is forgotten");
}

/// Copies with a real machine (a manual check): `XS_MOUNT_COMMAND` starts `xs --browse`
/// there, `XS_COPY_RSH` and `XS_COPY_HOST` are xs's `-e` and `HOST:`, and `XS_COPY_DIR` is
/// a scratch folder there, relative to its home, holding a folder `src`.
#[test]
#[ignore]
fn copies_with_a_real_host() {
    use xx_sys::network::xs::{self, copy};
    let (Ok(line), Ok(rsh), Ok(host), Ok(dir)) = (
        std::env::var("XS_MOUNT_COMMAND"),
        std::env::var("XS_COPY_RSH"),
        std::env::var("XS_COPY_HOST"),
        std::env::var("XS_COPY_DIR"),
    ) else {
        return;
    };
    let program = copy::program().expect("xs here");
    let words: Vec<&str> = line.split_whitespace().collect();
    let mut command = std::process::Command::new(words[0]);
    command.args(&words[1..]);
    let client = Client::spawn(command, "real").unwrap();
    let mut root = client.home().to_vec();
    root.extend_from_slice(format!("/{dir}").as_bytes());
    let mounts = tempfile::tempdir_in(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).unwrap();
    let mount = xs::mount(
        client,
        Some(root),
        "real",
        mounts.path(),
        xs::Transfers {
            rsh: rsh.into(),
            host,
        },
    )
    .unwrap();
    let at = mount.path().to_path_buf();
    let local = tempfile::tempdir().unwrap();

    let started = std::time::Instant::now();
    let plan = copy::plan(&[at.join("src")], local.path())
        .unwrap()
        .unwrap();
    let copied = copy::run(&plan, &program, &|| false, &mut |_| {})
        .unwrap()
        .unwrap();
    eprintln!("pulled {copied:?} in {:?}", started.elapsed());
    for item in walk(&at.join("src")) {
        let inside = item.strip_prefix(&at).unwrap();
        if item.is_file() {
            assert_eq!(
                fs::read(&item).unwrap(),
                fs::read(local.path().join(inside)).unwrap()
            );
        }
    }

    let push = local.path().join("pushed back");
    fs::create_dir(&push).unwrap();
    let data: Vec<u8> = (0..(8 << 20)).map(|i| (i % 241) as u8).collect();
    fs::write(push.join("eight.bin"), &data).unwrap();
    let started = std::time::Instant::now();
    let plan = copy::plan(std::slice::from_ref(&push), &at)
        .unwrap()
        .unwrap();
    let copied = copy::run(&plan, &program, &|| false, &mut |_| {})
        .unwrap()
        .unwrap();
    eprintln!("pushed {copied:?} in {:?}", started.elapsed());
    assert_eq!(fs::read(at.join("pushed back/eight.bin")).unwrap(), data);
    mount.disconnect().unwrap();
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for item in fs::read_dir(dir).unwrap() {
        let path = item.unwrap().path();
        if path.is_dir() {
            out.extend(walk(&path));
        }
        out.push(path);
    }
    out
}

fn mounted(writes: bool, root: &Path, mounts: &Path) -> xx_sys::network::xs::Mount {
    let root = root.as_os_str().as_encoded_bytes().to_vec();
    xx_sys::network::xs::mount(
        session_that(writes),
        Some(root),
        "loopback",
        mounts,
        transfers(),
    )
    .unwrap()
}

/// A folder of a server that takes changes: everything a file manager does to files there.
#[test]
fn a_remote_folder_takes_changes() {
    use std::io::Write;
    use std::os::unix::fs::{FileExt, PermissionsExt};
    if !fuse_available() {
        eprintln!("skipped: no FUSE here");
        return;
    }
    let remote = tempfile::tempdir().unwrap();
    let root = remote.path();
    fs::write(root.join("old.txt"), b"old").unwrap();
    let mounts = tempfile::tempdir_in(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).unwrap();
    let mount = mounted(true, root, mounts.path());
    let at = mount.path().to_path_buf();

    // Made, written in pieces, read back while still open, and synced.
    fs::create_dir(at.join("folder")).unwrap();
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(at.join("folder/new.bin"))
        .unwrap();
    let data: Vec<u8> = (0..(5 << 20) + 3).map(|i| (i * 7 % 251) as u8).collect();
    for piece in data.chunks(700_001) {
        file.write_all(piece).unwrap();
    }
    file.write_all_at(b"changed", 10).unwrap();
    let mut back = vec![0; 20];
    file.read_exact_at(&mut back, 5).unwrap();
    assert_eq!(&back[5..12], b"changed");
    file.sync_all().unwrap();
    fs::File::open(at.join("folder"))
        .unwrap()
        .sync_all()
        .unwrap();
    // Renamed while open: what is written next goes to the same file.
    fs::rename(at.join("folder/new.bin"), at.join("folder/named.bin")).unwrap();
    file.write_all_at(b"later", 0).unwrap();
    drop(file);
    let mut expected = data.clone();
    expected[10..17].copy_from_slice(b"changed");
    expected[..5].copy_from_slice(b"later");
    assert!(fs::read(root.join("folder/named.bin")).unwrap() == expected);
    assert!(fs::read(at.join("folder/named.bin")).unwrap() == expected);
    assert!(!at.join("folder/new.bin").exists());

    // What was read before a change isn't shown after it.
    assert_eq!(fs::read(at.join("old.txt")).unwrap(), b"old");
    fs::write(at.join("old.txt"), b"new words").unwrap();
    assert_eq!(fs::read(at.join("old.txt")).unwrap(), b"new words");
    assert_eq!(fs::metadata(at.join("old.txt")).unwrap().len(), 9);

    // Nothing is replaced unasked, and a plain rename replaces.
    let rename = |flags| {
        let (from, to) = (at.join("old.txt"), at.join("folder/named.bin"));
        rustix::fs::renameat_with(rustix::fs::CWD, &from, rustix::fs::CWD, &to, flags)
    };
    let refused = rename(rustix::fs::RenameFlags::NOREPLACE).unwrap_err();
    assert_eq!(refused, rustix::io::Errno::EXIST);
    rename(rustix::fs::RenameFlags::empty()).unwrap();
    assert_eq!(
        fs::read(root.join("folder/named.bin")).unwrap(),
        b"new words"
    );

    // Modes, times and links.
    let named = at.join("folder/named.bin");
    fs::set_permissions(&named, fs::Permissions::from_mode(0o600)).unwrap();
    let time = std::time::UNIX_EPOCH + std::time::Duration::new(1_000_000_000, 5);
    let open = fs::File::options().write(true).open(&named).unwrap();
    open.set_modified(time).unwrap();
    drop(open);
    let meta = fs::metadata(root.join("folder/named.bin")).unwrap();
    assert_eq!(
        (meta.mode() & 0o777, meta.modified().unwrap()),
        (0o600, time)
    );
    symlink("folder/named.bin", at.join("link")).unwrap();
    assert_eq!(fs::read(at.join("link")).unwrap(), b"new words");
    fs::hard_link(&named, at.join("same")).unwrap();
    assert_eq!(fs::metadata(root.join("same")).unwrap().nlink(), 2);

    // A renamed folder takes its files along.
    fs::rename(at.join("folder"), at.join("moved")).unwrap();
    assert_eq!(fs::read(at.join("moved/named.bin")).unwrap(), b"new words");
    let refused = fs::remove_dir(at.join("moved")).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::DirectoryNotEmpty);
    fs::remove_dir_all(at.join("moved")).unwrap();
    fs::remove_file(at.join("link")).unwrap();
    let left: Vec<_> = (fs::read_dir(root).unwrap())
        .map(|item| item.unwrap().file_name())
        .collect();
    assert_eq!(left, ["same"]);
    mount.disconnect().unwrap();
}

/// The job engine between two mounted folders, which no xs transfer does, and within one.
#[test]
fn the_job_engine_copies_and_moves_between_mounts() {
    use xx_sys::network::xs::copy;
    if !fuse_available() {
        eprintln!("skipped: no FUSE here");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let (a, b, fixed) = (
        work.path().join("a"),
        work.path().join("b"),
        work.path().join("fixed"),
    );
    for folder in [&a, &b, &fixed] {
        fs::create_dir(folder).unwrap();
    }
    fs::create_dir(a.join("album")).unwrap();
    let big: Vec<u8> = (0..(9 << 20) + 5).map(|i| (i % 251) as u8).collect();
    fs::write(a.join("album/big.raw"), &big).unwrap();
    fs::write(a.join("album/small"), b"small").unwrap();
    let mounts = tempfile::tempdir_in(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).unwrap();
    let (from, to, old) = (
        mounted(true, &a, mounts.path()),
        mounted(true, &b, mounts.path()),
        mounted(false, &fixed, mounts.path()),
    );
    let (at_a, at_b) = (from.path().to_path_buf(), to.path().to_path_buf());

    let album = [at_a.join("album")];
    assert!(
        copy::plan(&album, &at_b).is_none(),
        "left to the job engine"
    );
    assert!(copy::refused(&album, &at_b, true).is_none());
    assert!(copy::refused(&album, old.path(), false).is_some());
    assert!(copy::plan(&album, old.path()).unwrap().is_err());
    assert!(copy::refused(&[old.path().join("x")], &at_b, true).is_some());
    assert!(copy::refused(&[old.path().join("x")], &at_b, false).is_none());

    let journals = work.path().join("jobs");
    let run = |operation, source: &Path, destination: &Path| {
        let sources = [source.to_path_buf()];
        let mut job =
            xx_ops::Job::create(&journals, &sources, destination, operation, |_| Ok(())).unwrap();
        let outcome = job.run(|_| Ok(())).unwrap();
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    };
    run(xx_ops::Transfer::Copy, &album[0], &at_b);
    assert!(fs::read(b.join("album/big.raw")).unwrap() == big);
    fs::create_dir(at_a.join("sub")).unwrap();
    // Within a server the files' data stays there.
    fs::create_dir(at_a.join("twice")).unwrap();
    let source = fs::File::open(album[0].join("big.raw")).unwrap();
    let target = fs::File::create(at_a.join("twice/part")).unwrap();
    let copied = rustix::fs::copy_file_range(&source, None, &target, None, 1 << 20).unwrap();
    assert!(copied > 0, "the server copied it");
    drop((source, target));
    assert!(fs::read(at_a.join("twice/part")).unwrap() == big[..copied]);
    run(xx_ops::Transfer::Copy, &album[0], &at_a.join("twice"));
    assert!(fs::read(a.join("twice/album/big.raw")).unwrap() == big);
    run(xx_ops::Transfer::Move, &album[0], &at_a.join("sub"));
    assert!(fs::read(a.join("sub/album/big.raw")).unwrap() == big);
    run(xx_ops::Transfer::Move, &at_b.join("album/small"), &at_a);
    assert_eq!(fs::read(a.join("small")).unwrap(), b"small");
    assert!(!b.join("album/small").exists());
    for mount in [from, to, old] {
        mount.disconnect().unwrap();
    }
}

/// The connection goes halfway through a move onto the server: the source is untouched, and
/// what arrived isn't shown under the item's name.
#[test]
fn a_move_that_loses_the_server_loses_no_files() {
    if !fuse_available() {
        eprintln!("skipped: no FUSE here");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let (local, remote) = (work.path().join("local"), work.path().join("remote"));
    fs::create_dir(&local).unwrap();
    fs::create_dir(&remote).unwrap();
    let big: Vec<u8> = (0..32 << 20).map(|i| (i % 251) as u8).collect();
    fs::write(local.join("big"), &big).unwrap();
    let (near, far) = UnixStream::pair().unwrap();
    let (far_out, line) = (far.try_clone().unwrap(), far.try_clone().unwrap());
    thread::spawn(move || {
        let _ = xs_browse::server::serve_with(far, far_out, true);
    });
    let client = Client::over(near.try_clone().unwrap(), near, "loopback").unwrap();
    let mounts = tempfile::tempdir_in(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).unwrap();
    let root = remote.as_os_str().as_encoded_bytes().to_vec();
    let mount =
        xx_sys::network::xs::mount(client, Some(root), "l", mounts.path(), transfers()).unwrap();
    let mut job = xx_ops::Job::create(
        &work.path().join("jobs"),
        &[local.join("big")],
        mount.path(),
        xx_ops::Transfer::Move,
        |_| Ok(()),
    )
    .unwrap();
    let mut cut = false;
    let result = job.run(|progress| {
        if let xx_ops::JobProgress::Copying { bytes, .. } = progress
            && bytes > 8 << 20
            && !cut
        {
            cut = true;
            line.shutdown(std::net::Shutdown::Both).unwrap();
        }
        Ok(())
    });
    assert!(cut, "the copy was under way");
    assert!(result.map_or(true, |outcome| !outcome.errors.is_empty()));
    assert!(fs::read(local.join("big")).unwrap() == big);
    assert!(!remote.join("big").exists());
    mount.disconnect().unwrap();
}
