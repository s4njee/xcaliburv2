//! `--trash`, `xs trash` and `xs undo` (UX-U7, UX-U17).

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

mod support;

struct Place {
    root: tempfile::TempDir,
}

/// What a tree holds, without its trash: each path's type, mode, time and contents.
type Tree = BTreeMap<PathBuf, (u32, i64, Vec<u8>)>;

fn tree(root: &Path) -> Tree {
    fn into(dir: &Path, root: &Path, found: &mut Tree) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().unwrap() == ".xs-trash" {
                continue;
            }
            let meta = path.symlink_metadata().unwrap();
            let contents = if meta.is_symlink() {
                fs::read_link(&path).unwrap().into_os_string().into_encoded_bytes()
            } else if meta.is_file() {
                fs::read(&path).unwrap()
            } else {
                Vec::new()
            };
            // A link's own time is not put back.
            let mtime = if meta.is_symlink() { 0 } else { meta.mtime() };
            found.insert(path.strip_prefix(root).unwrap().into(), (meta.mode(), mtime, contents));
            if meta.is_dir() {
                into(&path, root, found);
            }
        }
    }
    let mut found = Tree::new();
    let meta = root.metadata().unwrap();
    found.insert(PathBuf::new(), (meta.mode(), meta.mtime(), Vec::new()));
    into(root, root, &mut found);
    found
}

impl Place {
    /// `src` and a `dst` that differ in every way a copy can change something.
    fn new() -> Self {
        let place = Place { root: tempfile::tempdir().unwrap() };
        for folder in ["src/d/e", "src/new/deep", "src/empty", "dst/d/e", "dst/old/deep"] {
            fs::create_dir_all(place.path(folder)).unwrap();
        }
        let files = [
            ("src/a", "new a"),
            ("src/d/b", "new b, longer"),
            ("src/new/deep/n", "n"),
            ("src/file-now", "a file"),
            ("src/hard", "hard"),
            ("src/mode", "mode"),
            ("dst/a", "old a!"),
            ("dst/d/b", "old b"),
            ("dst/old/deep/g", "gone"),
            ("dst/gone", "gone too"),
            ("dst/new", "a file where a folder comes"),
            ("dst/mode", "mode"),
        ];
        for (name, text) in files {
            fs::write(place.path(name), text).unwrap();
        }
        fs::hard_link(place.path("src/hard"), place.path("src/hard2")).unwrap();
        fs::create_dir(place.path("dst/file-now")).unwrap();
        symlink("a", place.path("src/link")).unwrap();
        symlink("elsewhere", place.path("dst/link")).unwrap();
        fs::set_permissions(place.path("dst/mode"), fs::Permissions::from_mode(0o600)).unwrap();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        for name in ["src/mode", "dst/mode", "dst/d/e", "dst/d", "dst/old/deep", "dst/old", "dst"] {
            fs::File::open(place.path(name)).unwrap().set_modified(old).unwrap();
        }
        place
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in("UTC0", args)
    }

    /// In a time zone, as `TZ` has it.
    fn run_in(&self, zone: &str, args: &[&str]) -> Output {
        let mut command = Command::new(support::xs_rs());
        command.env("TZ", zone);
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

    fn runs(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.path("dst/.xs-trash"))
            .map(|entries| entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect())
            .unwrap_or_default();
        names.sort();
        names
    }
}

/// `src` and `dst` for a local copy, a push and a pull.
fn ways(place: &Place) -> [(String, String); 3] {
    let far = |name: &str| format!("host:{}/", place.path(name).display());
    [("src/".into(), "dst/".into()), ("src/".into(), far("dst")), (far("src"), "dst/".into())]
}

#[test]
fn undo_takes_back_everything_a_mirror_did() {
    for way in 0..3 {
        let place = Place::new();
        let (from, to) = &ways(&place)[way];
        let before = tree(&place.path("dst"));
        place.code(0, &["-aH", "--delete", "--trash", from, to]);
        let after = tree(&place.path("dst"));
        assert_eq!(after.keys().collect::<Vec<_>>(), tree(&place.path("src")).keys().collect::<Vec<_>>(), "way {way}");
        let run = place.runs().remove(0);
        assert_eq!(fs::read(place.path("dst/.xs-trash").join(&run).join("files/old/deep/g")).unwrap(), b"gone");
        assert!(place.code(0, &["trash", "list", to]).contains("keeps 6 files"), "{}", place.code(0, &["trash", "list", to]));

        // -n changes nothing.
        let said = place.code(0, &["undo", "-n", to]);
        assert!(said.contains("would undo the copy of") && said.contains("take away  new/deep/n"), "{said}");
        assert_eq!(tree(&place.path("dst")), after);
        assert_eq!(place.runs().len(), 1);

        place.code(0, &["undo", to]);
        assert_eq!(tree(&place.path("dst")), before, "way {way}");
        // What the undo took away is in the trash in turn.
        let kept = place.runs();
        assert_eq!(kept.len(), 1);
        assert_ne!(kept[0], run);
        assert!(place.code(0, &["trash", "list", to, &kept[0]]).contains("new/deep/n"));
        assert!(place.code(11, &["undo", to]).contains("no copy left to undo"));
    }
}

#[test]
fn undo_again_takes_back_the_copy_before() {
    let place = Place::new();
    let first = tree(&place.path("dst"));
    place.code(0, &["-aH", "--delete", "--trash", "src/", "dst/"]);
    let second = tree(&place.path("dst"));
    fs::write(place.path("src/a"), "a third a").unwrap();
    fs::remove_file(place.path("src/d/b")).unwrap();
    fs::write(place.path("src/later"), "later").unwrap();
    place.code(0, &["-aH", "--delete", "--trash", "src/", "dst/"]);
    place.code(0, &["undo", "dst"]);
    assert_eq!(tree(&place.path("dst")), second);
    place.code(0, &["undo", "dst"]);
    assert_eq!(tree(&place.path("dst")), first);
}

#[test]
fn what_changed_since_is_left_unless_forced() {
    let place = Place::new();
    place.code(0, &["-aH", "--trash", "src/", "dst/"]);
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(place.path("dst/a"), "mine now").unwrap();
    fs::write(place.path("dst/new/deep/mine"), "mine too").unwrap();
    let said = place.code(23, &["undo", "dst"]);
    assert!(said.contains("a: changed since") && said.contains("--force"), "{said}");
    assert_eq!(fs::read(place.path("dst/a")).unwrap(), b"mine now");
    assert_eq!(fs::read(place.path("dst/new/deep/mine")).unwrap(), b"mine too");
    assert_eq!(fs::read(place.path("dst/d/b")).unwrap(), b"old b");
    // The rest of the run is still there, and what was put back is not taken away again.
    let said = place.code(23, &["undo", "--force", "dst"]);
    assert!(said.contains("new/deep: it holds something newer"), "{said}");
    assert_eq!(fs::read(place.path("dst/a")).unwrap(), b"old a!");
    assert_eq!(fs::read(place.path("dst/d/b")).unwrap(), b"old b");
    let mine = place
        .runs()
        .iter()
        .any(|run| fs::read(place.path("dst/.xs-trash").join(run).join("files/a")).is_ok_and(|text| text == b"mine now"));
    assert!(mine, "what --force took back is kept");
}

#[test]
fn restore_puts_back_one_file_or_all() {
    let place = Place::new();
    place.code(0, &["-a", "--delete", "--trash", "src/", "dst/"]);
    let run = place.runs().remove(0);
    let said = place.code(0, &["trash", "restore", "dst", &run[..12], "old", "a"]);
    assert!(said.contains("restored 2"), "{said}");
    assert_eq!(fs::read(place.path("dst/old/deep/g")).unwrap(), b"gone");
    assert_eq!(place.path("dst/old").metadata().unwrap().mtime(), 1_600_000_000);
    assert_eq!(fs::read(place.path("dst/a")).unwrap(), b"old a!");
    assert_eq!(fs::read(place.path("dst/d/b")).unwrap(), b"new b, longer");
    assert!(place.code(11, &["trash", "restore", "dst", &run, "nothing"]).contains("does not keep nothing"));
    assert!(place.code(11, &["trash", "restore", "dst", "1999"]).contains("is not a run"));
    assert_ne!(place.code(11, &["trash", "restore", "dst", &run, "../src/a"]), "");
    // A restore can be undone.
    place.code(0, &["undo", "dst"]);
    assert_eq!(fs::read(place.path("dst/a")).unwrap(), b"new a");
    assert!(!place.path("dst/old").exists());
    // And then the copy itself, with the files that had been restored.
    place.code(0, &["undo", "dst"]);
    assert_eq!(fs::read(place.path("dst/a")).unwrap(), b"old a!");
    assert_eq!(fs::read(place.path("dst/old/deep/g")).unwrap(), b"gone");
}

#[test]
fn a_whole_restore_and_then_the_copy_are_undone() {
    let place = Place::new();
    place.code(0, &["-a", "--delete", "--trash", "src/", "dst/"]);
    let run = place.runs().remove(0);
    // Two of its files became folders, or the other way round, and are left.
    place.code(23, &["trash", "restore", "dst", &run]);
    // Changed since it was restored: it is kept, but is not what the copy had replaced.
    // Later than the restore, where the clock of file times moves every few milliseconds.
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(place.path("dst/a"), "mine").unwrap();
    place.code(23, &["undo", "dst"]);
    assert_eq!(fs::read(place.path("dst/a")).unwrap(), b"mine");
    place.code(0, &["undo", "--force", "dst"]);
    assert_eq!(fs::read(place.path("dst/a")).unwrap(), b"new a");
    let said = place.code(0, &["undo", "dst"]);
    assert!(said.contains("undid"), "{said}");
    assert_eq!(fs::read(place.path("dst/old/deep/g")).unwrap(), b"gone");
}

/// Runs are named in local time, which goes back in autumn and on the way west.
#[test]
fn the_last_run_is_undone_when_the_clock_went_back() {
    let place = Place::new();
    place.code(0, &["-a", "--trash", "src/", "dst/"]);
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(place.path("src/a"), "newest a").unwrap();
    let output = place.run_in("XXX5", &["-a", "--trash", "src/", "dst/"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let names = place.runs();
    assert_eq!(names.len(), 2);
    let listed = place.code(0, &["trash", "list", "dst"]);
    assert!(listed.find(&names[1]).unwrap() < listed.find(&names[0]).unwrap(), "oldest first: {listed}");
    let said = place.code(0, &["undo", "dst"]);
    assert!(said.contains(&format!("undid the copy of {}", names[0])), "{said}");
    assert_eq!(fs::read(place.path("dst/a")).unwrap(), b"new a");
    assert!(place.path("dst/new/deep/n").exists());
}

#[test]
fn delete_leaves_the_trash_and_nothing_makes_an_empty_run() {
    let place = Place::new();
    place.code(0, &["-aH", "--delete", "--trash", "src/", "dst/"]);
    let runs = place.runs();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    place.code(0, &["-aH", "--delete", "--trash", "src/", "dst/"]);
    assert_eq!(place.runs(), runs, "a run with nothing to do leaves nothing");
    // With or without --trash, and in the counts of what would go.
    let said = place.code(0, &["-aHi", "--delete", "--max-delete=0%", "src/", "dst/"]);
    assert_eq!(said, "");
    assert_eq!(place.runs(), runs);
    // The source's own is not copied into another destination's place.
    fs::create_dir_all(place.path("src/.xs-trash/theirs")).unwrap();
    let said = place.code(0, &["-aH", "--delete", "src/", "dst/"]);
    assert!(said.contains("leaving out the source's trash folder"), "{said}");
    assert_eq!(place.runs(), runs);
    // One deeper down stays too.
    fs::create_dir_all(place.path("up/src")).unwrap();
    fs::rename(place.path("dst"), place.path("up/dst")).unwrap();
    fs::rename(place.path("up/src"), place.path("up/dst/empty/.xs-trash")).unwrap();
    place.code(0, &["-aH", "--delete", "src/", "up/dst/"]);
    assert!(place.path("up/dst/empty/.xs-trash").is_dir());
}

#[test]
fn empty_shows_first_and_deletes_only_what_is_old() {
    let place = Place::new();
    place.code(0, &["-a", "--delete", "--trash", "src/", "dst/"]);
    assert!(place.code(0, &["trash", "empty", "--older-than=1h", "--yes", "dst"]).contains("deleted 0 of 1 run"));
    assert!(place.code(0, &["trash", "empty", "dst"]).contains("nothing was deleted"));
    assert_eq!(place.runs().len(), 1);
    assert!(place.code(0, &["trash", "empty", "--yes", "dst"]).contains("deleted 1 of 1 run"));
    assert!(!place.path("dst/.xs-trash").exists());
    assert!(place.code(11, &["trash", "list", "dst"]).contains("has no trash"));
}

#[test]
fn a_single_file_and_a_dry_run() {
    let place = Place::new();
    place.code(0, &["-a", "-n", "--delete", "--trash", "src/", "dst/"]);
    assert_eq!(place.runs().len(), 0);
    place.code(0, &["-a", "--trash", "src/a", "dst/a"]);
    assert_eq!(fs::read(place.path("dst/a")).unwrap(), b"new a");
    place.code(0, &["-a", "--trash", "src/a", "dst/renamed"]);
    place.code(0, &["undo", "dst"]);
    assert!(!place.path("dst/renamed").exists());
    place.code(0, &["undo", "dst"]);
    assert_eq!(fs::read(place.path("dst/a")).unwrap(), b"old a!");
}

#[test]
fn links_out_of_the_destination_are_not_followed() {
    let place = Place::new();
    place.code(0, &["-a", "--delete", "--trash", "src/", "dst/"]);
    fs::create_dir(place.path("outside")).unwrap();
    fs::rename(place.path("dst/d"), place.path("moved")).unwrap();
    symlink(place.path("outside"), place.path("dst/d")).unwrap();
    let said = place.code(23, &["undo", "--force", "dst"]);
    assert!(said.contains("no longer a folder"), "{said}");
    assert_eq!(fs::read_dir(place.path("outside")).unwrap().count(), 0);
}

#[test]
fn what_trash_cannot_go_with_is_refused() {
    let place = Place::new();
    for (args, text) in [
        (&["--trash", "-b"][..], "--backup-dir"),
        (&["--trash", "--inplace"], "--inplace"),
        (&["--trash", "--append"], "--append"),
        (&["--trash", "--write-devices"], "--write-devices"),
    ] {
        let said = place.code(1, &[args, &["src/", "dst/"]].concat());
        assert!(said.contains(text), "{said}");
    }
    assert!(place.code(1, &["trash", "src", "dst"]).contains("./trash"));
    // Not a command when it is not the first word.
    fs::write(place.path("trash"), "t").unwrap();
    place.code(0, &["-a", "trash", "dst/"]);
    assert_eq!(fs::read(place.path("dst/trash")).unwrap(), b"t");
}

#[test]
fn an_interrupted_file_does_not_take_the_place_of_the_old_one() {
    // -P would leave the start of the new file under its name.
    let place = Place::new();
    place.code(0, &["-aP", "--trash", "src/", "dst/"]);
    let run = place.runs().remove(0);
    assert_eq!(fs::read(place.path("dst/.xs-trash").join(run).join("files/a")).unwrap(), b"old a!");
}
