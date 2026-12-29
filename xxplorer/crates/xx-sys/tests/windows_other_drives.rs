//! Drives that other programs make with WinFsp, as rclone does (WIN-N07). `XXPLORER_TEST_DRIVES`
//! names them, with `;` between them; the "SFTP" job makes them with WinFsp's own sample.
#![cfg(windows)]

use std::path::Path;

#[test]
#[ignore = "needs drives made for it"]
fn they_are_listed() {
    let drives = std::env::var("XXPLORER_TEST_DRIVES").expect("drives");
    let volumes = xx_sys::mounts::current_volumes();
    println!("{volumes:#?}");
    for drive in drives.split(';') {
        assert!(
            volumes
                .iter()
                .any(|v| v.mount_point.as_deref() == Some(Path::new(drive))),
            "{drive} isn't listed"
        );
    }
}
