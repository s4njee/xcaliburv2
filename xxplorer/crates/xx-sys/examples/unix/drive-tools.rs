//! The Drive tab's data for a mount point, from the command line (read-only):
//!
//!   cargo run -p xx-sys --example drive-tools -- / /mnt/raid6 /mnt/nvme
//!   cargo run -p xx-sys --example drive-tools -- --trim /mnt/nvme
//!
//! `--trim MOUNT` runs Trim now's pkexec command (polkit asks for the administrator password).

pub(super) fn main() {
    let udisks = xx_sys::udisks::UDisks::system().expect("system bus");
    let today = jiff::Zoned::now().date();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, mount] = &args[..]
        && flag == "--trim"
    {
        let tools = udisks
            .drive_tools(std::path::Path::new(mount))
            .expect("a local volume");
        println!("TRIM before: {:?}", tools.trim);
        let argv = xx_sys::drive_tools::trim_args(&tools).unwrap_or_else(|e| panic!("{e}"));
        match xx_sys::drive_tools::run(&argv, "Trim") {
            Ok(out) => println!("OK: {out}"),
            Err(e) => {
                eprintln!("FAILED: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    for mount in std::env::args().skip(1) {
        let Some(t) = udisks.drive_tools(std::path::Path::new(&mount)) else {
            println!("{mount}: no drive tools (not a local volume udisks2 knows)");
            continue;
        };
        println!("{mount}: {:?}, trim {:?}", t.volume, t.trim);
        if let Some(scrub) = &t.scrub {
            let overdue = xx_sys::drive_tools::scrub_overdue(scrub, today);
            println!("  scrub: {scrub:?}, overdue by {overdue:?} days");
        }
        for d in &t.drives {
            println!(
                "  {} ({}): {} {:?} · {:?} °C · {:?} h · worn {:?}% · self-test {:?}",
                d.name,
                d.serial,
                d.verdict.label(),
                d.verdict.detail(),
                d.temperature_c.map(|c| c.round()),
                d.power_on_hours,
                d.worn_percent,
                d.selftest
            );
        }
    }
}
