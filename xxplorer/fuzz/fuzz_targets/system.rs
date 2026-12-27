//! What the system's tools and other computers answer.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    #[cfg(unix)]
    {
        let _ = xx_sys::mounts::parse_mountinfo(bytes);
        let _ = xx_sys::mounts::user_unmountable(bytes);
        let _ = xx_du::mounts::MountTable::parse(bytes);
    }
    #[cfg(target_os = "linux")]
    let _ = xx_sys::share_info::parse_lines(bytes);
    let _ = xx_sys::git::parse(bytes, b"src/");
    let _ = xx_sys::images::mount_points(bytes);
    let _ = xx_sys::images::says_encrypted(bytes);
    let _ = xx_sys::nearby::txt_value(bytes, "model");
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    #[cfg(target_os = "linux")]
    {
        let _ = xx_sys::nearby::wsd::parse_probe_matches(text);
        let _ = xx_sys::nearby::wsd::parse_computer(text);
    }
    let _ = xx_sys::zfs::parse_zpool_vdevs(text);
    let _ = xx_sys::drive_tools::parse_zpool_scan(text);
    let _ = xx_sys::drive_tools::parse_btrfs_scrub(text);
    let _ = xx_sys::timemachine::parse_backups(text);
    let _ = xx_sys::timemachine::parse_local_snapshots(text);
});
