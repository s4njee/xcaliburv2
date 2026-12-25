//! The commands in `docs/examples.md`, and what they print (DEV-5). `XC_BLESS=1` writes the page.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

fn project(root: &Path) {
    fs::create_dir_all(root.join("project/src")).unwrap();
    fs::write(root.join("project/README.md"), "A small project.\n").unwrap();
    fs::write(root.join("project/src/main.rs"), "fn main() {}\n").unwrap();
    // The folders last, because writing in them changes their times.
    for (path, mode) in [
        ("project/README.md", 0o644),
        ("project/src/main.rs", 0o644),
        ("project/src", 0o755),
        ("project", 0o755),
    ] {
        let path = root.join(path);
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        let time = UNIX_EPOCH + Duration::from_secs(1_704_164_640);
        (fs::File::open(&path).unwrap().set_modified(time)).unwrap();
    }
}

/// What a command prints, on both outputs, with fixed numbers for those that differ each time.
fn run(root: &Path, command: &str) -> String {
    let args: Vec<_> = command.split(' ').collect();
    assert_eq!(args[0], "xc", "only xc runs here: {command}");
    let output = Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env_clear()
        // Where a libarchive of one's own is.
        .envs(std::env::vars_os().filter(|(name, _)| name == "LD_LIBRARY_PATH"))
        .envs([("LC_ALL", "C.UTF-8"), ("NO_COLOR", "1"), ("TZ", "UTC")])
        .env("PATH", "/dev/null")
        .env("HOME", root.join("home"))
        .args(&args[1..])
        .output()
        .unwrap();
    let mut text = String::from_utf8(output.stdout).unwrap();
    text.push_str(&String::from_utf8(output.stderr).unwrap());
    let real = root.canonicalize().unwrap();
    for root in [&real, root] {
        text = text.replace(root.to_str().unwrap(), "/home/ann");
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for (pattern, fixed) in [
        (r#""elapsed_ms":\d+"#, r#""elapsed_ms":4"#),
        (r"\bin (\d+\.\d+ s|\d+:\d\d)", "in 0.01 s"),
        (r"\b\d+(\.\d+)? ([KMGT]i)?B/s", "3.0 KiB/s"),
        (r"[\d.]+ [KMGT]iB free", "100.0 GiB free"),
        // These are of whoever runs the test.
        (r#""uid":\d+"#, r#""uid":1000"#),
        (r#""gid":\d+"#, r#""gid":1000"#),
    ] {
        text = (regex::Regex::new(pattern).unwrap())
            .replace_all(&text, fixed)
            .into_owned();
    }
    match output.status.code() {
        Some(0) => {}
        code => text.push_str(&format!("(exit status {})\n", code.unwrap())),
    }
    text
}

#[test]
fn the_page_shows_what_xc_prints() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples.md");
    let page = fs::read_to_string(&path).unwrap();
    let temp = tempfile::tempdir().unwrap();
    project(temp.path());
    let mut actual = String::new();
    let (mut inside, mut commands) = (false, 0);
    for line in page.lines() {
        if line.starts_with("```") {
            inside = line == "```console";
        }
        let command = line.strip_prefix("$ ").filter(|_| inside);
        // Within a block only the commands are kept, and their output is written anew.
        if !inside || command.is_some() || line.starts_with("```") {
            actual.push_str(line);
            actual.push('\n');
        }
        if let Some(command) = command {
            actual.push_str(&run(temp.path(), command));
            commands += 1;
        }
    }
    assert!(commands > 25, "only {commands} commands were found");
    if std::env::var_os("XC_BLESS").is_some() {
        fs::write(&path, &actual).unwrap();
    }
    let page = fs::read_to_string(&path).unwrap();
    for (number, (page, actual)) in page.lines().zip(actual.lines()).enumerate() {
        assert_eq!(page, actual, "docs/examples.md, line {}", number + 1);
    }
    assert_eq!(page, actual);
}
