//! `--fake-super`: owners, set-id bits and special files kept without root (P2-1).

mod support;

use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Lab(tempfile::TempDir);

impl Lab {
    fn new() -> Self {
        let lab = Lab(tempfile::tempdir().unwrap());
        fs::create_dir_all(lab.path("src/dir")).unwrap();
        for (name, mode) in [("plain", 0o644), ("set-id", 0o4755), ("closed", 0o400), ("dir/in", 0o600)] {
            fs::write(lab.path("src").join(name), name).unwrap();
            fs::set_permissions(lab.path("src").join(name), fs::Permissions::from_mode(mode)).unwrap();
        }
        // Too large to come in one record with others.
        fs::write(lab.path("src/large"), vec![7u8; 3 << 20]).unwrap();
        fs::set_permissions(lab.path("src/large"), fs::Permissions::from_mode(0o4711)).unwrap();
        fs::set_permissions(lab.path("src/dir"), fs::Permissions::from_mode(0o1755)).unwrap();
        assert!(Command::new("mkfifo").arg(lab.path("src/pipe")).status().unwrap().success());
        lab
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn run(&self, args: &[&str], from: &str, to: &str) -> Output {
        let place = |end: &str| match end.strip_prefix("host:") {
            Some(name) => format!("host:{}/", self.path(name).display()),
            None => format!("{}/", self.path(end).display()),
        };
        let mut command = Command::new(support::xs_rs());
        command.env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0");
        command.arg("-e").arg(support::fakessh()).arg(format!("--rsync-path={}", support::xs_rs().display()));
        let output = command.arg("-ai").args(args).args([place(from), place(to)]).output().unwrap();
        assert!(output.status.success(), "{args:?} {from} {to}: {output:?}");
        output
    }
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

fn said(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

#[test]
fn what_needs_root_is_kept_and_given_back() {
    // Each way in: the options, and where the copy with the attributes is.
    // In a local copy --fake-super is for both ends, so one end is remote on the way back.
    for (keep, to, give, from, back) in [
        (&["--fake-super"][..], "kept", &["--fake-super"][..], "kept", "host:back"),
        (&["-M--fake-super"], "host:kept", &["-M--fake-super"], "host:kept", "back"),
        (&["-M", "--fake-super", "--inplace"], "host:kept", &["--fake-super"], "kept", "host:back"),
    ] {
        let lab = Lab::new();
        lab.run(&[keep, &["--chown=12:34"]].concat(), "src", to);
        // Nothing that is set asks for root, and this user can read and change all of it.
        assert_eq!([mode(&lab.path("kept/set-id")), mode(&lab.path("kept/large"))], [0o755, 0o711], "{keep:?}");
        assert_eq!([mode(&lab.path("kept/closed")), mode(&lab.path("kept/dir"))], [0o600, 0o755], "{keep:?}");
        assert!(fs::symlink_metadata(lab.path("kept/pipe")).unwrap().is_file());
        assert_eq!(said(&lab.run(&[keep, &["--chown=12:34"]].concat(), "src", to)), "", "a second run has nothing to do");
        let output = said(&lab.run(&[keep, &["-n"]].concat(), "src", to));
        assert!(output.contains(".f....og... plain\n") && output.contains(".S....og... pipe\n"), "{output}");

        // This user again, as nobody but root could give the files to user 12.
        lab.run(keep, "src", to);
        lab.run(give, from, back);
        for name in ["plain", "set-id", "closed", "large", "dir", "dir/in"] {
            assert_eq!(mode(&lab.path("back").join(name)), mode(&lab.path("src").join(name)), "{keep:?} {name}");
        }
        assert!(fs::symlink_metadata(lab.path("back/pipe")).unwrap().file_type().is_fifo());
        assert_eq!(said(&lab.run(&["--delete"], "back", "src")), "", "{keep:?}");
    }
}

#[test]
fn a_kept_device_makes_way_for_a_file() {
    let lab = Lab::new();
    lab.run(&["--fake-super"], "src", "kept");
    fs::remove_file(lab.path("src/pipe")).unwrap();
    fs::write(lab.path("src/pipe"), "now a file").unwrap();
    lab.run(&["--fake-super"], "src", "kept");
    lab.run(&["--fake-super"], "kept", "back");
    assert_eq!(fs::read_to_string(lab.path("back/pipe")).unwrap(), "now a file");
}

#[test]
fn acls_are_refused_and_not_lost() {
    let output = Command::new(support::xs_rs()).args(["-aA", "--fake-super", "a/", "b/"]).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8(output.stderr).unwrap().contains("does not keep ACLs"));
}
