//! Filter files inside the copied directories (`--filter='dir-merge FILE'`, `-F`): where their
//! rules are anchored, and what they keep from `--delete`.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Trees(tempfile::TempDir);

impl Trees {
    fn new(source: &[(&str, &str)], dest: &[&str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        for (name, content) in source {
            write(&root.path().join("source").join(name), content);
        }
        for name in dest {
            write(&root.path().join("dest").join(name), "kept");
        }
        Trees(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn copy(&self, way: &str, args: &[&str], source: &str) {
        let (mut from, mut to) = (self.path(source).display().to_string(), format!("{}/", self.path("dest").display()));
        match way {
            "push" => to.insert_str(0, "host:"),
            "pull" => from.insert_str(0, "host:"),
            _ => {}
        }
        if source.ends_with('/') && !from.ends_with('/') {
            from.push('/');
        }
        let mut command = Command::new(support::xs_rs());
        command.arg("-e").arg(support::fakessh()).arg(format!("--rsync-path={}", support::xs_rs().display()));
        let output = command.args(["-a", "--no-fallback"]).args(args).args([from, to]).env("XSYNC_CONFIG", "").output().unwrap();
        assert!(output.status.success(), "{way}: {output:?}");
    }

    fn has(&self, name: &str) -> bool {
        self.path("dest").join(name).exists()
    }
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

#[test]
fn a_leading_slash_means_the_filter_files_own_directory() {
    let source =
        [("d/.rules", "- /top\n- /e/deep\n"), ("d/top", ""), ("d/e/top", ""), ("d/e/deep", ""), ("top", ""), ("dd/top", "")];
    for way in ["local", "push", "pull"] {
        for (source_name, under) in [("source/", ""), ("source", "source/")] {
            let trees = Trees::new(&source, &["none"]);
            trees.copy(way, &["--filter=: .rules"], source_name);
            let has = |name: &str| trees.has(&format!("{under}{name}"));
            assert!(!has("d/top") && !has("d/e/deep"), "{way} {source_name}");
            assert!(has("d/e/top") && has("top") && has("dd/top"), "{way} {source_name}");
        }
    }
}

#[test]
fn delete_keeps_what_a_filter_file_further_up_protects() {
    let source = [(".rules", "- keep\n- /a/only\n"), ("a/b/file", ""), ("a/b/.rules", "- mine\n")];
    let dest = [
        ".rules",
        "keep",
        "a/keep",
        "a/only",
        "a/b/keep",
        "a/b/mine",
        "a/b/only",
        "a/mine",
        "gone/keep",
        "gone/extra",
        "a/extra",
    ];
    for way in ["local", "push", "pull"] {
        let trees = Trees::new(&source, &dest);
        // The destination's own filter files decide, as in rsync.
        fs::write(trees.path("dest/.rules"), source[0].1).unwrap();
        write(&trees.path("dest/a/b/.rules"), "- mine\n");
        trees.copy(way, &["--delete", "--filter=: .rules"], "source/");
        for kept in ["keep", "a/keep", "a/only", "a/b/keep", "a/b/mine", "gone/keep"] {
            assert!(trees.has(kept), "{way}: {kept} was deleted");
        }
        for gone in ["a/b/only", "a/mine", "gone/extra", "a/extra"] {
            assert!(!trees.has(gone), "{way}: {gone} stayed");
        }
    }
}

#[test]
fn delete_goes_by_the_filter_files_as_the_copy_found_them() {
    for way in ["local", "push", "pull"] {
        let trees = Trees::new(&[(".rules", "- other\n"), ("a/b/file", "")], &["a/b/keep", "a/keep"]);
        fs::write(trees.path("dest/.rules"), "- keep\n").unwrap();
        trees.copy(way, &["--delete", "--filter=: .rules"], "source/");
        assert!(trees.has("a/keep") && trees.has("a/b/keep"), "{way}");
        assert_eq!(fs::read_to_string(trees.path("dest/.rules")).unwrap(), "- other\n");
        // They are the new ones the next time.
        trees.copy(way, &["--delete", "--filter=: .rules"], "source/");
        assert!(!trees.has("a/keep") && !trees.has("a/b/keep"), "{way}");
    }
}
