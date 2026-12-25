//! T-CLOUD-01 (WIN-P06): files that a cloud provider keeps, as OneDrive does with many people's
//! Documents. Renaming, moving and deleting them downloads nothing.
#![cfg(windows)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use xx_core::cloud::online_only;
use xx_ops::{Job, JobControl, Transfer, Trash, UndoHistory, erase_items, trash_items};
use xx_winapi::test_cloud::Cloud;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Fixture {
    // The connection ends before the folder goes.
    cloud: Cloud,
    root: PathBuf,
    out: PathBuf,
    jobs: PathBuf,
    _dir: tempfile::TempDir,
}

/// `away.txt` and `Album/song.txt` are online only, and `here.txt` was downloaded.
fn fixture() -> Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let [root, out, jobs] = ["cloud", "out", "jobs"].map(|name| dir.path().join(name));
    fs::create_dir(&root)?;
    fs::create_dir(&out)?;
    let cloud = Cloud::new(&root)?;
    let away = cloud.file("away.txt", b"away")?;
    let album = cloud.folder("Album")?;
    let song = cloud.file("Album/song.txt", b"song")?;
    let here = cloud.file("here.txt", b"here")?;
    assert_eq!(fs::read(&here)?, b"here");
    assert_eq!(cloud.downloads(), 1, "reading a file downloads it");
    assert!(online_only(&away) && online_only(&song));
    assert!(!online_only(&here) && !online_only(&album));
    Ok(Fixture {
        cloud,
        root,
        out,
        jobs,
        _dir: dir,
    })
}

fn finish(mut job: Job) -> Result {
    let outcome = job.run(|_| Ok(()))?;
    match outcome.errors.first() {
        Some(error) => Err(format!("{:#}", error.error).into()),
        None => Ok(()),
    }
}

fn transfer(f: &Fixture, name: &str, to: &Path, how: Transfer) -> Result {
    let sources = [f.root.join(name)];
    let job = Job::create(&f.jobs, &sources, to, how, |_| Ok(())).map_err(|e| format!("{e:#}"))?;
    finish(job)
}

fn copies(f: &Fixture) -> Result {
    transfer(f, "here.txt", &f.out, Transfer::Copy)?;
    assert_eq!(fs::read(f.out.join("here.txt"))?, b"here");
    assert_eq!(f.cloud.downloads(), 1);
    // What isn't here is refused before anything is written. xxplorer downloads it first.
    for (name, inside) in [("away.txt", "away.txt"), ("Album", "Album/song.txt")] {
        let error = transfer(f, name, &f.out, Transfer::Copy)
            .unwrap_err()
            .to_string();
        assert!(error.contains("online only"), "{error}");
        assert!(!f.out.join(name).exists());
        fs::read(f.root.join(inside))?;
        transfer(f, name, &f.out, Transfer::Copy)?;
    }
    assert_eq!(fs::read(f.out.join("away.txt"))?, b"away");
    assert_eq!(fs::read(f.out.join("Album/song.txt"))?, b"song");
    assert_eq!(f.cloud.downloads(), 3);
    Ok(())
}

fn copies_into(f: &Fixture) -> Result {
    let file = f.out.join("new.txt");
    fs::write(&file, b"new")?;
    for to in [f.root.clone(), f.root.join("Album")] {
        let sources = [file.clone()];
        finish(Job::create(&f.jobs, &sources, &to, Transfer::Copy, |_| {
            Ok(())
        })?)?;
        assert_eq!(fs::read(to.join("new.txt"))?, b"new");
    }
    assert_eq!(f.cloud.downloads(), 1);
    Ok(())
}

fn moves_inside(f: &Fixture) -> Result {
    transfer(f, "away.txt", &f.root.join("Album"), Transfer::Move)?;
    assert!(online_only(&f.root.join("Album/away.txt")));
    assert!(!f.root.join("away.txt").exists());
    assert_eq!(f.cloud.downloads(), 1);
    Ok(())
}

fn moves_out(f: &Fixture) -> Result {
    transfer(f, "here.txt", &f.out, Transfer::Move)?;
    assert_eq!(fs::read(f.out.join("here.txt"))?, b"here");
    transfer(f, "away.txt", &f.out, Transfer::Move)?;
    assert_eq!(fs::read(f.out.join("away.txt"))?, b"away");
    assert!(!f.root.join("away.txt").exists());
    Ok(())
}

fn renames(f: &Fixture) -> Result {
    for (from, to) in [("away.txt", "far.txt"), ("Album", "Songs")] {
        let names = [(f.root.join(from), OsString::from(to))];
        finish(Job::rename(&f.jobs, &f.root, &names, |_| Ok(()))?)?;
        assert!(f.root.join(to).exists() && !f.root.join(from).exists());
    }
    assert!(online_only(&f.root.join("far.txt")));
    assert_eq!(f.cloud.downloads(), 1);
    Ok(())
}

fn makes_folders(f: &Fixture) -> Result {
    let history = UndoHistory::new(&f.jobs);
    for parent in [f.root.clone(), f.root.join("Album")] {
        let made = history.make_folder(&parent, "New folder".as_ref())?;
        assert!(made.is_dir());
    }
    Ok(())
}

/// The old call for "delete to the Recycle Bin", without questions.
fn explorer(path: &Path) -> Result<String> {
    const SCRIPT: &str = r#"
Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices;
[StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
public struct Op { public IntPtr hwnd; public uint func; public string from; public string to;
  public ushort flags; public int aborted; public IntPtr maps; public string title; }
public static class Sh { [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
  public static extern int SHFileOperationW(ref Op op); }
'@
$op = New-Object Op; $op.func = 3; $op.from = $env:XX_ITEM + "`0`0"; $op.flags = 0x0454
$code = [Sh]::SHFileOperationW([ref]$op)
"code $code aborted $($op.aborted) there $(Test-Path -LiteralPath $env:XX_ITEM)"
$bin = (New-Object -ComObject Shell.Application).Namespace(10)
$leaf = Split-Path $env:XX_ITEM -Leaf
$bin.Items() | Where-Object { $_.Name -eq $leaf } | ForEach-Object {
  "$($_.Path): " + ((Get-ChildItem -LiteralPath $_.Path -Force | ForEach-Object { "$($_.Name) $($_.Attributes)" }) -join ', ') }
"#;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("XX_ITEM", path)
        .output()?;
    Ok(format!(
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

fn recycles(f: &Fixture) -> Result {
    let history = UndoHistory::new(&f.jobs);
    let bin = Trash::system(Path::new(""));
    let mut failed = Vec::new();
    f.cloud.file("Album/second.txt", b"second")?;
    let here = f.cloud.folder("Here")?;
    fs::write(here.join("own.txt"), b"own")?;
    f.cloud.folder("Empty")?;
    for name in ["here.txt", "away.txt", "Empty", "Here", "Album"] {
        let path = f.root.join(name);
        let before = f.cloud.downloads();
        let control = JobControl::default();
        let paths = [path.clone()];
        let removed = trash_items(&history, &bin, &paths, &control, &mut |_| {});
        let took = f.cloud.downloads() - before;
        println!("{name}: {removed:?}, {took} downloads");
        if let Some(error) = removed.errors.first() {
            failed.push(format!("{name}: {error:?}"));
            // What the Shell does with it where it is.
            let mut root = OsString::from(r"\\?\");
            root.push(
                fs::canonicalize(&f.root)?
                    .to_string_lossy()
                    .trim_start_matches(r"\\?\"),
            );
            let dir = xx_winapi::directory::Directory::open_verbatim(Path::new(&root))?;
            let direct = dir
                .inspect_rename(name.as_ref())
                .and_then(|seen| dir.recycle_staged(name.as_ref(), seen));
            println!("{name} directly: {direct:?}, {} left", path.exists());
            for mode in ["1", "2"] {
                // SAFETY: a test for one run, which nothing else reads from meanwhile.
                unsafe { std::env::set_var("XX_PHCM", mode) };
                let direct = dir
                    .inspect_rename(name.as_ref())
                    .and_then(|seen| dir.recycle_staged(name.as_ref(), seen));
                println!("{name} in mode {mode}: {direct:?}, {} left", path.exists());
                unsafe { std::env::remove_var("XX_PHCM") };
            }
            println!("{name} by Explorer's call: {}", explorer(&path)?);
            continue;
        }
        assert!(!path.exists());
        let undone = history.undo(&bin);
        println!("{name} back: {undone:?}");
        assert_eq!(undone?, Some(1));
        assert!(path.exists());
    }
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(fs::read(f.root.join("here.txt"))?, b"here");
    assert_eq!(fs::read(f.root.join("away.txt"))?, b"away");
    assert_eq!(fs::read(f.root.join("Here/own.txt"))?, b"own");
    assert_eq!(fs::read(f.root.join("Album/song.txt"))?, b"song");
    Ok(())
}

fn deletes(f: &Fixture) -> Result {
    let paths = ["here.txt", "away.txt", "Album"].map(|name| f.root.join(name));
    let removed = erase_items(&paths, false, &JobControl::default(), &mut |_| {});
    if let Some(error) = removed.errors.first() {
        return Err(format!("{error:#?}").into());
    }
    assert!(paths.iter().all(|path| !path.exists()));
    assert_eq!(f.cloud.downloads(), 1);
    Ok(())
}

/// TEMPORARY: what Windows allows.
#[test]
fn experiments() -> Result {
    let shown = |path: &Path| -> String {
        let mut said = String::new();
        let mut left = vec![path.to_owned()];
        while let Some(at) = left.pop() {
            use std::os::windows::fs::MetadataExt;
            match fs::symlink_metadata(&at) {
                Ok(meta) => {
                    said += &format!(
                        " {}={:x}/{:?}",
                        at.file_name().unwrap().to_string_lossy(),
                        meta.file_attributes(),
                        xx_winapi::file_identity::is_cloud_item(&at)
                    );
                    if meta.is_dir() {
                        left.extend(
                            fs::read_dir(&at)
                                .into_iter()
                                .flatten()
                                .flatten()
                                .map(|e| e.path()),
                        );
                    }
                }
                Err(e) => said += &format!(" {e}"),
            }
        }
        said
    };
    for shape in [
        "cloud+plain",
        "cloud+here",
        "cloud+away",
        "plain+plain",
        "plain+here",
        "plain+away",
        "reverted+plain",
        "reverted+here",
        "reverted+away",
    ] {
        for way in ["rename", "recycle", "explorer", "job"] {
            let f = fixture()?;
            let (folder, inside) = shape.split_once('+').unwrap();
            let path = f.root.join("Test");
            if folder == "plain" {
                fs::create_dir(&path)?;
            } else {
                f.cloud.folder("Test")?;
            }
            let file = path.join("a.txt");
            if inside == "plain" {
                fs::write(&file, b"text")?;
            } else {
                f.cloud.file("Test/a.txt", b"text")?;
                if inside == "here" {
                    fs::read(&file)?;
                }
            }
            if folder == "reverted" {
                println!("  revert: {:?}", Cloud::revert(&path));
            }
            let before = f.cloud.downloads();
            println!("{shape} {way}: from{}", shown(&path));
            match way {
                "rename" => {
                    let to = f.out.join("Test");
                    println!("  {:?}", fs::rename(&path, &to));
                    println!("  to{}", shown(&to));
                    println!("  reads {:?}", fs::read(to.join("a.txt")));
                }
                "recycle" => {
                    let mut root = OsString::from(r"\\?\");
                    root.push(
                        fs::canonicalize(&f.root)?
                            .to_string_lossy()
                            .trim_start_matches(r"\\?\"),
                    );
                    let dir = xx_winapi::directory::Directory::open_verbatim(Path::new(&root))?;
                    let done = dir
                        .inspect_rename("Test".as_ref())
                        .and_then(|seen| dir.recycle_staged("Test".as_ref(), seen));
                    match done {
                        Ok(done) => {
                            println!("  in the bin{}", shown(done.path()));
                            println!("  reads {:?}", fs::read(done.path().join("a.txt")));
                        }
                        Err(e) => println!("  {e:?}"),
                    }
                }
                "explorer" => println!("  {}", explorer(&path)?),
                _ => {
                    println!("  {:?}", transfer(&f, "Test", &f.out, Transfer::Move));
                    println!("  to{}", shown(&f.out.join("Test")));
                }
            }
            println!(
                "  left{}; {} downloads",
                shown(&path),
                f.cloud.downloads() - before
            );
        }
    }
    Ok(())
}

#[test]
fn cloud_files_are_handled_like_others() {
    type Step = fn(&Fixture) -> Result;
    let steps: [(&str, Step); 8] = [
        ("copies", copies),
        ("copies into", copies_into),
        ("moves inside", moves_inside),
        ("moves out", moves_out),
        ("renames", renames),
        ("makes folders", makes_folders),
        ("recycles", recycles),
        ("deletes", deletes),
    ];
    // Each in a folder of its own, and all of them even if one fails.
    let mut failed = Vec::new();
    for (name, step) in steps {
        let run = || {
            fixture()
                .and_then(|f| step(&f))
                .map_err(|e| format!("{e:?}"))
        };
        match std::panic::catch_unwind(run) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => failed.push(format!("{name}: {error}")),
            Err(_) => failed.push(format!("{name}: see above")),
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
