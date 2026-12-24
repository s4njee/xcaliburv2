//! `--link-dest`, `--compare-dest` and `--copy-dest`, beside what `difftest.py` compares with
//! rsync.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

mod support;

fn put(path: &Path, contents: &[u8], seconds: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
    let time = UNIX_EPOCH + Duration::from_secs(seconds);
    fs::File::open(path).unwrap().set_times(fs::FileTimes::new().set_modified(time)).unwrap();
}

fn copy(root: &Path, args: &[&str]) -> String {
    let output = Command::new(support::xs_rs()).current_dir(root).env("XSYNC_CONFIG", "").args(args).output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// A changed file is made from the earlier copy's: what is sent is what changed.
#[test]
fn only_what_changed_since_the_earlier_copy_is_sent() {
    let root = tempfile::tempdir().unwrap();
    let path = |name: &str| root.path().join(name);
    let mut state = 1u64;
    let old: Vec<u8> = std::iter::repeat_with(|| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (state >> 56) as u8
    })
    .take(2_000_000)
    .collect();
    let mut new = old.clone();
    new[1_000_000..1_000_007].copy_from_slice(b"changed");
    put(&path("prev/big"), &old, 1_000_000);
    put(&path("src/big"), &new, 2_000_000);
    let ssh = support::fakessh().display().to_string();
    let far = format!("--rsync-path={}", support::xs_rs().display());
    for kind in ["link", "compare", "copy"] {
        for more in ["--times", "--inplace", "--delay-updates"] {
            let name = format!("{kind}{more}");
            fs::create_dir(path(&name)).unwrap();
            let shown = copy(
                root.path(),
                &[
                    "-a",
                    more,
                    "--stats",
                    &format!("--{kind}-dest=../prev"),
                    "-e",
                    &ssh,
                    &far,
                    "src/",
                    &format!("h:{}/", path(&name).display()),
                ],
            );
            let literal = shown.lines().find_map(|line| line.strip_prefix("Literal data: ")).unwrap();
            let literal: u64 = literal.trim_end_matches(" bytes").replace(',', "").parse().unwrap();
            assert!(literal < 100_000, "{name}: {shown}");
            assert!(fs::read(path(&name).join("big")).unwrap() == new, "{name}");
            assert!(fs::read(path("prev/big")).unwrap() == old, "{name}: the earlier copy changed");
        }
    }
}

/// Unlike rsync, `-b` keeps what `--compare-dest` removes.
#[test]
fn a_backup_is_kept_of_what_compare_dest_removes() {
    let root = tempfile::tempdir().unwrap();
    let path = |name: &str| root.path().join(name);
    put(&path("src/a"), b"same", 1_000_000);
    put(&path("prev/a"), b"same", 1_000_000);
    put(&path("dst/a"), b"mine", 2_000_000);
    copy(root.path(), &["-anb", "--compare-dest=../prev", "src/", "dst/"]);
    assert_eq!(fs::read(path("dst/a")).unwrap(), b"mine", "a dry run changes nothing");
    copy(root.path(), &["-ab", "--compare-dest=../prev", "src/", "dst/"]);
    assert!(!path("dst/a").exists());
    assert_eq!(fs::read(path("dst/a~")).unwrap(), b"mine");
}

/// One file under a new name: a relative folder is then the new name's parent's.
#[test]
fn a_file_given_a_new_name_is_linked_from_beside_it() {
    let root = tempfile::tempdir().unwrap();
    let path = |name: &str| root.path().join(name);
    put(&path("src/a"), b"same", 1_000_000);
    put(&path("prev/b"), b"same", 1_000_000);
    fs::create_dir(path("dst")).unwrap();
    copy(root.path(), &["-a", "--link-dest=../prev", "src/a", "dst/b"]);
    assert_eq!(fs::metadata(path("dst/b")).unwrap().ino(), fs::metadata(path("prev/b")).unwrap().ino());
}
