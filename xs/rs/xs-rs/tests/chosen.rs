//! What rsync is not asked to do instead of xs.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

/// rsync knows none of these. Without them it would copy, and with `--delete` delete, more than
/// was asked for.
#[test]
fn rsync_does_not_do_a_copy_whose_choice_it_does_not_know() {
    let lab = tempfile::tempdir().unwrap();
    let lab = lab.path();
    fs::create_dir_all(lab.join("src")).unwrap();
    fs::create_dir(lab.join("bin")).unwrap();
    fs::write(lab.join("src/a"), "x").unwrap();
    for (name, body) in [("bin/rsync", "touch \"$RAN\""), ("ssh", "exit 127")] {
        fs::write(lab.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(lab.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let run = |options: &[&str]| {
        let mut command = Command::new(support::xs_rs());
        command.env("PATH", format!("{}:/usr/bin:/bin", lab.join("bin").display())).env("RAN", lab.join("ran"));
        command.env("XSYNC_CONFIG", "").env("XDG_CACHE_HOME", lab.join("cache")).env_remove("XSYNC_FALLBACK");
        command.arg("-a").args(options).arg("-e").arg(lab.join("ssh")).arg(lab.join("src/")).arg("host:/dst/").output().unwrap()
    };
    for options in [
        &["--gitignore"][..],
        &["--no-git-dir"],
        &["--only=a"],
        &["--skip", "junk"],
        &["--newer-than", "7d"],
        &["--older-than=7d"],
    ] {
        let output = run(options);
        assert!(output.status.code() == Some(127) && !lab.join("ran").exists(), "{options:?}: {output:?}");
    }
    assert!(run(&["--delete"]).status.success() && lab.join("ran").exists());
}
