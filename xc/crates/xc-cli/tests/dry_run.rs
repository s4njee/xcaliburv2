//! `--dry-run` writes nothing and says what the real command then does (backlog SEL-4).
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root.join("work"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

/// Every path below `dir`, with a file's contents and when it was last changed.
type Tree = BTreeMap<String, (Option<Vec<u8>>, std::time::SystemTime)>;

fn tree(dir: &Path) -> Tree {
    fn add(dir: &Path, prefix: &str, found: &mut Tree) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let name = format!("{prefix}{}", entry.file_name().to_str().unwrap());
            let metadata = entry.path().symlink_metadata().unwrap();
            let text = metadata.is_file().then(|| fs::read(entry.path()).unwrap());
            found.insert(name.clone(), (text, metadata.modified().unwrap()));
            if metadata.is_dir() {
                add(&entry.path(), &format!("{name}/"), found);
            }
        }
    }
    let mut found = Tree::new();
    add(dir, "", &mut found);
    found
}

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join("work").join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// Run `args` with --dry-run and then without, and check that the first changed nothing, that both
/// end the same way, and that the files it named are those that the second one wrote.
fn check(root: &Path, args: &[&str]) -> String {
    let work = root.join("work");
    let before = tree(&work);
    let planned = xc(root, &[args, &["--dry-run"]].concat());
    assert!(before == tree(&work), "{args:?} changed something");
    let real = xc(root, args);
    assert_eq!(
        planned.status.code(),
        real.status.code(),
        "{args:?}: {planned:?} {real:?}"
    );
    let plan = text(&planned.stdout);
    if !real.status.success() {
        return plan + &text(&planned.stderr);
    }
    let after = tree(&work);
    let written: Vec<_> = after
        .iter()
        .filter(|(name, (text, _))| {
            text.is_some()
                && !name.ends_with('~')
                && before.get(*name).map(|(text, _)| text) != Some(text)
        })
        .map(|(name, _)| name.clone())
        .collect();
    let mut named: Vec<_> = plan
        .lines()
        .filter_map(|line| {
            line.strip_prefix("Would write ")
                .or_else(|| line.strip_prefix("Would replace "))
        })
        .filter(|line| !line.ends_with('/'))
        .map(|line| line.rsplit_once(" (").unwrap().0.to_owned())
        .collect();
    named.sort();
    assert_eq!(named, written, "{args:?}: {plan}");
    plan
}

fn archives(root: &Path) -> Vec<&'static str> {
    fs::create_dir_all(root.join("work")).unwrap();
    for (name, text) in [
        ("p/a.txt", "aaaa"),
        ("p/b.txt", "bb"),
        ("p/sub/c.txt", "c"),
        ("p/._a.txt", "finder"),
        ("loose.txt", "loose"),
    ] {
        write(root, name, text);
    }
    let mut suffixes = vec!["tar", "tar.zst"];
    if cfg!(feature = "libarchive") {
        suffixes.push("zip");
    }
    for suffix in &suffixes {
        for (name, inputs) in [("one", &["p"][..]), ("many", &["p", "loose.txt"])] {
            let archive = format!("{name}.{suffix}");
            let output = xc(root, &[&["create", &archive], inputs].concat());
            assert!(output.status.success(), "{output:?}");
        }
    }
    fs::remove_dir_all(root.join("work/p")).unwrap();
    fs::remove_file(root.join("work/loose.txt")).unwrap();
    suffixes
}

#[test]
fn an_extraction_does_what_its_dry_run_says() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for suffix in archives(root) {
        let one = format!("one.{suffix}");
        let many = format!("many.{suffix}");
        let plan = check(root, &["extract", &one]);
        assert!(plan.contains("Would write p/a.txt (4 B)"), "{plan}");
        assert!(plan.contains("Dry run: ") && plan.contains("Nothing was written."));
        assert_eq!(plan.contains("Finder metadata"), suffix == "zip", "{plan}");

        // A second time, everything is there already.
        let refused = check(root, &["extract", &one]);
        assert!(refused.contains("Would refuse p/a.txt"), "{refused}");
        assert!(refused.contains("--skip-existing"), "{refused}");
        let work = root.join("work");
        fs::write(work.join("p/a.txt"), "mine").unwrap();
        let kept = check(root, &["extract", &one, "--skip-existing"]);
        assert!(kept.contains("Would skip p/a.txt"), "{kept}");
        check(root, &["extract", &one, "p/a.txt", "--overwrite"]);
        assert_eq!(fs::read(work.join("p/a.txt")).unwrap(), b"aaaa");
        check(root, &["extract", &one, "p/a.txt", "--rename"]);
        assert!(work.join("p/a (2).txt").exists());

        // Several roots go into a folder of their own, and into the next one after that.
        for number in ["", "-2"] {
            let plan = check(root, &["extract", &many]);
            let folder = format!("Would write many{number}/loose.txt");
            assert!(plan.contains(&folder), "{plan}");
        }
        check(root, &["extract", &many, "-C", "new/deep"]);
        check(root, &["extract", &many, "--glob", "**/*.txt", "-C", "x"]);
        check(
            root,
            &["extract", &one, "--strip-components", "1", "-C", "y"],
        );
        for limit in [["--max-entries", "2"], ["--max-size", "5"]] {
            let args = [&["extract", &many, "-C", "limited"][..], &limit].concat();
            let stopped = check(root, &args);
            assert!(stopped.contains(limit[0]), "{stopped}");
            let _ = fs::remove_dir_all(work.join("limited"));
        }
        for made in ["p", "many", "many-2", "new", "x", "y"] {
            fs::remove_dir_all(work.join(made)).unwrap();
        }
    }
}

#[test]
fn an_unsafe_member_is_refused_by_both() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("work")).unwrap();
    let mut archive = tar::Builder::new(fs::File::create(root.join("work/bad.tar")).unwrap());
    let mut header = tar::Header::new_gnu();
    header.as_gnu_mut().unwrap().name[..11].copy_from_slice(b"../evil.txt");
    header.set_size(1);
    header.set_mode(0o644);
    header.set_cksum();
    archive.append(&header, &b"x"[..]).unwrap();
    archive.finish().unwrap();
    let plan = check(root, &["extract", "bad.tar", "-C", "out"]);
    assert!(plan.contains("Would refuse ../evil.txt"), "{plan}");
    assert!(!root.join("evil.txt").exists());
}

#[test]
fn a_raw_stream_has_a_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "log", "text");
    assert!(xc(root, &["compress", "log"]).status.success());
    let before = tree(&root.join("work"));
    let refused = xc(root, &["extract", "log.zst", "--dry-run"]);
    assert_eq!(refused.status.code(), Some(6), "{refused:?}");
    let replaced = xc(root, &["extract", "log.zst", "--dry-run", "--overwrite"]);
    assert!(text(&replaced.stdout).contains("Would replace"));
    assert!(before == tree(&root.join("work")));

    let stdin = xc(root, &["extract", "-", "--dry-run"]);
    assert_eq!(stdin.status.code(), Some(2), "{stdin:?}");
}

#[test]
fn a_creation_does_what_its_dry_run_says() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "p/a.txt", "aaaa");
    write(root, "p/skip.tmp", "");
    write(root, "p/sub/c.txt", "c");
    write(root, "taken.tar", "mine");
    let work = root.join("work");
    let before = tree(&work);
    let args = |archive| {
        [
            "create",
            archive,
            "p",
            "--exclude",
            "*.tmp",
            "--prefix",
            "v1",
        ]
    };
    for extra in [
        &[][..],
        &["--manifest", "--checksum", "--verify"],
        &["--split-size", "1M"],
        // No password or key is asked for.
        &["--encrypt", "age"],
    ] {
        let planned = xc(
            root,
            &[&args("out.tar.zst")[..], &["--dry-run"], extra].concat(),
        );
        assert!(planned.status.success(), "{extra:?}: {planned:?}");
        assert!(before == tree(&work), "{extra:?}");
        let plan = text(&planned.stdout);
        assert!(plan.contains("Would add v1/p/a.txt (4 B)"), "{plan}");
        assert!(plan.contains("into out.tar.zst, 5 B before"), "{plan}");
        assert!(text(&planned.stderr).contains("left out 1 file"));
        let mut named: Vec<_> = plan
            .lines()
            .filter_map(|line| line.strip_prefix("Would add "))
            .map(|line| line.split(" (").next().unwrap().to_owned())
            .collect();
        named.sort();
        if extra.is_empty() {
            assert!(xc(root, &args("out.tar.zst")).status.success());
            let listed = xc(root, &["list", "out.tar.zst"]);
            let mut stored: Vec<_> = text(&listed.stdout).lines().map(str::to_owned).collect();
            stored.sort();
            assert_eq!(named, stored);
            fs::remove_file(work.join("out.tar.zst")).unwrap();
        }
    }
    let taken = xc(root, &[&args("taken.tar")[..], &["--dry-run"]].concat());
    assert_eq!(taken.status.code(), Some(6), "{taken:?}");
}

#[test]
fn a_dry_run_estimates_the_size() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // 12 MiB in files of many sizes. The later ones compress less.
    let mut state = 1u64;
    for number in 0..60u64 {
        let mut contents = String::new();
        while contents.len() < (number as usize % 7 + 1) * 50_000 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let word = (state >> 40) % (100 + number * 50);
            contents.push_str(&format!("word{} ", word * word));
        }
        write(root, &format!("many/{number}.txt"), &contents);
    }
    write(root, "small/one.txt", "too small to wait for");
    for (archive, level) in [("a.tar.zst", "3"), ("a.tar.gz", "6"), ("a.tar.xz", "1")] {
        let args = ["create", "--level", level, archive, "many"];
        let dry = xc(root, &[&args[..], &["--dry-run"]].concat());
        assert!(dry.status.success(), "{dry:?}");
        let plan = text(&dry.stdout);
        let line = plan.lines().last().unwrap();
        assert!(line.starts_with("Estimate: about "), "{line}");
        assert!(xc(root, &args).status.success());
        let size = fs::metadata(root.join("work").join(archive)).unwrap().len() as f64;
        let words: Vec<&str> = line.split(' ').collect();
        assert_eq!(words[3], "MiB", "{line}");
        let guess = words[2].parse::<f64>().unwrap() * f64::from(1 << 20);
        assert!((0.9..1.1).contains(&(guess / size)), "{line}, not {size}");
    }
    for args in [
        ["create", "a.tar", "many"],
        ["create", "b.tar.zst", "small"],
    ] {
        let dry = xc(root, &[&args[..], &["--dry-run"]].concat());
        assert!(!text(&dry.stdout).contains("Estimate"), "{dry:?}");
    }
}

#[test]
fn a_budget_chooses_the_level() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut state = 1u64;
    let mut contents = String::new();
    while contents.len() < 3 << 20 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let word = (state >> 40) % 3000;
        contents.push_str(&format!("word{} ", word * word));
    }
    write(root, "many/text", &contents);
    write(root, "many/empty", "");

    // Time for every level: the last one, which takes far less than this for so little.
    let created = xc(root, &["create", "--budget", "10m", "a.tar.gz", "many"]);
    assert!(created.status.success(), "{created:?}");
    assert!(
        text(&created.stderr).contains("level 9: about"),
        "{created:?}"
    );
    assert!(
        xc(root, &["create", "--level", "9", "b.tar.gz", "many"])
            .status
            .success()
    );
    let size = |name| fs::metadata(root.join("work").join(name)).unwrap().len();
    assert_eq!(size("a.tar.gz"), size("b.tar.gz"));

    let dry = xc(
        root,
        &["create", "--dry-run", "--budget", "1m", "c.tar.zst", "many"],
    );
    let plan = text(&dry.stdout);
    for end in [
        "Within 1:00:",
        ".tar.zst  level",
        ".tar.xz   level",
        ".tar.gz   level",
    ] {
        assert!(plan.contains(end), "{end}: {plan}");
    }
    assert!(!root.join("work/c.tar.zst").exists());

    // Nothing to measure.
    assert!(
        xc(
            root,
            &["create", "--budget", "1s", "d.tar.zst", "many/empty"]
        )
        .status
        .success()
    );
    for args in [
        &["create", "--budget", "1m", "e.zip", "many"][..],
        &["create", "--budget", "1m", "e.tar", "many"],
        &[
            "create", "--budget", "1m", "--level", "3", "e.tar.gz", "many",
        ],
        &["create", "--budget", "1m", "--fast", "e.tar.gz", "many"],
        &["create", "--budget", "5", "e.tar.gz", "many"],
        &["create", "--budget", "0s", "e.tar.gz", "many"],
    ] {
        assert!(!xc(root, args).status.success(), "{args:?}");
    }
}
