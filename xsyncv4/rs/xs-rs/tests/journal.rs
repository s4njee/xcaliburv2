//! `--journal` (journal.rs) against tests/fake_zfs.py, which stands in for `zfs`: a first
//! run lists everything and leaves a mark, a second lists only what changed, and anything
//! that could leave the destination out of step makes the next run list everything again.
//!
//! What proves a run listed only part of the tree: a file planted straight into the
//! destination, in a directory that did not change, survives `--delete`. A full listing
//! removes it.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs-rs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn fake_zfs() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_zfs.py")
}

struct Lab {
    root: PathBuf,
    src: PathBuf,
    dst: PathBuf,
    state: PathBuf,
}

impl Lab {
    fn new(tag: &str) -> Lab {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("xs-rs-journal-{tag}-{}-{nanos}", std::process::id()));
        let (src, dst) = (root.join("src"), root.join("dst"));
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        let state = root.join("zfs.json");
        let lab = Lab { root, src, dst, state };
        lab.set_state(serde_free_state(&lab.src, &[]));
        for (path, text) in [
            ("a/one", "one"),
            ("a/two", "two"),
            ("b/three", "three"),
            ("c/d/four", "four"),
            ("keep/x", "x"),
            ("keep/deep/y", "y"),
            ("top", "top"),
        ] {
            lab.write(path, text);
        }
        lab
    }

    fn set_state(&self, json: String) {
        fs::write(&self.state, json).unwrap();
    }

    fn deny(&self, commands: &[&str]) {
        let text = fs::read_to_string(&self.state).unwrap();
        let list: Vec<String> = commands.iter().map(|c| format!("\"{c}\"")).collect();
        fs::write(&self.state, text.replacen("\"deny\": []", &format!("\"deny\": [{}]", list.join(", ")), 1)).unwrap();
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.src.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Something only the destination has, in a directory whose source does not change.
    fn plant(&self) -> PathBuf {
        let planted = self.dst.join("keep/deep/planted");
        fs::write(&planted, "not from the source").unwrap();
        planted
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_to(args, &format!("{}/", self.dst.display()))
    }

    fn run_to(&self, args: &[&str], dest: &str) -> Output {
        Command::new(xs_rs())
            .args(args)
            .arg(format!("{}/", self.src.display()))
            .arg(dest)
            .env("XSYNC_CONFIG", "")
            .env("XSYNC_FALLBACK", "0")
            .env("XS_RS_ZFS", fake_zfs())
            .env("FAKE_ZFS_STATE", &self.state)
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .output()
            .unwrap()
    }

    fn push(&self, args: &[&str]) -> Output {
        let mut all: Vec<&str> = vec!["-e"];
        let ssh = fakessh();
        let rsync_path = format!("--rsync-path={}", xs_rs().display());
        all.push(ssh.to_str().unwrap());
        all.push(&rsync_path);
        all.extend_from_slice(args);
        self.run_to(&all, &format!("fake:{}/", self.dst.display()))
    }

    fn snapshots(&self) -> Vec<String> {
        let text = fs::read_to_string(&self.state).unwrap();
        let mut names = Vec::new();
        let mut rest = text.as_str();
        while let Some(at) = rest.find("\"tank/src@") {
            let tail = &rest[at + 1..];
            let end = tail.find('"').unwrap();
            if !names.iter().any(|name: &String| name == &tail[..end]) {
                names.push(tail[..end].to_string());
            }
            rest = &tail[end..];
        }
        names.retain(|name| text.contains(&format!("\"{name}\": {{\"guid\"")));
        names
    }

    fn calls(&self, command: &str) -> usize {
        let text = fs::read_to_string(&self.state).unwrap();
        text.matches(&format!("[\"{command}\"")).count()
    }

    fn mark(&self) -> Option<String> {
        mark_of(&self.dst)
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

/// The fake's starting state: one dataset, `tank/src`, mounted at `src`.
fn serde_free_state(src: &Path, deny: &[&str]) -> String {
    let deny: Vec<String> = deny.iter().map(|c| format!("\"{c}\"")).collect();
    format!(
        "{{\"datasets\": [{{\"name\": \"tank/src\", \"mountpoint\": \"{}\", \"guid\": 7}}], \"snapshots\": {{}}, \"deny\": [{}], \"calls\": []}}",
        src.display(),
        deny.join(", ")
    )
}

fn mark_of(path: &Path) -> Option<String> {
    let output = Command::new("python3")
        .arg("-c")
        .arg("import os,sys\ntry: sys.stdout.write(os.getxattr(sys.argv[1], 'user.xs.journal').decode())\nexcept OSError: sys.exit(1)")
        .arg(path)
        .output()
        .unwrap();
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn text(output: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

fn ok(output: &Output) {
    assert_eq!(output.status.code(), Some(0), "{}", text(output));
}

/// Whether this machine can hold user xattrs where the tests run (tmpfs before 6.6 cannot).
fn xattrs_work() -> bool {
    let lab = Lab::new("probe");
    let status = Command::new("python3")
        .arg("-c")
        .arg("import os,sys; os.setxattr(sys.argv[1], 'user.xs.probe', b'1')")
        .arg(&lab.dst)
        .status()
        .unwrap();
    status.success()
}

/// The changes every incremental test makes between runs.
fn change(lab: &Lab) {
    lab.write("a/one", "one, changed and longer");
    lab.write("b/new", "new");
    fs::remove_file(lab.src.join("c/d/four")).unwrap();
    fs::rename(lab.src.join("a/two"), lab.src.join("b/two-moved")).unwrap();
    lab.write("n/m/inside", "a whole new tree");
    fs::rename(lab.src.join("c"), lab.src.join("e")).unwrap();
}

fn check_changed(lab: &Lab) {
    for rel in ["a/one", "b/new", "b/two-moved", "n/m/inside", "top", "keep/x", "keep/deep/y"] {
        assert!(lab.same(rel), "{rel} differs");
    }
    assert!(!lab.dst.join("a/two").exists());
    assert!(!lab.dst.join("c").exists(), "the renamed directory's old name is gone");
    assert!(lab.dst.join("e/d").is_dir(), "the renamed directory's new name is there");
    assert!(!lab.dst.join("e/d/four").exists());
}

#[test]
fn a_second_run_lists_only_what_changed() {
    if !xattrs_work() {
        return;
    }
    let lab = Lab::new("second");
    let first = lab.run(&["-a", "--delete", "--journal", "-v"]);
    ok(&first);
    assert!(text(&first).contains("no journal mark"), "{}", text(&first));
    assert!(lab.same("keep/deep/y") && lab.same("c/d/four"));
    let mark = lab.mark().expect("a clean journal run leaves a mark");
    assert_eq!(lab.snapshots().len(), 1);
    assert!(mark.contains(&lab.snapshots()[0]), "{mark}");

    change(&lab);
    let planted = lab.plant();
    let second = lab.run(&["-a", "--delete", "--journal", "-v"]);
    ok(&second);
    assert!(text(&second).contains("listing"), "{}", text(&second));
    check_changed(&lab);
    assert!(planted.exists(), "an unchanged directory is not listed, so --delete leaves it alone");
    // The old snapshot went; the new one is the destination's mark.
    let snapshots = lab.snapshots();
    assert_eq!(snapshots.len(), 1, "{snapshots:?}");
    assert!(lab.mark().unwrap().contains(&snapshots[0]));
    assert_ne!(lab.mark().unwrap(), mark);
}

#[test]
fn a_push_keeps_the_mark_on_the_remote_side() {
    if !xattrs_work() {
        return;
    }
    let lab = Lab::new("push");
    ok(&lab.push(&["-a", "--delete", "--journal"]));
    assert!(lab.mark().is_some());
    change(&lab);
    let planted = lab.plant();
    ok(&lab.push(&["-a", "--delete", "--journal"]));
    check_changed(&lab);
    assert!(planted.exists());
    assert_eq!(lab.snapshots().len(), 1);
}

#[test]
fn any_other_run_removes_the_mark() {
    if !xattrs_work() {
        return;
    }
    let lab = Lab::new("other");
    ok(&lab.run(&["-a", "--delete", "--journal"]));
    assert!(lab.mark().is_some());
    // A plain run, even one that changes nothing, takes the mark away.
    ok(&lab.run(&["-a"]));
    assert!(lab.mark().is_none());
    let planted = lab.plant();
    let next = lab.run(&["-a", "--delete", "--journal", "-v"]);
    ok(&next);
    assert!(text(&next).contains("no journal mark"), "{}", text(&next));
    assert!(!planted.exists(), "without a mark the run lists everything");
    // A run into a directory below the destination takes the destination's away too.
    assert!(lab.mark().is_some());
    let other = lab.root.join("other");
    fs::create_dir_all(other.join("x")).unwrap();
    let output = Command::new(xs_rs())
        .args(["-a", &format!("{}/", other.display()), &format!("{}/keep/", lab.dst.display())])
        .env("XSYNC_CONFIG", "")
        .env("XSYNC_FALLBACK", "0")
        .env("XDG_CACHE_HOME", lab.root.join("cache"))
        .output()
        .unwrap();
    ok(&output);
    assert!(lab.mark().is_none());
    // So does a run into a directory above it, which finds the mark through the record the
    // receiver keeps of it.
    ok(&lab.run(&["-a", "--delete", "--journal"]));
    assert!(lab.mark().is_some());
    let output = Command::new(xs_rs())
        .args(["-a", &format!("{}/", other.display()), &format!("{}/", lab.root.display())])
        .env("XSYNC_CONFIG", "")
        .env("XSYNC_FALLBACK", "0")
        .env("XDG_CACHE_HOME", lab.root.join("cache"))
        .output()
        .unwrap();
    ok(&output);
    assert!(lab.mark().is_none(), "a run into the destination's parent takes its mark away");
}

#[test]
fn other_options_or_a_lost_snapshot_list_everything() {
    if !xattrs_work() {
        return;
    }
    let lab = Lab::new("options");
    ok(&lab.run(&["-a", "--delete", "--journal"]));
    let planted = lab.plant();
    let next = lab.run(&["-a", "--delete", "--journal", "-v", "--exclude=*.tmp"]);
    ok(&next);
    assert!(text(&next).contains("other options"), "{}", text(&next));
    assert!(!planted.exists());

    // The snapshot the mark names is destroyed behind its back.
    let snapshot = lab.snapshots().pop().unwrap();
    let status = Command::new("python3")
        .arg("-c")
        .arg("import json,sys\np=sys.argv[1]\ns=json.load(open(p))\ndel s['snapshots'][sys.argv[2]]\njson.dump(s,open(p,'w'))")
        .arg(&lab.state)
        .arg(&snapshot)
        .status()
        .unwrap();
    assert!(status.success());
    let planted = lab.plant();
    let next = lab.run(&["-a", "--delete", "--journal", "-v", "--exclude=*.tmp"]);
    ok(&next);
    assert!(text(&next).contains("is gone"), "{}", text(&next));
    assert!(!planted.exists());
}

#[test]
fn without_permission_to_snapshot_it_lists_everything_and_says_how() {
    if !xattrs_work() {
        return;
    }
    let lab = Lab::new("denied");
    lab.deny(&["snapshot"]);
    let output = lab.run(&["-a", "--delete", "--journal"]);
    ok(&output);
    assert!(text(&output).contains("zfs allow -u"), "{}", text(&output));
    assert!(lab.same("keep/deep/y"));
    assert!(lab.mark().is_none());
    assert!(lab.snapshots().is_empty());
}

#[test]
fn a_dry_run_compares_with_the_live_tree_and_changes_nothing() {
    if !xattrs_work() {
        return;
    }
    let lab = Lab::new("dry");
    ok(&lab.run(&["-a", "--delete", "--journal"]));
    let mark = lab.mark().unwrap();
    let snapshots = lab.snapshots();
    lab.write("a/one", "changed");
    let output = lab.run(&["-a", "--delete", "--journal", "-n", "-v"]);
    ok(&output);
    assert!(text(&output).contains("a/one"), "{}", text(&output));
    assert!(!text(&output).contains("keep/x"), "{}", text(&output));
    assert!(!lab.same("a/one"));
    assert_eq!(lab.mark(), Some(mark));
    assert_eq!(lab.snapshots(), snapshots);
    assert_eq!(lab.calls("snapshot"), 1);
}

#[test]
fn a_failed_run_leaves_no_mark_and_no_snapshot() {
    if !xattrs_work() || unsafe_is_root() {
        return;
    }
    let lab = Lab::new("failed");
    ok(&lab.run(&["-a", "--delete", "--journal"]));
    lab.write("a/locked", "cannot be read");
    fs::set_permissions(lab.src.join("a/locked"), fs::Permissions::from_mode(0o000)).unwrap();
    let output = lab.run(&["-a", "--delete", "--journal"]);
    assert_eq!(output.status.code(), Some(23), "{}", text(&output));
    assert!(lab.mark().is_none());
    assert!(lab.snapshots().is_empty(), "{:?}", lab.snapshots());
    fs::set_permissions(lab.src.join("a/locked"), fs::Permissions::from_mode(0o644)).unwrap();
    let planted = lab.plant();
    ok(&lab.run(&["-a", "--delete", "--journal"]));
    assert!(!planted.exists(), "after a failure the next run lists everything");
    assert!(lab.mark().is_some());
}

#[test]
fn hard_links_and_sources_off_zfs_list_everything() {
    if !xattrs_work() {
        return;
    }
    let lab = Lab::new("links");
    ok(&lab.run(&["-a", "--delete", "--journal"]));
    fs::hard_link(lab.src.join("keep/x"), lab.src.join("a/x-again")).unwrap();
    let planted = lab.plant();
    let output = lab.run(&["-a", "--delete", "--journal", "-v"]);
    ok(&output);
    assert!(text(&output).contains("hard link"), "{}", text(&output));
    assert!(!planted.exists());

    lab.set_state(
        "{\"datasets\": [{\"name\": \"tank/else\", \"mountpoint\": \"/nonexistent\", \"guid\": 1}], \"snapshots\": {}, \"deny\": [], \"calls\": []}"
            .into(),
    );
    let output = lab.run(&["-a", "--delete", "--journal"]);
    ok(&output);
    assert!(text(&output).contains("not on a mounted ZFS dataset"), "{}", text(&output));
    assert!(lab.mark().is_none());
}

#[test]
fn journal_refuses_what_it_cannot_do() {
    let lab = Lab::new("usage");
    let output = Command::new(xs_rs())
        .args(["-a", "--journal", "-e"])
        .arg(fakessh())
        .arg(format!("--rsync-path={}", xs_rs().display()))
        .arg(format!("fake:{}/", lab.src.display()))
        .arg(format!("{}/", lab.dst.display()))
        .env("XSYNC_CONFIG", "")
        .env("XSYNC_FALLBACK", "0")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(text(&output).contains("source's host"), "{}", text(&output));
    let output = Command::new(xs_rs())
        .args(["-a", "--journal"])
        .arg(&lab.src)
        .arg(&lab.dst)
        .env("XSYNC_CONFIG", "")
        .env("XSYNC_FALLBACK", "0")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(text(&output).contains("ending in '/'"), "{}", text(&output));
    let output = lab.run(&["--journal"]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    assert!(text(&output).contains("-r"), "{}", text(&output));
}

fn unsafe_is_root() -> bool {
    Command::new("id").arg("-u").output().map(|o| o.stdout.starts_with(b"0\n")).unwrap_or(false)
}

#[test]
fn filters_hold_in_changed_directories_and_new_trees() {
    if !xattrs_work() {
        return;
    }
    let lab = Lab::new("filters");
    lab.write("a/.rsync-filter", "- *.log\n");
    let args = ["-a", "--delete", "--journal", "--filter=dir-merge .rsync-filter", "--exclude=*.tmp"];
    ok(&lab.run(&args));
    lab.write("a/skip.tmp", "no");
    lab.write("a/skip.log", "no");
    lab.write("a/kept", "yes");
    lab.write("n/m/skip.tmp", "no");
    lab.write("n/m/kept", "yes");
    lab.write("n/.rsync-filter", "- secret\n");
    lab.write("n/m/secret", "no");
    let planted = lab.plant();
    ok(&lab.run(&args));
    assert!(lab.same("a/kept") && lab.same("n/m/kept"));
    for rel in ["a/skip.tmp", "a/skip.log", "n/m/skip.tmp", "n/m/secret"] {
        assert!(!lab.dst.join(rel).exists(), "{rel} is excluded");
    }
    assert!(planted.exists());
    // A changed filter file changes what its whole tree lists.
    lab.write("keep/.rsync-filter", "- y\n");
    ok(&lab.run(&args));
    assert!(!lab.dst.join("keep/deep/y").exists(), "keep/deep/y is excluded now, and --delete removes it");
}
