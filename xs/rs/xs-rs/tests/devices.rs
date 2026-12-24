//! Links, specials and devices: the sender lists every type, as rsync's, and the receiver
//! makes what `-l`, `--specials` and `--devices` allow, says rsync's `skipping non-regular
//! file "NAME"` for the rest, and keeps those names from `--delete`. `--copy-devices`
//! and `--write-devices` read and write device contents.

use std::fs;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn mkfifo(path: &Path) {
    assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
}

/// A file, a symlink, a FIFO and a socket, and a FIFO a level down.
fn fixture(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("xs-dev-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(root.join("src/sub")).unwrap();
    fs::write(root.join("src/file"), b"hi\n").unwrap();
    std::os::unix::fs::symlink("file", root.join("src/link")).unwrap();
    mkfifo(&root.join("src/fifo"));
    mkfifo(&root.join("src/sub/fifo2"));
    drop(std::os::unix::net::UnixListener::bind(root.join("src/sock")).unwrap());
    root
}

#[derive(Clone, Debug)]
enum Way {
    Local,
    Push(PathBuf),
    Pull(PathBuf),
}

fn ways() -> Vec<Way> {
    let mut ways = vec![Way::Local, Way::Push(xs_rs()), Way::Pull(xs_rs())];
    if let Some(cpp) = std::env::var_os("XS_BIN").map(PathBuf::from) {
        ways.push(Way::Push(cpp.clone()));
        ways.push(Way::Pull(cpp));
    }
    ways
}

fn run(way: &Way, args: &[&str], src: &str, dst: &str) -> Output {
    let mut command = Command::new(xs_rs());
    command.env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").args(args);
    match way {
        Way::Local => command.arg(src).arg(dst),
        Way::Push(server) => {
            command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", server.display())).arg(src).arg(format!("fake:{dst}"))
        }
        Way::Pull(server) => {
            command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", server.display())).arg(format!("fake:{src}")).arg(dst)
        }
    };
    command.output().unwrap()
}

fn sync(root: &Path, way: &Way, args: &[&str]) -> Output {
    run(way, args, &format!("{}/src/", root.display()), &format!("{}/dst/", root.display()))
}

/// The destination's names, each with `ls`'s type letter.
fn tree(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
        for item in fs::read_dir(dir).unwrap() {
            let item = item.unwrap();
            let kind = item.file_type().unwrap();
            let letter = if kind.is_dir() {
                'd'
            } else if kind.is_symlink() {
                'l'
            } else if kind.is_fifo() {
                'p'
            } else if kind.is_socket() {
                's'
            } else {
                '-'
            };
            let name = format!("{prefix}{}", item.file_name().to_string_lossy());
            out.push(format!("{letter} {name}"));
            if kind.is_dir() {
                walk(&item.path(), &format!("{name}/"), out);
            }
        }
    }
    let mut out = Vec::new();
    walk(&root.join("dst"), "", &mut out);
    out.sort();
    out
}

fn skipped(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stdout).lines().filter(|line| line.starts_with("skipping ")).map(str::to_string).collect()
}

fn is_cpp(way: &Way) -> bool {
    matches!(way, Way::Push(server) | Way::Pull(server) if *server != xs_rs())
}

#[test]
fn each_type_is_made_only_when_its_option_says_so() {
    let all = ["fifo", "link", "sock", "sub/fifo2"];
    for way in ways() {
        // What each option set makes, and the names it reports skipping.
        for (args, made, skips) in [
            (&["-r"][..], &["- file", "d sub"][..], &all[..]),
            (&["-rl"], &["- file", "d sub", "l link"], &["fifo", "sock", "sub/fifo2"]),
            (&["-r", "--specials"], &["- file", "d sub", "p fifo", "p sub/fifo2", "s sock"], &["link"]),
            (&["-r", "--devices"], &["- file", "d sub"], &all),
            (&["-a"], &["- file", "d sub", "l link", "p fifo", "p sub/fifo2", "s sock"], &[]),
        ] {
            let root = fixture("types");
            let output = sync(&root, &way, args);
            assert!(output.status.success(), "{way:?} {args:?}: {}", String::from_utf8_lossy(&output.stderr));
            assert_eq!(tree(&root), made, "{way:?} {args:?}");
            // A C++ receiver skips quietly; every xs receiver says so, in order.
            if !(is_cpp(&way) && matches!(way, Way::Push(_))) {
                let expected: Vec<String> = skips.iter().map(|name| format!("skipping non-regular file \"{name}\"")).collect();
                assert_eq!(skipped(&output), expected, "{way:?} {args:?}");
            }
            assert!(sync(&root, &way, &[&["-q"][..], args].concat()).stdout.is_empty(), "{way:?} {args:?}");
            let _ = fs::remove_dir_all(&root);
        }
    }
}

#[test]
fn a_skipped_name_keeps_delete_from_its_destination() {
    // Pushing to C++ xs, which cannot be told from xs 0.1.0 (a receiver that would make
    // every type it is sent), the sender still leaves skipped names out.
    for way in ways().into_iter().filter(|way| !(is_cpp(way) && matches!(way, Way::Push(_)))) {
        let root = fixture("delete");
        fs::create_dir_all(root.join("dst/sub")).unwrap();
        std::os::unix::fs::symlink("elsewhere", root.join("dst/link")).unwrap();
        mkfifo(&root.join("dst/fifo"));
        fs::write(root.join("dst/sock"), b"a file where the source has a socket").unwrap();
        fs::write(root.join("dst/sub/fifo2"), b"and one where it has a FIFO").unwrap();
        fs::write(root.join("dst/extra"), b"only here").unwrap();
        let output = sync(&root, &way, &["-r", "--delete"]);
        assert!(output.status.success(), "{way:?}: {}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(tree(&root), ["- file", "- sock", "- sub/fifo2", "d sub", "l link", "p fifo"], "{way:?}");
        assert_eq!(fs::read_link(root.join("dst/link")).unwrap(), Path::new("elsewhere"), "{way:?}");
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn a_single_skipped_source_is_named_and_not_made() {
    for way in [Way::Local, Way::Push(xs_rs()), Way::Pull(xs_rs())] {
        let root = fixture("single");
        let output = run(&way, &[], &format!("{}/src/link", root.display()), &format!("{}/copy", root.display()));
        assert!(output.status.success(), "{way:?}: {}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(skipped(&output), ["skipping non-regular file \"link\""], "{way:?}");
        assert!(fs::symlink_metadata(root.join("copy")).is_err(), "{way:?}");
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn device_contents_are_read_with_copy_devices_and_written_with_write_devices() {
    for way in [Way::Local, Way::Push(xs_rs()), Way::Pull(xs_rs())] {
        let root = fixture("devices");
        let copy = format!("{}/null", root.display());
        // A device needs --devices and root; anyone may copy what it holds.
        if !is_root() {
            let output = run(&way, &["-D"], "/dev/null", &copy);
            assert!(output.status.success(), "{way:?}: {}", String::from_utf8_lossy(&output.stderr));
            assert_eq!(skipped(&output), ["skipping non-regular file \"null\""], "{way:?}");
            assert!(fs::symlink_metadata(&copy).is_err(), "{way:?}");
        }
        let output = run(&way, &["-D", "--copy-devices"], "/dev/null", &copy);
        assert!(output.status.success(), "{way:?}: {}", String::from_utf8_lossy(&output.stderr));
        let metadata = fs::symlink_metadata(&copy).unwrap();
        assert!(metadata.is_file() && metadata.len() == 0, "{way:?}");

        // Into /dev/null: written into with --write-devices; without it the device is not
        // replaced, and only that name fails.
        let file = format!("{}/src/file", root.display());
        let output = run(&way, &["-i", "--write-devices"], &file, "/dev/null");
        assert!(output.status.success(), "{way:?}: {}", String::from_utf8_lossy(&output.stderr));
        let code = if matches!(way, Way::Push(_)) { "<f.sT...... file\n" } else { ">f.sT...... file\n" };
        assert_eq!(String::from_utf8_lossy(&output.stdout), code, "{way:?}");
        if !is_root() {
            let output = run(&way, &[], &file, "/dev/null");
            assert_eq!(output.status.code(), Some(23), "{way:?}: {}", String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stderr).contains("could not make way for new regular file: null"), "{way:?}");
        }
        assert!(fs::metadata("/dev/null").unwrap().file_type().is_char_device());
        let _ = fs::remove_dir_all(&root);
    }
}

fn is_root() -> bool {
    String::from_utf8_lossy(&Command::new("id").arg("-u").output().unwrap().stdout).trim() == "0"
}
