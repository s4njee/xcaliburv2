//! Print the volumes as the sidebar gets them: what kind of drive each is on (MAC-E3), whether
//! it is read-only, and why it can't be read (MAC-E9). On Linux, udisks2's drives are added.
//!
//! `cargo run -p xx-sys --example volumes`

fn main() {
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut volumes = xx_sys::mounts::current_volumes();
    #[cfg(target_os = "linux")]
    if let Ok(udisks) = xx_sys::udisks::UDisks::system()
        && let Ok(snapshot) = udisks.snapshot()
    {
        volumes = xx_sys::udisks::merge(volumes, &snapshot);
    }
    for v in &volumes {
        let at = v
            .mount_point
            .as_ref()
            .map_or_else(|| "(not mounted)".into(), |m| m.display().to_string());
        println!(
            "{:<24} {:<18} {:<12} {:<8} eject={} read_only={} at {at}",
            v.label,
            v.media.label(),
            v.fs_type,
            v.block
                .as_deref()
                .unwrap_or("-")
                .rsplit('/')
                .next()
                .unwrap_or("-"),
            v.can_eject,
            v.read_only,
        );
        if let Some(why) = xx_sys::drives::unreadable(v) {
            println!("    {why}");
        }
    }
}
