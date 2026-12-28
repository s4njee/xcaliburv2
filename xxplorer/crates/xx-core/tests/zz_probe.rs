#![cfg(windows)]
use std::path::Path;
use std::time::Instant;
use xx_core::shares::{why_read_only, windows};

#[test]
#[ignore = "probe"]
fn probe() {
    let share = std::env::var("XX_PROBE").unwrap();
    println!(
        "root look {} why {:?}",
        windows::look(Path::new(&share)),
        why_read_only(Path::new(&share))
    );
    let show = |when: &str| {
        for path in [r"Y:\Album", r"Y:\"] {
            let path = Path::new(path);
            let began = Instant::now();
            println!(
                "{when} {path:?}: why {:?} remote {} mapped {:?} fs {:?} look {} why {:?} {:?}",
                why_read_only(path),
                xx_winapi::volumes::is_remote(path),
                xx_winapi::shares::mapped('Y'),
                xx_winapi::file_identity::filesystem_of(path),
                windows::look(path),
                why_read_only(path),
                began.elapsed()
            );
        }
    };
    let net = |arguments: &[&str]| {
        let began = Instant::now();
        let status = std::process::Command::new("net").args(arguments).status();
        println!("net {status:?} {:?}", began.elapsed());
    };
    net(&["use", "Y:", &share, "/persistent:no"]);
    show("at once");
    std::thread::sleep(std::time::Duration::from_secs(3));
    show("later");
    net(&["use"]);
    net(&["use", "Y:", "/delete", "/y"]);
}
