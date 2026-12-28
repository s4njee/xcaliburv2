//! A share with a drive letter, on a real (or this) computer: `XX_T03_SMB` names an empty one
//! that the current user may write to.
#![cfg(windows)]

use std::ffi::OsStr;
use std::path::PathBuf;

use xx_sys::mounts::{Volume, VolumeKind, current_volumes, unmount_as_user};
use xx_sys::network::is_busy;

fn mapped(root: &str) -> Option<Volume> {
    (current_volumes().into_iter())
        .find(|volume| volume.mount_point.as_deref() == Some(OsStr::new(root).as_ref()))
}

#[test]
#[ignore = "needs a share"]
fn a_mapped_share_is_disconnected_once_nothing_on_it_is_open() {
    let share = std::env::var("XX_T03_SMB").expect("XX_T03_SMB names the share");
    let root = "Y:\\";
    assert!(mapped(root).is_none(), "Y: is taken");
    let status = std::process::Command::new("net")
        .args(["use", "Y:", &share, "/persistent:no"])
        .status()
        .unwrap();
    assert!(status.success());
    let volume = mapped(root).unwrap();
    assert_eq!(volume.kind, VolumeKind::Network);
    assert!(volume.can_unmount);

    let file = PathBuf::from(root).join("XXT03-open");
    let open = std::fs::File::create(&file).unwrap();
    let error = unmount_as_user(root.as_ref()).unwrap_err();
    assert!(is_busy(&error), "{error:#}");
    assert!(mapped(root).is_some());

    drop(open);
    std::fs::remove_file(&file).unwrap();
    unmount_as_user(root.as_ref()).unwrap();
    assert!(mapped(root).is_none());
    assert!(unmount_as_user(root.as_ref()).is_err());
    assert!(unmount_as_user("C:\\Windows".as_ref()).is_err());
}

/// `XXPLORER_TEST_SMB_USER` is `address;user;password` of a share that only that user may open.
#[test]
#[ignore = "needs a share of another user and an administrator; drops every connection to a share"]
fn a_remembered_password_opens_the_share_again() {
    use xx_sys::network::{Credentials, MountResult, Server, mount_smb};
    let given = std::env::var("XXPLORER_TEST_SMB_USER").expect("XXPLORER_TEST_SMB_USER names it");
    let [address, user, password] = given.splitn(3, ';').collect::<Vec<_>>()[..] else {
        panic!("three parts");
    };
    let server = Server::parse(address).unwrap();
    let open = |credentials| mount_smb(&server, credentials).unwrap();
    let close = || {
        let share = address.replace("smb://", r"\\").replace('/', "\\");
        let status = std::process::Command::new("net")
            .args(["use", &share, "/delete", "/y"])
            .status();
        assert!(status.unwrap().success());
        // Windows keeps the session for a while, and would open the share with it again.
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command"])
            .arg("Restart-Service LanmanWorkstation -Force -ErrorAction Stop")
            .status();
        assert!(status.unwrap().success());
    };
    let with = |password: &str, remember| {
        Some(Credentials {
            username: user.into(),
            password: password.into(),
            remember,
            ..Default::default()
        })
    };
    let refused = |result| match result {
        MountResult::Authentication(asked) => asked,
        MountResult::Mounted(at) => panic!("{} opened", at.display()),
    };
    assert!(refused(open(None)).saving_supported);
    // A wrong one isn't kept.
    assert!(refused(open(with("wrong", true))).failed);
    refused(open(None));
    // Nor is one that was only for now.
    assert!(matches!(
        open(with(password, false)),
        MountResult::Mounted(_)
    ));
    close();
    refused(open(None));
    assert!(matches!(
        open(with(password, true)),
        MountResult::Mounted(_)
    ));
    close();
    let again = open(None);
    xx_winapi::shares::forget(&server.host()).unwrap();
    assert!(matches!(again, MountResult::Mounted(_)));
    close();
}

/// `XXPLORER_TEST_DROP` is `folder;stop;start`: a folder on a share, and command lines that stop
/// and start its server.
#[test]
#[ignore = "needs a share whose server may be stopped"]
fn a_dropped_share_is_told_and_opens_again() {
    use std::path::Path;
    use xx_core::problem::{Kind, classify};
    use xx_sys::network::{Server, remount, share_at};
    let given = std::env::var("XXPLORER_TEST_DROP").expect("XXPLORER_TEST_DROP names it");
    let [folder, stop, start] = given.splitn(3, ';').collect::<Vec<_>>()[..] else {
        panic!("three parts");
    };
    let run = |line: &str| {
        let status = std::process::Command::new("cmd")
            .args(["/c", line])
            .status();
        assert!(status.unwrap().success(), "{line}");
    };
    let (address, _) = share_at(Path::new(folder)).unwrap();
    let letter = Path::new("Y:\\");
    run(&format!("net use Y: {address} /persistent:no"));
    assert_eq!(share_at(letter), Some((address.clone(), letter.to_owned())));
    let places = [Path::new(folder), letter];
    for place in places {
        std::fs::read_dir(place).unwrap();
    }

    run(stop);
    for place in places {
        let error = std::fs::read_dir(place).unwrap_err();
        println!("{}: {error}", place.display());
        assert!(
            matches!(classify(&error, true), Kind::Disconnected { .. }),
            "{error:?}"
        );
    }
    // The drive is still listed, and still known by its share.
    assert!(mapped("Y:\\").is_some());
    assert_eq!(share_at(letter).unwrap().0, address);
    let server = Server::parse(&address).unwrap();
    assert!(remount(&server).is_err());

    run(start);
    // Windows keeps for a while that the server was gone.
    let began = std::time::Instant::now();
    while let Err(error) = remount(&server) {
        let waited = began.elapsed().as_secs();
        assert!(waited < 90, "{error:#}");
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    println!("Opened again after {} s", began.elapsed().as_secs());
    for place in places {
        std::fs::read_dir(place).unwrap();
    }
    unmount_as_user(letter).unwrap();
}

/// `XXPLORER_TEST_NFS` is the `nfs://` address of an export with a folder `Album` in it.
#[test]
#[ignore = "needs an NFS server and Windows' client"]
fn an_nfs_export_opens_and_is_only_read() {
    use xx_core::shares::{ReadOnlyShare, refuse_writes, why_read_only};
    use xx_sys::network::{Server, list_nfs_exports, mount_nfs, remount, share_at};
    let address = std::env::var("XXPLORER_TEST_NFS").expect("XXPLORER_TEST_NFS names it");
    let export = Server::parse(&address).unwrap();
    let server = Server::parse(&format!("nfs://{}", export.host())).unwrap();
    let names = list_nfs_exports(&server).unwrap();
    let wanted = export.share().unwrap();
    assert!(names.iter().any(|share| share.name == wanted), "{names:?}");

    let root = mount_nfs(&export).unwrap();
    assert_eq!(why_read_only(&root), Some(ReadOnlyShare::Nfs));
    let album = Server::parse(&format!("{address}/Album")).unwrap();
    let album = mount_nfs(&album).unwrap();
    assert_eq!(album, root.join("Album"));
    assert!(refuse_writes(&album.join("new.txt")).is_err());
    let listed = xx_core::fs::list_dir(&album, &Default::default()).unwrap();
    assert!(!listed.is_empty());
    let (found, at) = share_at(&album).unwrap();
    assert_eq!((found.as_str(), at), (address.as_str(), root.clone()));
    remount(&export).unwrap();

    // With a drive letter it is the same share.
    let share = root.to_str().unwrap().trim_end_matches('\\').to_owned();
    let run = |arguments: &[&str]| {
        let status = std::process::Command::new("net").args(arguments).status();
        assert!(status.unwrap().success(), "{arguments:?}");
    };
    run(&["use", "Y:", &share, "/persistent:no"]);
    let letter = why_read_only(r"Y:\Album".as_ref());
    for _ in 0..4 {
        println!(
            "PROBE remote {} mapped {:?} why {:?} fs {:?} share {share:?}",
            xx_winapi::volumes::is_remote(r"Y:\Album".as_ref()),
            xx_winapi::shares::mapped('Y'),
            why_read_only(r"Y:\Album".as_ref()),
            xx_winapi::file_identity::filesystem_of(r"Y:\Album".as_ref()),
        );
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let named = share_at(r"Y:\Album".as_ref());
    let volume = mapped("Y:\\");
    // Windows itself can't open the letter of an export whose path has more than one part.
    let opens = std::fs::read_dir("Y:\\").is_ok();
    run(&["use", "Y:", "/delete", "/y"]);
    assert_eq!(letter, Some(ReadOnlyShare::Nfs));
    assert_eq!(named, Some((address.clone(), "Y:\\".into())));
    assert!(!opens || volume.unwrap().kind == VolumeKind::Network);

    let missing = Server::parse(&format!("nfs://{}/no-such", export.host())).unwrap();
    let error = mount_nfs(&missing).unwrap_err().to_string();
    assert!(error.contains("doesn't export"), "{error}");
}
