//! What follows a copy, `--then` and `--notify`, and the far end as root, `--remote-sudo`
//! (UX-U24, UX-U27, UX-U39).

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Lab(tempfile::TempDir);

impl Lab {
    fn new() -> Self {
        let lab = Lab(tempfile::tempdir().unwrap());
        for dir in ["src", "bin"] {
            fs::create_dir(lab.path(dir)).unwrap();
        }
        fs::write(lab.path("src/file"), "content").unwrap();
        lab
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// A `sudo` that runs what it is given, or refuses.
    fn sudo(&self, allows: bool) {
        let body = if allows {
            format!("echo \"$@\" >> '{}'\n[ \"$1 $2\" = '-n --' ] || exit 9\nshift 2\nexec \"$@\"", self.path("asked").display())
        } else {
            "echo 'sudo: a password is required' >&2\nexit 1".into()
        };
        fs::write(self.path("bin/sudo"), format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(self.path("bin/sudo"), fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn run(&self, args: &[&str], remote: bool) -> Output {
        let mut command = Command::new(support::xs_rs());
        command.env("PATH", format!("{}:{}", self.path("bin").display(), std::env::var("PATH").unwrap()));
        command.env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").env("LAB", self.0.path()).current_dir(self.0.path());
        if remote {
            command.arg("-e").arg(support::fakessh()).arg(format!("--rsync-path={}", support::xs_rs().display()));
        }
        let host = if remote { "host:" } else { "" };
        command.arg("-a").args(args).arg(self.path("src/")).arg(format!("{host}{}", self.path("dst/").display()));
        command.output().unwrap()
    }

    fn lines(&self, name: &str) -> usize {
        fs::read_to_string(self.path(name)).map_or(0, |text| text.lines().count())
    }
}

#[test]
fn a_command_runs_after_a_copy_that_worked() {
    for remote in [false, true] {
        let lab = Lab::new();
        // It sees the finished copy, in a shell of its own.
        let then = format!("cat '{0}/dst/file' >> '{0}/ran'; echo >> '{0}/ran'; echo restarted", lab.0.path().display());
        let output = lab.run(&["--then-if-changed", &then], remote);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(fs::read_to_string(lab.path("ran")).unwrap(), "content\n");
        assert!(String::from_utf8_lossy(&output.stdout).contains("restarted"));
        lab.run(&["--then-if-changed", &then], remote);
        assert_eq!(lab.lines("ran"), 1, "remote {remote}: nothing had changed");
        let output = lab.run(&["-n", "--then", &then], remote);
        assert!(lab.lines("ran") == 1 && String::from_utf8_lossy(&output.stdout).contains("Would run: "), "{output:?}");
        lab.run(&["--then", &then], remote);
        assert_eq!(lab.lines("ran"), 2);
        fs::write(lab.path("src/new"), "x").unwrap();
        lab.run(&["--then-if-changed", &then], remote);
        assert_eq!(lab.lines("ran"), 3);
        fs::remove_file(lab.path("src/new")).unwrap();
        lab.run(&["--delete", "--then-if-changed", &then], remote);
        assert_eq!(lab.lines("ran"), 4);

        let output = lab.run(&["--then", "exit 3"], remote);
        assert_eq!(output.status.code(), Some(11));
        assert!(String::from_utf8_lossy(&output.stderr).contains("the copy is done, but --then failed"), "{output:?}");
        // Not after a copy with errors.
        let output = lab.run(&["--then", &then, "missing"], remote);
        assert!(output.status.code() == Some(23) && lab.lines("ran") == 4, "{output:?}");
    }
}

#[test]
fn a_notification_says_how_the_run_ended() {
    let lab = Lab::new();
    let notify = r#"--notify=echo "$XS_EXIT|$XS_SUMMARY" >> "$LAB/told""#;
    assert!(lab.run(&[notify], false).status.success());
    assert_eq!(lab.run(&[notify, "missing"], false).status.code(), Some(23));
    let told = fs::read_to_string(lab.path("told")).unwrap();
    let told: Vec<&str> = told.lines().collect();
    assert!(told.len() == 2 && told[0].starts_with("0|Copied 1 file to ") && told[1].starts_with("23|The copy to "), "{told:?}");
    let output = lab.run(&["--notify=exit 1"], false);
    assert!(output.status.success() && String::from_utf8_lossy(&output.stderr).contains("--notify failed"), "{output:?}");
}

#[test]
fn the_far_end_runs_as_root_or_says_what_sudo_needs() {
    let lab = Lab::new();
    lab.sudo(true);
    let output = lab.run(&["--remote-sudo"], true);
    assert!(output.status.success() && lab.path("dst/file").exists(), "{output:?}");
    let asked = fs::read_to_string(lab.path("asked")).unwrap();
    assert!(asked.lines().last().unwrap().ends_with("--server"), "{asked}");

    let lab = Lab::new();
    lab.sudo(false);
    let output = lab.run(&["--remote-sudo"], true);
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success() && !lab.path("dst").exists());
    assert!(said.contains(&format!("NOPASSWD: {}", support::xs_rs().display())), "{said}");

    let output = lab.run(&["--remote-sudo"], false);
    assert!(output.status.code() == Some(1) && String::from_utf8_lossy(&output.stderr).contains("over ssh"), "{output:?}");
}

#[test]
fn commands_that_would_ignore_them_refuse_them() {
    for command in ["mv", "backup"] {
        let output = Command::new(support::xs_rs()).args([command, "--then=true", "a", "b"]).output().unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.code() == Some(1) && said.contains("does not work with --then"), "{said}");
    }
}

#[test]
fn a_snapshot_is_taken_after_a_copy_that_worked() {
    for remote in [false, true] {
        let lab = Lab::new();
        fs::create_dir(lab.path("dst")).unwrap();
        let zfs = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_zfs.py");
        let state = |mountpoint: &str, deny: &str| {
            let state = format!(
                r#"{{"datasets": [{{"name": "tank", "mountpoint": "{0}", "guid": 1}}, {{"name": "tank/my files", "mountpoint": "{0}/{mountpoint}", "guid": 2}}], "snapshots": {{}}, "deny": [{deny}], "calls": []}}"#,
                lab.0.path().display()
            );
            fs::write(lab.path("zfs.json"), state).unwrap();
        };
        fs::write(
            lab.path("bin/zfs"),
            format!("#!/bin/sh\nexport FAKE_ZFS_STATE='{}'\nexec python3 '{zfs}' \"$@\"\n", lab.path("zfs.json").display()),
        )
        .unwrap();
        fs::set_permissions(lab.path("bin/zfs"), fs::Permissions::from_mode(0o755)).unwrap();
        let taken =
            || fs::read_to_string(lab.path("zfs.json")).unwrap().matches("\"snapshot\", \"tank/my files@nightly-2").count();

        state("dst", "");
        let output = lab.run(&["-n", "--snapshot-dest=nightly"], remote);
        assert!(
            output.status.success() && taken() == 0 && String::from_utf8_lossy(&output.stdout).contains("Would take a snapshot"),
            "{output:?}"
        );
        let then = format!("touch '{}'", lab.path("ran").display());
        let output = lab.run(&["--snapshot-dest=nightly", "--then", &then], remote);
        assert!(output.status.success() && taken() == 1 && lab.path("ran").exists(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("Snapshot tank/my files@nightly-2"), "{output:?}");
        fs::remove_file(lab.path("ran")).unwrap();

        // Refused, and not on ZFS: the copy stays, nothing follows it, and the exit code says so.
        state("dst", "\"snapshot\"");
        let output = lab.run(&["--snapshot-dest", "--then", &then], remote);
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.code() == Some(11)
                && said.contains("permission denied")
                && said.contains("snapshot,mount tank/my files"),
            "{said}"
        );
        fs::write(lab.path("zfs.json"), r#"{"datasets": [], "snapshots": {}, "calls": []}"#).unwrap();
        let output = lab.run(&["--snapshot-dest", "--then", &then], remote);
        assert!(
            output.status.code() == Some(11) && String::from_utf8_lossy(&output.stderr).contains("not a ZFS filesystem"),
            "{output:?}"
        );
        assert!(!lab.path("ran").exists() && lab.path("dst/file").exists());
        for wrong in ["--snapshot-dest=xs-mine", "--snapshot-dest=a b", "--snapshot-dest="] {
            assert_eq!(lab.run(&[wrong], remote).status.code(), Some(1), "{wrong}");
        }
        assert_eq!(lab.run(&["--snapshot-dest", "--watch"], remote).status.code(), Some(1));
    }
}
