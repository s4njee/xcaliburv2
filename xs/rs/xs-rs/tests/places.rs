//! `xs place` (UX-U22).

mod support;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn xs(lab: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(support::xs_rs());
    command.current_dir(lab).env_remove("XSYNC_CONFIG").env_remove("XSYNC_OPTS");
    command.env("XDG_CONFIG_HOME", lab.join("config")).env("XDG_CACHE_HOME", lab.join("cache"));
    command.args(args).output().unwrap()
}

#[test]
fn a_place_works_wherever_a_path_does() {
    let lab = tempfile::tempdir().unwrap();
    let lab = lab.path();
    fs::create_dir(lab.join("src")).unwrap();
    fs::write(lab.join("src/file"), "x").unwrap();
    fs::write(lab.join("src/file.o"), "x").unwrap();
    let ssh = format!("--rsh={}", support::fakessh().display());
    let program = format!("--rsync-path={}", support::xs_rs().display());
    let there = format!("host:{}", lab.join("there").display());
    let added = xs(lab, &["place", "add", "away", &there, "--exclude=*.o", &ssh, &program]);
    assert!(added.status.success(), "{added:?}");
    assert!(xs(lab, &["place", "add", "here", "here"]).status.success());

    let output = xs(lab, &["-a", "src/", "away:sub/"]);
    assert!(output.status.success(), "{output:?}");
    assert!(lab.join("there/sub/file").exists() && !lab.join("there/sub/file.o").exists());
    // A path given as relative stays where it was, also for a run that xs starts itself.
    let output = xs(lab, &["-a", "--reconnect", "src/", "away:again"]);
    assert!(output.status.success() && lab.join("there/again/file").exists(), "{output:?}");
    let output = xs(lab, &["diff", "src", "away:sub"]);
    assert!(output.status.success(), "{output:?}");
    let output = xs(lab, &["mv", "src/file", "here:"]);
    assert!(output.status.success() && lab.join("here").exists() && !lab.join("src/file").exists(), "{output:?}");

    let list = String::from_utf8(xs(lab, &["place", "list"]).stdout).unwrap();
    assert!(list.lines().count() == 2 && list.starts_with(&format!("away:  {there} ")), "{list}");
    assert!(xs(lab, &["place", "remove", "away"]).status.success());
    assert_eq!(xs(lab, &["place", "remove", "away"]).status.code(), Some(1));
    for wrong in [
        &["place"][..],
        &["place", "add", "a/b", "x:"],
        &["place", "add", "x", "y:", "--no-such"],
        &["place", "add", "x", "y:", "z"],
    ] {
        assert_eq!(xs(lab, wrong).status.code(), Some(1), "{wrong:?}");
    }
    assert_eq!(fs::read_to_string(lab.join("config/xsync/places")).unwrap().lines().count(), 2);
}
