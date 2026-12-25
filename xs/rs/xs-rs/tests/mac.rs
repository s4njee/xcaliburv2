//! What only a Mac keeps: creation times (`-N`), its own ACLs (`-A`) and the permissions of
//! symlinks, beside what `difftest.py` compares with rsync.
#![cfg(target_os = "macos")]

use std::fs;
use std::os::macos::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, UNIX_EPOCH};

mod support;

const MADE: u64 = 1_000_000_000;
const CHANGED: u64 = 1_500_000_000;

fn run(program: &str, args: &[&str], path: &Path) -> String {
    let output = Command::new(program).args(args).arg(path).output().unwrap();
    assert!(output.status.success(), "{program} {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// Made at `MADE` and changed at `CHANGED`: an mtime before the creation time takes that back.
fn age(path: &Path) {
    for seconds in [MADE, CHANGED] {
        let times = fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(seconds));
        fs::File::open(path).unwrap().set_times(times).unwrap();
    }
    assert_eq!(fs::metadata(path).unwrap().st_birthtime(), MADE as i64);
}

/// The ACL entries of `path`, as `ls` shows them.
fn acl(path: &Path) -> Vec<String> {
    // On a busy Mac ls may fail to look up a name, and then gives nobody's identifier.
    let named = |line: &str| line.trim().replace("FFFFEEEE-DDDD-CCCC-BBBB-AAAAFFFFFFFE", "user:nobody");
    run("/bin/ls", &["-lde"], path).lines().skip(1).map(named).collect()
}

fn source(root: &Path) {
    fs::create_dir_all(root.join("src/dir")).unwrap();
    fs::write(root.join("src/small"), b"small").unwrap();
    fs::write(root.join("src/dir/large"), vec![7u8; 9 << 20]).unwrap();
    std::os::unix::fs::symlink("small", root.join("src/link")).unwrap();
    run("/bin/chmod", &["-h", "700"], &root.join("src/link"));
    // The entry that denies the rename an updated file is put in place with.
    run("/bin/chmod", &["+a", "everyone deny delete"], &root.join("src/small"));
    run("/bin/chmod", &["+a", "nobody deny write,delete"], &root.join("src/dir/large"));
    run("/bin/chmod", &["+a", "staff allow list,search,file_inherit,directory_inherit"], &root.join("src/dir"));
    for name in ["src/small", "src/dir/large", "src/dir"] {
        age(&root.join(name));
    }
}

fn xs(root: &Path, args: &[&str]) -> Output {
    Command::new(support::xs_rs())
        .current_dir(root)
        .env("XSYNC_CONFIG", "")
        .env("XSYNC_FALLBACK", "0")
        .args(args)
        .output()
        .unwrap()
}

/// The three ways a copy goes, as the arguments that end its command.
fn ways(root: &Path, dest: &str) -> Vec<Vec<String>> {
    let ssh = support::fakessh().display();
    let far = vec!["-e".to_string(), ssh.to_string(), format!("--rsync-path={}", support::xs_rs().display())];
    let there = |name: &str| format!("fakehost:{}/{name}", root.display());
    vec![
        vec!["src/".into(), format!("{dest}-local/")],
        [far.clone(), vec!["src/".into(), there(&format!("{dest}-push/"))]].concat(),
        [far, vec![there("src/"), format!("{dest}-pull/")]].concat(),
    ]
}

#[test]
fn creation_times_access_lists_and_link_modes_are_kept_however_a_file_is_written() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    source(root);
    for (number, more) in
        [&[][..], &["--delay-updates"], &["--no-atomic"], &["--no-clone"], &["-b"], &["-H", "-X"]].iter().enumerate()
    {
        for way in ways(root, &format!("dst{number}")) {
            let mut args = vec!["-aAN", "-i"];
            args.extend(*more);
            args.extend(way.iter().map(String::as_str));
            let output = xs(root, &args);
            assert!(output.status.success() && output.stderr.is_empty(), "{args:?}: {output:?}");
            let dest = way.last().unwrap();
            let dest = root.join(dest.rsplit_once('/').unwrap().0.rsplit('/').next().unwrap());
            for name in ["small", "dir/large", "dir"] {
                let (from, to) = (root.join("src").join(name), dest.join(name));
                assert_eq!(acl(&from), acl(&to), "{args:?} {name}");
                assert!(!acl(&to).is_empty());
                if name == "dir" && more.contains(&"-b") {
                    // -b leaves the times of folders alone, as rsync's does.
                    continue;
                }
                let metadata = fs::metadata(&to).unwrap();
                assert_eq!((metadata.st_birthtime(), metadata.st_mtime()), (MADE as i64, CHANGED as i64), "{args:?} {name}");
            }
            assert_eq!(fs::symlink_metadata(dest.join("link")).unwrap().permissions().mode() & 0o777, 0o700, "{args:?}");
            let again = xs(root, &args);
            assert!(again.status.success() && again.stdout.is_empty(), "{args:?}: {again:?}");
        }
    }
}

/// Without `-A` and `-N` neither is looked at, and what is there stays.
#[test]
fn the_destination_keeps_its_own_without_the_options() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    source(root);
    fs::create_dir(root.join("dst")).unwrap();
    fs::write(root.join("dst/small"), b"small").unwrap();
    run("/bin/chmod", &["+a", "nobody deny read"], &root.join("dst/small"));
    let made = fs::metadata(root.join("dst/small")).unwrap().st_birthtime();
    fs::File::open(root.join("dst/small")).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(CHANGED)).unwrap();
    let before = acl(&root.join("dst/small"));
    assert_ne!(made, MADE as i64);
    assert!(xs(root, &["-a", "src/", "dst/"]).status.success());
    assert_eq!(acl(&root.join("dst/small")), before);
    assert!(acl(&root.join("dst/dir/large")).is_empty());

    // A dry run says what they would add, and adds none of it.
    let shown = String::from_utf8(xs(root, &["-aANin", "src/", "dst/"]).stdout).unwrap();
    let line = shown.lines().find(|line| line.ends_with(" small")).unwrap_or_else(|| panic!("{shown}"));
    assert_eq!(&line[8..10], "na", "{shown}");
    assert_eq!(acl(&root.join("dst/small")), before);
}

/// An index keeps no creation times, so it cannot say which differ.
#[test]
fn an_index_does_not_go_with_creation_times() {
    let root = tempfile::tempdir().unwrap();
    source(root.path());
    let output = xs(root.path(), &["-aN", "--dest-index", "src/", "dst/"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(!root.path().join("dst").exists());
}
