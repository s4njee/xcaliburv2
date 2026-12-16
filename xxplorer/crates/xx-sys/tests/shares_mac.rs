//! SMB and NFS from a Mac against real servers (MAC-N1): the share backlog's checks that a Mac
//! can run from a terminal. Nothing is written to any share.
//!
//! Over ssh macOS refuses to list or read network volumes (privacy: Network Volumes), so these
//! check what the system says about a mount (the mount table, `statfs`) rather than its files;
//! reading files is the app's own check.
//!
//! Run them all from one ssh command. Every ssh login is a session of its own, and for some
//! minutes after one session has mounted a server's share as a guest, macOS refuses guest
//! mounts of that server from any other (MAC-N8); the app, like Finder, lives in the one desktop
//! session and never meets this. A refusal right after another ssh run is that, not the code.
//!
//! - `XXPLORER_NAS=host`, with `XXPLORER_NAS_SHARE` (a share that takes guests) and
//!   `XXPLORER_NAS_EXPORT` (an NFS export): shares and exports are listed, mounted, dropped
//!   and connected again without asking.
//! - `XXPLORER_PAUSE_SHARE=smb://host:port/share` (a server of the test's own, taking guests,
//!   whose share holds empty folders `d0` to `d19`), with `XXPLORER_PAUSE` and
//!   `XXPLORER_RESUME`, shell commands that pause and resume it: a server that stops answering
//!   never holds up what the window asks, and it answers again once back.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use xx_sys::mounts::{current_volumes, share_address, unmount_as_user};
use xx_sys::network::{MountResult, Server, Share, ShareList};

/// Said with a guest refusal: the likeliest reason when running over ssh.
const AFTER_ANOTHER_SESSION: &str = " (if another ssh session mounted one of this server's \
     shares as a guest in the last 15 minutes, that is why: see the top of this file)";

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

/// The mount of `server`'s share, if the system has it.
fn mounted(server: &Server) -> Option<PathBuf> {
    current_volumes().into_iter().find_map(|volume| {
        let address = share_address(&volume.fs_type, &volume.source)?;
        let mounted = Server::parse(&address).ok()?;
        xx_sys::login_servers::same_share(&mounted, server)
            .then_some(volume.mount_point)
            .flatten()
    })
}

/// Unmounted when dropped, even when a check fails.
struct Mounted(PathBuf);

/// Unmount, trying again for a few seconds: right after a mount Spotlight may still be looking
/// at the new volume, and `diskutil` then says only "Unmount failed".
fn eject(path: &Path) -> anyhow::Result<()> {
    let start = Instant::now();
    loop {
        match unmount_as_user(path) {
            Err(_) if start.elapsed() < Duration::from_secs(10) => {
                std::thread::sleep(Duration::from_millis(500));
            }
            result => return result,
        }
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        if let Err(error) = eject(&self.0) {
            eprintln!("{} not unmounted: {error:#}", self.0.display());
        }
    }
}

fn names(shares: &[Share]) -> Vec<String> {
    shares
        .iter()
        .map(|share| String::from_utf8_lossy(&share.name).into_owned())
        .collect()
}

fn statfs_within(path: &Path, deadline: Duration) -> Option<bool> {
    let path = path.to_owned();
    xx_core::worker::within(deadline, move || rustix::fs::statfs(&path).is_ok())
}

#[test]
#[ignore = "needs XXPLORER_NAS"]
fn a_guest_share_mounts_again_right_after_an_eject() {
    let host = env("XXPLORER_NAS");
    let share = env("XXPLORER_NAS_SHARE");
    let server = Server::parse(&format!("smb://{host}/{share}")).unwrap();
    if let Some(path) = mounted(&server) {
        println!(
            "{} is already mounted at {}; not touching it",
            server.label(),
            path.display()
        );
        return;
    }
    for round in 0..3 {
        let start = Instant::now();
        let result = xx_sys::network::mount_smb(&server, None).unwrap();
        let MountResult::Mounted(path) = result else {
            panic!(
                "round {round}: a guest share asked for a sign-in after {:?}{AFTER_ANOTHER_SESSION}",
                start.elapsed()
            );
        };
        println!(
            "round {round}: mounted at {} in {:?}",
            path.display(),
            start.elapsed()
        );
        eject(&path).unwrap();
    }
}

#[test]
#[ignore = "needs XXPLORER_NAS"]
fn a_nas_lists_mounts_drops_and_reconnects_its_smb_share() {
    let host = env("XXPLORER_NAS");
    let share = env("XXPLORER_NAS_SHARE");
    // The share list, for xxplorer's own picker: disks only, IPC$ never.
    let server = Server::parse(&format!("smb://{host}")).unwrap();
    let ShareList::Listed(shares) = xx_sys::network::list_smb_shares(&server, None).unwrap() else {
        panic!("a server that takes guests lists its shares itself");
    };
    let listed = names(&shares);
    println!("shares on {host}: {listed:?}");
    assert!(listed.contains(&share), "{listed:?}");
    assert!(!listed.iter().any(|name| name.eq_ignore_ascii_case("IPC$")));

    let server = Server::parse(&format!("smb://{host}/{share}")).unwrap();
    if let Some(path) = mounted(&server) {
        // Someone's own mount: leave it alone.
        println!(
            "{} is mounted already at {}: skipped",
            server.label(),
            path.display()
        );
        return;
    }
    // Guest: mounts with nothing asked.
    let start = Instant::now();
    let MountResult::Mounted(path) = xx_sys::network::mount_smb(&server, None).unwrap() else {
        panic!("a guest share asked for a sign-in{AFTER_ANOTHER_SESSION}");
    };
    println!(
        "{} mounted at {} in {:?}",
        server.label(),
        path.display(),
        start.elapsed()
    );
    let mount = Mounted(path);
    let volume = current_volumes()
        .into_iter()
        .find(|volume| volume.mount_point.as_deref() == Some(mount.0.as_path()))
        .expect("in the sidebar's volumes");
    assert_eq!(volume.kind, xx_sys::mounts::VolumeKind::Network);
    assert!(volume.can_unmount);
    assert_eq!(statfs_within(&mount.0, Duration::from_secs(5)), Some(true));

    // Dropped (as a server that went away leaves it), then connected again without asking,
    // as after a wake.
    drop(mount);
    assert_eq!(mounted(&server), None, "dropped");
    xx_sys::network::remount(&server).unwrap();
    let again = mounted(&server).expect("connected again");
    println!("connected again at {}", again.display());
    drop(Mounted(again));
}

#[test]
#[ignore = "needs XXPLORER_NAS"]
fn a_nas_lists_and_mounts_its_nfs_exports() {
    let host = env("XXPLORER_NAS");
    let export = env("XXPLORER_NAS_EXPORT");
    let server = Server::parse(&format!("nfs://{host}")).unwrap();
    let exports = names(&xx_sys::network::list_nfs_exports(&server).unwrap());
    println!("exports on {host}: {exports:?}");
    assert!(exports.contains(&export), "{exports:?}");

    let missing = Server::parse(&format!("nfs://{host}/not/exported/here")).unwrap();
    let said = format!("{:#}", xx_sys::network::mount_nfs(&missing).unwrap_err());
    assert!(said.contains("doesn't export /not/exported/here"), "{said}");

    let server = Server::parse(&format!("nfs://{host}{export}")).unwrap();
    if let Some(path) = mounted(&server) {
        println!(
            "{} is mounted already at {}: skipped",
            server.label(),
            path.display()
        );
        return;
    }
    let start = Instant::now();
    let path = match xx_sys::network::mount_nfs(&server) {
        Ok(path) => path,
        // Linux exports are `secure` unless told otherwise: they take only privileged ports,
        // which a Mac's own NFS mounts don't use. Finder is refused the same way; what matters
        // here is that the refusal says why.
        Err(error) => {
            let said = format!("{error:#}");
            println!("refused after {:?}: {said}", start.elapsed());
            assert!(said.contains("add `insecure` to the export"), "{said}");
            // Asked of MOUNT first, not left to the mount's minutes of retrying.
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "{:?}",
                start.elapsed()
            );
            return;
        }
    };
    println!(
        "{} mounted at {} in {:?}",
        server.label(),
        path.display(),
        start.elapsed()
    );
    let mount = Mounted(path);
    let volume = current_volumes()
        .into_iter()
        .find(|volume| volume.mount_point.as_deref() == Some(mount.0.as_path()))
        .expect("in the sidebar's volumes");
    assert_eq!(volume.kind, xx_sys::mounts::VolumeKind::Network);
    assert_eq!(volume.fs_type, "nfs");
    assert_eq!(statfs_within(&mount.0, Duration::from_secs(5)), Some(true));
    // It reconnects by its mount source.
    assert_eq!(mounted(&server).as_deref(), Some(mount.0.as_path()));
}

#[test]
#[ignore = "needs XXPLORER_PAUSE_SHARE, XXPLORER_PAUSE and XXPLORER_RESUME"]
fn a_paused_server_never_holds_up_the_window() {
    let server = Server::parse(&env("XXPLORER_PAUSE_SHARE")).unwrap();
    // The commands get a minute: one that hangs fails the test rather than holding it up.
    let run = |what: &str| {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", &env(what)])
            .spawn()
            .unwrap();
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if start.elapsed() > Duration::from_secs(60) {
                let _ = child.kill();
                panic!("{what} took over a minute");
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        assert!(status.success(), "{what}");
    };
    let start = Instant::now();
    let MountResult::Mounted(path) = xx_sys::network::mount_smb(&server, None).unwrap() else {
        panic!("a guest share asked for a sign-in{AFTER_ANOTHER_SESSION}");
    };
    println!("mounted after {:?}", start.elapsed());
    let mount = Mounted(path.clone());
    assert_eq!(statfs_within(&path, Duration::from_secs(5)), Some(true));

    // A name in a folder the Mac has never opened can't come from its caches (it may keep a
    // folder's listing while the server lets it): looking it up asks the server. The share
    // holds folders `d0`, `d1`, … for this.
    let lookup = |n: u32| {
        let probe = path.join(format!("d{n}/xxplorer-probe"));
        move || match std::fs::metadata(&probe) {
            Ok(_) => "found".to_owned(),
            Err(error) => format!("{:?}", error.kind()),
        }
    };
    assert_eq!(
        xx_core::worker::within(Duration::from_secs(5), lookup(0)),
        Some("NotFound".to_owned()),
        "answers before the pause"
    );

    run("XXPLORER_PAUSE");
    // Resumed however this test ends.
    struct Resume<F: Fn()>(F);
    impl<F: Fn()> Drop for Resume<F> {
        fn drop(&mut self) {
            (self.0)();
        }
    }
    let resume = Resume(|| run("XXPLORER_RESUME"));
    // The server is really silent: a lookup is left waiting, and the deadline gives up on it.
    let start = Instant::now();
    let answer = xx_core::worker::within(Duration::from_secs(3), lookup(1));
    let took = start.elapsed();
    println!("lookup on the paused server: {answer:?} after {took:?}");
    assert_eq!(answer, None, "the paused server answered");
    assert!(took < Duration::from_secs(4), "{took:?}");

    // Meanwhile the sidebar's volume list reads the mount table without waiting on it.
    let start = Instant::now();
    let volumes = current_volumes();
    let took = start.elapsed();
    println!("volumes listed in {took:?} while the server is paused");
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert!(
        volumes
            .iter()
            .any(|volume| volume.mount_point.as_deref() == Some(path.as_path())),
        "still listed"
    );
    // And the window's other questions (free space, a listing) come back within their
    // deadlines, answered or not.
    let start = Instant::now();
    let free = {
        let path = path.clone();
        xx_core::worker::within(Duration::from_secs(3), move || {
            xx_core::fs::free_space(&path).ok()
        })
    };
    let listing = {
        let path = path.clone();
        xx_core::worker::within(Duration::from_secs(3), move || {
            std::fs::read_dir(&path).map(|entries| entries.count()).ok()
        })
    };
    let took = start.elapsed();
    println!("free space {free:?}, listing {listing:?}, in {took:?}");
    assert!(took < Duration::from_secs(7), "{took:?}");

    drop(resume);
    // Back: it answers again, on its own.
    let start = Instant::now();
    let mut back = false;
    let mut n = 2;
    while start.elapsed() < Duration::from_secs(60) {
        if xx_core::worker::within(Duration::from_secs(5), lookup(n)).is_some() {
            back = true;
            break;
        }
        n += 1;
    }
    println!("answering again after {:?}", start.elapsed());
    assert!(back, "the share answers once the server does");
    drop(mount);
}
