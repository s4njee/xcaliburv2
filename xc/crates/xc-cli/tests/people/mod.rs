//! xc run by people with their own keys.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");
/// In a member's name and in its contents.
pub const MARKER: &str = "zanzibar-ledger";

/// Run xc as someone whose keys are under `who`.
pub fn xc(root: &Path, who: &str, args: &[&str]) -> Output {
    let home = root.join("people").join(who);
    fs::create_dir_all(root.join("tmp")).unwrap();
    Command::new(XC)
        .current_dir(root)
        .env("HOME", &home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("TMPDIR", root.join("tmp"))
        .arg("--no-config")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

pub fn ok(root: &Path, who: &str, args: &[&str]) -> String {
    let output = xc(root, who, args);
    assert!(output.status.success(), "{who}: xc {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

pub fn fails(root: &Path, who: &str, args: &[&str], words: &str) -> String {
    let output = xc(root, who, args);
    assert!(!output.status.success(), "{who}: xc {args:?} passed");
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(said.contains(words), "{who}: xc {args:?}: {said}");
    said
}

/// A key for `who`, whose public half goes to the file `who.pub`.
pub fn person(root: &Path, who: &str, classic: bool) {
    let mut args = vec!["key", "new", "me"];
    args.extend(classic.then_some("--classic"));
    ok(root, who, &args);
    fs::write(
        root.join(format!("{who}.pub")),
        ok(root, who, &["key", "show", "me"]),
    )
    .unwrap();
}

pub fn root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    fs::create_dir(root.join("src")).unwrap();
    let text = format!("{MARKER} and more\n").repeat(100);
    fs::write(root.join(format!("src/{MARKER}.txt")), text).unwrap();
    (dir, root)
}

pub fn reads(root: &Path, who: &str, archive: &str) -> bool {
    let member = format!("src/{MARKER}.txt");
    let output = xc(root, who, &["cat", archive, &member]);
    let original = fs::read(root.join(&member)).unwrap();
    assert_eq!(output.status.success(), output.stdout == original);
    output.status.success()
}
