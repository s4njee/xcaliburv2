//! Copies to FAT and exFAT disks (UX-U14, UX-U15), on disk images that macOS mounts.
#![cfg(target_os = "macos")]

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, UNIX_EPOCH};

struct Stick {
    root: tempfile::TempDir,
    detach: Child,
}

impl Stick {
    fn new(kind: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("src/d")).unwrap();
        fs::create_dir(root.path().join("disk")).unwrap();
        for (name, time) in [("odd", 1_735_714_861), ("what?", 1_735_714_863), ("d/even", 1_735_714_862)] {
            let path = root.path().join("src").join(name);
            fs::write(&path, name).unwrap();
            fs::File::options().write(true).open(&path).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(time)).unwrap();
        }
        // It waits for its input to end, so the disk is detached also when this test is killed.
        let detach = Command::new("/bin/sh")
            .args(["-c", "cat; exec hdiutil detach -quiet -force \"$0\""])
            .arg(root.path().join("disk"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let stick = Stick { root, detach };
        stick.hdiutil(&["create", "-size", "40m", "-fs", kind, "-volname", "XSTEST", "disk.dmg"]);
        stick.hdiutil(&["attach", "-nobrowse", "-mountpoint", "disk", "disk.dmg"]);
        stick
    }

    fn at(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// On a busy machine it fails now and then, before xs has run at all.
    fn hdiutil(&self, args: &[&str]) {
        for wait in [2, 5, 10, 0] {
            let output = Command::new("hdiutil").current_dir(self.root.path()).args(args).output().unwrap();
            if output.status.success() {
                return;
            }
            eprintln!("hdiutil {args:?}: {}: {}", output.status, String::from_utf8_lossy(&output.stderr));
            assert!(wait != 0, "hdiutil {args:?} failed every time");
            if args[0] == "create" {
                let _ = fs::remove_file(self.at("disk.dmg"));
            }
            std::thread::sleep(Duration::from_secs(wait));
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xs"));
        command.current_dir(self.root.path()).env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").args(args);
        command
    }

    fn copy(&self, remote: bool, args: &[&str]) -> (i32, String, String) {
        let mut command = self.command(args);
        if remote {
            let ssh = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh");
            command.arg("-e").arg(ssh).arg(format!("--rsync-path={}", env!("CARGO_BIN_EXE_xs")));
            command.arg("src/").arg(format!("fake:{}/", self.at("disk/copy").display()));
        } else {
            command.args(["src/", "disk/copy/"]);
        }
        text(command.output().unwrap())
    }
}

impl Drop for Stick {
    fn drop(&mut self) {
        // `wait` closes its input first.
        let _ = self.detach.wait();
    }
}

fn text(output: Output) -> (i32, String, String) {
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (output.status.code().unwrap(), text(output.stdout), text(output.stderr))
}

#[test]
fn a_second_copy_to_fat_sends_nothing() {
    for (kind, name) in [("MS-DOS FAT32", "FAT"), ("ExFAT", "exFAT")] {
        let stick = Stick::new(kind);
        for remote in [false, true] {
            let _ = fs::remove_dir_all(stick.at("disk/copy"));
            let (code, out, said) = stick.copy(remote, &["-ai"]);
            assert_eq!((code, said.as_str()), (0, ""), "{kind}: {out}");
            assert!(out.contains(&format!("left out owners and permissions, which {name} cannot keep\n")), "{out}");
            assert!(out.ends_with("\nSynced. Safe to unplug.\n") && out.contains("f+++++++++ odd\n"), "{out}");
            assert_eq!(fs::read_to_string(stick.at("disk/copy/what?")).unwrap(), "what?");

            let (code, out, said) = stick.copy(remote, &["-ai"]);
            assert_eq!((code, said.as_str()), (0, ""), "{kind}");
            assert_eq!(out.lines().count(), 2, "{kind}, remote {remote}: {out}");
        }
        // Nobody asked for owners or permissions, or for a word.
        assert_eq!(stick.copy(false, &["-rt"]), (0, "Synced. Safe to unplug.\n".into(), String::new()));
        assert_eq!(stick.copy(false, &["-aq"]), (0, String::new(), String::new()));
    }
}

#[test]
fn a_file_too_large_for_fat_is_named_and_the_rest_arrives() {
    let stick = Stick::new("MS-DOS FAT32");
    fs::File::create(stick.at("src/film")).unwrap().set_len(1 << 32).unwrap();
    for options in [&["-a"][..], &["-an"]] {
        let (code, _, said) = stick.copy(false, options);
        assert_eq!(code, 23, "{said}");
        assert!(said.contains("disk/copy/film\": FAT keeps no file of 4 GiB or more; exFAT does\n"), "{said}");
    }
    assert!(stick.at("disk/copy/odd").exists() && !stick.at("disk/copy/film").exists());
}

#[test]
fn eject_unmounts_after_a_clean_copy_only() {
    let stick = Stick::new("ExFAT");
    let mounted = || stick.at("disk/copy").exists();
    let (code, _, said) = stick.copy(false, &["-a", "--eject", "--exclude=odd"]);
    assert_eq!((code, said.as_str()), (0, ""));
    assert!(!mounted());
    stick.hdiutil(&["attach", "-quiet", "-nobrowse", "-mountpoint", "disk", "disk.dmg"]);
    assert!(mounted() && !stick.at("disk/copy/odd").exists());

    assert_eq!(stick.copy(false, &["-an", "--eject"]).0, 0);
    assert!(mounted(), "a dry run ejected the disk");
    assert_ne!(stick.copy(false, &["-a", "--eject", "missing"]).0, 0);
    assert!(mounted(), "a failed copy ejected the disk");

    let (code, _, said) = text(stick.command(&["-a", "--eject", "src/", "here/"]).output().unwrap());
    assert_eq!(code, 11);
    assert!(said.contains("here/ is not on a removable disk, so it stays mounted"), "{said}");
    let (code, _, said) = text(stick.command(&["-a", "--eject", "src/", "host:there/"]).output().unwrap());
    assert_eq!((code, said.as_str()), (1, "xs: --eject needs a destination on this computer\n"));
}
