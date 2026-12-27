//! WIN-O04 (T-DUR-01): what is on the disk if the power goes at a given moment. The raw disk is
//! read, past everything Windows still has in memory, written to a second disk image, and that
//! one is opened as after a restart. Needs an administrator and the letter in
//! `XXPLORER_TEST_POWER`, such as `P:\`.
#![cfg(windows)]

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const MB: usize = 1 << 20;

fn run(program: &str, args: &[&str]) -> String {
    let ran = Command::new(program).args(args).output().unwrap();
    let said = String::from_utf8_lossy(&ran.stdout).into_owned();
    assert!(ran.status.success(), "{program} {args:?}: {said} {ran:?}");
    said
}

fn diskpart(lines: &[&str]) {
    let script = tempfile::NamedTempFile::new().unwrap();
    fs::write(script.path(), lines.join("\r\n")).unwrap();
    run("diskpart", &["/s", script.path().to_str().unwrap()]);
}

/// A disk image that is formatted and at `root`.
struct Disk {
    root: PathBuf,
    folder: tempfile::TempDir,
}

impl Disk {
    fn new(format: &str) -> Self {
        let root = PathBuf::from(std::env::var("XXPLORER_TEST_POWER").expect("a free letter"));
        let folder = tempfile::tempdir().unwrap();
        let letter = format!("assign letter={}", &root.to_str().unwrap()[..1]);
        let disk = Self { root, folder };
        let format = format!("format fs={format} label=XXPOWER quick");
        let image = disk.image("before");
        let create = format!("create vdisk file=\"{image}\" maximum=64 type=fixed");
        diskpart(&[
            &create,
            "attach vdisk",
            "create partition primary",
            &format,
            &letter,
        ]);
        disk
    }

    fn image(&self, name: &str) -> String {
        let path = self.folder.path().join(format!("{name}.vhdx"));
        path.to_str().unwrap().to_owned()
    }

    fn device(&self, name: &str) -> String {
        let image = self.image(name);
        let ask = format!("(Get-DiskImage -ImagePath '{image}').Number");
        let number = run("powershell", &["-NoProfile", "-Command", &ask]);
        format!(r"\\.\PhysicalDrive{}", number.trim())
    }

    /// Run `work`, and cut the power as soon as it returns. The disk is then as it would be
    /// after a restart.
    fn cut_after<T>(&self, work: impl FnOnce() -> T) -> T {
        let mut raw = File::open(self.device("before")).unwrap();
        let mut held = vec![0; 64 * MB];
        let done = work();
        let began = Instant::now();
        raw.read_exact(&mut held).unwrap();
        println!("  the disk was read in {:?}", began.elapsed());
        drop(raw);
        self.detach("before");
        let after = self.image("after");
        let create = format!("create vdisk file=\"{after}\" maximum=64 type=fixed");
        diskpart(&[&create, "attach vdisk"]);
        let mut raw = OpenOptions::new()
            .write(true)
            .open(self.device("after"))
            .unwrap();
        for part in held.chunks(MB) {
            raw.write_all(part).unwrap();
        }
        raw.sync_all().unwrap();
        drop(raw);
        self.detach("after");
        let select = format!("select vdisk file=\"{after}\"");
        diskpart(&[&select, "attach vdisk"]);
        let began = Instant::now();
        while fs::read_dir(&self.root).is_err() {
            assert!(began.elapsed() < Duration::from_secs(20), "not back");
            std::thread::sleep(Duration::from_millis(100));
        }
        done
    }

    fn detach(&self, name: &str) {
        let image = self.image(name);
        let state = format!("(Get-DiskImage -ImagePath '{image}').Attached");
        let ask = |line: &str| run("powershell", &["-NoProfile", "-Command", line]);
        println!("  {name}: attached {}", ask(&state).trim());
        ask(&format!(
            "Dismount-DiskImage -ImagePath '{image}' | Out-Null"
        ));
        println!("  {name}: attached {}", ask(&state).trim());
    }
}

fn flush_folder(folder: &Path, access: u32) {
    // FILE_FLAG_BACKUP_SEMANTICS opens a folder.
    let opened = OpenOptions::new()
        .access_mode(access)
        .custom_flags(0x0200_0000)
        .open(folder);
    match opened {
        Ok(folder) => println!("  flush with {access:#x}: {:?}", folder.sync_all()),
        Err(error) => println!("  open with {access:#x}: {error}"),
    }
}

#[test]
#[ignore = "a probe"]
fn probe() {
    let ways: [(&str, fn(&Path)); 6] = [
        ("nothing", |_| {}),
        ("GENERIC_WRITE", |to| flush_folder(to, 0x4000_0000)),
        ("add file", |to| flush_folder(to, 0x10_0002)),
        ("add folder", |to| flush_folder(to, 0x10_0004)),
        ("the file again", |to| {
            let file = OpenOptions::new().write(true).open(to.join("file"));
            println!("  {:?}", file.unwrap().sync_all());
        }),
        ("another new file", |to| {
            let file = File::create(to.join("mark")).unwrap();
            println!("  {:?}", file.sync_all());
        }),
    ];
    for (name, flush) in ways {
        println!("{name}");
        let disk = Disk::new("ntfs");
        let (stage, to) = (disk.root.join("stage"), disk.root.join("to"));
        fs::create_dir(&stage).unwrap();
        fs::create_dir(&to).unwrap();
        let mut file = File::create(stage.join("file")).unwrap();
        file.write_all(&[7; 100_000]).unwrap();
        file.sync_all().unwrap();
        drop(file);
        disk.cut_after(|| {
            fs::rename(stage.join("file"), to.join("file")).unwrap();
            flush(&to);
        });
        println!(
            "  after: in stage {}, in to {}",
            stage.join("file").exists(),
            fs::read(to.join("file")).is_ok_and(|data| data == [7; 100_000])
        );
        disk.detach("after");
    }
}
