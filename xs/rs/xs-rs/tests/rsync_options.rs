//! rsync's rarer options: sources that are not there, `--no-implied-dirs`, `--iconv`, a source
//! that ends in `..`, and what `--info` and `--stderr` say.

#[allow(dead_code)]
mod support;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

static ROOTS: AtomicU32 = AtomicU32::new(0);

struct Root(PathBuf);

impl Root {
    fn new() -> Root {
        let name = format!("xs-rsync-options-{}-{}", std::process::id(), ROOTS.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        fs::create_dir_all(&path).unwrap();
        Root(fs::canonicalize(path).unwrap())
    }

    fn file(&self, name: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, name).unwrap();
    }

    fn has(&self, name: &str) -> bool {
        fs::symlink_metadata(self.0.join(name)).is_ok()
    }

    fn mode(&self, name: &str) -> u32 {
        fs::metadata(self.0.join(name)).unwrap().permissions().mode() & 0o777
    }

    fn chmod(&self, name: &str, mode: u32) {
        fs::set_permissions(self.0.join(name), fs::Permissions::from_mode(mode)).unwrap();
    }

    fn xs(&self, args: &[&str]) -> Output {
        let mut command = Command::new(support::xs_rs());
        command.current_dir(&self.0).env("XSYNC_CONFIG", "").env_remove("RSYNC_ICONV");
        command.arg("-e").arg(support::fakessh()).arg(rsync_path()).args(args).output().unwrap()
    }

    /// The code, and both streams together.
    fn run(&self, args: &[&str]) -> (i32, String) {
        let output = self.xs(args);
        let text = [output.stdout, output.stderr].concat();
        (output.status.code().unwrap(), String::from_utf8_lossy(&text).into_owned())
    }

    fn remote(&self, name: &str) -> String {
        format!("host:{}", self.0.join(name).display())
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn rsync_path() -> String {
    format!("--rsync-path={}", Path::new(support::xs_rs()).display())
}

#[test]
fn a_missing_source_can_be_left_out_or_deleted() {
    for remote in ["", "push", "pull"] {
        let root = Root::new();
        let from = |name: &str| if remote == "pull" { root.remote(name) } else { name.to_string() };
        let to = |name: &str| if remote == "push" { root.remote(name) } else { name.to_string() };
        for name in ["src/a", "dst/gone", "dst/full/x", "dst/other"] {
            root.file(name);
        }
        fs::create_dir(root.0.join("dst/empty")).unwrap();
        let (gone, a, dst) = (from("src/gone"), from("src/a"), to("dst/"));
        let (code, text) = root.run(&["-a", &gone, &a, &dst]);
        assert_eq!(code, 23, "{remote}: {text}");
        let (code, text) = root.run(&["-a", "--ignore-missing-args", &gone, &a, &dst]);
        assert_eq!((code, text.as_str()), (0, ""), "{remote}");
        assert!(root.has("dst/a") && root.has("dst/gone"));
        let (empty, full) = (from("src/empty"), from("src/full"));
        let args = ["-ai", "--delete-missing-args", &gone, &empty, &full, &a, &dst];
        let (code, text) = root.run(&[&["-n"][..], &args].concat());
        assert_eq!(code, 0, "{remote}: {text}");
        assert!(root.has("dst/gone") && root.has("dst/empty"), "{remote}: a dry run deletes nothing");
        let (code, text) = root.run(&args);
        assert_eq!(code, 0, "{remote}: {text}");
        assert!(
            text.contains("*deleting   gone") && text.contains("cannot delete non-empty directory: full"),
            "{remote}: {text}"
        );
        assert!(!root.has("dst/gone") && !root.has("dst/empty") && root.has("dst/full/x") && root.has("dst/other"), "{remote}");
        assert_eq!(root.run(&[&args[..], &["--force"]].concat()).0, 0);
        assert!(!root.has("dst/full") && root.has("dst/other"), "{remote}");
    }
}

#[test]
fn a_missing_source_under_relative_is_deleted_where_it_was() {
    let root = Root::new();
    for name in ["src/d/a", "dst/src/d/gone", "dst/src/d/kept"] {
        root.file(name);
    }
    let (code, text) = root.run(&["-aR", "--delete-missing-args", "src/d/gone", "src/d/a", "src/no/such", "dst"]);
    assert_eq!(code, 0, "{text}");
    assert!(root.has("dst/src/d/a") && root.has("dst/src/d/kept") && !root.has("dst/src/d/gone") && !root.has("dst/src/no"));
}

#[test]
fn folders_on_the_way_keep_their_own_attributes() {
    for pull in [false, true] {
        let root = Root::new();
        root.file("src/d/a");
        root.chmod("src", 0o700);
        root.chmod("src/d", 0o700);
        fs::create_dir_all(root.0.join("dst/src")).unwrap();
        root.chmod("dst/src", 0o755);
        fs::create_dir(root.0.join("real")).unwrap();
        let (from, to) = if pull {
            (format!("host:{}/./src/d/a", root.0.display()), "dst/".to_string())
        } else {
            ("src/d/a".to_string(), root.remote("dst/"))
        };
        let (code, text) = root.run(&["-aR", "--no-implied-dirs", &from, &to]);
        assert_eq!(code, 0, "{text}");
        assert_eq!((root.mode("dst/src"), root.has("dst/src/d/a")), (0o755, true));
        assert_ne!(root.mode("dst/src/d"), 0o700, "made with the defaults");
        let (code, text) = root.run(&["-aR", &from, &to]);
        assert_eq!(code, 0, "{text}");
        assert_eq!((root.mode("dst/src"), root.mode("dst/src/d")), (0o700, 0o700));
        // A link on the way there is followed, not replaced.
        fs::remove_dir_all(root.0.join("dst/src")).unwrap();
        symlink("../real", root.0.join("dst/src")).unwrap();
        assert_eq!(root.run(&["-aR", "--no-implied-dirs", &from, &to]).0, 0);
        assert!(root.has("real/d/a"));
    }
}

/// `é` read as Latin-1 is two letters, so the names here are UTF-8 on both sides.
#[test]
fn names_are_converted_on_the_way() {
    for push in [false, true] {
        let root = Root::new();
        for name in ["src/é", "src/dé/ü", "src/plain"] {
            root.file(name);
        }
        symlink("é", root.0.join("src/link")).unwrap();
        let to = if push { root.remote("dst/") } else { "dst/".to_string() };
        let args = ["-ai", "--iconv=latin1,utf-8", "src/", &to];
        let (code, text) = root.run(&args);
        assert_eq!(code, 0, "{text}");
        // What is said is in this side's names.
        assert!(text.contains("f+++++++++ é\n") && text.contains("f+++++++++ dé/ü\n"), "{text}");
        assert!(root.has("dst/Ã©") && root.has("dst/dÃ©/Ã¼") && root.has("dst/plain"));
        assert_eq!(fs::read_link(root.0.join("dst/link")).unwrap(), Path::new("Ã©"));
        assert_eq!(root.run(&[&args[..], &["--delete"]].concat()), (0, String::new()));
        // And back, by a path that is converted too.
        let from = root.remote("dst/dÃ©/");
        let (code, text) = root.run(&["-a", "--iconv=latin1,utf-8", &root.remote("dst/dé/"), &from, "back/"]);
        assert_eq!(code, 23, "{text}");
        assert!(root.has("back/ü"), "{text}");
    }
}

#[test]
fn a_name_that_cannot_be_converted_is_an_error_and_is_left_alone() {
    let root = Root::new();
    for name in ["src/é", "src/dé/x", "src/plain", "dst/é", "dst/extra"] {
        root.file(name);
    }
    symlink("é", root.0.join("src/link")).unwrap();
    // The receiver has no way to write them.
    let (code, text) = root.run(&["-a", "--iconv=utf-8,ascii", "src/", "new/"]);
    assert_eq!(code, 23, "{text}");
    assert!(text.contains("[receiver] cannot convert filename: é") && text.contains("symlink data for: link"), "{text}");
    assert!(root.has("new/plain") && fs::read_dir(root.0.join("new")).unwrap().count() == 1);
    // The sender does not know what it reads, so --delete takes nothing there.
    let (code, text) = root.run(&["-a", "--delete", "--iconv=ascii,utf-8", "src/", "dst/"]);
    assert_eq!(code, 23, "{text}");
    assert!(text.contains("[sender] cannot convert filename: é"), "{text}");
    assert!(root.has("dst/plain") && root.has("dst/é") && root.has("dst/extra"));
    // -m and --delete-missing-args do not take such a name for one to delete.
    let (code, _) = root.run(&["-a", "--delete-missing-args", "--iconv=utf-8,ascii", "src/é", "src/plain", "dst/"]);
    assert_eq!(code, 23);
    assert!(root.has("dst/é"));
    for bad in ["--iconv=nope", "--iconv=utf-8,nope"] {
        let (code, text) = root.run(&["-a", bad, "src/", "other/"]);
        assert_eq!(code, 4, "{text}");
        assert!(text.contains("iconv_open") && !root.has("other"), "{text}");
    }
}

#[test]
fn dot_dot_is_the_contents_of_the_folder_above() {
    let root = Root::new();
    root.file("src/sub/x");
    root.file("src/y");
    let (code, text) = root.run(&["-a", "src/sub/..", "dst"]);
    assert_eq!(code, 0, "{text}");
    assert!(root.has("dst/y") && root.has("dst/sub/x"));
    let (code, text) = root.run(&["-a", "--files-from=-", "src", "none"]);
    assert_eq!(code, 0, "{text}");
}

#[test]
fn info_and_stderr_choose_what_is_said_and_where() {
    let root = Root::new();
    root.file("src/a");
    root.file("dst/gone");
    let output = root.xs(&["-a", "--delete", "--info=name0,del1", "-v", "src/", "dst/"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("deleting gone") && !text.lines().any(|line| line == "a"), "{text}");
    root.file("src/b");
    let output = root.xs(&["-ai", "--stderr=all", "src/", "dst/"]);
    assert_eq!(output.stdout, b"");
    assert!(String::from_utf8_lossy(&output.stderr).contains(">f+++++++++ b"));
    let output = root.xs(&["--info=help"]);
    assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("PROGRESS"));
}

/// `--stop-at` counts in minutes, so this takes up to one.
#[test]
#[ignore = "takes up to a minute"]
fn a_run_stops_at_its_time_and_goes_on_later() {
    let root = Root::new();
    fs::create_dir(root.0.join("src")).unwrap();
    fs::write(root.0.join("src/big"), vec![7u8; 64 << 20]).unwrap();
    let next = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() / 60 + 1;
    let at = format!("--stop-at=:{:02}", next % 60);
    let slow = ["-a", "--no-clone", "--no-auto-compress", "--bwlimit=500", "--reconnect"];
    let to = root.remote("dst/");
    let (code, text) = root.run(&[&slow[..], &[&at, "src/", &to]].concat());
    assert_eq!(code, 30, "{text}");
    let left: Vec<_> = fs::read_dir(root.0.join("dst")).into_iter().flatten().flatten().map(|entry| entry.file_name()).collect();
    assert!(!root.has("dst/big") && left.iter().all(|name| name == ".xs-partial"), "{left:?}");
    assert_eq!(root.run(&["-a", "src/", &to]).0, 0);
    assert_eq!(fs::metadata(root.0.join("dst/big")).unwrap().len(), 64 << 20);
}

#[test]
fn a_private_folder_stays_private_in_a_new_destination_and_in_the_backups() {
    let root = Root::new();
    root.file("src/d/f");
    root.chmod("src", 0o700);
    root.chmod("src/d", 0o700);
    assert_eq!(root.run(&["-a", "src/", "dst/"]).0, 0);
    assert_eq!((root.mode("dst"), root.mode("dst/d")), (0o700, 0o700));
    fs::write(root.0.join("src/d/f"), "changed since").unwrap();
    assert_eq!(root.run(&["-a", "--backup-dir=../old", "src/", "dst/"]).0, 0);
    assert!(root.has("old/d/f"));
    assert_eq!(root.mode("old/d"), 0o700);
}

#[test]
fn a_pull_has_one_far_side_and_takes_names_as_they_are() {
    let root = Root::new();
    for name in ["src/a", "src/b", "src/x\\y", "src/xy", "src/f[1]"] {
        root.file(name);
    }
    let other = root.remote("src/b").replace("host:", "other:");
    for second in [other.as_str(), "src/b"] {
        let (code, text) = root.run(&["-a", &root.remote("src/a"), second, "dst/"]);
        assert_eq!(code, 1, "{text}");
        assert!(!root.has("dst"), "{text}");
    }
    let (code, text) = root.run(&["-a", &root.remote("src/x\\y"), &root.remote("src/f[1]"), "dst/"]);
    assert_eq!(code, 0, "{text}");
    assert!(root.has("dst/x\\y") && root.has("dst/f[1]") && !root.has("dst/xy"));
}
