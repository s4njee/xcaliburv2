//! `xs mv` (UX-U8): a source goes only after its copy is compared and on the disk.

use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

mod support;

struct Place {
    root: tempfile::TempDir,
}

const OLD: u64 = 1_600_000_000;

impl Place {
    /// `src/tree` with files, folders and links, and an empty `dst`.
    fn new() -> Self {
        let place = Place { root: tempfile::tempdir().unwrap() };
        fs::create_dir_all(place.path("src/tree/deep/er")).unwrap();
        fs::create_dir_all(place.path("src/tree/empty")).unwrap();
        fs::create_dir(place.path("dst")).unwrap();
        place.write("src/tree/a", "a");
        place.write("src/tree/deep/er/b", "b");
        fs::write(place.path("src/tree/big"), vec![7; 300_000]).unwrap();
        fs::hard_link(place.path("src/tree/a"), place.path("src/tree/a2")).unwrap();
        symlink("a", place.path("src/tree/link")).unwrap();
        for name in ["src/tree/a", "src/tree/deep/er", "src/tree/deep", "src/tree/empty", "src/tree"] {
            place.age(name);
        }
        place
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_else(|error| format!("{error}"))
    }

    fn age(&self, name: &str) {
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(OLD);
        fs::File::open(self.path(name)).unwrap().set_modified(old).unwrap();
    }

    fn far(&self, name: &str) -> String {
        format!("host:{}", self.path(name).display())
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(support::xs_rs());
        command.args(args).current_dir(self.root.path()).env("XSYNC_CONFIG", "");
        command.env("XSYNC_RSH", support::fakessh()).env("XSYNC_REMOTE_PATH", support::xs_rs());
        command.env("PATH", "/usr/bin:/bin").env("HOME", self.root.path());
        command.stdin(Stdio::null()).output().unwrap()
    }

    #[track_caller]
    fn code(&self, code: i32, args: &[&str]) -> String {
        let output = self.run(args);
        assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
        String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned()
    }

    #[track_caller]
    fn moved(&self, tree: &str) {
        let file = |name: &str| self.path(tree).join(name);
        assert_eq!(fs::read(file("a")).unwrap(), b"a");
        assert_eq!(fs::read(file("deep/er/b")).unwrap(), b"b");
        assert_eq!(fs::read(file("big")).unwrap().len(), 300_000);
        assert_eq!(fs::read_link(file("link")).unwrap(), PathBuf::from("a"));
        assert_eq!(file("a").metadata().unwrap().ino(), file("a2").metadata().unwrap().ino());
        assert!(file("empty").is_dir());
        for name in ["a", "deep/er", "deep", "empty", ""] {
            assert_eq!(file(name).metadata().unwrap().mtime(), OLD as i64, "{name}");
        }
        assert_eq!(self.marks(tree), 0);
    }

    fn marks(&self, folder: &str) -> usize {
        fs::read_dir(self.path(folder))
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().file_name().to_string_lossy().starts_with(".xs-moving"))
            .count()
    }
}

#[test]
fn on_one_disk_entries_are_renamed() {
    let place = Place::new();
    let inode = place.path("src/tree/big").metadata().unwrap().ino();
    let said = place.code(0, &["mv", "src/tree", "dst"]);
    assert!(said.contains("by renaming"), "{said}");
    place.moved("dst/tree");
    assert_eq!(place.path("dst/tree/big").metadata().unwrap().ino(), inode);
    assert!(!place.path("src/tree").exists());
    // One file to a new name, and several into a new folder.
    place.code(0, &["mv", "dst/tree/a", "dst/tree/renamed"]);
    assert_eq!(place.read("dst/tree/renamed"), "a");
    place.code(0, &["mv", "dst/tree/renamed", "dst/tree/big", "both"]);
    assert!(place.path("both/big").exists() && place.path("both/renamed").exists());
    // Missing folders are made, as for a copy, unless that is turned off.
    place.code(3, &["mv", "--no-mkpath", "both/big", "far/away/big"]);
    let said = place.code(0, &["mv", "both/big", "far/away/big"]);
    assert!(said.contains("created the missing folder far") && said.contains("by renaming"), "{said}");
    assert!(place.path("far/away/big").exists());
}

#[test]
fn a_copy_is_compared_and_the_source_goes() {
    // -c is not among the options that a rename does as well.
    for (from, to) in [("src/tree", "dst"), ("src/tree", "HOST:dst"), ("HOST:src/tree", "dst")] {
        let place = Place::new();
        let named = |name: &str| name.strip_prefix("HOST:").map_or(name.to_string(), |name| place.far(name));
        let said = place.code(0, &["mv", "-c", &named(from), &named(to)]);
        assert!(said.contains("moved to") && !said.contains("renaming"), "{said}");
        place.moved("dst/tree");
        assert!(!place.path("src/tree").exists(), "{from} to {to}");
        assert!(place.path("src").exists());
        assert_eq!(place.marks("dst"), 0);
    }
}

#[test]
fn folders_are_merged_and_conflicts_replaced() {
    for args in [&["mv"][..], &["mv", "-c"], &["mv", "--trash"]] {
        let place = Place::new();
        fs::create_dir_all(place.path("dst/deep/er")).unwrap();
        place.write("dst/deep/er/b", "older b");
        place.write("dst/deep/mine", "mine");
        place.code(0, &[args, &["src/tree/", "dst/"]].concat());
        place.moved("dst");
        assert_eq!(place.read("dst/deep/mine"), "mine");
        // What was in it has gone; the folder named with a slash stays.
        assert_eq!(fs::read_dir(place.path("src/tree")).unwrap().count(), 0, "{args:?}");
        if args.contains(&"--trash") {
            let run = fs::read_dir(place.path("dst/.xs-trash")).unwrap().next().unwrap().unwrap().path();
            assert_eq!(fs::read_to_string(run.join("files/deep/er/b")).unwrap(), "older b");
            assert!(place.code(11, &["undo", "dst"]).contains("may be the only copy"));
            assert_eq!(place.read("dst/a"), "a");
        }
    }
}

#[test]
fn what_differs_stays_in_the_source() {
    for far in [false, true] {
        let place = Place::new();
        // The same size and time: a copy takes it for the same file.
        fs::create_dir(place.path("dst/tree")).unwrap();
        place.write("dst/tree/a", "z");
        place.age("dst/tree/a");
        let dest = if far { place.far("dst") } else { "dst".into() };
        let said = place.code(23, &["mv", "src/tree", &dest]);
        assert!(said.contains("is not the same as its source") && said.contains("still in the source"), "{said}");
        assert_eq!(place.read("src/tree/a"), "a");
        assert_eq!(place.read("dst/tree/a"), "z");
        assert!(!place.path("src/tree/big").exists());
        assert!(!place.path("src/tree/deep").exists());
        // As the message says to: -c copies it.
        place.code(0, &["mv", "-c", "src/tree", &dest]);
        assert_eq!(place.read("dst/tree/a"), "a");
        assert!(!place.path("src/tree").exists());
    }
}

#[test]
fn what_is_left_out_stays() {
    let place = Place::new();
    let said = place.code(0, &["mv", "--exclude=b", "--max-size=100K", "src/tree", "dst"]);
    assert!(said.contains("stayed"), "{said}");
    assert_eq!(place.read("src/tree/deep/er/b"), "b");
    assert!(place.path("src/tree/big").exists());
    assert!(!place.path("src/tree/a").exists() && !place.path("src/tree/empty").exists());
    assert_eq!(place.read("dst/tree/a"), "a");
    // -u and --ignore-existing keep the destination's, and so the source's.
    place.write("dst/tree/big", "other");
    place.code(23, &["mv", "--ignore-existing", "src/tree", "dst"]);
    assert_eq!(place.read("dst/tree/big"), "other");
    assert!(place.path("src/tree/big").exists() && !place.path("src/tree/deep").exists());
}

#[test]
fn a_folder_reached_by_two_names_is_not_emptied() {
    let place = Place::new();
    symlink("src", place.path("alias")).unwrap();
    for (from, to) in [("src/tree".to_string(), place.far("alias")), (place.far("alias/tree"), "src".into())] {
        let said = place.code(23, &["mv", &from, &to]);
        assert!(said.contains("is the destination by another name"), "{said}");
        place.moved("src/tree");
        assert_eq!(place.marks("src"), 0);
    }
    for args in [
        ["mv", "src/tree", "alias"],
        ["mv", "src/tree/", "alias/tree"],
        ["mv", "src", "src/tree"],
        ["mv", "src/tree/a", "src/tree"],
    ] {
        place.code(1, &args);
        assert_eq!(place.read("src/tree/a"), "a");
    }
}

#[test]
fn a_failed_copy_and_a_dry_run_leave_the_source() {
    let place = Place::new();
    place.code(0, &["mv", "-n", "src/tree", "dst"]);
    place.moved("src/tree");
    assert_eq!(fs::read_dir(place.path("dst")).unwrap().count(), 0);
    let said = place.code(23, &["mv", "src/tree", "src/none", "dst"]);
    assert!(said.contains("nothing was moved"), "{said}");
    place.moved("src/tree");
    // A folder that takes no files: nothing in it could be copied.
    fs::create_dir(place.path("dst/tree")).unwrap();
    fs::write(place.path("dst/tree/deep"), "in the way").unwrap();
    fs::set_permissions(place.path("dst/tree"), fs::Permissions::from_mode(0o500)).unwrap();
    let output = place.run(&["mv", "-c", "--no-mkpath", "src/tree/", "no/such/folder"]);
    assert!(!output.status.success());
    place.moved("src/tree");
    fs::set_permissions(place.path("dst/tree"), fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn what_mv_cannot_do_is_refused() {
    let place = Place::new();
    for option in ["--delete", "--remove-source-files", "-L", "-R", "--watch", "--append", "--link-dest=x", "--plan=x"] {
        let said = place.code(1, &["mv", option, "src/tree", "dst"]);
        assert!(said.contains("mv "), "{said}");
    }
    place.code(1, &["mv", "src/tree"]);
    assert!(place.code(1, &["mv", &place.far("src/tree"), &place.far("dst")]).contains("between two others"));
    place.moved("src/tree");
    place.write("mv", "m");
    place.code(0, &["./mv", "dst/"]);
    assert_eq!(place.read("dst/mv"), "m");
}

#[test]
fn a_read_only_folder_keeps_its_mode() {
    let place = Place::new();
    fs::set_permissions(place.path("src/tree/empty"), fs::Permissions::from_mode(0o555)).unwrap();
    place.code(0, &["mv", "-c", "src/tree/", "dst/"]);
    assert_eq!(place.path("dst/empty").metadata().unwrap().mode() & 0o777, 0o555);
    assert_eq!(place.marks("dst/empty"), 0);
    place.moved("dst");
}
