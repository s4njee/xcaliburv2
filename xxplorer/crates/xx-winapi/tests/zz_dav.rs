#![cfg(windows)]
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use xx_winapi::directory::Directory;

#[test]
#[ignore = "probe"]
fn probe() {
    let base = PathBuf::from(std::env::var("XX_DAV").unwrap()).join("probe");
    let served = PathBuf::from(std::env::var("XX_SERVED").unwrap()).join("probe");
    let here = std::env::temp_dir().join("zz-dav");
    let _ = fs::remove_dir_all(&here);
    fs::create_dir(&here).unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    for (name, args) in [
        ("plain", "-a"),
        ("again", "+a"),
        ("empty", "+a"),
        ("hidden", "+h"),
        ("ro", "+r"),
    ] {
        let path = here.join(name);
        fs::write(&path, if name == "empty" { "" } else { "text" }).unwrap();
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(old).unwrap();
        drop(file);
        std::process::Command::new("attrib")
            .arg(args)
            .arg(&path)
            .status()
            .unwrap();
    }
    fs::create_dir(&base).unwrap();
    fs::create_dir(base.join("one")).unwrap();
    let verbatim = |path: &Path| PathBuf::from(format!(r"\\?\{}", path.display()));
    let open = |path: &Path| Directory::open_verbatim(&verbatim(path));
    let from = open(&here).unwrap();
    let names = ["again", "empty", "hidden", "plain", "ro"];
    let one = open(&base.join("one")).unwrap();
    for name in names {
        let name = OsStr::new(name);
        let stamp = from.open_entry(name).unwrap().stamp().unwrap();
        let copy = one
            .copy_regular_from(&from, name, stamp, name, |_| Ok(()))
            .unwrap();
        println!("copied {name:?} {:?}", copy.differences);
    }
    let see = |when: &str, folder: &str| {
        let dir = open(&base.join(folder)).unwrap();
        for name in names {
            let stamp = dir.open_entry(OsStr::new(name)).and_then(|h| h.stamp());
            let (modified, attributes) =
                stamp.map(|s| (s.modified, s.attributes)).unwrap_or((-1, 0));
            let real = fs::metadata(served.join(folder).join(name)).unwrap();
            let real = real
                .modified()
                .unwrap()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap();
            println!(
                "{when} {name:7} {:>14}.{:07} {attributes:#x} server {:?}",
                modified / 10_000_000 - 11_644_473_600,
                modified % 10_000_000,
                real
            );
        }
    };
    see("now", "one");
    std::thread::sleep(Duration::from_secs(3));
    see("later", "one");
    drop(one);
    println!("{:?}", fs::rename(base.join("one"), base.join("two")));
    see("renamed", "two");
    let file = base.join("two").join("again");
    let set = fs::File::options().write(true).open(&file).unwrap();
    println!("set {:?}", set.set_modified(old));
    drop(set);
    see("set by std", "two");
    println!("{:?}", fs::rename(base.join("two"), base.join("three")));
    see("renamed again", "three");
}
