#![cfg(windows)]
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use windows_sys::Wdk::Storage::FileSystem::{
    FileFullDirectoryInformation, FileIdExtdDirectoryInformation, FileIdFullDirectoryInformation,
    NtQueryDirectoryFile,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use xx_winapi::directory::Directory;
use xx_winapi::file_identity::filesystem_of;

#[test]
#[ignore = "probe"]
fn probe() {
    let place = PathBuf::from(std::env::var("XX_DAV").unwrap());
    let base = place.join("probe");
    let served = PathBuf::from(std::env::var("XX_SERVED").unwrap()).join("probe");
    let _ = fs::remove_dir_all(&base);
    fs::create_dir(&base).unwrap();
    println!("fs {:?}", filesystem_of(&base));
    let verbatim = |path: &Path| {
        let mut name = std::ffi::OsString::from(r"\\?\");
        let text = path.to_str().unwrap();
        name.push(
            text.strip_prefix(r"\\")
                .map_or(text.to_owned(), |rest| format!(r"UNC\{rest}")),
        );
        PathBuf::from(name)
    };
    let dir = Directory::open_verbatim(&verbatim(&base)).unwrap();
    println!(
        "dir {:?} remote {:?} locator {:?} case {:?}",
        dir.stamp(),
        dir.is_remote(),
        dir.locator(),
        dir.name_case()
    );
    let see = |when: &str, name: &str| {
        println!(
            "{when}: {:?}",
            dir.open_entry(OsStr::new(name)).and_then(|h| h.stamp())
        );
    };
    let here = std::env::temp_dir().join("zz-dav");
    let _ = fs::remove_dir_all(&here);
    fs::create_dir(&here).unwrap();
    let attrib = |args: &[&str], path: &Path| {
        println!(
            "{:?}",
            std::process::Command::new("attrib")
                .args(args)
                .arg(path)
                .status()
        );
    };
    for (name, args) in [
        ("plain", &["-a"][..]),
        ("archive", &["+a"]),
        ("hidden", &["+h", "+a"]),
        ("ro", &["+r", "+a"]),
    ] {
        fs::write(here.join(name), b"text").unwrap();
        attrib(args, &here.join(name));
    }
    fs::create_dir(here.join("folder")).unwrap();
    fs::write(here.join("folder").join("in"), b"text").unwrap();
    let from = Directory::open_verbatim(&verbatim(&here)).unwrap();
    let name = ".xxpart-0123456789abcdef-0t0";
    let stage = dir.create_stage(name).unwrap();
    println!("stage {:?}", stage.stamp());
    for item in ["plain", "archive", "hidden", "ro"] {
        let item = OsStr::new(item);
        let stamp = from.open_entry(item).unwrap().stamp().unwrap();
        match stage.copy_regular_from(&from, item, stamp, item, |_| Ok(())) {
            Ok(copy) => {
                println!("{item:?} {:?} {:?}", copy.differences, copy.file.stamp());
                println!("again {:?}", stage.open_entry(item).and_then(|h| h.stamp()));
                println!(
                    "published {:?}",
                    dir.publish_from(&stage, item, copy.file.stamp(), item)
                );
                see("out", item.to_str().unwrap());
            }
            Err(error) => println!("{item:?} {error:?}"),
        }
    }
    fs::create_dir(base.join("made")).unwrap();
    let folder = Directory::open_verbatim(&verbatim(&here.join("folder"))).unwrap();
    println!(
        "folder {:?}",
        dir.finish_directory_copy(OsStr::new("made"), &folder)
    );
    see("made", "made");
    let list = |when: &str| {
        for entry in fs::read_dir(base.join(name))
            .into_iter()
            .flatten()
            .flatten()
        {
            println!("{when} in the stage {entry:?}");
        }
        for entry in fs::read_dir(served.join(name))
            .into_iter()
            .flatten()
            .flatten()
        {
            println!("{when} served in the stage {entry:?}");
        }
    };
    list("after");
    println!("stage {:?}", stage.stamp());
    let stamp = stage.stamp().unwrap();
    println!("held {:?}", dir.remove_empty_stage(name, stamp));
    drop(stage);
    for _ in 0..3 {
        see("stage", name);
        println!("let go {:?}", dir.remove_empty_stage(name, stamp));
        std::thread::sleep(Duration::from_secs(1));
    }
    list("last");
    println!("std {:?}", fs::remove_dir(base.join(name)));
    println!("served {}", served.join(name).exists());
}
