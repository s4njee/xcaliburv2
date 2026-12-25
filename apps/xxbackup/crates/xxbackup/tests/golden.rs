//! FMT-7: this program reads the frozen repositories of every format version.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/golden");

const ID: &str = "20261219T000000Z-0123456789abcdef";

#[test]
fn frozen_repositories_can_be_read() {
    let mut count = 0;
    for version in fs::read_dir(GOLDEN).unwrap() {
        let version = version.unwrap().path();
        if !version.is_dir() {
            continue;
        }
        for file in fs::read_dir(&version).unwrap() {
            let file = file.unwrap().path();
            if file.extension().is_some_and(|ext| ext == "tar") {
                read(&file);
                count += 1;
            }
        }
    }
    assert!(count >= 5);
}

/// Run once per version of the format, after `write_golden` of xb-store.
#[test]
#[ignore = "writes the standalone repository of a new format version"]
fn write_the_standalone_repository() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let from = root.join("from");
    let newest = Path::new(GOLDEN).join("v1");
    tar::Archive::new(fs::File::open(newest.join("plain.tar")).unwrap())
        .unpack(&from)
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_xxbackup"))
        .arg("--repo")
        .arg(&from)
        .arg("--cache-dir")
        .arg(root.join("cache"))
        .args(["export", "latest"])
        .arg(root.join("to"))
        .args(["--encryption", "off", "--compression", "off"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let file = fs::File::create_new(newest.join("standalone.tar")).unwrap();
    let mut tar = tar::Builder::new(file);
    tar.mode(tar::HeaderMode::Deterministic);
    tar.append_dir_all(".", root.join("to")).unwrap();
    tar.finish().unwrap();
}

/// With tar and nothing else.
fn unpack(repo: &Path, target: &Path) {
    let commit = fs::read_dir(repo.join("snapshots")).unwrap().next();
    let commit = fs::read(commit.unwrap().unwrap().path().join("snapshot.json")).unwrap();
    let commit: serde_json::Value = serde_json::from_slice(&commit).unwrap();
    assert_eq!(commit["standalone"], true);
    fs::create_dir(target).unwrap();
    for part in commit["parts"].as_array().unwrap() {
        let id = part["id"].as_str().unwrap();
        let out = Command::new("tar")
            .arg("-xpf")
            .arg(repo.join(format!("parts/{}/{id}.tar", &id[..2])))
            .arg("-C")
            .arg(target)
            .output()
            .unwrap();
        // It cannot set the owner or an attribute everywhere.
        assert!(target.join("tree").is_dir(), "{out:?}");
    }
    assert_eq!(fs::read(target.join("tree/link")).unwrap(), b"contents");
    assert_eq!(fs::read(target.join("tree/chunks")).unwrap(), b"12345123");
    assert_eq!(fs::read(target.join("tree/sparse")).unwrap().len(), 8192);
}

fn read(file: &Path) {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    tar::Archive::new(fs::File::open(file).unwrap())
        .unpack(&repo)
        .unwrap();
    let standalone = file.file_stem().unwrap() == "standalone";
    // Another filesystem may refuse the name that is not text.
    if standalone && cfg!(target_os = "linux") {
        unpack(&repo, &temp.path().join("unpacked"));
    }
    let key = temp.path().join("key");
    let page = file.with_extension("html");
    if page.exists() {
        let page = fs::read_to_string(page).unwrap();
        let text = page.split_once("<pre id=\"key\">").unwrap().1;
        fs::write(&key, text.split_once('<').unwrap().0).unwrap();
    }
    let run = |args: &[&str]| -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xxbackup"));
        command.arg("--repo").arg(&repo).arg("--cache-dir");
        command.arg(temp.path().join("cache"));
        if key.exists() {
            command.arg("--identity").arg(&key);
        }
        let out = command.args(args).output().unwrap();
        assert!(out.status.success(), "{} {args:?}: {out:?}", file.display());
        out
    };
    run(&["check", "--read-data"]);
    run(&["check", "--storage"]);
    let snapshots: serde_json::Value =
        serde_json::from_slice(&run(&["snapshots", "--json"]).stdout).unwrap();
    let id = snapshots[0]["id"].as_str().unwrap();
    assert!(
        standalone && id.starts_with("20261219T000000Z-") || id == ID,
        "{id}"
    );
    assert_eq!(snapshots[0]["standalone"], standalone);
    assert_eq!(snapshots[0]["host"], "local");
    // Whole, in chunks, sparse and by its other name.
    let mut sparse = vec![0; 8192];
    sparse[4096..4100].copy_from_slice(b"data");
    for (path, content) in [
        ("/tree/renamed\n", &b"contents"[..]),
        ("/tree/link", b"contents"),
        ("/tree/chunks", b"12345123"),
        ("/tree/sparse", &sparse),
    ] {
        assert!(run(&["dump", "latest", path]).stdout == content, "{path:?}");
    }
    let listed = run(&["ls", "-R", "--json", "latest"]).stdout;
    // An export makes the first name of a hard link the file.
    let expected = if standalone {
        "ls-standalone.json"
    } else {
        "ls.json"
    };
    let expected = file.parent().unwrap().join(expected);
    if std::env::var_os("XCAL_BLESS").is_some() && !expected.exists() {
        fs::write(&expected, &listed).unwrap();
    }
    let json = |bytes: &[u8]| serde_json::from_slice::<serde_json::Value>(bytes).unwrap();
    assert_eq!(json(&listed), json(&fs::read(&expected).unwrap()));
}
