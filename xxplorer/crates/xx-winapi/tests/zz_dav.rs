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
    let a = base.join("a.txt");
    let mut writer = File::create(&a).unwrap();
    see("created", "a.txt");
    writer.write_all(b"hello").unwrap();
    println!("sync {:?}", writer.sync_all());
    see("written", "a.txt");
    let old = SystemTime::now() - Duration::from_secs(90_000);
    println!("dates {:?}", writer.set_modified(old));
    see("dated", "a.txt");
    drop(writer);
    see("closed", "a.txt");
    see("closed 2", "a.txt");
    std::thread::sleep(Duration::from_secs(3));
    see("later", "a.txt");
    fs::write(base.join("b.txt"), b"other").unwrap();
    fs::create_dir(base.join("sub")).unwrap();
    fs::write(base.join("sub").join("in.txt"), b"in").unwrap();
    see("sub", "sub");

    // The product's own stage.
    let own = (|| -> std::io::Result<()> {
        let mut writer = dir.create_staged_file(OsStr::new("own.xxpart"))?;
        writer.write_all(b"staged")?;
        let done = writer.finish()?;
        println!("own done {:?} {:?}", done.stamp(), done.flush_status());
        see("own seen", "own.xxpart");
        std::thread::sleep(Duration::from_secs(2));
        see("own later", "own.xxpart");
        println!(
            "own publish onto b {:?}",
            dir.publish_from(
                &dir,
                OsStr::new("own.xxpart"),
                done.stamp(),
                OsStr::new("b.txt")
            )
            .map(drop)
        );
        println!(
            "own publish {:?}",
            dir.publish_from(
                &dir,
                OsStr::new("own.xxpart"),
                done.stamp(),
                OsStr::new("own.txt")
            )
            .map(drop)
        );
        see("published", "own.txt");
        Ok(())
    })();
    println!("own {own:?}");
    println!("b is {:?}", fs::read_to_string(base.join("b.txt")));

    // What a server-side change by another looks like.
    let served = std::env::var("XX_SERVED")
        .map(PathBuf::from)
        .unwrap()
        .join("probe");
    println!(
        "served {:?}",
        fs::read_dir(&served).map(|d| d.map(|e| e.unwrap().file_name()).collect::<Vec<_>>())
    );
    fs::write(served.join("theirs.txt"), b"theirs").unwrap();
    let to = OsStr::new("theirs.txt");
    let stamp = dir.inspect_rename(OsStr::new("a.txt"));
    println!("a before {stamp:?}");
    if let Ok(stamp) = stamp {
        let moved = dir.rename_item_from(&dir, OsStr::new("a.txt"), stamp, to, false);
        println!("rename onto theirs {:?}", moved.map(drop));
    }
    println!(
        "theirs is {:?}",
        fs::read_to_string(served.join("theirs.txt"))
    );
    println!(
        "create_new onto theirs {:?}",
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(base.join("theirs.txt"))
            .map(drop)
    );

    for (what, class) in [
        ("extended", FileIdExtdDirectoryInformation),
        ("short", FileIdFullDirectoryInformation),
        ("plain", FileFullDirectoryInformation),
    ] {
        let handle = OpenOptions::new()
            .read(true)
            .custom_flags(0x0200_0000)
            .open(&base)
            .unwrap();
        let mut restart = true;
        loop {
            let mut buffer = vec![0u64; 2048];
            let mut block = IO_STATUS_BLOCK::default();
            // SAFETY: a live handle, and writable buffers of the sizes given.
            let status = unsafe {
                NtQueryDirectoryFile(
                    handle.as_raw_handle(),
                    std::ptr::null_mut(),
                    None,
                    std::ptr::null(),
                    &mut block,
                    buffer.as_mut_ptr().cast(),
                    16384,
                    class,
                    false,
                    std::ptr::null(),
                    restart,
                )
            };
            restart = false;
            println!("{what}: status {status:#x} bytes {}", block.Information);
            if status != 0 {
                break;
            }
            let bytes: Vec<u8> = buffer
                .iter()
                .flat_map(|unit| unit.to_ne_bytes())
                .take(block.Information.min(1000))
                .collect();
            let mut at = 0;
            while at + 64 <= bytes.len() {
                let field =
                    |o: usize| u32::from_ne_bytes(bytes[at + o..at + o + 4].try_into().unwrap());
                println!(
                    "  at {at} next {} attributes {:#x} name length {} ea {:#x} rest {:02x?}",
                    field(0),
                    field(56),
                    field(60),
                    field(64),
                    &bytes[at + 64..(at + 110).min(bytes.len())]
                );
                if field(0) == 0 {
                    break;
                }
                at += field(0) as usize;
            }
        }
    }
    println!("trash {:?}", xx_winapi::volumes::is_remote(&base));
    println!("cleanup {:?}", fs::remove_dir_all(&base));
}
