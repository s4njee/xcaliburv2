//! `--plan=FILE` and `--apply=FILE`: a copy that is looked at first (FEAT-F18).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

mod support;

struct Place {
    root: tempfile::TempDir,
}

impl Place {
    /// A source and a destination that differ in every way a plan can list.
    fn new() -> Self {
        let place = Place { root: tempfile::tempdir().unwrap() };
        for (path, text) in [
            ("source/new", "new"),
            ("source/changed", "after!"),
            ("source/same", "same"),
            ("source/odd \n\\#101 \u{e9} // -> x", "odd"),
            ("dest/changed", "before"),
            ("dest/old/one two", "gone"),
            ("dest/extra", "extra"),
        ] {
            let path = place.path(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let time = std::time::SystemTime::now() - std::time::Duration::from_secs(1000);
        fs::File::options().write(true).open(place.path("dest/changed")).unwrap().set_modified(time).unwrap();
        fs::copy(place.path("source/same"), place.path("dest/same")).unwrap();
        let time = fs::metadata(place.path("source/same")).unwrap().modified().unwrap();
        fs::File::options().write(true).open(place.path("dest/same")).unwrap().set_modified(time).unwrap();
        place
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn run_in(&self, dir: &Path, args: &[&str]) -> Output {
        let mut command = Command::new(support::xs_rs());
        command.args(args).current_dir(dir).env("XSYNC_CONFIG", "").env("XSYNC_RSH", support::fakessh());
        command.env("XSYNC_REMOTE_PATH", support::xs_rs()).env("PATH", "/usr/bin:/bin").env("HOME", self.root.path());
        command.stdin(Stdio::null()).output().unwrap()
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(self.root.path(), args)
    }

    fn plan(&self, args: &[&str]) -> String {
        let output = self.run(&[&["--plan=p"], args].concat());
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Everything under `dest`, names and contents.
    fn dest(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(dir: &Path, found: &mut Vec<(PathBuf, Vec<u8>)>) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                if entry.path().is_dir() {
                    found.push((entry.path(), Vec::new()));
                    walk(&entry.path(), found);
                } else {
                    found.push((entry.path(), fs::read(entry.path()).unwrap()));
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.path("dest"), &mut found);
        found.sort();
        found
    }

    fn assert_same_trees(&self) {
        let status = Command::new("diff").arg("-r").arg(self.path("source")).arg(self.path("dest")).status().unwrap();
        assert!(status.success());
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Here, pushed over ssh and pulled over ssh.
const WAYS: [[&str; 2]; 3] = [["source/", "dest"], ["source/", "host:dest"], ["host:source/", "dest/"]];

#[test]
fn a_plan_changes_nothing_and_applying_it_does_what_it_says() {
    for [from, to] in WAYS {
        let place = Place::new();
        let before = place.dest();
        let shown = place.plan(&["-a", "--delete", from, to]);
        assert_eq!(place.dest(), before);
        for line in ["*deleting   extra", "*deleting   old/one two", "f+++++++++ new"] {
            assert!(shown.contains(line), "{from} {to}: {line} is not in {shown}");
        }
        assert!(shown.contains(" changed\n") && !shown.contains(" same\n"), "{shown}");
        assert_eq!(fs::metadata(place.path("p")).unwrap().permissions().mode() & 0o777, 0o600);
        // From anywhere: the plan knows which folder its paths are in.
        let elsewhere = tempfile::tempdir().unwrap();
        let output = place.run_in(elsewhere.path(), &["--apply", place.path("p").to_str().unwrap()]);
        assert!(output.status.success(), "{from} {to}: {output:?}");
        place.assert_same_trees();
        // Done once, it is done.
        let after = place.dest();
        let output = place.run(&["--apply=p"]);
        assert_eq!(output.status.code(), Some(25), "{output:?}");
        assert_eq!(place.dest(), after);
    }
}

#[test]
fn a_change_on_either_side_stops_it() {
    type Change = (&'static str, fn(&Place), &'static str);
    let changes: [Change; 7] = [
        ("a new source file", |place| fs::write(place.path("source/later"), "x").unwrap(), "later"),
        ("a source file changed again", |place| fs::write(place.path("source/new"), "longer").unwrap(), "new"),
        ("a source file gone", |place| fs::remove_file(place.path("source/new")).unwrap(), "new"),
        ("a new file that would be deleted", |place| fs::write(place.path("dest/old/work"), "x").unwrap(), "old/work"),
        ("work in a file that would be deleted", |place| fs::write(place.path("dest/extra"), "more work").unwrap(), "extra"),
        (
            "work in a file that would be replaced",
            |place| fs::write(place.path("dest/changed"), "my own work").unwrap(),
            "changed",
        ),
        ("a file there that was to be new", |place| fs::write(place.path("dest/new"), "mine").unwrap(), "new"),
    ];
    for (index, (what, change, named)) in changes.into_iter().enumerate() {
        let place = Place::new();
        let [from, to] = WAYS[index % WAYS.len()];
        place.plan(&["-a", "--delete", from, to]);
        change(&place);
        let before = place.dest();
        let output = place.run(&["--apply=p"]);
        assert_eq!(output.status.code(), Some(25), "{what}: {output:?}");
        assert!(stderr(&output).contains(named) && stderr(&output).contains("nothing was done"), "{what}: {output:?}");
        assert_eq!(place.dest(), before, "{what}");
    }
}

#[test]
fn what_the_plan_does_not_touch_may_change() {
    let place = Place::new();
    place.plan(&["-a", "source/", "dest"]);
    fs::write(place.path("dest/extra"), "not in the plan").unwrap();
    fs::write(place.path("dest/another"), "nor this").unwrap();
    let output = place.run(&["--apply=p"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(place.path("dest/extra")).unwrap(), b"not in the plan");
    assert_eq!(fs::read(place.path("dest/changed")).unwrap(), b"after!");
}

#[test]
fn one_file_to_another_name_and_mirror_work() {
    let place = Place::new();
    place.plan(&["-a", "source/changed", "dest/extra"]);
    let time = fs::metadata(place.path("p")).unwrap().modified().unwrap();
    fs::write(place.path("dest/extra"), "changed since").unwrap();
    assert_eq!(place.run(&["--apply=p"]).status.code(), Some(25));
    // The same name again replaces an older plan.
    place.plan(&["-a", "source/changed", "dest/extra"]);
    assert!(fs::metadata(place.path("p")).unwrap().modified().unwrap() > time);
    assert!(place.run(&["--apply=p"]).status.success());
    assert_eq!(fs::read(place.path("dest/extra")).unwrap(), b"after!");

    let output = place.run(&["mirror", "--plan=m", "--max-delete=90%", "source/", "dest"]);
    assert!(output.status.success(), "{output:?}");
    let output = place.run(&["--apply=m"]);
    assert!(output.status.success(), "{output:?}");
    place.assert_same_trees();
}

#[test]
fn nothing_is_written_over_and_uses_that_cannot_work_are_refused() {
    let place = Place::new();
    fs::write(place.path("notes"), "important").unwrap();
    fs::write(place.path("cut"), "xs plan 1\nin /tmp\narg -a\n").unwrap();
    let before = place.dest();
    for (args, why) in [
        (&["--plan=notes", "-a", "source/", "dest"][..], "is not a plan"),
        (&["--plan=source", "-a", "source/", "dest"], "is a folder"),
        (&["--plan=source/x", "-a", "source/", "dest"], "part of the copy"),
        (&["--plan=dest/x", "-a", "--delete", "source/", "dest"], "part of the copy"),
        (&["--plan=x", "-a", "source/"], "needs a copy"),
        (&["--plan=x", "-a", "--watch", "source/", "dest"], "--watch"),
        (&["--plan=x", "-aq", "source/", "dest"], "-q"),
        (&["--plan=x", "-a", "--files-from=-", "source/", "dest"], "stdin"),
        (&["--plan=x", "-a", "source/", "s3://bucket/dest"], "over ssh"),
        (&["--plan=x", "--apply=y"], "do not go together"),
        (&["--plan=x", "-a", "nowhere/", "dest"], "no plan"),
        (&["--apply=x", "-a"], "takes nothing else"),
        (&["--apply=x"], "No such file"),
        (&["--apply=notes"], "not a plan"),
        (&["--apply=cut"], "not whole"),
        (&["backup", "--plan=x", "source/", "dest"], "backup does not work with --plan"),
    ] {
        let output = place.run(args);
        assert!(!output.status.success() && stderr(&output).contains(why), "{args:?}: {output:?}");
    }
    assert_eq!(fs::read(place.path("notes")).unwrap(), b"important");
    assert!(!place.path("x").exists());
    assert_eq!(place.dest(), before);
}
