//! Opt-in check of SFTP on the Mac (MAC-N5): a real SSH server, the loopback NFS bridge, and the
//! Mac's own NFS client. Run from a session macOS lets read network volumes (the app's, or a
//! Terminal given access); over ssh macOS refuses to list or read them, so the test checks the
//! mount itself and says what it could not read.
//!
//! XXPLORER_SFTP_ADDRESS=sftp://host/scratch/folder XXPLORER_SFTP_FINGERPRINT=SHA256:… \
//!     cargo test -p xx-sys --test sftp_nfs_mac -- --ignored --nocapture
//!
//! The folder must be a scratch folder: the test writes a file into it and removes it again.

#![cfg(target_os = "macos")]

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use xx_sys::network::{Server, sftp};

#[test]
#[ignore = "needs an SSH server that accepts this account's key, and a scratch folder on it"]
fn sftp_mounts_through_the_loopback_bridge() {
    let address = std::env::var("XXPLORER_SFTP_ADDRESS").unwrap();
    let fingerprint = std::env::var("XXPLORER_SFTP_FINGERPRINT").unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let directories = || sftp::Directories {
        home: home.clone(),
        // A known_hosts of the test's own: the account's stays as it is.
        data: scratch.path().join("data"),
        runtime: std::env::temp_dir().join("xxplorer-test/sftp"),
    };
    let server = Server::parse(&address).unwrap();

    let started = std::time::Instant::now();
    let key = match sftp::connect(&server, directories(), None, None).unwrap() {
        sftp::Outcome::ReviewHost(key) => key,
        sftp::Outcome::Mounted(..) => panic!("the test's known_hosts starts empty"),
        sftp::Outcome::Authentication(_) => panic!("the server refused this account's key"),
    };
    assert_eq!(key.fingerprint(), fingerprint, "not the expected server");
    let sftp::Outcome::Mounted(mount, _) =
        sftp::connect(&server, directories(), None, Some(key)).unwrap()
    else {
        panic!("expected a mount");
    };
    println!(
        "mounted in {:?} at {}",
        started.elapsed(),
        mount.path().display()
    );
    let path = mount.path().to_path_buf();

    // The Mac's mount table has it, from the loopback server, and the sidebar lists it by name.
    let table = xx_core::fs::system_mounts().unwrap();
    let entry = table
        .iter()
        .find(|m| m.path == path)
        .expect("in the mount table");
    assert_eq!(entry.kind, "nfs");
    assert!(entry.source.starts_with("127.0.0.1:/"), "{}", entry.source);
    let volume = xx_sys::mounts::current_volumes()
        .into_iter()
        .find(|v| v.mount_point.as_deref() == Some(path.as_path()))
        .expect("the sidebar lists the mount");
    assert_eq!(volume.label, server.label());
    assert!(!volume.can_unmount, "xxplorer disconnects its own mounts");
    assert!(fs::metadata(&path).unwrap().is_dir());

    match fs::read_dir(&path) {
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            println!("macOS doesn't let this session read network volumes: data not checked");
        }
        listing => {
            let names: Vec<_> = listing
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            println!("listed {} items", names.len());
            let file = path.join("xxplorer-n5-check.txt");
            fs::write(&file, b"written through the bridge").unwrap();
            assert_eq!(fs::read(&file).unwrap(), b"written through the bridge");
            fs::rename(&file, path.join("xxplorer-n5-renamed.txt")).unwrap();
            fs::remove_file(path.join("xxplorer-n5-renamed.txt")).unwrap();
            println!("wrote, read, renamed and removed a file");
        }
    }

    mount.disconnect().unwrap();
    let table = xx_core::fs::system_mounts().unwrap();
    assert!(!table.iter().any(|m| m.path == path), "unmounted");
    assert!(!path.exists(), "its folder is gone");
}
