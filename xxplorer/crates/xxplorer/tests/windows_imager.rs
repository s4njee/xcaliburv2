//! Disk images written to and read from whole disks on Windows (WIN-I00). The disks are images of
//! the test's own, in the folder that `XXPLORER_IMAGER_ALLOW_LOOP` names; every other disk must be
//! refused. It needs an administrator, who makes them with `diskpart`:
//! `cargo test -p xxplorer --test windows_imager -- --ignored --test-threads=1`.
#![cfg(windows)]

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use xx_image::Target;
use xx_sys::imager::{self, Failed, Job, Save};

fn diskpart(lines: &str) {
    let script = tempfile::Builder::new().suffix(".txt").tempfile().unwrap();
    fs::write(script.path(), lines).unwrap();
    let mut command = Command::new("diskpart");
    let done = command.arg("/s").arg(script.path()).output().unwrap();
    let said = String::from_utf8_lossy(&done.stdout);
    assert!(done.status.success(), "{lines}: {said}");
}

/// A disk that is a file, attached until this is dropped.
struct Stick(PathBuf);

impl Stick {
    /// With a volume `letter`, or blank.
    fn new(folder: &Path, name: &str, letter: Option<char>) -> Self {
        let file = folder.join(format!("{name}.vhdx"));
        let _ = fs::remove_file(&file);
        let at = file.display();
        let format = letter.map(|letter| {
            format!(
                "create partition primary\nformat fs=ntfs label={name} quick\nassign letter={letter}\n"
            )
        });
        diskpart(&format!(
            "create vdisk file=\"{at}\" maximum=64\nattach vdisk\n{}",
            format.unwrap_or_default()
        ));
        Self(file)
    }

    fn target(&self) -> Target {
        let (targets, refused) = imager::drives_for(&imager::read_snapshot().unwrap(), None);
        let found = (targets.iter()).find(|t| t.block.loop_file.as_ref() == Some(&self.0));
        found
            .unwrap_or_else(|| panic!("{:?} in {targets:#?}, {refused:#?}", self.0))
            .clone()
    }
}

impl Drop for Stick {
    fn drop(&mut self) {
        let detach = format!("select vdisk file=\"{}\"\ndetach vdisk\n", self.0.display());
        // It may have been ejected.
        let script = tempfile::Builder::new().suffix(".txt").tempfile().unwrap();
        let _ = fs::write(script.path(), detach);
        let _ = Command::new("diskpart")
            .arg("/s")
            .arg(script.path())
            .output();
        let _ = fs::remove_file(&self.0);
    }
}

fn appears(file: &Path) -> Vec<u8> {
    let start = Instant::now();
    loop {
        match fs::read(file) {
            Ok(data) => return data,
            Err(error) if start.elapsed() > Duration::from_secs(20) => panic!("{file:?}: {error}"),
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

#[test]
#[ignore = "makes and attaches disk images, and needs an administrator"]
fn a_drive_is_saved_and_written_to_another() {
    let folder = imager::allowed_loop_folder().expect("XXPLORER_IMAGER_ALLOW_LOOP");
    let out = tempfile::tempdir().unwrap();
    let go = AtomicBool::new(false);
    let quiet = |_: xx_image::Progress| {};
    let from = Stick::new(&folder, "FROM", Some('E'));
    let to = Stick::new(&folder, "TO", Some('F'));
    let text = "hello from the stick".repeat(5000);
    fs::write(r"E:\hello.txt", &text).unwrap();

    let source = from.target();
    assert!(source.mounted(), "{source:#?}");
    let save = Save {
        drive: source.identity(),
        folder: out.path().to_owned(),
        tests_in: Some(folder.clone()),
    };
    let image = out.path().join("out.img");
    let new = || {
        let _ = fs::remove_file(&image);
        let options = fs::File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&image);
        options.unwrap()
    };

    // An image never goes to the drive that it is on, by any name.
    fs::write(r"E:\small.img", [1; 4096]).unwrap();
    let subst = |arguments: &[&str]| {
        assert!(
            Command::new("subst")
                .args(arguments)
                .status()
                .unwrap()
                .success()
        );
    };
    subst(&["I:", r"E:\"]);
    let small = xx_image::inspect(Path::new(r"I:\small.img"));
    let (may, _) = imager::drives_for(&imager::read_snapshot().unwrap(), small.as_ref().ok());
    subst(&["I:", "/D"]);
    assert!(small.is_ok());
    let files: Vec<_> = may.iter().map(|t| t.block.loop_file.clone()).collect();
    assert_eq!(files, [Some(to.0.clone())]);

    // A file that is open keeps the drive as it is.
    let mut open = fs::File::open(r"E:\hello.txt").unwrap();
    let refused = imager::save(&save, new(), &go, &quiet).unwrap_err();
    assert!(
        matches!(&refused, Failed::Untouched(why) if why.contains("using this drive")),
        "{refused:?}"
    );
    let mut read = String::new();
    open.read_to_string(&mut read).unwrap();
    assert!(read == text);
    drop(open);

    let report = imager::save(&save, new(), &go, &quiet).unwrap();
    assert_eq!(report.written, source.block.size);
    assert!(appears(Path::new(r"E:\hello.txt")) == text.as_bytes());

    // Detached first: Windows takes only one of two disks with the same number.
    drop(from);
    let target = to.target();
    let job = Job {
        image: xx_image::inspect(&image).unwrap(),
        drive: target.identity(),
        verify: true,
    };
    let report = imager::flash(&job, &go, &quiet).unwrap();
    assert!(report.verified && report.written == source.block.size);
    let label = |number: u64| {
        let snapshot = imager::read_snapshot().unwrap();
        let disk = snapshot
            .blocks
            .iter()
            .find(|b| b.number == number && b.partition_of.is_none());
        let disk = disk.unwrap().object.clone();
        let mut parts = snapshot.blocks.into_iter();
        parts.find(|b| b.partition_of.as_ref() == Some(&disk) && b.label == "FROM")
    };
    let start = Instant::now();
    let part = loop {
        match label(target.block.number) {
            Some(part) if !part.mount_points.is_empty() => break part,
            part if start.elapsed() > Duration::from_secs(20) => panic!("{part:#?}"),
            _ => std::thread::sleep(Duration::from_millis(500)),
        }
    };
    assert!(appears(&part.mount_points[0].join("hello.txt")) == text.as_bytes());

    // Cancelled halfway, it can be used again.
    let stop = AtomicBool::new(false);
    let end = imager::flash(&job, &stop, &|_| stop.store(true, Ordering::Relaxed)).unwrap_err();
    assert!(matches!(end, Failed::Write(_)), "{end:?}");
    imager::flash(&job, &go, &quiet).unwrap();

    // What the sidebar and the Flash view do with it.
    let start = Instant::now();
    let letter = loop {
        match label(target.block.number).and_then(|part| part.mount_points.first().cloned()) {
            Some(mount) => break mount.display().to_string(),
            None => assert!(start.elapsed() < Duration::from_secs(20)),
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    assert_eq!(imager::block_name(&letter[..2]), target.block.object);
    xx_sys::drives::eject(&target.block.object, None).unwrap();
    let left = imager::read_snapshot().unwrap().blocks;
    assert!(
        left.iter().all(|b| b.object != target.block.object),
        "{left:#?}"
    );
}

#[test]
#[ignore = "makes and attaches disk images, and needs an administrator"]
fn windows_and_other_disk_images_are_refused() {
    let folder = imager::allowed_loop_folder().expect("XXPLORER_IMAGER_ALLOW_LOOP");
    let elsewhere = tempfile::tempdir().unwrap();
    let other = Stick::new(elsewhere.path(), "OTHER", None);
    let snapshot = imager::read_snapshot().unwrap();
    let (targets, refused) = imager::drives_for(&snapshot, None);
    println!("{:#?}", imager::list_targets(None).unwrap());
    assert!(targets.is_empty(), "{targets:#?}");
    assert!(refused.len() > 1, "{refused:#?}");
    // Windows itself, and `other`.
    let program = Path::new(env!("CARGO_BIN_EXE_xximg"));
    for whole in snapshot.blocks.iter().filter(|b| b.partition_of.is_none()) {
        let drive = snapshot
            .drives
            .iter()
            .find(|d| Some(&d.object) == whole.drive.as_ref());
        let target = Target {
            drive: drive.unwrap().clone(),
            block: whole.clone(),
            parts: Vec::new(),
        };
        let held = imager::windows::hold_through(program, &target, false);
        let why = held.expect_err("the process of the administrator decides too");
        assert!(why.starts_with("The drive"), "{why}");
        println!("{}: {why}", whole.device.display());
    }
    drop(other);
    drop(folder);
}

/// As when the app isn't an administrator's: another process opens the drive and hands it over.
#[test]
#[ignore = "makes and attaches disk images, and needs an administrator"]
fn a_drive_is_handed_over_by_another_process() {
    let folder = imager::allowed_loop_folder().expect("XXPLORER_IMAGER_ALLOW_LOOP");
    let stick = Stick::new(&folder, "HANDED", Some('E'));
    let target = stick.target();
    let program = Path::new(env!("CARGO_BIN_EXE_xximg"));
    let mut held = imager::windows::hold_through(program, &target, true).unwrap();
    // The other process is gone, and the volume is still locked.
    fs::write(r"E:\late.txt", "x").unwrap_err();
    let size = held.block_size().unwrap();
    let mut buffer = xx_image::engine::Aligned::new(size, size);
    let end = target.block.size - size as u64;
    held.seek(SeekFrom::Start(end)).unwrap();
    buffer.bytes_mut().fill(7);
    held.write_all(buffer.bytes_mut()).unwrap();
    held.flush().unwrap();
    buffer.bytes_mut().fill(0);
    held.seek(SeekFrom::Start(end)).unwrap();
    held.read_exact(buffer.bytes_mut()).unwrap();
    assert!(buffer.bytes_mut().iter().all(|&byte| byte == 7));
    held.release().unwrap();
    let start = Instant::now();
    while fs::write(r"E:\late.txt", "x").is_err() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "it is mounted again"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}
