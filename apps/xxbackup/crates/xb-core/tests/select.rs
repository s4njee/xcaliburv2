//! BAK-6: every option against what restic documents for it.

mod common;

use common::{open, run_spec, small_chunks, spec};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use xb_core::backup::{BackupSpec, Source};
use xb_core::dedup::MemoryIndex;
use xb_core::job::{Error, Result};
use xb_core::select::{Excludes, Patterns, Selection, files_from};

const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# made by a test\n";

fn tree(root: &Path) {
    for (path, content) in [
        ("work/foo/bar.c", "c"),
        ("work/foo/bar.o", "o"),
        ("work/foo/BAR.O", "upper"),
        ("work/foo/deep/x/bar.o", "deep"),
        ("work/foo.log", "log"),
        ("work/keep.log", "log"),
        ("work/large", "0123456789"),
        ("cache/CACHEDIR.TAG", TAG),
        ("cache/data/blob", "blob"),
        ("fake/CACHEDIR.TAG", "not a signature"),
        ("fake/data", "data"),
        ("marked/.nobackup", ""),
        ("marked/sub/data", "data"),
        ("node_modules/pkg/index.js", "js"),
    ] {
        // The Mac's file system may not tell upper from lower case.
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if !path.exists() {
            fs::write(path, content).unwrap();
        }
    }
}

fn paths(spec: &BackupSpec) -> BTreeSet<PathBuf> {
    let dir = tempfile::tempdir().unwrap();
    let repo = open(&dir.path().join("repo"), small_chunks());
    let ran = run_spec(&repo, spec, &mut MemoryIndex::default(), None);
    assert!(ran.warnings.is_empty(), "{:?}", ran.warnings);
    repo.manifest(&ran.snapshot)
        .unwrap()
        .into_iter()
        .map(|entry| entry.path.0)
        .collect()
}

fn excluding(root: &Path, excludes: &Excludes) -> Result<BTreeSet<PathBuf>> {
    let mut spec = spec(root);
    spec.scan.filter = Some(Arc::new(Selection::new(excludes)?));
    Ok(paths(&spec))
}

#[test]
fn each_option_leaves_out_what_restic_documents() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("src").canonicalize().unwrap_or_else(|_| {
        fs::create_dir(dir.path().join("src")).unwrap();
        dir.path().join("src").canonicalize().unwrap()
    });
    tree(&root);
    let all = excluding(&root, &Excludes::default()).unwrap();
    let list = dir.path().join("excludes");
    fs::write(&list, "# comment\n\n*.log\n!keep.log\n").unwrap();
    let patterns = |lines: &[&str]| Excludes {
        patterns: lines.iter().map(|&line| line.into()).collect(),
        ..Excludes::default()
    };
    let absolute = format!("{}/work/foo", root.display());
    let outside = format!("{}/foo", root.display());
    let table: Vec<(&str, Excludes, Vec<&str>)> = vec![
        (
            "a name at any depth",
            patterns(&["bar.o"]),
            vec!["work/foo/bar.o", "work/foo/deep/x/bar.o"],
        ),
        (
            "a wildcard stops at a slash",
            patterns(&["work/*/bar.c", "work/*/x/bar.o"]),
            vec!["work/foo/bar.c"],
        ),
        (
            "two stars cross slashes",
            patterns(&["work/**/bar.o"]),
            vec!["work/foo/bar.o", "work/foo/deep/x/bar.o"],
        ),
        (
            "a path with a slash matches at any depth",
            patterns(&["foo/deep"]),
            vec!["work/foo/deep", "work/foo/deep/x", "work/foo/deep/x/bar.o"],
        ),
        (
            "a leading slash ties it to the root",
            patterns(&[&absolute, &outside]),
            all.iter()
                .filter(|path| path.starts_with("work/foo"))
                .map(|path| path.to_str().unwrap())
                .collect(),
        ),
        (
            "contents without the directory",
            patterns(&["deep/*"]),
            vec!["work/foo/deep/x", "work/foo/deep/x/bar.o"],
        ),
        (
            "the last match decides",
            patterns(&["*.log", "!keep.log"]),
            vec!["work/foo.log"],
        ),
        (
            "an order that takes back nothing",
            patterns(&["!keep.log", "*.log"]),
            vec!["work/foo.log", "work/keep.log"],
        ),
        (
            "nothing below an excluded directory comes back",
            patterns(&["deep", "!deep/x/bar.o"]),
            vec!["work/foo/deep", "work/foo/deep/x", "work/foo/deep/x/bar.o"],
        ),
        (
            "a regular expression on the whole path",
            patterns(&["re:/foo\\.(log|txt)$"]),
            vec!["work/foo.log"],
        ),
        (
            "a regular expression taken back",
            patterns(&["*.log", "!re:keep"]),
            vec!["work/foo.log"],
        ),
        (
            "without regard to case",
            Excludes {
                ignore_case: vec!["LARGE".into(), "re:FOO\\.LOG".into()],
                ..Excludes::default()
            },
            vec!["work/large", "work/foo.log"],
        ),
        (
            "with regard to case",
            patterns(&["LARGE", "re:FOO\\.LOG"]),
            vec![],
        ),
        (
            "a file of patterns",
            Excludes {
                files: vec![list.clone().into()],
                ..Excludes::default()
            },
            vec!["work/foo.log"],
        ),
        (
            "cache directories keep their tag",
            Excludes {
                caches: true,
                ..Excludes::default()
            },
            vec!["cache/data", "cache/data/blob"],
        ),
        (
            "a marker file stays and its neighbours go",
            Excludes {
                if_present: vec![".nobackup".into()],
                ..Excludes::default()
            },
            vec!["marked/sub", "marked/sub/data"],
        ),
        (
            "a marker with a header",
            Excludes {
                if_present: vec!["CACHEDIR.TAG:not a sig".into()],
                ..Excludes::default()
            },
            vec!["fake/data"],
        ),
        (
            "files over a size",
            Excludes {
                larger_than: Some(9),
                ..Excludes::default()
            },
            vec!["cache/CACHEDIR.TAG", "fake/CACHEDIR.TAG", "work/large"],
        ),
        (
            "a file of exactly the size stays",
            Excludes {
                larger_than: Some(10),
                ..Excludes::default()
            },
            vec!["cache/CACHEDIR.TAG", "fake/CACHEDIR.TAG"],
        ),
        (
            "a preset",
            Excludes {
                presets: vec!["node_modules".into()],
                ..Excludes::default()
            },
            vec![
                "node_modules",
                "node_modules/pkg",
                "node_modules/pkg/index.js",
            ],
        ),
    ];
    for (name, excludes, gone) in table {
        let left = excluding(&root, &excludes).unwrap();
        let mut missing: Vec<_> = all.difference(&left).collect();
        // `BAR.O` is there only where names differ by case.
        missing.retain(|path| !path.ends_with("BAR.O") || gone.contains(&"work/foo/BAR.O"));
        let mut gone: Vec<_> = gone.into_iter().map(PathBuf::from).collect();
        gone.sort();
        assert_eq!(missing, gone.iter().collect::<Vec<_>>(), "{name}");
        assert!(left.is_subset(&all));
    }
}

#[test]
fn mistakes_are_errors_and_not_ignored() {
    let error = |excludes: Excludes| -> Error { Selection::new(&excludes).unwrap_err() };
    for pattern in ["re:(", "", "!"] {
        error(Excludes {
            patterns: vec![pattern.into()],
            ..Excludes::default()
        });
    }
    error(Excludes {
        presets: vec!["everything".into()],
        ..Excludes::default()
    });
    error(Excludes {
        files: vec!["/nonexistent/list".into()],
        ..Excludes::default()
    });
    error(Excludes {
        if_present: vec!["a/b".into()],
        ..Excludes::default()
    });
}

#[test]
fn a_pattern_covers_what_is_below_it() {
    let patterns = Patterns::new([("/home/*/tmp", false), ("*.iso", false)]).unwrap();
    assert!(patterns.covers(Path::new("/home/a/tmp"), true));
    assert!(patterns.covers(Path::new("/home/a/tmp/x/y"), false));
    assert!(patterns.covers(Path::new("/srv/a.iso"), false));
    assert!(!patterns.covers(Path::new("/home/a/tmpfile"), false));
}

#[test]
fn lists_of_files_expand_wildcards_only_in_the_plain_form() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a1", "a2", "b[1]"] {
        fs::write(dir.path().join(name), name).unwrap();
    }
    let at = |name: &str| dir.path().join(name);
    let lines = format!(
        "# comment\n\n{}\r\n{}\n",
        at("a*").display(),
        at("b[1]").display()
    );
    let found = files_from(lines.as_bytes(), false).unwrap();
    assert_eq!(found, [at("a1"), at("a2"), at("b[1]")]);
    assert!(files_from(at("none*").to_str().unwrap().as_bytes(), false).is_err());

    let raw = b"#not a comment\0a*\0line\nbreak\0\xff\0";
    let found = files_from(raw.as_slice(), true).unwrap();
    assert_eq!(found.len(), 4);
    assert_eq!(found[1], Path::new("a*"));
    assert_eq!(found[2], Path::new("line\nbreak"));
}

#[test]
fn sources_keep_their_absolute_paths_and_the_way_to_them() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    tree(&root);
    let mut spec = spec(&root);
    spec.sources = ["work/foo", "cache", "work/large", "work", "cache"]
        .iter()
        .map(|path| Source::absolute(&root.join(path)).unwrap())
        .collect();
    let found = paths(&spec);
    let base = root.strip_prefix("/").unwrap();
    for part in base.ancestors().filter(|path| !path.as_os_str().is_empty()) {
        assert!(found.contains(part), "{part:?}");
    }
    for path in ["work", "work/foo/bar.c", "work/large", "cache/data/blob"] {
        assert!(found.contains(&base.join(path)), "{path}");
    }
    assert!(!found.contains(&base.join("marked")));

    // Two ways to write the same place.
    let source = Source::absolute(&root.join("work/../cache/./data")).unwrap();
    assert_eq!(source.disk, root.join("cache/data"));
}

#[test]
fn a_source_behind_a_symlink_has_directories_above_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    tree(&root);
    std::os::unix::fs::symlink(root.join("work"), root.join("alias")).unwrap();
    let mut spec = spec(&root);
    spec.sources = vec![Source::absolute(&root.join("alias/foo")).unwrap()];
    let found = paths(&spec);
    let base = root.strip_prefix("/").unwrap();
    assert!(found.contains(&base.join("alias/foo/bar.c")));
}
