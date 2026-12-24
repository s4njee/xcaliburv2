//! WIN-S01 with an interactive Windows desktop. Uses an isolated pipe and disposable files.
#![cfg(windows)]

use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::OsStringExt,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime},
};

use xx_sys::windows_instance::{Instance, Service};

struct ChildRun(Child);
impl Drop for ChildRun {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "requires a Windows interactive desktop to open the preview"]
fn preview_hands_selection_to_the_running_window() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let first = root.join("initial");
    let next = root.join("destination");
    fs::create_dir(&first)?;
    fs::create_dir(&next)?;
    let selected = next.join(OsString::from_wide(&[b'x' as u16, 0xd800, 46, 32]));
    fs::write(&selected, b"fixture")?;

    let key = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let pipe = Instance::isolated(Service::Browser, key)?;
    let run = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_xxplorer-windows"));
        cmd.env("XXPLORER_WINDOWS_TEST_PIPE", key.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        cmd
    };
    let mut main = ChildRun(run().arg(&first).spawn()?);
    let started = Instant::now();
    let id = loop {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "preview did not publish Locations"
        );
        assert!(
            main.0.try_wait()?.is_none(),
            "preview exited before opening"
        );
        if let Ok(rows) = pipe.locations()
            && let Some(row) = rows.first()
            && row.folder == first
            && !row.loading
        {
            break row.window;
        }
        thread::sleep(Duration::from_millis(15));
    };

    let sent = Instant::now();
    let mut forwarded = ChildRun(run().arg("--select").arg(&selected).spawn()?);
    let mut exited = false;
    let mut shown = None;
    loop {
        assert!(
            sent.elapsed() < Duration::from_secs(5),
            "second launch did not forward and exit"
        );
        assert!(main.0.try_wait()?.is_none(), "primary unexpectedly exited");
        if !exited && let Some(status) = forwarded.0.try_wait()? {
            assert!(status.success());
            exited = true;
        }
        if shown.is_none()
            && let Ok(rows) = pipe.locations()
            && let Some(row) = rows.first()
            && row.folder == next
            && !row.loading
        {
            assert_eq!(rows.len(), 1);
            assert_eq!(row.window, id);
            assert_eq!(row.items, 1);
            assert_eq!(row.selected, vec![selected.clone()]);
            shown = Some(sent.elapsed());
        }
        if exited && let Some(shown) = shown {
            println!(
                "Second process to window Locations: {:.1} ms",
                shown.as_secs_f64() * 1000.
            );
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    // A URI-backed selection can target a different native window.
    let ordinary = first.join("URI #photo.txt");
    fs::write(&ordinary, b"another fixture")?;
    let uri = format!(
        "file:///{}",
        xx_core::windows_path::display_folder(&ordinary)
            .replace('%', "%25")
            .replace('#', "%23")
            .replace(' ', "%20")
            .replace('\\', "/")
    );
    let start = Instant::now();
    let mut child = ChildRun(run().args(["--new-window", "--select"]).arg(uri).spawn()?);
    let mut forwarded = false;
    loop {
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "file URI did not open in a new window"
        );
        if !forwarded && let Some(status) = child.0.try_wait()? {
            assert!(status.success());
            forwarded = true;
        }
        if forwarded
            && let Ok(rows) = pipe.locations()
            && let Some(new) = rows.iter().find(|r| !r.loading && r.folder == first)
        {
            assert_eq!(rows.len(), 2);
            assert_ne!(new.window, id);
            assert_eq!(new.selected, vec![ordinary]);
            assert!(rows.iter().any(|r| r.window == id && r.folder == next));
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}
