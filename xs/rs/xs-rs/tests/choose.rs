//! Which files a copy takes: `--gitignore`, `--skip`, `--only`, `--newer-than`, `--older-than`
//! (UX-U35 to UX-U38).

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

const WAYS: [&str; 3] = ["local", "push", "pull"];

struct Trees(tempfile::TempDir);

impl Trees {
    fn new(source: &[(&str, &str)]) -> Self {
        let root = tempfile::tempdir().unwrap();
        for (name, content) in source {
            write(&root.path().join("source").join(name), content);
        }
        Trees(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn run(&self, way: &str, args: &[&str], source: &str) -> Output {
        let (mut from, mut to) = (format!("{}/{source}", self.0.path().display()), format!("{}/", self.path("dest").display()));
        match way {
            "push" => to.insert_str(0, "host:"),
            "pull" => from.insert_str(0, "host:"),
            _ => {}
        }
        fs::write(self.path("config"), "").unwrap();
        let mut command = Command::new(support::xs_rs());
        command.arg("-e").arg(support::fakessh()).arg(format!("--rsync-path={}", support::xs_rs().display()));
        command.args(["-a", "--no-fallback"]).args(args).args([from, to]);
        command.env("XSYNC_CONFIG", self.path("config")).output().unwrap()
    }

    fn copy(&self, way: &str, args: &[&str], source: &str) -> Vec<String> {
        let output = self.run(way, args, source);
        assert!(output.status.success(), "{way} {args:?}: {output:?}");
        self.found()
    }

    /// The files at the destination, in order.
    fn found(&self) -> Vec<String> {
        let mut found = Vec::new();
        files(&self.path("dest"), "", &mut found);
        found.sort();
        found
    }
}

fn files(dir: &Path, rel: &str, found: &mut Vec<String>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = format!("{rel}{}", entry.file_name().to_str().unwrap());
        if entry.path().is_dir() {
            files(&entry.path(), &format!("{name}/"), found);
        } else {
            found.push(name);
        }
    }
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

const PROJECT: [(&str, &str); 9] = [
    (".gitignore", "*.log\n/out/\n!keep.log\n"),
    (".git/HEAD", "ref"),
    ("a.log", ""),
    ("keep.log", ""),
    ("main.rs", ""),
    ("out/built", ""),
    ("sub/.gitignore", "!b.log\n/gen\n"),
    ("sub/b.log", ""),
    ("sub/deep/gen", ""),
];

#[test]
fn gitignore_leaves_out_what_git_would() {
    for way in WAYS {
        let trees = Trees::new(&PROJECT);
        write(&trees.path("source/sub/gen"), "");
        write(&trees.path("source/sub/out/file"), "");
        let kept =
            [".git/HEAD", ".gitignore", "keep.log", "main.rs", "sub/.gitignore", "sub/b.log", "sub/deep/gen", "sub/out/file"];
        assert_eq!(trees.copy(way, &["--gitignore"], "source/"), kept, "{way}");
        fs::remove_dir_all(trees.path("dest")).unwrap();
        // Another option's rules are not taken back by a `!` line.
        let found = trees.copy(way, &["--gitignore", "--no-git-dir", "--exclude=keep.log"], "source/");
        assert_eq!(
            found,
            kept.iter().copied().filter(|name| !matches!(*name, ".git/HEAD" | "keep.log")).collect::<Vec<_>>(),
            "{way}"
        );
    }
}

#[test]
fn delete_leaves_what_gitignore_names_at_the_destination() {
    for way in WAYS {
        let trees = Trees::new(&PROJECT);
        trees.copy(way, &["--gitignore"], "source/");
        for name in ["out/theirs", "sub/deep/their.log", "sub/gen", "extra", "sub/deep/extra"] {
            write(&trees.path("dest").join(name), "");
        }
        let found = trees.copy(way, &["--gitignore", "--delete"], "source/");
        for name in ["out/theirs", "sub/deep/their.log", "sub/gen"] {
            assert!(found.iter().any(|found| found == name), "{way}: {name} was deleted");
        }
        assert!(!found.iter().any(|name| name.ends_with("extra")), "{way}: {found:?}");
    }
}

#[test]
fn skip_leaves_out_named_sets() {
    let trees = Trees::new(&[(".DS_Store", ""), ("a/._x", ""), ("a/node_modules/m", ""), ("a/x", ""), ("a/mine", "")]);
    assert_eq!(trees.copy("push", &["--skip=junk"], "source/"), ["a/mine", "a/node_modules/m", "a/x"]);
    fs::remove_dir_all(trees.path("dest")).unwrap();
    write(&trees.path("skip/own"), "# comment\nmine\n");
    assert_eq!(trees.copy("local", &["--skip=junk,build", "--skip", "own"], "source/"), ["a/x"]);

    let output = trees.run("local", &["--skip=nothing"], "source/");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--skip=nothing: no such set; --skip=list shows them"),
        "{output:?}"
    );
    let output = Command::new(support::xs_rs()).arg("--skip=list").env("XSYNC_CONFIG", trees.path("config")).output().unwrap();
    let said = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success() && said.contains("junk: ") && said.contains("own: ") && said.contains("Thumbs.db"), "{said}");
}

#[test]
fn only_copies_what_it_names_in_place() {
    let source = [("a/1", ""), ("b/2", ""), ("c/d/3", ""), ("c/e/4", ""), ("top", ""), ("x[1]/5", ""), ("x1/6", "")];
    for way in WAYS {
        for (name, under) in [("source/", ""), ("source", "source/")] {
            let trees = Trees::new(&source);
            let found = trees.copy(way, &["--only=a,c/d", "--only", "x[1]/"], name);
            assert_eq!(found, ["a/1", "c/d/3", "x[1]/5"].map(|file| format!("{under}{file}")), "{way} {name}");
        }
        // --delete leaves the rest of the destination alone.
        let trees = Trees::new(&source);
        for name in ["a/old", "b/old", "old"] {
            write(&trees.path("dest").join(name), "");
        }
        assert_eq!(trees.copy(way, &["--only=a", "--delete"], "source/"), ["a/1", "b/old", "old"], "{way}");
    }
    let output = Trees::new(&source).run("local", &["--only=a,nope"], "source/");
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--only: there is no nope in "), "{output:?}");
}

#[test]
fn age_chooses_files_and_deletes_none() {
    for way in WAYS {
        let trees = Trees::new(&[("new", "1"), ("week", "1"), ("d/old", "1")]);
        for (name, days) in [("week", 5), ("d/old", 400)] {
            let time = SystemTime::now() - Duration::from_secs(days * 86400);
            fs::File::options().write(true).open(trees.path("source").join(name)).unwrap().set_modified(time).unwrap();
        }
        assert_eq!(trees.copy(way, &["--newer-than=3d"], "source/"), ["new"], "{way}");
        assert_eq!(trees.copy(way, &["--older-than=1y"], "source/"), ["d/old", "new"], "{way}");
        assert_eq!(
            trees.copy(way, &["--newer-than=2w", "--older-than=1d", "--delete"], "source/"),
            ["d/old", "new", "week"],
            "{way}"
        );
    }
    let output = Trees::new(&[]).run("local", &["--newer-than=1d", "--older-than=2d"], "source/");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
}
