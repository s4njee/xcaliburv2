//! ZFS pools on removable drives from the command line, through the same rules and calls as
//! the sidebar (`xx_sys::zfs`), for checking against real drives:
//!
//!   cargo run -p xx-sys --example zfs -- list
//!   cargo run -p xx-sys --example zfs -- eject POOL
//!   cargo run -p xx-sys --example zfs -- import POOL
//!
//! `list` prints the rows the sidebar would show for pools (internal pools never appear).
//! `eject` exports the pool and powers its drive off; `import` imports an exported one and
//! prints where it mounted. Both ask for the administrator password through polkit.

use xx_sys::udisks::UDisks;
use xx_sys::zfs;

pub(super) fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let udisks = UDisks::system().expect("system bus");
    let snapshot = udisks.snapshot().expect("udisks2");
    let volumes = zfs::merge_pools(
        xx_sys::mounts::current_volumes(),
        &snapshot,
        &zfs::imported_members(&snapshot),
    );
    let rows: Vec<_> = volumes.into_iter().filter(|v| v.pool.is_some()).collect();
    let row = |name: &str| {
        rows.iter()
            .find(|v| v.pool.as_ref().is_some_and(|p| p.name == name))
            .unwrap_or_else(|| panic!("no removable pool named {name}"))
    };
    match (args.first().map(String::as_str), args.get(1)) {
        (Some("list"), None) => {
            for v in &rows {
                let pool = v.pool.as_ref().expect("pool");
                println!(
                    "{} guid {} {} on {} mounted at {:?} eject {}",
                    pool.name,
                    pool.guid,
                    if pool.imported {
                        "imported"
                    } else {
                        "exported"
                    },
                    v.block.as_deref().unwrap_or("?"),
                    v.mount_point,
                    v.can_eject
                );
            }
        }
        (Some("eject"), Some(name)) => {
            let v = row(name);
            let pool = v.pool.as_ref().expect("pool");
            if pool.imported {
                zfs::export(pool).unwrap_or_else(|e| panic!("export: {e}"));
                println!("exported {name}");
            }
            if v.can_eject {
                udisks
                    .eject(v.block.as_deref().expect("block"))
                    .unwrap_or_else(|e| panic!("power off: {e}"));
                println!("drive powered off");
            }
        }
        (Some("import"), Some(name)) => {
            let v = row(name);
            match zfs::import(v.pool.as_ref().expect("pool")) {
                Ok(at) => println!("imported {name}, mounted at {at:?}"),
                Err(e) => {
                    eprintln!("FAILED: {e}");
                    std::process::exit(1);
                }
            }
        }
        _ => {
            eprintln!("usage: zfs list | zfs eject POOL | zfs import POOL");
            std::process::exit(2);
        }
    }
}
