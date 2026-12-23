//! `--dest-index` (transfer/receiver/index.rs): the receiver lists a directory from its index
//! of the destination while the directory's identity (inode and change time) is unchanged.
//!
//! What proves a run used the index: a destination file changed in place, under its own
//! name, does not change its directory's identity. A run that trusts the index leaves it
//! alone; a run that reads the directory sees it and fixes it. (That is also the rule the
//! option documents: nothing else may change files in the destination in place.)

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

struct Lab {
    root: PathBuf,
    src: PathBuf,
    dst: PathBuf,
    cache: PathBuf,
}

#[derive(Clone, Copy)]
enum Way {
    Local,
    Push,
    Pull,
}

impl Lab {
    fn new(tag: &str) -> Lab {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("xs-dest-index-{tag}-{}-{nanos}", std::process::id()));
        let lab = Lab { src: root.join("src"), dst: root.join("dst"), cache: root.join("cache"), root };
        fs::create_dir_all(&lab.src).unwrap();
        for (path, text) in [("a/one", "one"), ("a/two", "two"), ("b/c/three", "three"), ("keep/x", "x"), ("top", "top")] {
            lab.write(path, text);
        }
        lab
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.src.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_way(Way::Local, args)
    }

    fn run_way(&self, way: Way, args: &[&str]) -> Output {
        self.run_into(way, args, &self.dst)
    }

    fn run_into(&self, way: Way, args: &[&str], dst: &Path) -> Output {
        let mut command = Command::new(xs_rs());
        command.args(args).env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").env("XDG_CACHE_HOME", &self.cache);
        let (src, dst) = (format!("{}/", self.src.display()), format!("{}/", dst.display()));
        match way {
            Way::Local => {
                command.arg(src).arg(dst);
            }
            Way::Push | Way::Pull => {
                command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", xs_rs().display()));
                if matches!(way, Way::Push) {
                    command.arg(src).arg(format!("fake:{dst}"));
                } else {
                    command.arg(format!("fake:{src}")).arg(dst);
                }
            }
        }
        command.output().unwrap()
    }

    /// The index files kept for any destination.
    fn indexes(&self) -> Vec<PathBuf> {
        let Ok(items) = fs::read_dir(self.cache.join("xs-rs/dest")) else { return Vec::new() };
        items.flatten().map(|item| item.path()).filter(|path| path.extension().is_some_and(|ext| ext == "index")).collect()
    }

    /// Change a destination file under its own name: its directory does not notice.
    fn change_in_place(&self, rel: &str) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new().append(true).open(self.dst.join(rel)).unwrap();
        file.write_all(b" changed in place").unwrap();
    }

    fn same(&self, rel: &str) -> bool {
        fs::read(self.src.join(rel)).ok() == fs::read(self.dst.join(rel)).ok()
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = Command::new("chmod").arg("-R").arg("u+rwX").arg(&self.root).status();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn text(output: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

fn ok(output: &Output) {
    assert_eq!(output.status.code(), Some(0), "{}", text(output));
}

/// The itemized lines of a run (`-i`), without the summary.
fn items(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| {
            line.len() > 12 && line.as_bytes()[11] == b' ' && !line.starts_with("sent ") && !line.starts_with("total ")
        })
        .map(str::to_string)
        .collect()
}

#[test]
fn a_second_run_lists_unchanged_directories_from_the_index() {
    for way in [Way::Local, Way::Push, Way::Pull] {
        let lab = Lab::new("second");
        ok(&lab.run_way(way, &["-a", "--delete", "--dest-index"]));
        assert_eq!(lab.indexes().len(), 1, "a clean run keeps an index");
        lab.change_in_place("keep/x");
        ok(&lab.run_way(way, &["-a", "--delete", "--dest-index"]));
        assert!(!lab.same("keep/x"), "the index stands for keep/, so its changed file is not looked at");
        assert_eq!(lab.indexes().len(), 1);
        // Without the index the directory is read, and the file put right.
        ok(&lab.run_way(way, &["-a", "--delete"]));
        assert!(lab.same("keep/x"));
        assert!(lab.indexes().is_empty(), "a run without --dest-index takes the index away");
    }
}

/// XS-N6: a read-only directory is opened up to work in by its own pass, after its index
/// is checked, so an unchanged run reports nothing, the directories keep their modes, and
/// the index stands for them.
#[test]
fn read_only_directories_are_unchanged_on_a_second_run() {
    for way in [Way::Local, Way::Push, Way::Pull] {
        let lab = Lab::new("read-only");
        for (dir, mode) in [("b/c", 0o555), ("b", 0o500), ("a", 0o555)] {
            fs::set_permissions(lab.src.join(dir), fs::Permissions::from_mode(mode)).unwrap();
        }
        ok(&lab.run_way(way, &["-a", "--dest-index"]));
        for _ in 0..2 {
            let again = lab.run_way(way, &["-ai", "--dest-index"]);
            ok(&again);
            assert_eq!(items(&again), Vec::<String>::new(), "{}", text(&again));
        }
        for (dir, mode) in [("b/c", 0o555), ("b", 0o500), ("a", 0o555)] {
            assert_eq!(fs::metadata(lab.dst.join(dir)).unwrap().permissions().mode() & 0o7777, mode, "{dir}");
        }
        // Their parents leave them alone, so the index stands for them too.
        lab.change_in_place("b/c/three");
        ok(&lab.run_way(way, &["-a", "--dest-index"]));
        assert!(!lab.same("b/c/three"), "the index stands for read-only b/c");
        // And a file that changed is still written into one.
        fs::set_permissions(lab.src.join("a"), fs::Permissions::from_mode(0o755)).unwrap();
        lab.write("a/one", "one, changed and longer");
        fs::set_permissions(lab.src.join("a"), fs::Permissions::from_mode(0o555)).unwrap();
        ok(&lab.run_way(way, &["-a", "--dest-index"]));
        assert!(lab.same("a/one"));
        assert_eq!(fs::metadata(lab.dst.join("a")).unwrap().permissions().mode() & 0o7777, 0o555);
        let again = lab.run_way(way, &["-ai", "--dest-index"]);
        assert_eq!(items(&again), Vec::<String>::new(), "{}", text(&again));
    }
}

#[test]
fn what_a_run_changes_is_in_the_next_index() {
    let lab = Lab::new("changes");
    let args = ["-a", "--delete", "--dest-index", "-i"];
    ok(&lab.run(&args));
    lab.write("a/one", "one, longer now");
    lab.write("a/new", "new");
    fs::remove_file(lab.src.join("a/two")).unwrap();
    lab.write("n/m/deep", "a new tree");
    fs::set_permissions(lab.src.join("keep/x"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(lab.src.join("b/c"), fs::Permissions::from_mode(0o700)).unwrap();
    let second = lab.run(&args);
    ok(&second);
    assert!(!items(&second).is_empty(), "{}", text(&second));
    for rel in ["a/one", "a/new", "n/m/deep", "keep/x", "top", "b/c/three"] {
        assert!(lab.same(rel), "{rel} differs");
    }
    assert!(!lab.dst.join("a/two").exists());
    assert_eq!(fs::metadata(lab.dst.join("keep/x")).unwrap().permissions().mode() & 0o777, 0o600);
    // The index now says what the destination holds, keep/x's new mode included: the next
    // run trusts it for keep/ (so misses a change made there in place) and finds nothing
    // to do, not even keep/x's mode.
    lab.change_in_place("keep/x");
    let third = lab.run(&args);
    ok(&third);
    assert!(items(&third).is_empty(), "{}", text(&third));
    assert!(!lab.same("keep/x"), "keep/ was listed from the index");
    // A full look finds only what was changed behind the index's back.
    let full = lab.run(&["-a", "--delete", "-i"]);
    ok(&full);
    let found = items(&full);
    assert!(found.len() == 1 && found[0].ends_with(" keep/x"), "{}", text(&full));
}

#[test]
fn a_run_into_a_directory_above_or_below_takes_the_index_away() {
    let lab = Lab::new("nearby");
    for target in [lab.dst.join("keep"), lab.root.clone()] {
        ok(&lab.run(&["-a", "--delete", "--dest-index"]));
        assert_eq!(lab.indexes().len(), 1);
        let other = lab.root.join("other");
        fs::create_dir_all(&other).unwrap();
        let output = Command::new(xs_rs())
            .args(["-a", &format!("{}/", other.display()), &format!("{}/", target.display())])
            .env("XSYNC_CONFIG", "")
            .env("XSYNC_FALLBACK", "0")
            .env("XDG_CACHE_HOME", &lab.cache)
            .output()
            .unwrap();
        ok(&output);
        assert!(lab.indexes().is_empty(), "a run into {} takes the index away", target.display());
    }
}

#[test]
fn a_failed_or_dry_run_writes_no_index() {
    let lab = Lab::new("failed");
    ok(&lab.run(&["-a", "--delete", "--dest-index"]));
    let index = lab.indexes().pop().unwrap();
    let before = fs::read(&index).unwrap();
    lab.write("a/new", "new");
    ok(&lab.run(&["-a", "--delete", "--dest-index", "-n"]));
    assert_eq!(fs::read(&index).unwrap(), before, "a dry run reads the index and leaves it");
    if Command::new("id").arg("-u").output().is_ok_and(|o| o.stdout.starts_with(b"0\n")) {
        return;
    }
    lab.write("a/locked", "cannot be read");
    fs::set_permissions(lab.src.join("a/locked"), fs::Permissions::from_mode(0o000)).unwrap();
    lab.change_in_place("keep/x");
    let output = lab.run(&["-a", "--delete", "--dest-index"]);
    assert_eq!(output.status.code(), Some(23), "{}", text(&output));
    assert!(lab.indexes().is_empty());
    fs::set_permissions(lab.src.join("a/locked"), fs::Permissions::from_mode(0o644)).unwrap();
    ok(&lab.run(&["-a", "--delete", "--dest-index"]));
    assert!(lab.same("keep/x"), "after a failure the next run reads everything");
}

#[test]
fn dest_index_refuses_access_times() {
    let lab = Lab::new("atimes");
    let output = lab.run(&["-a", "-U", "--dest-index"]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(text(&output).contains("-U"), "{}", text(&output));
}
