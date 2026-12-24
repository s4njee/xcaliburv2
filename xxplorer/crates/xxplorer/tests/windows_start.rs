//! The app on a real Windows desktop: it opens a window, and a later start hands over what it
//! was asked to open (WIN-S01). It has a pipe of its own and shows folders made for the test.
#![cfg(windows)]

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};
use std::{fs, thread};

use xx_sys::windows_app::{Instance, Service};

struct App(Child);

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn until<T>(what: &str, limit: u64, mut look: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = look() {
            println!("{what}: {} ms", start.elapsed().as_millis());
            return found;
        }
        assert!(start.elapsed() < Duration::from_secs(limit), "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// A picture of the screen, into the folder `XXPLORER_TEST_SHOTS` names.
fn picture(name: &str) {
    let Some(folder) = std::env::var_os("XXPLORER_TEST_SHOTS") else {
        return;
    };
    fs::create_dir_all(&folder).unwrap();
    thread::sleep(Duration::from_secs(2));
    let script = "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
        $b = [Windows.Forms.SystemInformation]::VirtualScreen; \
        $i = New-Object Drawing.Bitmap $b.Width, $b.Height; \
        [Drawing.Graphics]::FromImage($i).CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size); \
        $i.Save($env:SHOT)";
    let taken = Command::new("powershell")
        .args(["-NoProfile", "-Command", script])
        .env("SHOT", Path::new(&folder).join(format!("{name}.png")))
        .status();
    println!("picture {name}: {taken:?}");
}

#[test]
#[ignore = "opens windows"]
fn a_second_start_shows_its_folder_in_the_first() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let (first, next) = (root.join("first"), root.join("next one"));
    fs::create_dir(&first).unwrap();
    fs::create_dir(&next).unwrap();
    for name in ["a.txt", "b #2.txt"] {
        fs::write(next.join(name), "text").unwrap();
    }
    let key = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let pipe = Instance::for_test(Service::Browser, key).unwrap();
    let start = || {
        let mut app = Command::new(env!("CARGO_BIN_EXE_xxplorer"));
        app.env("XXPLORER_WINDOWS_TEST_PIPE", key.to_string())
            .stdout(Stdio::null());
        app
    };
    let mut app = App(start().arg(&first).spawn().unwrap());
    let shown = |line: String| {
        pipe.locations()
            .ok()
            .is_some_and(|lines| lines.contains(&line))
            .then_some(())
    };
    let folder = format!("{}\t0", first.display());
    until("The first window", 40, || {
        assert!(app.0.try_wait().unwrap().is_none(), "it ended");
        shown(folder.clone())
    });

    let file = next.join("b #2.txt");
    let mut second = App(start().arg("--select").arg(&file).spawn().unwrap());
    let ended = until("The second start", 15, || second.0.try_wait().unwrap());
    assert!(ended.success(), "{ended}");
    let chosen = format!("{}\t2\t{}", next.display(), file.display());
    until("Its folder in the first", 15, || shown(chosen.clone()));
    picture("folder");
    let home = xx_core::paths::home();
    assert!(start().arg(&home).status().unwrap().success());
    until("The home folder", 15, || {
        let lines = pipe.locations().ok()?;
        lines[0]
            .starts_with(&format!("{}\t", home.display()))
            .then_some(())
    });
    picture("home");
    assert!(
        start()
            .arg("--select")
            .arg(&file)
            .status()
            .unwrap()
            .success()
    );
    until("The folder again", 15, || shown(chosen.clone()));

    let uri = url::Url::from_file_path(&file).unwrap();
    let new = start()
        .args(["--new-window", "--select", uri.as_str()])
        .status();
    assert!(new.unwrap().success());
    until("A second window", 15, || {
        let lines = pipe.locations().ok()?;
        (lines == [chosen.clone(), chosen.clone()]).then_some(())
    });
    assert!(app.0.try_wait().unwrap().is_none());

    // A device is not a folder: refused, and nothing is handed over.
    let refused = start().arg(r"\\.\PhysicalDrive0").status().unwrap();
    assert_eq!(refused.code(), Some(2));
    assert_eq!(pipe.locations().unwrap().len(), 2);
}

#[test]
fn the_programs_have_their_icon_and_details() {
    for (program, id, title) in [
        (env!("CARGO_BIN_EXE_xxplorer"), "Xxplorer", "xxplorer"),
        (
            env!("CARGO_BIN_EXE_xxdu"),
            "DiskUsage",
            "xxplorer Disk Usage",
        ),
    ] {
        let bytes = fs::read(program).unwrap();
        for size in [16, 256] {
            let icon = format!(
                "{}/../../assets/icons/hicolor/{size}x{size}/apps/dev.xxplorer.{id}.png",
                env!("CARGO_MANIFEST_DIR")
            );
            let icon = fs::read(icon).unwrap();
            let mut starts = places(&bytes, &icon[..64]);
            assert!(
                starts.any(|at| bytes[at..].starts_with(&icon)),
                "{program} has no icon of {size}"
            );
        }
        let script = "$v = (Get-Item $env:PROGRAM).VersionInfo; \
            \"$($v.FileDescription)|$($v.ProductName)|$($v.ProductVersion)\"";
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", script])
            .env("PROGRAM", program)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            format!("{title}|xxplorer|{}", env!("CARGO_PKG_VERSION"))
        );
    }
}

fn places<'a>(bytes: &'a [u8], start: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let first = start[0];
    (0..bytes.len()).filter(move |&at| bytes[at] == first && bytes[at..].starts_with(start))
}
