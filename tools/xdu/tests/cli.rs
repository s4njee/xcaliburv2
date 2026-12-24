//! Writing and reading scans, without a terminal.

#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn xdu(args: &[&OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xdu"))
        .args(args)
        .env("HOME", "/nonexistent")
        .env("XCAL_HOSTS", "/dev/null")
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    fs::write(dir.path().join("sub/a \"quoted\"\n.txt"), vec![0; 5000]).unwrap();
    // Mac disks take only UTF-8 names.
    let cafe: &[u8] = if cfg!(target_os = "linux") {
        b"caf\xe9"
    } else {
        "café".as_bytes()
    };
    fs::write(dir.path().join(OsStr::from_bytes(cafe)), b"1").unwrap();
    fs::hard_link(
        dir.path().join("sub/a \"quoted\"\n.txt"),
        dir.path().join("link"),
    )
    .unwrap();
    dir
}

#[test]
fn a_scan_is_written_and_read_back() {
    let dir = tree();
    let first = xdu(&["-o".as_ref(), "-".as_ref(), dir.path().as_ref()]);
    assert!(first.status.success(), "{}", text(&first.stderr));
    assert!(text(&first.stdout).starts_with("[1,2,{\"progname\":\"xdu\""));
    let other = tempfile::tempdir().unwrap();
    let file = other.path().join("out.json");
    fs::write(&file, &first.stdout).unwrap();
    let again = xdu(&["-f".as_ref(), file.as_ref(), "-o".as_ref(), "-".as_ref()]);
    // The same but for the first line, which has the time.
    let rest = |out: &[u8]| out[out.iter().position(|&b| b == b'\n').unwrap()..].to_vec();
    assert_eq!(text(&rest(&first.stdout)), text(&rest(&again.stdout)));
    assert!(text(&rest(&again.stdout)).contains("\"hlnkc\":true"));
}

#[test]
fn ncdu_reads_what_xdu_writes_and_back() {
    let dir = tree();
    if Command::new("ncdu").arg("--version").output().is_err() {
        eprintln!("ncdu is not installed: skipped");
        return;
    }
    let scan = dir.path().join("scan.json");
    let ours = xdu(&[
        "-o".as_ref(),
        scan.as_ref(),
        dir.path().join("sub").as_ref(),
    ]);
    assert!(ours.status.success());
    let ncdu = |args: &[&OsStr]| {
        let out = Command::new("ncdu").args(args).output().unwrap();
        assert!(out.status.success(), "{}", text(&out.stderr));
        out.stdout
    };
    let through = ncdu(&["-f".as_ref(), scan.as_ref(), "-o".as_ref(), "-".as_ref()]);
    assert!(text(&through).contains("a \\\"quoted\\\"\\n.txt"));
    fs::write(&scan, through).unwrap();
    let back = xdu(&["-f".as_ref(), scan.as_ref(), "-o".as_ref(), "-".as_ref()]);
    assert!(back.status.success(), "{}", text(&back.stderr));
    assert!(text(&back.stdout).contains("\"asize\":5000"));
}

#[test]
fn an_output_file_is_replaced_whole() {
    let dir = tree();
    let file = dir.path().join("scan.json");
    fs::write(&file, b"old").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    let out = xdu(&[
        "-o".as_ref(),
        file.as_ref(),
        dir.path().join("sub").as_ref(),
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(out.stdout.is_empty());
    assert!(fs::read(&file).unwrap().starts_with(b"[1,2,"));
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o640
    );
    let left: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .filter(|e| text(e.as_ref().unwrap().file_name().as_bytes()).starts_with(".xdu-"))
        .collect();
    assert!(left.is_empty());
}

#[test]
fn excluded_and_unreadable_folders_are_marked() {
    let dir = tree();
    fs::create_dir(dir.path().join("skip")).unwrap();
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let readable = fs::read_dir(&locked).is_ok();
    let out = xdu(&[
        "--exclude=skip".as_ref(),
        "--progress=json".as_ref(),
        "-o".as_ref(),
        "-".as_ref(),
        dir.path().as_ref(),
    ]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(text(&out.stdout).contains("\"excluded\":\"pattern\""));
    let events = text(&out.stderr);
    assert!(events.contains("\"type\":\"done\""), "{events}");
    // root reads everything.
    if !readable {
        assert_eq!(out.status.code(), Some(1), "{events}");
        assert!(text(&out.stdout).contains("\"read_error\":true"));
        assert!(events.contains("\"type\":\"warning\""), "{events}");
    }
}

#[test]
fn mistakes_are_explained() {
    let dir = tree();
    let file = dir.path().join("link");
    let binary = dir.path().join("binary");
    fs::write(&binary, b"\xbfncduEX1....").unwrap();
    let missing = Path::new("/nonexistent/folder");
    let dash: &OsStr = "-".as_ref();
    let cases: [(&[&OsStr], i32, &str); 7] = [
        (&[dir.path().as_ref()], 2, "needs a terminal"),
        (
            &["-o".as_ref(), dash, missing.as_ref()],
            66,
            "cannot scan /nonexistent/folder",
        ),
        (&["-o".as_ref(), dash, file.as_ref()], 2, "is not a folder"),
        (
            &["-o".as_ref(), dash, "-f".as_ref(), file.as_ref()],
            65,
            "not an ncdu export",
        ),
        (
            &["-o".as_ref(), dash, "-f".as_ref(), binary.as_ref()],
            65,
            "binary format",
        ),
        (
            &["-o".as_ref(), dash, "--exclude=[".as_ref()],
            2,
            "--exclude",
        ),
        (
            &["-o".as_ref(), dash, "-x:/mnt".as_ref()],
            2,
            "unexpected argument",
        ),
    ];
    for (args, code, says) in cases {
        let out = xdu(args);
        let said = text(&out.stderr);
        assert_eq!(out.status.code(), Some(code), "{args:?}: {said}");
        assert!(said.contains(says), "{args:?}: {said}");
    }
}

#[test]
fn a_machine_without_xdu_or_without_an_answer_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let ssh = dir.path().join("ssh");
    for (script, says) in [
        ("exit 127", "xdu is not installed on nas"),
        (
            "echo 'ssh: no route to host' >&2; exit 255",
            "ssh: no route to host",
        ),
        ("echo '[1,2,{},'", "nas sent a list that cannot be read"),
    ] {
        fs::write(&ssh, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_xdu"))
            .args(["-o", "-", "nas:/mnt"])
            .env("HOME", dir.path())
            .env("XCAL_SSH", &ssh)
            .env("XCAL_HOSTS", dir.path().join("none.toml"))
            .env("XDG_RUNTIME_DIR", dir.path())
            .output()
            .unwrap();
        let said = text(&out.stderr);
        assert!(!out.status.success());
        assert!(said.contains(says), "{said}");
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn help_llm_prints_the_page_and_names_the_index() {
    let output = xdu(&["--help-llm".as_ref()]);
    assert!(output.status.success(), "{output:?}");
    let page = String::from_utf8(output.stdout).unwrap();
    assert!(page.starts_with("# xdu: "), "{page}");
    assert!(page.trim_end().ends_with("/docs/llm/index.md"), "{page}");
}
