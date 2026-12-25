//! `--json`, `--jsonl`, `--error-format=json`, `list -0` and `list --format` (SCR-2). Every document is
//! checked against its schema in docs/, which allows no other fields.

use serde_json::Value;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::LazyLock;

const XC: &str = env!("CARGO_BIN_EXE_xc");

static SCHEMAS: LazyLock<HashMap<&str, jsonschema::Validator>> = LazyLock::new(|| {
    [
        ("report", include_str!("../../../docs/report.schema.json")),
        ("list", include_str!("../../../docs/list.schema.json")),
        ("diff", include_str!("../../../docs/diff.schema.json")),
        ("catalog", include_str!("../../../docs/catalog.schema.json")),
        ("find", include_str!("../../../docs/find.schema.json")),
        ("info", include_str!("../../../docs/info.schema.json")),
        ("key", include_str!("../../../docs/key.schema.json")),
        ("config", include_str!("../../../docs/config.schema.json")),
        ("doctor", include_str!("../../../docs/doctor.schema.json")),
        ("error", include_str!("../../../docs/error.schema.json")),
    ]
    .into_iter()
    .map(|(name, text)| {
        let schema: Value = serde_json::from_str(text).unwrap();
        (name, jsonschema::validator_for(&schema).unwrap())
    })
    .collect()
});

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(XC)
        .current_dir(root)
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .arg("--no-config")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// The JSON documents on each line of `text`, checked against a schema.
fn documents(schema: &str, text: &[u8]) -> Vec<Value> {
    let text = std::str::from_utf8(text).unwrap();
    text.lines().map(|line| document(schema, line)).collect()
}

fn document(schema: &str, text: &str) -> Value {
    let value: Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}: {text:?}"));
    let errors: Vec<_> = SCHEMAS[schema]
        .iter_errors(&value)
        .map(|error| error.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:#?}\n{value:#}");
    value
}

/// Run a command with `--json` and give its document.
fn json(root: &Path, args: &[&str]) -> Value {
    let args = [args, &["--json"]].concat();
    let output = run(root, &args);
    let mut found = documents("report", &output.stdout);
    assert_eq!(found.len(), 1, "{args:?}: {output:?}");
    let found = found.remove(0);
    assert_eq!(found["schema_version"], 1);
    assert_eq!(found["exit_code"], output.status.code().unwrap());
    assert_eq!(found["success"], output.status.success());
    assert_eq!(found["command"], args[0]);
    found
}

fn tree(root: &Path) {
    fs::create_dir_all(root.join("tree/folder")).unwrap();
    fs::write(root.join("tree/one"), "one").unwrap();
    fs::write(root.join("tree/folder/two"), "two two").unwrap();
    fs::hard_link(root.join("tree/one"), root.join("tree/same")).unwrap();
    symlink("one", root.join("tree/link")).unwrap();
}

#[test]
fn each_job_says_what_it_did() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);

    let planned = json(root, &["create", "a.tar", "tree", "--dry-run"]);
    assert_eq!(planned["plan"].as_array().unwrap().len(), 6);
    assert!(!root.join("a.tar").exists());
    let created = json(root, &["create", "a.tar", "tree"]);
    assert_eq!(
        [
            &created["entries"],
            &planned["entries"],
            &created["archive"]
        ],
        [&Value::from(6), &Value::from(6), &Value::from("a.tar")]
    );
    let again = json(root, &["create", "a.tar", "tree"]);
    assert_eq!(again["error"]["code"], "conflict");
    assert!(
        again["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("--overwrite")
    );

    let tested = json(root, &["test", "a.tar"]);
    assert_eq!(tested["entries"], 6);
    let converted = json(root, &["convert", "a.tar", "b.tar.gz"]);
    assert_eq!(
        [&converted["archive"], &converted["output"]],
        ["a.tar", "b.tar.gz"]
    );
    assert_eq!(converted["entries"], 6);
    // The name of the new archive is xc's choice here.
    json(root, &["create", "c.tar.zst", "tree"]);
    let again = json(root, &["recompress", "c.tar.zst", "--level=9"]);
    assert_eq!(again["output"], "c.recompressed.tar.zst");
    assert_eq!(again["entries"], 6);
    let appended = json(root, &["append", "c.tar.zst", "a.tar"]);
    assert_eq!(appended["command"], "append");
    assert_eq!(appended["changes"]["written"], 1);

    let planned = json(root, &["extract", "a.tar", "-C", "out", "--dry-run"]);
    assert_eq!(planned["plan"][1]["outcome"], "write");
    assert!(!root.join("out").exists());
    let extracted = json(root, &["extract", "a.tar", "-C", "out"]);
    assert_eq!(extracted["changes"]["written"], 6);
    assert_eq!(extracted["output"], "out");
    assert_eq!(extracted["output_bytes"], 10);
    let refused = json(root, &["extract", "a.tar", "-C", "out"]);
    assert_eq!(refused["error"]["undone"], true);
    assert_eq!(refused["entries"], 0);

    let output = run(root, &["create", "-", "tree", "--json"]);
    assert_eq!(output.status.code(), Some(2));
    documents("report", &output.stdout);
}

/// SCR-4: a second run writes nothing and says so.
#[test]
fn extracting_again_changes_nothing() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    let args = ["extract", "a.tar", "-C", "out", "--skip-identical"];
    json(root, &["create", "a.tar", "tree"]);
    json(root, &args);
    let state = || {
        ["one", "same", "link", "folder/two", "folder", ""].map(|name| {
            let of = root.join("out/tree").join(name).symlink_metadata().unwrap();
            (of.ino(), of.mtime(), of.mtime_nsec(), of.mode())
        })
    };
    let before = state();
    let again = json(root, &args);
    assert_eq!(again["changes"]["unchanged"], 6);
    assert_eq!(again["changes"]["written"], 0);
    assert_eq!(state(), before);

    // A link to something else is a conflict.
    fs::remove_file(root.join("out/tree/link")).unwrap();
    symlink("folder", root.join("out/tree/link")).unwrap();
    assert_eq!(json(root, &args)["error"]["code"], "conflict");
    // So is a copy where the archive has one file under two names.
    fs::remove_file(root.join("out/tree/link")).unwrap();
    fs::remove_file(root.join("out/tree/same")).unwrap();
    fs::write(root.join("out/tree/same"), "one").unwrap();
    assert_eq!(json(root, &args)["error"]["code"], "conflict");
}

#[test]
fn lines_come_for_each_entry_and_end_in_a_summary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    for (args, entries) in [
        (&["create", "a.tar", "tree", "--jsonl"][..], 2),
        (&["test", "a.tar", "--jsonl"], 6),
        (&["extract", "a.tar", "-C", "out", "--jsonl"], 6),
        (
            &["extract", "a.tar", "-C", "new", "--jsonl", "--dry-run"],
            6,
        ),
    ] {
        let output = run(root, args);
        assert!(output.status.success(), "{output:?}");
        let mut lines = documents("report", &output.stdout);
        let summary = lines.pop().unwrap();
        assert_eq!(summary["type"], "summary");
        assert_eq!(summary["entries"], 6, "{args:?}");
        assert_eq!(lines.len(), entries, "{args:?}: {lines:?}");
        assert!(lines.iter().all(|line| line["type"] == "entry"));
    }
    #[cfg(feature = "libarchive")]
    {
        let output = run(root, &["convert", "a.tar", "a.zip", "--jsonl"]);
        let lines = documents("report", &output.stdout);
        let warnings = lines
            .iter()
            .filter(|line| line["type"] == "warning")
            .count();
        assert!(warnings > 0);
        assert_eq!(lines.last().unwrap()["warning_count"], warnings);
    }
}

#[test]
fn a_damaged_archive_and_a_wrong_command_line_give_errors_as_json() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("text"), "no archive").unwrap();
    let report = json(root, &["test", "text"]);
    assert_eq!(report["error"]["code"], "not_an_archive");

    #[cfg(feature = "libarchive")]
    {
        fs::write(root.join("one"), "one ".repeat(1000)).unwrap();
        fs::write(root.join("two"), "two ".repeat(1000)).unwrap();
        run(root, &["create", "a.zip", "one", "two", "--level=0"]);
        let mut bytes = fs::read(root.join("a.zip")).unwrap();
        for at in [500, 5000] {
            bytes[at] ^= 1;
        }
        fs::write(root.join("a.zip"), bytes).unwrap();
        let report = json(root, &["test", "a.zip"]);
        assert_eq!(report["damaged"].as_array().unwrap().len(), 2);
        assert_eq!(report["damaged"][1]["path"], "two");
    }

    for (args, code, status) in [
        (&["test", "missing"][..], "io", 3),
        (&["list", "text"], "not_an_archive", 4),
        (&["nonsense"], "invalid_request", 2),
        (
            &["list", "text", "--format", "{name}"],
            "invalid_request",
            2,
        ),
        (&["-q", "-v", "list", "text"], "invalid_request", 2),
    ] {
        for form in [&["--error-format=json"][..], &["--error-format", "json"]] {
            let output = run(root, &[args, form].concat());
            assert_eq!(output.stdout, b"", "{args:?}");
            let errors = documents("error", &output.stderr);
            assert_eq!(errors.len(), 1, "{args:?}");
            assert_eq!(errors[0]["code"], code, "{args:?}");
            assert_eq!(output.status.code(), Some(status), "{args:?}");
        }
    }
    let help = run(root, &["list", "--help", "--error-format=json"]);
    assert!(help.status.success() && help.stdout.starts_with(b"List entries"));
}

#[test]
fn a_listing_is_written_for_programs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a\nb"), "line").unwrap();
    fs::write(root.join("plain"), "12345").unwrap();
    let mut names = vec!["a\nb", "plain"];
    let odd = OsStr::from_bytes(b"od\xffd");
    // Not every file system takes such a name.
    let has_odd = fs::write(root.join(odd), "").is_ok();
    fs::write(root.join("list"), b"a\nb\0plain\0od\xffd\0").unwrap();
    if !has_odd {
        fs::write(root.join("list"), b"a\nb\0plain\0").unwrap();
    }
    let created = run(
        root,
        &["create", "a.tar", "--files-from=list", "-0", "--jsonl"],
    );
    assert!(created.status.success(), "{created:?}");
    let lines = documents("report", &created.stdout);
    let odd_lines = lines.iter().filter(|line| line.get("raw_path").is_some());
    assert_eq!(odd_lines.count(), usize::from(has_odd));

    let output = run(root, &["list", "a.tar", "-0"]);
    assert_eq!(output.stdout, fs::read(root.join("list")).unwrap());
    let output = run(root, &["list", "a.tar", "--format", r"{size}\t{path}"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("4\ta\\nb\n5\tplain\n"), "{text:?}");
    let output = run(
        root,
        &[
            "list",
            "a.tar",
            "--format={path}",
            "-0",
            "--sort=size",
            "--reverse",
        ],
    );
    assert!(output.stdout.starts_with(b"plain\0a\nb\0"), "{output:?}");

    let output = run(root, &["list", "a.tar", "--json"]);
    let listed = document("list", std::str::from_utf8(&output.stdout).unwrap());
    let output = run(root, &["list", "a.tar", "--jsonl"]);
    let lines = documents("list", &output.stdout);
    assert_eq!(listed[0]["entries"].as_array().unwrap().len(), lines.len());
    names.truncate(lines.len());
    for (line, name) in lines.iter().zip(names) {
        assert_eq!(line["name"], name);
        assert_eq!(line["archive"], "a.tar");
    }
    run(root, &["compress", "plain"]);
    for form in ["--json", "--jsonl"] {
        let output = run(root, &["list", "plain.zst", form]);
        let output = if output.status.success() {
            output
        } else {
            run(root, &["list", "plain.gz", form])
        };
        assert!(output.status.success(), "{output:?}");
        document("list", std::str::from_utf8(&output.stdout).unwrap());
    }
}

#[test]
fn info_keys_and_settings_match_their_schemas() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    let whole = |schema: &str, args: &[&str]| {
        let output = run(root, args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        let text = std::str::from_utf8(&output.stdout).unwrap();
        document(schema, text)
    };
    whole("config", &["config", "--json"]);
    let doctor = whole("doctor", &["doctor", "--json"]);
    // It goes into public bug reports.
    let text = doctor.to_string();
    for private in [std::env::temp_dir(), std::env::home_dir().unwrap()] {
        let private = private.to_str().unwrap().trim_end_matches('/').to_owned();
        assert!(private.is_empty() || !text.contains(&private), "{text}");
    }
    let libarchive = &doctor["features"][0];
    assert_eq!(libarchive["on"], cfg!(feature = "libarchive"));
    for feature in doctor["features"].as_array().unwrap() {
        assert!(!feature["detail"].as_str().unwrap().is_empty(), "{feature}");
    }
    whole("key", &["key", "new", "me", "--json"]);
    whole("key", &["key", "new", "sign", "--sign", "--json"]);
    whole("key", &["key", "show", "me", "--json"]);
    let keys = whole("key", &["key", "list", "--json"]);
    assert_eq!(keys.as_array().unwrap().len(), 2);

    let mut archives = vec!["a.tar", "a.tar.zst"];
    if cfg!(feature = "libarchive") {
        archives.extend(["a.zip", "a.7z"]);
    }
    for name in archives {
        json(root, &["create", name, "tree"]);
        assert!(whole("info", &["info", name, "--json"])["tested"].is_null());
        // One member is not the archive.
        run(root, &["test", name, "tree/*"]);
        assert!(whole("info", &["info", name, "--json"])["tested"].is_null());
        assert!(run(root, &["test", name]).status.success());
        assert!(whole("info", &["info", name, "--json"])["tested"].is_i64());
        let shown = run(root, &["info", name]).stdout;
        assert!(
            String::from_utf8(shown)
                .unwrap()
                .contains(" UTC, no errors")
        );
        let listed = whole("list", &["list", name, "--json"]);
        assert_eq!(listed[0]["entries"].as_array().unwrap().len(), 6);
    }
    json(
        root,
        &["create", "a.tar.age", "tree", "--encrypt=age", "-r=me"],
    );
    whole("info", &["info", "a.tar.age", "--json"]);
    whole("info", &["info", "a.tar.age", "--json", "--identity=me"]);
}

#[test]
fn diff_and_find_match_their_schemas() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let create = |name: &str, more: &[&str]| {
        let output = run(root, &[&["create", name, "p"][..], more].concat());
        assert!(output.status.success(), "{output:?}");
    };
    fs::create_dir(root.join("p")).unwrap();
    fs::write(root.join("p/gone"), "gone").unwrap();
    fs::write(root.join("p/changed"), "one").unwrap();
    fs::write(root.join("p/moved"), "moved").unwrap();
    create("a.tar", &[]);
    fs::remove_file(root.join("p/gone")).unwrap();
    fs::write(root.join("p/changed"), "three").unwrap();
    fs::rename(root.join("p/moved"), root.join("p/there")).unwrap();
    fs::write(root.join("p/new"), "new").unwrap();
    create("b.tar", &["--manifest"]);
    let whole = |schema: &str, args: &[&str], status: i32| {
        let output = run(root, args);
        assert_eq!(output.status.code(), Some(status), "{args:?}: {output:?}");
        document(schema, std::str::from_utf8(&output.stdout).unwrap())
    };
    let same = whole("diff", &["diff", "a.tar", "a.tar", "--json"], 0);
    assert_eq!(same["is_same"], true);
    let diff = whole("diff", &["diff", "a.tar", "b.tar", "--json"], 1);
    assert_eq!(diff["added"][0], "p/new");
    assert_eq!(diff["removed"][0], "p/gone");
    assert_eq!(diff["renamed"][0]["to"], "p/there");
    let files = diff["changed"].as_array().unwrap();
    let file = files
        .iter()
        .find(|file| file["path"] == "p/changed")
        .unwrap();
    assert_eq!(file["differences"][0]["what"], "contents");

    let found = whole("find", &["find", "--name", "new", "--json"], 0);
    assert_eq!(found["found"][0]["member"], "p/new");
    assert_eq!(found["not_searched"][0]["archive"], "./a.tar");
    whole("find", &["find", "--name", "absent", "--json"], 1);
}

/// An archive that cannot be read ends the array of `list --json`, which stays whole.
#[test]
fn a_list_that_fails_is_still_json() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("a"), "text").unwrap();
    assert!(run(root, &["create", "a.zip", "a"]).status.success());
    assert!(
        run(root, &["compress", "a", "--format", "gzip"])
            .status
            .success()
    );
    let whole = fs::read(root.join("a.gz")).unwrap();
    fs::write(root.join("cut.gz"), &whole[..whole.len() - 6]).unwrap();
    for bad in ["absent.zip", "a", "cut.gz"] {
        let output = run(root, &["list", "--json", "a.zip", "a.gz", bad, "a.zip"]);
        assert!(!output.status.success(), "{bad}");
        let list: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(list.len(), 2, "{bad}");
        let output = run(root, &["list", "--json", bad]);
        assert!(!output.status.success(), "{bad}");
        assert!(output.stdout.is_empty(), "{bad}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains(bad));
    }
}
