//! Finding files.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use xc_core::ErrorKind;
use xc_core::cancel::{self, CancelToken};
use xc_core::stream::meta::{Keep, MemberKind};
use xc_core::stream::walk::{Follow, Patterns, Reason, WalkItem, Walker};

/// Make files with these contents. A path that ends in / is a folder.
fn tree(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = root.join(path);
        if path.as_os_str().as_bytes().ends_with(b"/") {
            fs::create_dir_all(path).unwrap();
        } else {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }
}

fn found(walker: Walker<'_>) -> Vec<String> {
    walker
        .map(|item| item.unwrap().meta.path.to_str().unwrap().to_owned())
        .collect()
}

#[test]
fn paths_come_in_the_order_of_their_bytes() {
    let work = tempfile::tempdir().unwrap();
    let mut expected = vec![PathBuf::from("t")];
    for name in ["a", "a-b", "a b", "a!", "a.b", "a0", "B", "é", "z"] {
        for below in ["", "/a", "/a/x", "/a-", "/a-/x", "/a-/x-", "/.b"] {
            let path = Path::new("t").join(format!("{name}{below}"));
            if below.is_empty() || below.ends_with("a") || below.ends_with("a-") {
                fs::create_dir_all(work.path().join(&path)).unwrap();
            } else {
                fs::write(work.path().join(&path), "").unwrap();
            }
            expected.push(path);
        }
    }
    expected.sort_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    let walk = || {
        Walker::new(work.path().join("t"), "t")
            .map(|item| item.unwrap().meta.path)
            .collect::<Vec<_>>()
    };
    assert_eq!(walk(), expected);
    let inside: Vec<_> = Walker::new(work.path().join("t"), "")
        .map(|item| Path::new("t").join(item.unwrap().meta.path))
        .collect();
    assert_eq!(inside, expected[1..]);
}

#[test]
fn a_name_that_is_not_text_is_found() {
    let work = tempfile::tempdir().unwrap();
    let name = OsStr::from_bytes(b"a\xffb");
    if fs::write(work.path().join(name), "").is_err() {
        eprintln!("skipped: this filesystem wants text");
        return;
    }
    let found: Vec<_> = Walker::new(work.path(), "")
        .map(|item| item.unwrap().meta.path)
        .collect();
    assert_eq!(found, [Path::new(name)]);
}

#[test]
fn patterns_leave_out_what_git_ignores() {
    let files = [
        "a.o",
        "keep.o",
        "build/x",
        "sub/build/x",
        "sub/build.txt",
        "top",
        "sub/top",
        "a/b",
        "sub/a/b",
        "doc/x.txt",
        "doc/deep/x.txt",
        "foo/x/y/bar",
        "foo/bar",
        "abc/1/2",
        "#hash",
        "!bang",
        "space ",
        "tab",
        "sub/only-here",
        "sub/deep/only-here",
        "sub/keep.o",
        "sub/b.o",
        "sub/deep/b.o",
        "x1",
        "xa",
        "[lit]",
        "back\\slash",
        "dir.d/file",
        "sub/dir.d",
        "n/nested/a.log",
        "n/a.log",
        "crlf",
        "gone/kept",
        "wild/a/z",
        "wild/b/c/z",
        "q?x",
        "UPPER",
        "upper2",
    ];
    let rules = [
        (
            ".gitignore",
            "# a comment\n\n*.o\n!keep.o\nbuild/\n/top\na/b\ndoc/*.txt\nfoo/**/bar\nabc/**\n\\#hash\n\\!bang\n\
             space\\ \ntab   \nx[0-9]\n\\[lit\\]\ncrlf\r\ndir.d/\ngone\n!gone/kept\nwild/*/z\nq\\?x\nUPP*\n",
        ),
        ("sub/.gitignore", "/only-here\n!b.o\n*.txt\n"),
        ("n/.gitignore", "*.log\n!nested/\n!nested/a.log\n"),
        ("doc/.gitignore", "!x.txt\n"),
    ];
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    tree(root, &files.map(|file| (file, "")));
    tree(root, &rules);
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "core.excludesFile=/dev/null",
                "-c",
                "core.ignoreCase=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        output.stdout
    };
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("skipped: git is not installed");
        return;
    }
    git(&["init", "-q"]);
    let expected: BTreeSet<PathBuf> = git(&["ls-files", "-oz", "--exclude-standard"])
        .split(|&byte| byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| PathBuf::from(OsStr::from_bytes(name)))
        .collect();
    let found: BTreeSet<_> = Walker::new(root, "")
        .exclude(["/.git"])
        .unwrap()
        .ignore_file(".gitignore")
        .map(|item| item.unwrap().meta)
        .filter(|meta| meta.kind == MemberKind::File)
        .map(|meta| meta.path)
        .collect();
    assert_eq!(found, expected);
    assert!(expected.len() > 15 && expected.len() < files.len());
}

#[test]
fn everything_that_is_left_out_is_reported() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    tree(
        root,
        &[
            (
                "cache/CACHEDIR.TAG",
                "Signature: 8a477f597d28d172789f06886806bc55\nmore",
            ),
            ("cache/a", ""),
            ("cache/b/c", ""),
            ("no-cache/CACHEDIR.TAG", "Signature: no"),
            ("no-cache/a", ""),
            ("big", "123456"),
            ("small", "12345"),
            (".xbignore", "*.tmp\n/p\n"),
            ("one.tmp", ""),
            ("two.tmp", ""),
            ("p", ""),
            ("own", ""),
        ],
    );
    let _socket = std::os::unix::net::UnixListener::bind(root.join("socket")).unwrap();
    let own = fs::metadata(root.join("own")).unwrap();
    let left_out = Mutex::new(Vec::new());
    let walker = Walker::new(root, "r")
        .exclude(["/r/p", "!two.tmp"])
        .unwrap()
        .ignore_file(".xbignore")
        .leave_out_caches()
        .leave_out_larger(5 + 60)
        .without(own.dev(), own.ino())
        .on_left_out(|out| {
            let name = out
                .path
                .strip_prefix("r")
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned();
            assert_eq!(out.disk, root.join(&name));
            left_out.lock().unwrap().push((name, out.reason));
        });
    let expected = [
        "r",
        "r/.xbignore",
        "r/big",
        "r/cache",
        "r/cache/CACHEDIR.TAG",
        "r/no-cache",
        "r/no-cache/CACHEDIR.TAG",
        "r/no-cache/a",
        "r/small",
        "r/two.tmp",
    ];
    assert_eq!(found(walker), expected);
    let reasons = [
        ("cache", Reason::Cache),
        ("one.tmp", Reason::IgnoreFile),
        ("own", Reason::Identity),
        ("p", Reason::Excluded),
        ("socket", Reason::Socket),
    ];
    let expected: Vec<_> = reasons
        .map(|(name, reason)| (name.to_owned(), reason))
        .into();
    assert_eq!(*left_out.lock().unwrap(), expected);

    let small = Walker::new(root.join("big"), "big").leave_out_larger(1);
    assert_eq!(found(small), ["big"], "what is named stays");
    let small = found(Walker::new(root, "").leave_out_larger(5));
    assert!(!small.contains(&"big".to_owned()) && small.contains(&"small".to_owned()));
    let error = Walker::new(root, "").exclude(["a[z-a]"]).unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::InvalidRequest);
}

#[test]
fn the_nodump_flag_counts() {
    let work = tempfile::tempdir().unwrap();
    tree(work.path(), &[("a/x", ""), ("b", ""), ("c", "")]);
    let (program, flag) = if cfg!(target_os = "macos") {
        ("chflags", "nodump")
    } else {
        ("chattr", "+d")
    };
    for name in ["a", "b"] {
        let set = Command::new(program)
            .arg(flag)
            .arg(work.path().join(name))
            .output();
        if !set.is_ok_and(|set| set.status.success()) {
            eprintln!("skipped: {program} doesn't work here");
            return;
        }
    }
    assert_eq!(
        found(Walker::new(work.path(), "").leave_out_nodump()),
        ["c"]
    );
    assert_eq!(found(Walker::new(work.path(), "")), ["a", "a/x", "b", "c"]);
}

#[test]
fn links_are_followed_when_asked() {
    let work = tempfile::tempdir().unwrap();
    let root = &work.path().canonicalize().unwrap();
    tree(root, &[("t/dir/file", "text"), ("else/x", "x")]);
    symlink("../else", root.join("t/out")).unwrap();
    symlink("nowhere", root.join("t/gone")).unwrap();
    symlink("..", root.join("t/dir/up")).unwrap();
    symlink("t", root.join("start")).unwrap();
    let names = |follow, disk: &str| found(Walker::new(root.join(disk), "s").follow(follow));
    assert_eq!(names(Follow::Never, "start"), ["s"]);
    let inside = ["s", "s/dir", "s/dir/file", "s/dir/up", "s/gone", "s/out"];
    assert_eq!(names(Follow::Roots, "start"), inside);
    assert_eq!(
        names(Follow::Always, "t"),
        [&inside[..], &["s/out/x"]].concat()
    );
    let items: Vec<_> = Walker::new(root.join("t"), "s")
        .follow(Follow::Always)
        .map(Result::unwrap)
        .collect();
    let kinds: Vec<_> = items.iter().map(|item| item.meta.kind.clone()).collect();
    let link = |to: &str| MemberKind::Symlink(to.into());
    assert_eq!(
        kinds[3..6],
        [link(".."), link("nowhere"), MemberKind::Directory]
    );
    assert_eq!(items[6].disk, root.join("else/x"));
}

#[test]
fn what_cannot_be_read_is_an_item() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    tree(
        root,
        &[
            ("a/x", ""),
            ("b/x", ""),
            ("c/.no", "x\n"),
            ("c/x", ""),
            ("d", ""),
            ("e/.no", "a[z-a]\nx"),
            ("e/x", ""),
        ],
    );
    let lock = |name: &str, mode| {
        fs::set_permissions(root.join(name), fs::Permissions::from_mode(mode)).unwrap();
    };
    lock("b", 0);
    lock("c/.no", 0);
    if fs::read_dir(root.join("b")).is_ok() {
        eprintln!("skipped: root can read everything");
        return;
    }
    let walker = Walker::new(root, "r")
        .and(root.join("missing"), "m")
        .and(root.join("d"), "d")
        .ignore_file(".no");
    let all: Vec<_> = walker
        .map(|item| match item {
            Ok(item) => (item.meta.path.to_str().unwrap().to_owned(), None),
            Err(error) => {
                assert_eq!(
                    error.disk.file_name(),
                    error.path.file_name().map(|name| if name == "m" {
                        OsStr::new("missing")
                    } else {
                        name
                    })
                );
                (
                    error.path.to_str().unwrap().to_owned(),
                    Some(error.error.kind().clone()),
                )
            }
        })
        .collect();
    lock("b", 0o700);
    let expected = [
        ("r", false),
        ("r/a", false),
        ("r/a/x", false),
        ("r/b", false),
        ("r/b", true),
        ("r/c", false),
        ("r/c/.no", true),
        ("r/c/.no", false),
        ("r/c/x", false),
        ("r/d", false),
        ("r/e", false),
        ("r/e/.no", true),
        ("r/e/.no", false),
        ("m", true),
        ("d", false),
    ];
    let found: Vec<_> = all
        .iter()
        .map(|(path, error)| (path.as_str(), error.is_some()))
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn a_folder_that_is_replaced_is_not_entered() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    tree(
        root,
        &[
            ("t/a/x", ""),
            ("t/b/x", ""),
            ("secret/x", ""),
            ("new/x", ""),
        ],
    );
    let walker = Walker::new(root.join("t"), "t");
    let mut paths = Vec::new();
    for item in walker {
        match item {
            Ok(item) => {
                let path = item.meta.path.to_str().unwrap().to_owned();
                if path == "t/a" {
                    fs::rename(root.join("t/a"), root.join("old-a")).unwrap();
                    symlink(root.join("secret"), root.join("t/a")).unwrap();
                } else if path == "t/b" {
                    fs::rename(root.join("t/b"), root.join("old-b")).unwrap();
                    fs::rename(root.join("new"), root.join("t/b")).unwrap();
                }
                paths.push(path);
            }
            Err(error) => paths.push(format!("{} failed", error.path.display())),
        }
    }
    assert_eq!(paths, ["t", "t/a", "t/a failed", "t/b", "t/b failed"]);
}

#[test]
fn the_caller_can_choose_and_read_attributes_later() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    tree(root, &[("a/x", ""), ("b/x", "text"), ("c", "")]);
    let calls = Mutex::new(0);
    let walker = Walker::new(root, "")
        .filter_path(|disk, path| {
            *calls.lock().unwrap() += 1;
            assert_eq!(disk, root.join(path));
            path != Path::new("a")
        })
        .filter_item(|item| item.meta.kind == MemberKind::Directory || item.meta.size > 0);
    let mut items: Vec<_> = walker.map(Result::unwrap).collect();
    assert_eq!(*calls.lock().unwrap(), 4);
    assert_eq!(items.len(), 2);
    let file = items.last_mut().unwrap();
    if xattr::set(&file.disk, "user.test", b"1").is_err() {
        eprintln!("skipped: no extended attributes here");
        return;
    }
    let has = |file: &WalkItem| file.meta.xattrs.contains_key(&b"user.test"[..]);
    assert!(!has(file));
    file.read_attributes(Keep::All).unwrap();
    assert!(has(file));
    let kept: Vec<_> = Walker::new(root, "")
        .keep(Keep::All)
        .map(Result::unwrap)
        .collect();
    assert!(kept.iter().any(has));
}

#[test]
fn cancelling_ends_the_walk() {
    let work = tempfile::tempdir().unwrap();
    tree(work.path(), &[("a", ""), ("b", ""), ("c", "")]);
    let token = CancelToken::new();
    let count = Cell::new(0);
    cancel::scope(&token, || {
        for item in Walker::new(work.path(), "") {
            count.set(count.get() + 1);
            match item {
                Ok(_) => token.cancel(),
                Err(error) => assert_eq!(error.error.kind(), &ErrorKind::Cancelled),
            }
        }
    });
    assert_eq!(count.get(), 2);
}

#[test]
#[cfg(target_os = "linux")]
fn other_filesystems_can_be_left_out() {
    let outside = |path: &Path| {
        fs::symlink_metadata(path)
            .is_ok_and(|found| found.dev() != fs::metadata("/dev").unwrap().dev())
    };
    if !outside(Path::new("/dev/pts")) {
        eprintln!("skipped: /dev/pts is no filesystem of its own");
        return;
    }
    let reported = Mutex::new(Vec::new());
    let found = found(
        Walker::new("/dev", "dev")
            .one_file_system()
            .on_left_out(|out| {
                if out.reason == Reason::FileSystem {
                    reported.lock().unwrap().push(out.path.to_owned());
                }
            }),
    );
    assert!(found.contains(&"dev/pts".to_owned()));
    assert!(!found.iter().any(|path| path.starts_with("dev/pts/")));
    assert!(reported.lock().unwrap().contains(&"dev/pts".into()));
}

#[test]
fn patterns_say_what_is_wrong_with_them() {
    let (patterns, wrong) = Patterns::parse(b"a\n[z-a]\n!b\n");
    assert_eq!(wrong.len(), 1);
    assert_eq!(patterns.leaves_out(Path::new("x/a"), false), Some(true));
    assert_eq!(patterns.leaves_out(Path::new("b"), false), Some(false));
    assert_eq!(patterns.leaves_out(Path::new("c"), false), None);
    assert!(Patterns::parse(b"# nothing\n").0.is_empty());
}
