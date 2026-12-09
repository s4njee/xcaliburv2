use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const XC: &str = env!("CARGO_BIN_EXE_xc");
const DATA: &[u8] = b"unique archive member contents\n";

fn command(root: &Path) -> Command {
    let mut cmd = Command::new(XC);
    cmd.current_dir(root)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    cmd
}

fn run(root: &Path, args: &[&str]) -> Output {
    command(root)
        .env("TERM", "xterm")
        .arg("--progress=always")
        .args(args)
        .output()
        .unwrap()
}

fn ok(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

fn archive(directories: &[&str], names: &[&str]) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for name in directories {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        header.set_mode(0o755);
        tar.append_data(&mut header, name, &[][..]).unwrap();
    }
    for name in names {
        let mut header = tar::Header::new_gnu();
        header.set_size(DATA.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, name, DATA).unwrap();
    }
    tar.into_inner().unwrap()
}

#[test]
fn smart_destinations_and_explicit_current_directory() {
    for (dirs, names, target, reason) in [
        (
            ["./project/"].as_slice(),
            ["project/readme"].as_slice(),
            "project/",
            "one top-level directory",
        ),
        (
            &[],
            &["implicit/readme"],
            "implicit/",
            "one top-level directory",
        ),
        (
            &[],
            &["one", "docs/two"],
            "bundle/",
            "several top-level entries",
        ),
        (&[], &["only"], "bundle/", "one top-level entry"),
        (&[], &[], "bundle/", "no entries to extract"),
        (&["./"], &[], "bundle/", "no entries to extract"),
    ] {
        for flags in [&[][..], &["-C", "."], &["--here"]] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut gzip =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            gzip.write_all(&archive(dirs, names)).unwrap();
            fs::write(root.join("bundle.TAR.GZ"), gzip.finish().unwrap()).unwrap();
            fs::write(root.join("unrelated"), "unchanged").unwrap();
            let args = ["extract", "bundle.TAR.GZ"]
                .into_iter()
                .chain(flags.iter().copied())
                .collect::<Vec<_>>();
            let stderr = ok(run(root, &args));
            let wraps = flags.is_empty() && target == "bundle/";
            if flags.is_empty() {
                assert!(
                    stderr.contains(&format!("into {target} (")) && stderr.contains(reason),
                    "{stderr}"
                );
            } else {
                assert!(
                    stderr.lines().last().is_some_and(
                        |line| line.starts_with("Extracted ") && line.contains(" into . in ")
                    ),
                    "{stderr}"
                );
            }
            assert_eq!(root.join("bundle").is_dir(), wraps);
            let destination = if wraps {
                root.join("bundle")
            } else {
                root.to_owned()
            };
            for name in names {
                assert_eq!(fs::read(destination.join(name)).unwrap(), DATA);
                if wraps {
                    assert!(!root.join(name).exists(), "{name}");
                }
            }
            assert_eq!(fs::read(root.join("unrelated")).unwrap(), b"unchanged");
            if names.is_empty() && wraps {
                assert_eq!(fs::read_dir(destination).unwrap().count(), 0);
            }
        }
    }
}

#[test]
fn existing_files_directories_and_symlinks_do_not_get_reused_as_new_roots() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("bundle.tar"), archive(&[], &["one", "two"])).unwrap();
    fs::write(root.join("bundle"), "existing file").unwrap();
    fs::create_dir(root.join("bundle-2")).unwrap();
    symlink("missing-target", root.join("bundle-3")).unwrap();
    let stderr = ok(run(root, &["extract", "bundle.tar", "--overwrite"]));
    assert!(
        stderr.contains(
            "Extracted 2 entries (62 B) into bundle-4/ (the archive has several top-level entries)"
        ),
        "{stderr}"
    );
    assert_eq!(fs::read(root.join("bundle-4/one")).unwrap(), DATA);
    assert_eq!(fs::read(root.join("bundle")).unwrap(), b"existing file");
    assert_eq!(fs::read_dir(root.join("bundle-2")).unwrap().count(), 0);
    assert_eq!(
        fs::read_link(root.join("bundle-3")).unwrap(),
        Path::new("missing-target")
    );
    assert!(!root.join("missing-target").exists());
}

#[test]
fn layout_uses_stripped_paths_and_here_cannot_be_combined_with_a_directory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("bundle.tar"),
        archive(&["project/"], &["project/a", "project/b"]),
    )
    .unwrap();
    let terms = ok(run(
        root,
        &["extract", "bundle.tar", "--strip-components", "1"],
    ));
    assert!(
        terms.contains("Extracted 2 entries (62 B) into bundle/"),
        "{terms}"
    );
    assert_eq!(fs::read(root.join("bundle/a")).unwrap(), DATA);
    assert_eq!(fs::read(root.join("bundle/b")).unwrap(), DATA);
    assert!(!root.join("project").exists());
    assert!(!root.join("a").exists());
    let ignored = ok(run(
        root,
        &["extract", "bundle.tar", "--strip-components", "2"],
    ));
    assert!(
        ignored.contains("Extracted 0 entries (0 B) into bundle-2/"),
        "{ignored}"
    );
    let conflict = run(
        root,
        &["extract", "bundle.tar", "--here", "-C", "elsewhere"],
    );
    assert_eq!(conflict.status.code(), Some(2));
    assert!(!root.join("elsewhere").exists());
}

#[test]
fn named_raw_streams_unpack_beside_the_input_or_in_the_requested_directory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("streams")).unwrap();
    fs::write(root.join("source"), DATA).unwrap();
    let cases = [
        ("gz", "gzip.log.GZ", "gzip.log"),
        ("bz2", "bzip2.log.bz2", "bzip2.log"),
        ("xz", "xz.log.xz", "xz.log"),
        ("zst", "zstd.log.zst", "zstd.log"),
        ("bz3", "bzip3.log.bz3", "bzip3.log"),
        ("gz", "unknown.name", "unknown.name.out"),
    ];
    for (format, input, output) in cases {
        if format == "bz3" && !cfg!(feature = "experimental-bzip3") {
            continue;
        }
        let input = format!("streams/{input}");
        ok(run(
            root,
            &["compress", "source", &input, "--format", format],
        ));
        let stderr = ok(run(root, &["extract", &input]));
        assert!(
            stderr.contains(&format!("Extracted 1 file to streams/{output}")),
            "{stderr}"
        );
        assert_eq!(fs::read(root.join("streams").join(output)).unwrap(), DATA);
        assert!(!root.join(output).exists(), "{output}");
        assert!(root.join(&input).is_file());
        ok(run(root, &["extract", &input, "-C", "elsewhere"]));
        assert_eq!(fs::read(root.join("elsewhere").join(output)).unwrap(), DATA);
    }
    fs::write(root.join("streams/gzip.log"), b"existing").unwrap();
    let conflicts = run(root, &["extract", "streams/gzip.log.GZ"]);
    assert_eq!(conflicts.status.code(), Some(1));
    ok(run(
        root,
        &["extract", "streams/gzip.log.GZ", "--skip-existing"],
    ));
    assert_eq!(
        fs::read(root.join("streams/gzip.log")).unwrap(),
        b"existing"
    );
    ok(run(
        root,
        &["extract", "streams/gzip.log.GZ", "--overwrite"],
    ));
    assert_eq!(fs::read(root.join("streams/gzip.log")).unwrap(), DATA);
}

#[test]
fn automatic_stdin_can_inspect_layout_without_requiring_a_named_archive() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (input, output) in [
        (archive(&[], &["folder/a"]), "folder/a"),
        (archive(&[], &["one", "two"]), "archive/one"),
    ] {
        let mut child = command(root)
            .args(["extract", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&input).unwrap();
        ok(child.wait_with_output().unwrap());
        assert_eq!(fs::read(root.join(output)).unwrap(), DATA);
    }
    assert!(!root.join("one").exists());
}

#[cfg(feature = "libarchive")]
#[test]
fn smart_layout_applies_to_zip_without_a_zip_suffix() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["one", "two"] {
        fs::write(root.join(name), DATA).unwrap();
    }
    ok(run(
        root,
        &["create", "bundle.jar", "--format", "zip", "one", "two"],
    ));
    for name in ["one", "two"] {
        fs::remove_file(root.join(name)).unwrap();
    }
    let stderr = ok(run(root, &["extract", "bundle.jar"]));
    assert!(
        stderr.contains("Extracted 2 entries (62 B) into bundle/"),
        "{stderr}"
    );
    assert_eq!(fs::read(root.join("bundle/one")).unwrap(), DATA);
    assert!(!root.join("one").exists());
}
