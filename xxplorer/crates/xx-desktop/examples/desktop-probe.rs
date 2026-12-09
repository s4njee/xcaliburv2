//! Print what xx-desktop resolves for paths on this machine:
//! `cargo run -p xx-desktop --example desktop-probe -- FILE...`

use std::path::PathBuf;

use xx_desktop::{apps::AppIndex, launch, mime::MimeDb, places};

fn main() {
    let db = MimeDb::load();
    let apps = AppIndex::load();
    for arg in std::env::args().skip(1) {
        let p = PathBuf::from(&arg);
        let mime = db.guess(&p, p.is_dir());
        let default = apps.default_for(&db, &mime).map(|e| e.id.clone());
        let with: Vec<_> = apps
            .apps_for(&db, &mime)
            .iter()
            .map(|e| e.name.clone())
            .collect();
        println!(
            "{arg}\n  mime={mime} ({})\n  default={default:?}\n  open with={with:?}",
            db.describe(&mime, &arg)
        );
    }
    println!(
        "terminal: {:?}",
        launch::terminal_command(Some(std::path::Path::new("/tmp")))
    );
    for p in places::load() {
        println!(
            "place: {:?} {:?} icon={} hidden={}",
            p.title, p.target, p.icon, p.hidden
        );
    }
}
