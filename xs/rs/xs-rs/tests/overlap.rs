//! Several source directories with the same subdirectories are merged, as rsync merges them:
//! every source's entries arrive, and the first source wins where names clash.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn xs_rs() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_xs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn temp_root() -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!("xs-overlap-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(&path).unwrap();
    path
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn overlapping_sources_are_merged_and_the_first_wins() {
    let root = temp_root();
    let (one, two) = (root.join("s1"), root.join("s2"));
    write(&one.join("common.txt"), "one");
    write(&two.join("common.txt"), "two");
    write(&one.join("sub/x.txt"), "x");
    write(&two.join("sub/y.txt"), "y");
    write(&one.join("sub/deep/clash"), "first");
    write(&two.join("sub/deep/clash"), "second");
    write(&two.join("sub/deep/d2"), "d2");
    write(&two.join("sub/other/o"), "o");
    fs::create_dir_all(one.join("kind")).unwrap();
    write(&two.join("kind"), "a file loses to the first source's directory");
    for mode in ["local", "push", "pull"] {
        let dest = root.join(mode);
        let mut command = Command::new(xs_rs());
        command.arg("-a").env("XSYNC_CONFIG", "");
        let (prefix_src, prefix_dst) = match mode {
            "local" => ("", ""),
            "push" => ("", "fake:"),
            _ => ("fake:", ""),
        };
        if mode != "local" {
            command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", xs_rs().display()));
        }
        command.arg(format!("{prefix_src}{}/", one.display())).arg(format!("{prefix_src}{}/", two.display()));
        command.arg(format!("{prefix_dst}{}/", dest.display()));
        let output = command.output().unwrap();
        assert!(output.status.success(), "{mode}: {}", String::from_utf8_lossy(&output.stderr));
        for (path, text) in [
            ("common.txt", "one"),
            ("sub/x.txt", "x"),
            ("sub/y.txt", "y"),
            ("sub/deep/clash", "first"),
            ("sub/deep/d2", "d2"),
            ("sub/other/o", "o"),
        ] {
            assert_eq!(fs::read_to_string(dest.join(path)).unwrap(), text, "{mode}: {path}");
        }
        assert!(dest.join("kind").is_dir(), "{mode}");
    }
    let _ = fs::remove_dir_all(&root);
}
