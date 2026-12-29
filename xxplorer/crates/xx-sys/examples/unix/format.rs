//! Format from the command line, through the same rules and runner as the dialog
//! (`xx_sys::format`), for checking against real drives:
//!
//!   cargo run -p xx-sys --example format -- list
//!   cargo run -p xx-sys --example format -- run SERIAL|loop:FILE FS LABEL [whole] [full] [luks]
//!   cargo run -p xx-sys --example format -- label SERIAL LABEL
//!
//! `list` shows every whole disk and whether it may be formatted. `run` formats the drive
//! whose serial is SERIAL: its first partition (or its unpartitioned volume), or the whole
//! drive with `whole`. `full` zero-fills; `luks` encrypts with the passphrase in
//! `XX_FORMAT_PASSPHRASE`. It prints what it did and where the result was mounted.

use xx_sys::format::{self, Filesystem, Platform, Request, Scope};
use xx_sys::udisks::UDisks;

pub(super) fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let udisks = UDisks::system().expect("system bus");
    let snapshot = udisks.format_snapshot().expect("udisks2");
    let allow = format::allowed_loop_folder();
    match args.first().map(String::as_str) {
        Some("list") => {
            for whole in snapshot.blocks.iter().filter(|b| b.partition_of.is_none()) {
                if whole.crypto_backing.is_some() || whole.size == 0 && whole.drive.is_none() {
                    continue;
                }
                let verdict = match format::target(&snapshot, &whole.object, allow.as_deref()) {
                    Ok(t) => format!("may be formatted: {} (serial {})", t.name(), t.drive.serial),
                    Err(why) => format!("refused: {why}"),
                };
                println!("{}: {verdict}", whole.device.display());
            }
            for fs in Filesystem::for_platform(Platform::current()) {
                let can = udisks.can_format(*fs);
                println!(
                    "{}: {}",
                    fs.name(),
                    can.err().unwrap_or_else(|| "available".into())
                );
            }
        }
        // Rename's call: the first partition of the drive with this serial gets LABEL.
        Some("label") if args.len() == 3 => {
            let drive = snapshot
                .drives
                .iter()
                .find(|d| d.serial == args[1])
                .unwrap_or_else(|| panic!("no drive with serial {}", args[1]));
            let disk = snapshot
                .blocks
                .iter()
                .find(|b| b.partition_of.is_none() && b.drive.as_deref() == Some(&drive.object))
                .expect("its disk");
            let part = snapshot
                .blocks
                .iter()
                .find(|b| b.partition_of.as_deref() == Some(disk.object.as_str()))
                .unwrap_or(disk);
            let fs = Filesystem::for_relabel(&part.fs_type)
                .unwrap_or_else(|| panic!("can't relabel {}", part.fs_type));
            let label = fs
                .check_label(&args[2])
                .unwrap_or_else(|why| panic!("{why}"));
            match udisks.relabel(&part.object, &label, !part.mount_points.is_empty()) {
                Ok(at) => println!(
                    "{} is now “{label}”, remounted at {at:?}",
                    part.device.display()
                ),
                Err(e) => {
                    eprintln!("FAILED: {e}");
                    std::process::exit(1);
                }
            }
        }
        Some("run") if args.len() >= 4 => {
            let (serial, fs, label) = (&args[1], &args[2], &args[3]);
            let flag = |f: &str| args[4..].iter().any(|a| a == f);
            let fs = Filesystem::from_token(fs).expect("filesystem token");
            // `loop:FILE` picks the loop device backed by FILE (tests, with
            // XXPLORER_FORMAT_ALLOW_LOOP set to its folder).
            let whole = match serial.strip_prefix("loop:") {
                Some(file) => snapshot
                    .blocks
                    .iter()
                    .find(|b| b.loop_file.as_deref() == Some(std::path::Path::new(file)))
                    .unwrap_or_else(|| panic!("no loop device on {file}")),
                None => {
                    let drive = snapshot
                        .drives
                        .iter()
                        .find(|d| &d.serial == serial)
                        .unwrap_or_else(|| panic!("no drive with serial {serial}"));
                    snapshot
                        .blocks
                        .iter()
                        .find(|b| {
                            b.partition_of.is_none() && b.drive.as_deref() == Some(&drive.object)
                        })
                        .expect("its disk")
                }
            };
            let clicked = snapshot
                .blocks
                .iter()
                .find(|b| b.partition_of.as_deref() == Some(whole.object.as_str()))
                .unwrap_or(whole);
            let target = format::target(&snapshot, &clicked.object, allow.as_deref())
                .unwrap_or_else(|why| panic!("refused: {why}"));
            let request = Request {
                fs,
                label: label.clone(),
                scope: if flag("whole") || target.volume.is_none() {
                    Scope::WholeDrive
                } else {
                    Scope::Volume
                },
                quick: !flag("full"),
                passphrase: flag("luks")
                    .then(|| std::env::var("XX_FORMAT_PASSPHRASE").expect("XX_FORMAT_PASSPHRASE")),
            };
            for line in format::describe(&target, &request) {
                println!("  {line}");
            }
            let steps = format::plan(
                &target,
                &request,
                Platform::current(),
                &format::current_user(),
            )
            .unwrap_or_else(|why| panic!("can't: {why}"));
            println!("  steps: {steps:?}");
            // As the dialog does: the same drive, checked again right before erasing.
            let fresh = udisks.format_snapshot().expect("udisks2");
            format::recheck(&target.identity(), &fresh, allow.as_deref())
                .unwrap_or_else(|why| panic!("changed: {why}"));
            match udisks.run_format(&steps) {
                Ok(Some(at)) => println!("OK, mounted at {}", at.display()),
                Ok(None) => println!("OK"),
                Err(e) => {
                    eprintln!("FAILED: {e}");
                    std::process::exit(1);
                }
            }
        }
        _ => {
            eprintln!("usage: format list | format run SERIAL FS LABEL [whole] [full] [luks]");
            std::process::exit(2);
        }
    }
}
