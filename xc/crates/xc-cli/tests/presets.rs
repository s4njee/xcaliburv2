//! `--fast`, `--balanced` and `--smallest` stand for a level that suits the output's format.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use xc_core::archive::Format;
use xc_core::capabilities::Preset;

const FLAGS: [&str; 3] = ["--fast", "--balanced", "--smallest"];

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("XC_LEVEL_GZIP", "2")
        .env("XC_LEVEL_ZSTD", "2")
        .args(["--no-config", "--quiet"])
        .args(args)
        .output()
        .unwrap()
}

fn done(root: &Path, args: &[&str]) {
    let output = xc(root, args);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {errors}");
}

fn project() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("project")).unwrap();
    // Text that repeats itself, but not exactly, so that levels differ.
    let text: String = (0..40_000u32)
        .map(|n| {
            format!(
                "{} of {} is {:x}\n",
                n % 977,
                n / 31,
                n.wrapping_mul(2654435761)
            )
        })
        .collect();
    fs::write(root.path().join("project/text"), text).unwrap();
    root
}

#[test]
fn a_preset_is_a_level_for_every_format() {
    let dir = project();
    let root = dir.path();
    for name in [
        "x.tar.gz",
        "x.tar.bz2",
        "x.tar.xz",
        "x.tar.zst",
        "x.tar.bz3",
        "x.zip",
        "x.7z",
    ] {
        let format = Format::from_path(Path::new(name)).unwrap();
        if format.check_create(None).is_err() {
            continue;
        }
        for (preset, flag) in Preset::ALL.into_iter().zip(FLAGS) {
            let level = preset.level(format).unwrap().to_string();
            let (by_flag, by_level) = (format!("flag-{name}"), format!("level-{name}"));
            done(root, &["create", &by_flag, "project", flag, "--overwrite"]);
            done(
                root,
                &[
                    "create",
                    &by_level,
                    "project",
                    "--level",
                    &level,
                    "--overwrite",
                ],
            );
            let bytes = |name: &str| fs::read(root.join(name)).unwrap();
            assert!(bytes(&by_flag) == bytes(&by_level), "{name} {flag}");
        }
    }
}

#[test]
fn every_command_that_compresses_takes_a_preset() {
    let dir = project();
    let root = dir.path();
    let size = |name: &str| fs::metadata(root.join(name)).unwrap().len();
    done(root, &["create", "x.tar.gz", "project", "--fast"]);
    for (flag, name) in FLAGS.iter().zip(["1", "2", "3"]) {
        let stream = format!("{name}.gz");
        done(root, &["compress", "project/text", "-o", &stream, flag]);
        done(
            root,
            &["convert", "x.tar.gz", &format!("{name}.tar.zst"), flag],
        );
        done(
            root,
            &[
                "recompress",
                "x.tar.gz",
                "-o",
                &format!("{name}.tar.gz"),
                flag,
            ],
        );
    }
    for suffix in ["gz", "tar.zst", "tar.gz"] {
        let sizes = ["1", "2", "3"].map(|name| size(&format!("{name}.{suffix}")));
        assert!(
            sizes[0] > sizes[2] && sizes[1] != sizes[2],
            "{suffix}: {sizes:?}"
        );
    }
    done(root, &["append", "1.tar.zst", "x.tar.gz", "--smallest"]);
}

#[test]
fn a_preset_needs_a_format_that_compresses_and_no_other_level() {
    let dir = project();
    let root = dir.path();
    let fails = |args: &[&str], reason: &str| {
        let output = xc(root, args);
        let errors = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {errors}");
        assert!(errors.contains(reason), "{args:?}: {errors}");
    };
    fails(
        &["create", "x.tar", "project", "--fast"],
        "--fast needs a format that compresses",
    );
    assert!(!root.join("x.tar").exists());
    fails(
        &["create", "x.tar.gz", "project", "--fast", "--level", "3"],
        "--level",
    );
    fails(
        &["create", "x.tar.gz", "project", "--fast", "--smallest"],
        "--smallest",
    );
}
