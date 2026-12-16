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
    let (near, far) = UnixStream::pair().unwrap();
    let far_out = far.try_clone().unwrap();
    thread::spawn(move || {
        let _ = xs_browse::server::serve(far, far_out);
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

/// A real machine: `XS_MOUNT_COMMAND` is the command line that starts `xs-rs --browse` there
/// (for example `ssh host xs-rs --browse`). A manual check; it mounts the remote home folder.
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
/// for ssh runs the command it is given here, with the xs-rs under test first on the PATH.
#[test]
fn copies_onto_and_off_a_mount_run_as_xs_transfers() {
    use std::os::unix::fs::PermissionsExt;
    use xx_sys::network::xs::{self, copy};

    if !fuse_available() {
        eprintln!("skipped: no FUSE here");
        return;
    }
    let Some(program) = copy::program() else {
        eprintln!("skipped: no xs-rs here (set XXPLORER_XS_RS)");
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

    // Never replaces: a name already there is refused before anything runs.
    let refused = copy::plan(&[at.join("solo.txt")], &local)
        .unwrap()
        .unwrap_err();
    assert!(refused.contains("already in"), "{refused}");
    assert_eq!(fs::read(local.join("solo.txt")).unwrap(), b"already here");

    // A failure says where it happened, in a sentence.
    let gone = copy::plan(&[at.join("album")], &work.path().join("missing/deeper")).unwrap();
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

/// Copies with a real machine (a manual check): `XS_MOUNT_COMMAND` starts `xs-rs --browse`
/// there, `XS_COPY_RSH` and `XS_COPY_HOST` are xs-rs's `-e` and `HOST:`, and `XS_COPY_DIR` is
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
    let program = copy::program().expect("xs-rs here");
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
