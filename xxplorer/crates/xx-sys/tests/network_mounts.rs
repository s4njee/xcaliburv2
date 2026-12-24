#![cfg(target_os = "linux")]

//! Opt-in integration tests for the loopback services in the M6 network spike.

#![cfg(target_os = "linux")]

use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use xx_sys::network::{
    Credentials, MountResult, Server, ShareList, is_busy, list_smb_shares, mount_smb, sftp,
    unmount_gvfs,
};

const PAYLOAD: &str = "M6 server fixture payload\n";

#[test]
#[ignore = "requires a loopback OpenSSH fixture, an isolated SSH agent, and FUSE"]
fn sftp_handles_trust_and_reads_through_fuse() {
    let fixture = PathBuf::from(std::env::var_os("XXPLORER_SFTP_FIXTURE").unwrap());
    let address = std::env::var("XXPLORER_SFTP_ADDRESS").unwrap();
    let home = tempfile::tempdir_in(&fixture).unwrap();
    let ssh = home.path().join(".ssh");
    fs::create_dir(&ssh).unwrap();
    let user = std::env::var("USER").unwrap();
    let parsed = url::Url::parse(&address).unwrap();
    let host = parsed.host_str().unwrap();
    let port = parsed.port().unwrap();
    fs::write(
        ssh.join("config"),
        format!("Host fixture\n  HostName {host}\n  Port {port}\n  User {user}\n"),
    )
    .unwrap();
    let data = home.path().join("data");
    let directories = || sftp::Directories {
        home: home.path().to_path_buf(),
        data: data.clone(),
        runtime: fixture.join("runtime/mounts"),
    };
    let server = Server::parse(&format!("sftp://fixture{}", parsed.path())).unwrap();
    let expected_fingerprint = std::env::var("XXPLORER_SFTP_FINGERPRINT").unwrap();

    let sftp::Outcome::ReviewHost(key) = sftp::connect(&server, directories(), None, None).unwrap()
    else {
        panic!("new hosts must be confirmed");
    };
    assert_eq!(key.fingerprint(), expected_fingerprint);
    assert!(!data.join("known_hosts").exists());

    let sftp::Outcome::Mounted(mount, _) =
        sftp::connect(&server, directories(), None, Some(key)).unwrap()
    else {
        panic!("expected an authenticated mount");
    };
    assert!(data.join("known_hosts").exists());
    assert_eq!(
        fs::read_to_string(mount.path().join("readme.txt")).unwrap(),
        PAYLOAD
    );
    assert!(
        fs::read_dir(mount.path())
            .unwrap()
            .any(|entry| entry.unwrap().file_name() == "readme.txt")
    );
    assert_eq!(
        fs::read_link(mount.path().join("link")).unwrap(),
        Path::new("readme.txt")
    );
    assert!(fs::read_link(mount.path().join("outside")).is_err());
    writes_are_safe_for_the_job_engine(mount.path(), &fixture.join("share"), home.path());
    let mount_path = mount.path().to_path_buf();
    mount.disconnect().unwrap();
    assert!(!mount_path.exists());

    let sftp::Outcome::Mounted(mount, _) =
        sftp::connect(&server, directories(), None, None).unwrap()
    else {
        panic!("a previously confirmed host should mount without another prompt");
    };
    mount.disconnect().unwrap();

    let other = fs::read_to_string(fixture.join("client.pub")).unwrap();
    fs::write(data.join("known_hosts"), format!("[{host}]:{port} {other}")).unwrap();
    let result = sftp::connect(&server, directories(), None, None);
    assert!(result.is_err(), "a changed host key must be rejected");
}

/// `mounted` is the FUSE view of `share`; every check is confirmed on the server side.
fn writes_are_safe_for_the_job_engine(mounted: &Path, share: &Path, scratch: &Path) {
    let work = mounted.join("writes");
    let server = share.join("writes");
    fs::create_dir(&work).unwrap();
    assert!(server.is_dir());

    // Create, overwrite at an offset, truncate, exclusive create.
    fs::write(work.join("new.txt"), b"hello world").unwrap();
    assert_eq!(fs::read(server.join("new.txt")).unwrap(), b"hello world");
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(work.join("new.txt"))
            .unwrap();
        file.seek(SeekFrom::Start(6)).unwrap();
        file.write_all(b"there").unwrap();
        file.sync_all().unwrap();
        file.set_len(8).unwrap();
    }
    assert_eq!(fs::read(server.join("new.txt")).unwrap(), b"hello th");
    let exclusive = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(work.join("new.txt"));
    assert_eq!(exclusive.unwrap_err().kind(), ErrorKind::AlreadyExists);

    // Mode and times.
    fs::set_permissions(work.join("new.txt"), fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(
        fs::metadata(server.join("new.txt")).unwrap().mode() & 0o7777,
        0o640
    );
    let past = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::options()
        .write(true)
        .open(work.join("new.txt"))
        .unwrap()
        .set_modified(past)
        .unwrap();
    assert_eq!(
        fs::metadata(server.join("new.txt")).unwrap().mtime(),
        1_000_000_000
    );

    // Inodes stay put across a rename, and no-replace refuses to clobber.
    let ino = fs::metadata(work.join("new.txt")).unwrap().ino();
    fs::rename(work.join("new.txt"), work.join("renamed.txt")).unwrap();
    assert_eq!(fs::metadata(work.join("renamed.txt")).unwrap().ino(), ino);
    fs::write(work.join("other.txt"), b"other").unwrap();
    let refused = rustix::fs::renameat_with(
        rustix::fs::CWD,
        work.join("renamed.txt"),
        rustix::fs::CWD,
        work.join("other.txt"),
        rustix::fs::RenameFlags::NOREPLACE,
    );
    assert_eq!(refused, Err(rustix::io::Errno::EXIST));
    assert_eq!(fs::read(server.join("other.txt")).unwrap(), b"other");
    let exchange = rustix::fs::renameat_with(
        rustix::fs::CWD,
        work.join("renamed.txt"),
        rustix::fs::CWD,
        work.join("other.txt"),
        rustix::fs::RenameFlags::EXCHANGE,
    );
    assert!(exchange.is_err(), "SFTP has no atomic exchange");
    // A plain rename replaces atomically through posix-rename@openssh.com.
    fs::rename(work.join("other.txt"), work.join("renamed.txt")).unwrap();
    assert_eq!(fs::read(server.join("renamed.txt")).unwrap(), b"other");

    // Attribute changes never pass through a link to its target.
    let target = server.join("target.txt");
    fs::write(&target, b"t").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    symlink("target.txt", work.join("link")).unwrap();
    assert_eq!(
        fs::read_link(server.join("link")).unwrap(),
        Path::new("target.txt")
    );
    let before = fs::metadata(&target).unwrap().mtime();
    rustix::fs::utimensat(
        rustix::fs::CWD,
        work.join("link"),
        &rustix::fs::Timestamps {
            last_access: rustix::fs::Timespec {
                tv_sec: 1,
                tv_nsec: 0,
            },
            last_modification: rustix::fs::Timespec {
                tv_sec: 1,
                tv_nsec: 0,
            },
        },
        rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
    )
    .unwrap();
    assert_eq!(fs::metadata(&target).unwrap().mtime(), before);
    let chown = rustix::fs::chownat(
        rustix::fs::CWD,
        work.join("link"),
        None,
        Some(rustix::fs::Gid::from_raw(0)),
        rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
    );
    assert!(chown.is_err());
    assert_eq!(fs::metadata(&target).unwrap().mode() & 0o7777, 0o644);

    // Folders.
    fs::create_dir(work.join("dir")).unwrap();
    fs::write(work.join("dir/inner"), b"x").unwrap();
    assert!(fs::remove_dir(work.join("dir")).is_err());
    fs::remove_file(work.join("dir/inner")).unwrap();
    fs::remove_dir(work.join("dir")).unwrap();
    assert!(!server.join("dir").exists());

    // The real job engine: a nested copy with a link, staged and published without replace.
    let source = scratch.join("job-source");
    fs::create_dir_all(source.join("nested")).unwrap();
    fs::write(
        source.join("nested/data.bin"),
        vec![7u8; 3 * 1024 * 1024 + 17],
    )
    .unwrap();
    fs::write(source.join("top.txt"), b"top").unwrap();
    // The mount keeps no xattrs; the copy must still go through rather than fail on them.
    let tagged = rustix::fs::setxattr(
        source.join("top.txt"),
        "user.xxplorer-test",
        b"tag",
        rustix::fs::XattrFlags::empty(),
    );
    assert!(
        tagged.is_ok(),
        "scratch filesystem must keep user xattrs: {tagged:?}"
    );
    symlink("top.txt", source.join("nested/up")).unwrap();
    let quiet = |_| Ok::<(), io::Error>(());
    let mut job = xx_ops::Job::create(
        &scratch.join("jobs"),
        std::slice::from_ref(&source),
        &work,
        xx_ops::Transfer::Copy,
        quiet,
    )
    .unwrap();
    let outcome = job.run(quiet).unwrap();
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let copied = server.join("job-source");
    assert_eq!(
        fs::read(copied.join("nested/data.bin")).unwrap(),
        fs::read(source.join("nested/data.bin")).unwrap()
    );
    assert_eq!(fs::read(copied.join("top.txt")).unwrap(), b"top");
    assert_eq!(
        fs::read_link(copied.join("nested/up")).unwrap(),
        Path::new("top.txt")
    );
    assert!(
        fs::read_dir(&server).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with('.')),
        "no staging leftovers"
    );
    // Copying again must not overwrite silently.
    let mut again = xx_ops::Job::create(
        &scratch.join("jobs"),
        &[source],
        &work,
        xx_ops::Transfer::Copy,
        quiet,
    )
    .unwrap();
    assert!(!again.run(quiet).unwrap().errors.is_empty());
}

#[test]
#[ignore = "requires a loopback Samba fixture and GVfs on a private session bus"]
fn smb_reads_through_gvfs() {
    let address = std::env::var("XXPLORER_SMB_ADDRESS").unwrap();
    let server = Server::parse(&address).unwrap();
    let result = mount_smb(&server, None).unwrap();
    let path = match result {
        MountResult::Mounted(path) => path,
        MountResult::Authentication(auth) => {
            assert!(auth.guest_supported);
            let guest = Credentials {
                username: String::new(),
                domain: String::new(),
                password: String::new(),
                guest: true,
                remember: false,
            };
            let MountResult::Mounted(path) = mount_smb(&server, Some(guest)).unwrap() else {
                panic!("fixture refused guest access");
            };
            path
        }
    };
    assert_eq!(
        fs::read_to_string(path.join("readme.txt")).unwrap(),
        PAYLOAD
    );
}

#[test]
#[ignore = "requires the authenticated loopback Samba share and a private GVfs session"]
fn smb_prompts_for_and_uses_credentials() {
    let server = Server::parse(&std::env::var("XXPLORER_SMB_AUTH_ADDRESS").unwrap()).unwrap();
    let MountResult::Authentication(auth) = mount_smb(&server, None).unwrap() else {
        panic!("the private share mounted without authentication");
    };
    let credentials = Credentials {
        username: std::env::var("USER").unwrap(),
        domain: if auth.domain.is_empty() {
            "WORKGROUP".to_owned()
        } else {
            auth.domain
        },
        password: "xxplorer-fixture-password".to_owned(),
        guest: false,
        remember: false,
    };
    let MountResult::Mounted(path) = mount_smb(&server, Some(credentials)).unwrap() else {
        panic!("fixture rejected its valid credentials");
    };
    assert_eq!(
        fs::read_to_string(path.join("readme.txt")).unwrap(),
        PAYLOAD
    );
}

// Named so they run before the tests above mount the same shares (one thread, name order).

#[test]
#[ignore = "requires the authenticated loopback Samba share and a private GVfs session"]
fn smb_address_password_signs_in_once() {
    // smb://DOMAIN;user:password@host:port/authenticated, as someone might paste it. The
    // domain makes it a mount of its own in GVfs, apart from the prompt test's.
    let address = std::env::var("XXPLORER_SMB_AUTH_ADDRESS").unwrap();
    let pasted = address.replacen("smb://", "smb://WORKGROUP;", 1).replacen(
        '@',
        ":xxplorer-fixture-password@",
        1,
    );
    let typed = Server::parse_typed(&pasted).unwrap();
    assert!(!typed.server.uri().contains("fixture-password"));
    assert_eq!(typed.server.domain().as_deref(), Some("WORKGROUP"));
    let password = typed.password.expect("the password is lifted out");
    let credentials = Credentials {
        username: String::new(),
        domain: String::new(),
        password,
        guest: false,
        remember: false,
    };
    let MountResult::Mounted(path) = mount_smb(&typed.server, Some(credentials)).unwrap() else {
        panic!("the password in the address didn't sign in");
    };
    assert_eq!(
        fs::read_to_string(path.join("readme.txt")).unwrap(),
        PAYLOAD
    );
}

#[test]
#[ignore = "requires a loopback Samba fixture and GVfs on a private session bus"]
fn smb_bare_address_means_smb() {
    // "127.0.0.1:PORT/fixture", typed without a scheme.
    let address = std::env::var("XXPLORER_SMB_ADDRESS").unwrap();
    let bare = address.strip_prefix("smb://").unwrap();
    let server = Server::parse(bare).unwrap();
    assert_eq!(server.uri(), address);
    let guest = Credentials {
        username: String::new(),
        domain: String::new(),
        password: String::new(),
        guest: true,
        remember: false,
    };
    let path = match mount_smb(&server, None).unwrap() {
        MountResult::Mounted(path) => path,
        MountResult::Authentication(_) => match mount_smb(&server, Some(guest)).unwrap() {
            MountResult::Mounted(path) => path,
            MountResult::Authentication(_) => panic!("fixture refused guest access"),
        },
    };
    assert_eq!(
        fs::read_to_string(path.join("readme.txt")).unwrap(),
        PAYLOAD
    );
}

#[test]
#[ignore = "requires a loopback Samba fixture and GVfs on a private session bus"]
fn smb_lists_a_servers_shares() {
    // smb://127.0.0.1:PORT, without a share: the picker's list (share backlog N2).
    let address = std::env::var("XXPLORER_SMB_ADDRESS").unwrap();
    let share = Server::parse(&address).unwrap();
    let server = Server::parse(address.trim_end_matches("/fixture")).unwrap();
    assert_eq!(server.share(), None);
    let guest = Credentials {
        username: String::new(),
        domain: String::new(),
        password: String::new(),
        guest: true,
        remember: false,
    };
    let shares = match list_smb_shares(&server, None).unwrap() {
        ShareList::Listed(shares) => shares,
        ShareList::Authentication(auth) => {
            assert!(auth.guest_supported);
            match list_smb_shares(&server, Some(guest)).unwrap() {
                ShareList::Listed(shares) => shares,
                ShareList::Authentication(_) => panic!("fixture refused a guest listing"),
            }
        }
    };
    let names: Vec<_> = shares
        .iter()
        .map(|share| String::from_utf8_lossy(&share.name).into_owned())
        .collect();
    assert!(names.contains(&"fixture".to_owned()), "{names:?}");
    assert!(names.contains(&"authenticated".to_owned()), "{names:?}");
    assert!(!names.iter().any(|name| name.eq_ignore_ascii_case("IPC$")));
    // Picking one gives the same address as typing it.
    assert_eq!(server.with_share(b"fixture"), share);
    // The browse mount is gone again: nothing under the GVfs FUSE folder names the server
    // without a share.
    let gvfs = std::path::Path::new(&std::env::var("XDG_RUNTIME_DIR").unwrap()).join("gvfs");
    if let Ok(entries) = fs::read_dir(&gvfs) {
        for entry in entries {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(
                !name.starts_with("smb-server:"),
                "browse mount left: {name}"
            );
        }
    }
}

/// The authenticated share under a domain of its own, so GVfs makes a fresh mount for the test
/// (the domain is part of a GVfs SMB mount's identity) and earlier tests' mounts don't answer.
fn auth_server_in(domain: &str) -> Server {
    let address = std::env::var("XXPLORER_SMB_AUTH_ADDRESS").unwrap();
    Server::parse(&address.replacen("smb://", &format!("smb://{domain};"), 1)).unwrap()
}

fn fixture_credentials(domain: &str, password: &str, remember: bool) -> Credentials {
    Credentials {
        username: std::env::var("USER").unwrap(),
        domain: domain.to_owned(),
        password: password.to_owned(),
        guest: false,
        remember,
    }
}

#[test]
#[ignore = "requires the authenticated loopback Samba share and a private GVfs session"]
fn smb_a_refused_password_says_so() {
    // Share backlog N4: a wrong password brings the sheet back marked as refused.
    let server = auth_server_in("REFUSED");
    let MountResult::Authentication(first) = mount_smb(&server, None).unwrap() else {
        panic!("the private share mounted without a password");
    };
    assert!(!first.failed, "nothing was tried yet");
    let wrong = fixture_credentials("REFUSED", "not-the-password", false);
    let MountResult::Authentication(again) = mount_smb(&server, Some(wrong)).unwrap() else {
        panic!("a wrong password mounted the share");
    };
    assert!(
        again.failed,
        "the sheet should say the password was refused"
    );
}

#[test]
#[ignore = "requires the authenticated loopback Samba share, a private GVfs session and a Secret Service"]
fn smb_remembered_password_mounts_without_asking_then_disconnects() {
    // N4: "Remember this password" hands the password to GVfs, which keeps it in the Secret
    // Service and finds it on the next mount. N8: Disconnect unmounts the GVfs share.
    let server = auth_server_in("KEYRING");
    let MountResult::Authentication(auth) = mount_smb(&server, None).unwrap() else {
        panic!("the private share mounted without a password");
    };
    assert!(
        auth.saving_supported,
        "GVfs sees no Secret Service on this bus (the fixture starts gnome-keyring)"
    );
    let credentials = fixture_credentials("KEYRING", "xxplorer-fixture-password", true);
    let MountResult::Mounted(path) = mount_smb(&server, Some(credentials)).unwrap() else {
        panic!("fixture rejected its valid credentials");
    };
    assert_eq!(
        fs::read_to_string(path.join("readme.txt")).unwrap(),
        PAYLOAD
    );

    // Busy: another program working in the share keeps it mounted, and the error says why.
    let mut holder = std::process::Command::new("sleep")
        .arg("30")
        .current_dir(&path)
        .spawn()
        .unwrap();
    let busy = unmount_gvfs(&path);
    holder.kill().unwrap();
    holder.wait().unwrap();
    let error = busy.expect_err("a share in use was disconnected");
    assert!(is_busy(&error), "{error:#}");
    assert!(
        path.join("readme.txt").exists(),
        "the busy share stays mounted"
    );

    unmount_gvfs(&path).unwrap();
    for _ in 0..50 {
        if !path.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!path.exists(), "Disconnect left {} mounted", path.display());

    // Remembered: mounts again with no credentials and no question.
    match mount_smb(&server, None).unwrap() {
        MountResult::Mounted(again) => {
            assert_eq!(
                fs::read_to_string(again.join("readme.txt")).unwrap(),
                PAYLOAD
            );
            unmount_gvfs(&again).unwrap();
        }
        MountResult::Authentication(_) => panic!("the remembered password wasn't used"),
    }
}

#[test]
#[ignore = "requires the authenticated loopback Samba share and a private GVfs session"]
fn smb_the_password_never_reaches_a_command_line() {
    // N4's ground rule: secrets never on argv or in the environment of any process, ours or
    // GVfs's helpers, while a mount signs in.
    const SECRET: &[u8] = b"xxplorer-fixture-password";
    let server = auth_server_in("PROCSCAN");
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watching = done.clone();
    let scanner = std::thread::spawn(move || {
        let mut seen = Vec::new();
        let mut scans = 0;
        // Scan during the mount, and once more after it: GVfs's helper for the share is still
        // running then, so its command line and environment are checked even when the mount
        // finishes within one pass.
        let mut last = false;
        while !last {
            last = watching.load(std::sync::atomic::Ordering::Relaxed);
            scans += 1;
            for entry in fs::read_dir("/proc").unwrap().flatten() {
                let pid = entry.file_name();
                if !pid.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                for part in ["cmdline", "environ"] {
                    if let Ok(bytes) = fs::read(entry.path().join(part))
                        && bytes.windows(SECRET.len()).any(|w| w == SECRET)
                    {
                        let name =
                            fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
                        seen.push(format!(
                            "{} {part} ({})",
                            pid.to_string_lossy(),
                            name.trim()
                        ));
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        (seen, scans)
    });
    let credentials = fixture_credentials("PROCSCAN", "xxplorer-fixture-password", false);
    let result = mount_smb(&server, Some(credentials));
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let (seen, scans) = scanner.join().unwrap();
    let MountResult::Mounted(path) = result.unwrap() else {
        panic!("fixture rejected its valid credentials");
    };
    assert!(seen.is_empty(), "the password showed in {seen:?}");
    assert!(scans >= 1);
    unmount_gvfs(&path).unwrap();
}
