//! `xc catalog` (MF6.3).

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// `xc` with the keys and the trusted signers below `root`/`who`.
fn xc(root: &Path, who: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("XDG_DATA_HOME", root.join(who).join("data"))
        .env("XDG_CONFIG_HOME", root.join(who).join("config"))
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn ok(root: &Path, args: &[&str]) -> String {
    let output = xc(root, "ann", args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn json(output: &Output) -> Vec<Value> {
    let mut document: Value = serde_json::from_slice(&output.stdout).unwrap();
    let schema = serde_json::from_str(include_str!("../../../docs/catalog.schema.json")).unwrap();
    let schema = jsonschema::validator_for(&schema).unwrap();
    assert!(schema.is_valid(&document), "{document}");
    match document["archives"].take() {
        Value::Array(archives) => archives,
        other => panic!("{other}"),
    }
}

/// Archives with a manifest beside them, inside them, alone, signed, and without one.
fn archives(root: &Path) {
    fs::create_dir_all(root.join("p/docs")).unwrap();
    fs::write(root.join("p/docs/notes.md"), vec![b'n'; 2000]).unwrap();
    fs::write(root.join("p/other"), vec![b'o'; 48]).unwrap();
    fs::create_dir_all(root.join("b/old")).unwrap();
    ok(root, &["key", "new", "ann", "--sign"]);
    let key = ok(root, &["key", "show", "--sign", "ann"]);
    fs::write(root.join("ann.pub"), key).unwrap();
    ok(root, &["create", "b/beside.tar.gz", "p", "--manifest"]);
    ok(root, &["create", "b/inside.tar.zst", "p", "--sign", "ann"]);
    ok(root, &["create", "b/old/lone.tar", "p", "--manifest"]);
    fs::remove_file(root.join("b/old/lone.tar")).unwrap();
    ok(root, &["create", "b/none.tar", "p"]);
    fs::write(root.join("b/readme.txt"), "no archive\n").unwrap();
}

#[test]
fn each_archive_has_a_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    archives(root);
    ok(root, &["key", "trust", "ann", "ann.pub"]);
    let table = ok(root, &["catalog", "b"]);
    let rows: Vec<Vec<&str>> = table
        .lines()
        .map(|line| line.split("  ").collect())
        .collect();
    let words = |at: usize| -> Vec<&str> {
        rows[at]
            .iter()
            .map(|cell| cell.trim())
            .filter(|cell| !cell.is_empty())
            .collect()
    };
    assert_eq!(
        words(0),
        [
            "Written (UTC)",
            "Size",
            "Files",
            "Unpacked",
            "Signed by",
            "Archive"
        ]
    );
    assert_eq!(words(1)[2..], ["2", "2.0 KiB", "-", "b/beside.tar.gz"]);
    assert_eq!(words(2)[2..], ["2", "2.0 KiB", "ann", "b/inside.tar.zst"]);
    assert_eq!(words(3)[2..], ["-", "-", "-", "b/none.tar"]);
    assert_eq!(words(4)[0], "not here");
    assert_eq!(words(4)[2..], ["2", "2.0 KiB", "-", "b/old/lone.tar"]);
    assert!(table.lines().last().unwrap().starts_with("4 archives, "));

    let found = json(&xc(root, "ann", &["catalog", "--json", "b"]));
    assert_eq!(found.len(), 4);
    assert_eq!(
        found[0]["contents"],
        serde_json::json!({"files": 2, "size": 2048})
    );
    assert_eq!(found[1]["signer"]["name"], "ann");
    let size = fs::metadata(root.join("b/inside.tar.zst")).unwrap().len();
    assert_eq!(found[1]["size"], size);
    assert_eq!(found[2]["contents"], Value::Null);
    assert_eq!(found[3]["present"], false);
    assert!(found[3]["size"].as_u64().unwrap() > 2048);
}

/// Nobody is named as the signer whose key is unknown here, or whose signature is of something else.
#[test]
fn a_signer_is_named_only_for_a_good_signature() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    archives(root);
    let stranger = xc(root, "bob", &["catalog", "b"]);
    assert!(stranger.status.success(), "{stranger:?}");
    let table = String::from_utf8(stranger.stdout).unwrap();
    assert!(table.contains("  unknown key"), "{table}");
    assert!(!table.contains("  ann "), "{table}");

    ok(root, &["key", "trust", "ann", "ann.pub"]);
    let manifest = root.join("b/inside.tar.zst.manifest");
    let text = fs::read_to_string(&manifest).unwrap();
    let changed = text.replacen("p/other", "p/0ther", 1);
    assert_ne!(text, changed);
    fs::write(&manifest, changed).unwrap();
    let bad = xc(root, "ann", &["catalog", "b"]);
    assert!(!bad.status.success());
    let table = String::from_utf8(bad.stdout).unwrap();
    assert!(table.contains("  BAD SIGNATURE"), "{table}");
    assert_eq!(table.lines().count(), 7, "the others are shown: {table}");
    let found = json(&xc(root, "ann", &["catalog", "--json", "b"]));
    assert_eq!(found[1]["signer"], Value::Null);
    assert_ne!(found[1]["error"], Value::Null);
}

#[test]
fn an_archive_that_grew_is_not_the_one_that_was_signed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    archives(root);
    ok(root, &["key", "trust", "ann", "ann.pub"]);
    let archive = root.join("b/inside.tar.zst");
    let mut bytes = fs::read(&archive).unwrap();
    bytes.push(0);
    fs::write(&archive, bytes).unwrap();
    let output = xc(root, "ann", &["catalog", "b"]);
    assert!(!String::from_utf8(output.stdout).unwrap().contains("  ann "));
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(
        said.contains("not the one that its manifest describes"),
        "{said}"
    );
}

/// A damaged manifest is told about, and hides nothing else.
#[test]
fn a_manifest_that_cannot_be_read_is_an_error_of_its_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    archives(root);
    fs::write(root.join("b/beside.tar.gz.manifest"), "{").unwrap();
    let output = xc(root, "ann", &["catalog", "b/beside.tar.gz", "b/none.tar"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap().lines().count(), 5);
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(said.contains("b/beside.tar.gz: "), "{said}");
}
