//! The walker against a real folder tree.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use xx_search::{Hit, Options, Query, search};

#[cfg(windows)]
const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;

fn tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for folder in ["docs/2026", "photos", ".config", "project/target"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    fs::write(root.join("docs/Q3 report.pdf"), b"%PDF fake").unwrap();
    fs::write(
        root.join("docs/2026/invoice.txt"),
        b"Invoice\nTotal due: 120 EUR\n",
    )
    .unwrap();
    fs::write(root.join("docs/notes.md"), b"# notes\nnothing here\n").unwrap();
    fs::write(root.join("photos/IMG_0001.JPG"), vec![0xffu8; 4000]).unwrap();
    fs::write(root.join("photos/IMG_0002.jpg"), vec![0xffu8; 10]).unwrap();
    fs::write(root.join(".config/report.conf"), b"report").unwrap();
    fs::write(root.join("project/.gitignore"), b"target/\n").unwrap();
    fs::write(root.join("project/target/report.o"), b"\0\0total due\0").unwrap();
    fs::write(
        root.join("project/main.rs"),
        b"fn main() { /* total due */ }",
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("docs", root.join("docs-link")).unwrap();
    #[cfg(windows)]
    match std::os::windows::fs::symlink_dir("docs", root.join("docs-link")) {
        Err(error) if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) => {
            make_junction(&root.join("docs-link"), &root.join("docs"));
        }
        result => result.unwrap(),
    }
    dir
}

fn run(root: &Path, query: &str, options: &Options) -> BTreeSet<String> {
    let query = Query::parse(query, &xx_search::now()).unwrap();
    let hits = Mutex::new(Vec::<Hit>::new());
    let stats = search(root, &query, options, &AtomicBool::new(false), &|batch| {
        hits.lock().unwrap().extend(batch)
    })
    .unwrap();
    let hits = hits.into_inner().unwrap();
    assert_eq!(stats.matched as usize, hits.len());
    let names: BTreeSet<String> = hits
        .iter()
        .map(|hit| {
            hit.path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
        })
        .collect();
    assert_eq!(names.len(), hits.len(), "no hit twice");
    names
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn names_search_every_level_and_skip_hidden_by_default() {
    let dir = tree();
    let options = Options::default();
    assert_eq!(
        run(dir.path(), "report", &options),
        set(&["docs/Q3 report.pdf", "project/target/report.o"])
    );
    let hidden = Options {
        hidden: true,
        ..Options::default()
    };
    assert!(run(dir.path(), "report", &hidden).contains(".config/report.conf"));
}

/// MAC-X2: picking from the Kind, Tag and Date menus gives what typing the terms gives.
#[test]
fn token_menus_and_typed_terms_find_the_same() {
    use xx_search::query::with_token;
    let dir = tree();
    let opts = Options::default();
    let picked = with_token("report", &["kind", "type"], Some("document"));
    let picked = with_token(&picked, &["modified", "date"], Some("today"));
    assert_eq!(picked, "report kind:document modified:today");
    let found = run(dir.path(), &picked, &opts);
    assert_eq!(
        found,
        run(dir.path(), "report kind:document modified:today", &opts)
    );
    assert_eq!(found, BTreeSet::from(["docs/Q3 report.pdf".to_owned()]));
    // Back to "Any": the term goes, and so do the results it held back.
    let any = with_token(&picked, &["kind", "type"], None);
    assert_eq!(
        run(dir.path(), &any, &opts),
        run(dir.path(), "report modified:today", &opts)
    );
}

#[test]
fn gitignore_is_a_toggle() {
    let dir = tree();
    let ignoring = Options {
        gitignore: true,
        ..Options::default()
    };
    assert_eq!(
        run(dir.path(), "report", &ignoring),
        set(&["docs/Q3 report.pdf"])
    );
}

#[test]
fn filters_combine() {
    let dir = tree();
    let options = Options::default();
    assert_eq!(
        run(dir.path(), "kind:image size:>1KB", &options),
        set(&["photos/IMG_0001.JPG"])
    );
    assert_eq!(
        run(dir.path(), "kind:folder", &options),
        set(&["docs", "docs/2026", "photos", "project", "project/target"])
    );
    assert_eq!(
        run(dir.path(), "ext:jpg -size:tiny", &options),
        set(&[]),
        "both images are under 16 KB"
    );
    assert_eq!(
        run(dir.path(), "path:2026", &options),
        set(&["docs/2026", "docs/2026/invoice.txt"])
    );
    // A link is found as itself and never followed.
    assert_eq!(run(dir.path(), "kind:link", &options), set(&["docs-link"]));
}

#[test]
fn content_is_case_insensitive_text_only() {
    let dir = tree();
    let options = Options::default();
    assert_eq!(
        run(dir.path(), "content:\"TOTAL DUE\"", &options),
        set(&["docs/2026/invoice.txt", "project/main.rs"]),
        "the binary .o with a NUL is skipped"
    );
    assert_eq!(
        run(dir.path(), "ext:md -content:total", &options),
        set(&["docs/notes.md"])
    );
    let small = Options {
        content_limit: 10,
        ..Options::default()
    };
    assert!(
        run(dir.path(), "content:total", &small).is_empty(),
        "files over the limit aren't read"
    );
}

#[test]
fn tags_come_from_the_files() {
    let dir = tree();
    let file = dir.path().join("docs/notes.md");
    if xx_core::tags::write(&file, &["Invoice".into(), "2026".into()]).is_err() {
        return; // A filesystem without user xattrs.
    }
    assert_eq!(
        run(dir.path(), "tag:invoice", &Options::default()),
        set(&["docs/notes.md"])
    );
}

#[test]
fn cancelling_stops_early_and_batches_arrive_in_pieces() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..500 {
        fs::write(dir.path().join(format!("f{i:03}.txt")), b"x").unwrap();
    }
    let query = Query::parse("ext:txt", &xx_search::now()).unwrap();
    let options = Options {
        threads: 1,
        batch: 50,
        ..Options::default()
    };
    let batches = Mutex::new(Vec::new());
    let stats = search(
        dir.path(),
        &query,
        &options,
        &AtomicBool::new(false),
        &|batch| batches.lock().unwrap().push(batch.len()),
    )
    .unwrap();
    let batches = batches.into_inner().unwrap();
    assert_eq!(stats.matched, 500);
    assert_eq!(batches.iter().sum::<usize>(), 500);
    assert!(batches.len() >= 10, "{batches:?}");

    let cancel = AtomicBool::new(true);
    let stats = search(dir.path(), &query, &options, &cancel, &|_| {}).unwrap();
    assert!(stats.cancelled);
    assert_eq!(stats.matched, 0);
}

/// Spotlight on the Mac it runs on (MAC-X1): how soon the first results of a search of the home
/// folder come, and that every one is checked. Depends on what that Mac has indexed, so only
/// by hand: `cargo test -p xx-search --test search -- --ignored --nocapture`.
/// `XX_SPOTLIGHT_QUERY` picks the query (`report` by default).
#[cfg(target_os = "macos")]
#[test]
#[ignore]
fn spotlight_answers_the_home_folder_quickly() {
    use std::time::Instant;
    use xx_search::index::{Backend, Indexes, Plan, plan, search_index};
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let text = std::env::var("XX_SPOTLIGHT_QUERY").unwrap_or_else(|_| "report".into());
    let query = Query::parse(&text, &xx_search::now()).unwrap();
    let options = Options::default();
    let started = Instant::now();
    let setting = xx_core::config::SearchIndex::Auto;
    let Plan::Index(run) = plan(setting, &home, &query, &options, &Indexes::detect()) else {
        panic!("Spotlight should answer for the home folder");
    };
    assert_eq!(run.backend, Backend::Spotlight);
    let planned = started.elapsed();
    let first = Mutex::new(None);
    let hits = Mutex::new(Vec::<Hit>::new());
    let cancel = AtomicBool::new(false);
    let stats = search_index(&run, &home, &query, &options, &cancel, &|batch| {
        first.lock().unwrap().get_or_insert(started.elapsed());
        hits.lock().unwrap().extend(batch);
    })
    .unwrap();
    let hits = hits.into_inner().unwrap();
    println!(
        "“{text}”: planned in {planned:?}, first results after {:?}, {} found of {} from \
         Spotlight in {:?}",
        first.into_inner().unwrap(),
        hits.len(),
        stats.visited,
        started.elapsed()
    );
    for hit in hits.iter().take(5) {
        println!("  {}", hit.path.display());
    }
    assert!(hits.iter().all(|hit| hit.path.starts_with(&home)));
}

/// MAC-X3 and MAC-X2 against the real index: a Finder Smart Folder's raw query finds what
/// `mdfind` finds, and This Mac (`/`) answers. `cargo test -p xx-search --test search --
/// --ignored smart` on a Mac.
#[cfg(target_os = "macos")]
#[test]
#[ignore]
fn smart_folder_queries_find_what_mdfind_finds() {
    use std::collections::BTreeSet;
    use std::time::Instant;
    use xx_search::index::{Indexes, Plan, plan, search_index, spotlight_run};
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let raw = std::env::var("XX_SPOTLIGHT_RAW").unwrap_or_else(|_| {
        "(kMDItemContentTypeTree = \"public.image\"cd) && \
         (kMDItemFSContentChangeDate >= $time.today(-30))"
            .into()
    });
    let started = Instant::now();
    let found = Mutex::new(BTreeSet::new());
    let run = spotlight_run(&raw, &home);
    let stats = search_index(
        &run,
        &home,
        &Query::default(),
        &Options::default(),
        &AtomicBool::new(false),
        &|batch| {
            found
                .lock()
                .unwrap()
                .extend(batch.into_iter().map(|hit| hit.path))
        },
    )
    .unwrap();
    let ours = found.into_inner().unwrap();
    let output = std::process::Command::new("/usr/bin/mdfind")
        .arg("-onlyin")
        .arg(&home)
        .arg(&raw)
        .output()
        .unwrap();
    let theirs: BTreeSet<std::path::PathBuf> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(std::path::PathBuf::from)
        .filter(|path| path.symlink_metadata().is_ok())
        .collect();
    println!(
        "raw query: {} found ({} from Spotlight) in {:?}; mdfind {}",
        ours.len(),
        stats.visited,
        started.elapsed(),
        theirs.len()
    );
    let missing: Vec<_> = theirs.difference(&ours).take(5).collect();
    let extra: Vec<_> = ours.difference(&theirs).take(5).collect();
    // Files can come and go between the two lookups; a few differences are allowed.
    let differ = theirs.symmetric_difference(&ours).count();
    assert!(
        differ * 50 <= theirs.len().max(50),
        "missing {missing:?}, extra {extra:?}"
    );

    // This Mac: the root plans as Spotlight for every volume.
    let query = Query::parse("report", &xx_search::now()).unwrap();
    let setting = xx_core::config::SearchIndex::Spotlight;
    let root = std::path::Path::new("/");
    let started = Instant::now();
    let Plan::Index(run) = plan(
        setting,
        root,
        &query,
        &Options::default(),
        &Indexes::detect(),
    ) else {
        panic!("This Mac should be Spotlight's");
    };
    let first = Mutex::new(None);
    let count = Mutex::new(0usize);
    search_index(
        &run,
        root,
        &query,
        &Options::default(),
        &AtomicBool::new(false),
        &|b| {
            first.lock().unwrap().get_or_insert(started.elapsed());
            *count.lock().unwrap() += b.len();
        },
    )
    .unwrap();
    println!(
        "This Mac, “report”: first after {:?}, {} found in {:?}",
        first.into_inner().unwrap(),
        count.into_inner().unwrap(),
        started.elapsed()
    );
}

/// S35: words typed alone also look inside files, and names to pass over take their contents
/// with them.
#[test]
fn search_defaults_look_inside_files_and_pass_over_names() {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in [
        ("invoice.txt", "nothing"),
        ("notes.txt", "the Invoice is late"),
        ("other.txt", "nothing"),
        ("invoice.o", "binary"),
        ("node_modules/invoice.js", "invoice"),
        ("src/a.txt", "invoice"),
    ] {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let globs = ["node_modules", "*.o", "["].map(String::from);
    let options = Options {
        exclude: xx_core::hidden::NameGlobs::new(&globs),
        ..Options::default()
    };
    let found = |text: &str, contents: bool| {
        let query = Query::parse_with(text, &xx_search::now(), contents).unwrap();
        let hits = std::sync::Mutex::new(Vec::new());
        let sink = |batch: Vec<xx_search::Hit>| hits.lock().unwrap().extend(batch);
        search(dir.path(), &query, &options, &Default::default(), &sink).unwrap();
        let mut names: Vec<String> = (hits.into_inner().unwrap().iter())
            .map(|hit| {
                hit.path
                    .strip_prefix(dir.path())
                    .unwrap()
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/")
            })
            .collect();
        names.sort();
        names
    };
    assert_eq!(found("invoice", false), ["invoice.txt"]);
    assert_eq!(
        found("invoice", true),
        ["invoice.txt", "notes.txt", "src/a.txt"]
    );
    assert_eq!(found("name:invoice", true), ["invoice.txt"]);
    assert_eq!(found("ext:txt -invoice", true), ["other.txt"]);
}

/// V13: what Finder hides without a dot, as it does `~/Library`, is hidden from searches too.
#[cfg(target_os = "macos")]
#[test]
fn items_the_mac_hides_are_skipped_like_dot_files() {
    let dir = tree();
    for name in ["photos", "docs/notes.md"] {
        let hide = std::process::Command::new("chflags")
            .arg("hidden")
            .arg(dir.path().join(name))
            .status();
        assert!(hide.unwrap().success());
    }
    let options = Options::default();
    assert_eq!(run(dir.path(), "kind:image", &options), set(&[]));
    assert_eq!(run(dir.path(), "notes", &options), set(&[]));
    // A hidden folder that is searched itself is not skipped.
    let photos = dir.path().join("photos");
    assert_eq!(run(&photos, "kind:image", &options).len(), 2);
    let options = Options {
        hidden: true,
        ..Options::default()
    };
    assert_eq!(run(dir.path(), "kind:image", &options).len(), 2);
    assert_eq!(run(dir.path(), "notes", &options), set(&["docs/notes.md"]));
}

/// S35: an archive is a result for the names in it, only when asked to look.
#[test]
fn names_inside_archives() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in [
        "in/deep/Q3 report.pdf",
        "in/deep/old.txt",
        "in/.hidden/report.txt",
        "in/a.txt",
    ] {
        let file = root.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, b"words").unwrap();
    }
    let tar = |name: &str, how: &str, what: &[&str]| {
        // Another program may be called `tar` on Windows, and takes `C:` for a machine.
        let program = if cfg!(windows) {
            r"C:\Windows\System32\tar.exe"
        } else {
            "tar"
        };
        let done = std::process::Command::new(program)
            .arg("-C")
            .arg(root.join("in"))
            .arg(how)
            .arg(root.join(name))
            .args(what)
            .status()
            .unwrap();
        assert!(done.success());
    };
    // Without a member for the folder `deep`.
    tar(
        "plain.tar",
        "-cf",
        &["deep/Q3 report.pdf", "deep/old.txt", ".hidden/report.txt"],
    );
    tar("small.tar.gz", "-czf", &["a.txt", "deep/Q3 report.pdf"]);
    tar("report.tar", "-cf", &["deep/Q3 report.pdf"]);
    fs::remove_dir_all(root.join("in")).unwrap();
    fs::write(
        root.join("broken.tar.gz"),
        &fs::read(root.join("small.tar.gz")).unwrap()[..60],
    )
    .unwrap();
    fs::write(root.join("not.tar"), b"just some text").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("plain.tar", root.join("link.tar")).unwrap();
    #[cfg(windows)]
    match std::os::windows::fs::symlink_file("plain.tar", root.join("link.tar")) {
        // The archive assertions and the separate directory-junction case
        // still run for accounts without Create Symbolic Links.
        Err(error) if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) => {}
        result => result.unwrap(),
    }

    let options = Options {
        archives: Some(xx_search::Archives::new(|path| {
            let name = path.to_string_lossy();
            name.ends_with(".tar") || name.ends_with(".tar.gz")
        })),
        ..Options::default()
    };
    let found = |text: &str, options: &Options| {
        let query = Query::parse(text, &xx_search::now()).unwrap();
        let hits = Mutex::new(BTreeSet::new());
        let stats = search(root, &query, options, &AtomicBool::new(false), &|batch| {
            hits.lock().unwrap().extend(batch.into_iter().map(|hit| {
                let name = hit.path.file_name().unwrap().to_string_lossy().into_owned();
                let inside = hit
                    .inside
                    .map(|i| format!("{}+{}", i.first.display(), i.more).replace('\\', "/"));
                (name, inside.unwrap_or_default())
            }))
        })
        .unwrap();
        (hits.into_inner().unwrap(), stats.errors)
    };
    let rows = |rows: &[(&str, &str)]| -> BTreeSet<(String, String)> {
        rows.iter()
            .map(|(a, b)| ((*a).into(), (*b).into()))
            .collect()
    };
    let (hits, errors) = found("report", &options);
    let pdf = "deep/Q3 report.pdf+0";
    assert_eq!(
        hits,
        rows(&[
            ("plain.tar", pdf),
            ("small.tar.gz", pdf),
            ("report.tar", "")
        ])
    );
    assert_eq!(errors, 1, "the cut one, not the one that is no archive");
    // Not asked to look.
    assert_eq!(
        found("report", &Options::default()).0,
        rows(&[("report.tar", "")])
    );
    // A folder that only its members name, and more than one match.
    assert_eq!(found("kind:folder deep", &options).0.len(), 3);
    let hidden = Options {
        hidden: true,
        ..options.clone()
    };
    let all = found("ext:pdf,txt", &hidden).0;
    let expected = ("plain.tar".into(), "deep/Q3 report.pdf+2".into());
    assert!(all.contains(&expected), "{all:?}");
    // Passed-over names.
    let without = Options {
        exclude: xx_core::hidden::NameGlobs::new(&["deep".to_owned()]),
        ..options.clone()
    };
    assert_eq!(found("report", &without).0, rows(&[("report.tar", "")]));
    // Every archive would answer these, or none can.
    for text in [
        "size:>1",
        "report tag:x",
        "old content:words",
        "-zzz modified:today",
    ] {
        assert!(
            found(text, &options)
                .0
                .iter()
                .all(|(_, inside)| inside.is_empty()),
            "{text}"
        );
    }
    // Too much to unpack: what was found stays, and the rest counts as unreadable.
    let mut little = options.clone();
    little.archives.as_mut().unwrap().unpacked_limit = 0;
    assert_eq!(found("report small", &little).1, 2);
}

/// Most Windows programs stop at 260 letters.
#[test]
fn finds_what_has_a_very_long_path() {
    let dir = tempfile::tempdir().unwrap();
    let deep = (0..4).fold(dir.path().to_owned(), |at, _| at.join("l".repeat(100)));
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("report.txt"), b"total due").unwrap();
    for query in ["report", "content:\"total due\""] {
        let found = run(dir.path(), query, &Options::default());
        assert_eq!(found.len(), 1, "{query}: {found:?}");
        assert!(found.iter().all(|path| path.ends_with("report.txt")));
    }
}

#[cfg(windows)]
fn make_junction(link: &Path, target: &Path) {
    let junction = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:XXPLORER_TEST_LINK -Target $env:XXPLORER_TEST_TARGET | Out-Null",
        ])
        .env("XXPLORER_TEST_LINK", link)
        .env("XXPLORER_TEST_TARGET", target)
        .output()
        .unwrap();
    assert!(junction.status.success(), "{junction:?}");
}

#[cfg(windows)]
#[test]
fn skips_a_junction_below_the_search_root() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("root");
    let elsewhere = work.path().join("elsewhere");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&elsewhere).unwrap();
    fs::write(root.join("report here.txt"), "local").unwrap();
    fs::write(elsewhere.join("report elsewhere.txt"), "outside").unwrap();
    make_junction(&root.join("junction"), &elsewhere);
    assert!(root.join("junction/report elsewhere.txt").is_file());
    assert_eq!(
        run(&root, "report", &Options::default()),
        set(&["report here.txt"])
    );
}

#[cfg(windows)]
#[test]
fn search_matches_cloud_names_without_requesting_downloads() {
    let root = tempfile::tempdir().unwrap();
    let cloud = xx_winapi::test_cloud::Cloud::new(root.path()).unwrap();
    cloud.file("report online.txt", b"total due").unwrap();
    cloud.folder("report folder").unwrap();
    fs::write(root.path().join("report here.txt"), b"total due").unwrap();
    let options = Options::default();
    assert_eq!(
        run(root.path(), "report", &options),
        set(&["report folder", "report here.txt", "report online.txt"])
    );
    assert_eq!(
        run(root.path(), "content:\"total due\"", &options),
        set(&["report here.txt"])
    );
    assert_eq!((cloud.downloads(), cloud.listings()), (0, 0));
}

#[cfg(windows)]
#[test]
fn searching_does_not_populate_online_only_cloud_folders() {
    let root = tempfile::tempdir().unwrap();
    let cloud = xx_winapi::test_cloud::Cloud::new(root.path()).unwrap();
    let online = cloud.unlisted_folder("report folder").unwrap();
    fs::write(root.path().join("report here.txt"), b"local").unwrap();
    let options = Options {
        gitignore: true,
        ..Options::default()
    };

    assert_eq!(
        run(root.path(), "report", &options),
        set(&["report folder", "report here.txt"])
    );
    assert_eq!(
        (cloud.downloads(), cloud.listings()),
        (0, 0),
        "nested search"
    );

    let mut direct = cloud.unlisted_folder("direct folder").unwrap();
    assert!(run(&direct, "report", &options).is_empty());
    assert_eq!(
        (cloud.downloads(), cloud.listings()),
        (0, 0),
        "direct search"
    );

    direct.push("child");
    let query = Query::parse("report", &xx_search::now()).unwrap();
    assert!(search(&direct, &query, &options, &AtomicBool::new(false), &|_| {}).is_err());
    assert_eq!(
        (cloud.downloads(), cloud.listings()),
        (0, 0),
        "search below an online folder"
    );
    assert!(xx_core::cloud::online_only(&online));
}
