//! End-to-end checks of `xd --xd-files` on this machine alone. The settings and the ledger are
//! temporary files.

use std::path::Path;
use std::process::{Command, Output};

fn xd(dir: &Path, args: &[&str]) -> Output {
    std::fs::write(dir.join("xdis.toml"), "[[worker]]\nname = \"local\"\nkind = \"local\"\n").unwrap();
    Command::new(env!("CARGO_BIN_EXE_xd"))
        .args(args)
        .current_dir(dir.join("work"))
        .env("XCAL_XDIS_CONFIG", dir.join("xdis.toml"))
        .env("XCAL_XDIS_DB", dir.join("state/xdis.db"))
        .env("XCAL_LEASES", dir.join("leases.db"))
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn work() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("work")).unwrap();
    for name in ["a", "b"] {
        std::fs::write(dir.path().join("work").join(name), name).unwrap();
    }
    dir
}

#[test]
fn a_list_with_a_path_on_each_line_is_refused() {
    let dir = work();
    std::fs::write(dir.path().join("work/list"), "a\nb\n").unwrap();
    for extra in [&[][..], &["--xd-dry-run"][..]] {
        let args = [&["--xd-files", "list"][..], extra, &["-x", "cat", "{}"][..]].concat();
        let out = xd(dir.path(), &args);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(text(&out.stderr).contains("needs a NUL after each"), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
    }
}

#[test]
fn a_listed_path_that_does_not_exist_is_named_and_the_others_run() {
    let dir = work();
    std::fs::write(dir.path().join("work/list"), "a\0gone\0b\0").unwrap();
    let out = xd(dir.path(), &["--xd-files", "list", "-x", "cp", "{}", "{}.copy"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        text(&out.stderr).contains("1 of 3 paths in the list do not exist and are left out, such as gone"),
        "{out:?}"
    );
    for name in ["a", "b"] {
        let copy = dir.path().join("work").join(format!("{name}.copy"));
        assert_eq!(std::fs::read_to_string(copy).unwrap(), name);
    }

    let out = xd(dir.path(), &["--xd-files", "list", "--xd-dry-run", "-x", "cat"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(text(&out.stdout), "any worker\tcat a\nany worker\tcat b\n");
    assert!(text(&out.stderr).contains("such as gone"), "{out:?}");
}

#[test]
fn a_whole_list_runs() {
    let dir = work();
    std::fs::write(dir.path().join("work/list"), "a\0b\0").unwrap();
    let out = xd(dir.path(), &["--xd-files", "list", "-x", "cp", "{}", "{}.copy"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!text(&out.stderr).contains("do not exist"), "{out:?}");
}

#[test]
fn the_version_names_xd_first() {
    let dir = work();
    for option in ["--version", "-V"] {
        let out = xd(dir.path(), &[option]);
        assert!(out.status.success(), "{out:?}");
        let lines = text(&out.stdout);
        assert!(lines.starts_with(concat!("xd ", env!("CARGO_PKG_VERSION"), "\n")), "{lines}");
        assert!(lines.contains("finds files with fd"), "{lines}");
    }
}
