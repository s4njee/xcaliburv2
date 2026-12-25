//! `--frame-size` and `--no-seekable` for tar.zst (backlog SEEK-1).
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn ok(root: &Path, args: &[&str]) -> Vec<u8> {
    let output = xc(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    output.stdout
}

/// The number of zstd frames with contents, from the seek table's footer.
fn frames(archive: &Path) -> Option<u32> {
    let bytes = fs::read(archive).unwrap();
    let footer = &bytes[bytes.len() - 9..];
    (footer[5..] == [0xb1, 0xea, 0x92, 0x8f])
        .then(|| u32::from_le_bytes(footer[..4].try_into().unwrap()))
}

#[test]
fn a_tar_zst_is_divided_as_asked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("in")).unwrap();
    for number in 0..40u32 {
        let text: String = (0..9000).map(|line| format!("{number} {line}\n")).collect();
        fs::write(root.join(format!("in/{number}.txt")), text).unwrap();
    }
    let last = fs::read(root.join("in/39.txt")).unwrap();
    for (name, options, count) in [
        ("usual.tar.zst", &[][..], Some(1)),
        ("small.tar.zst", &["--frame-size", "512K"], Some(6)),
        ("whole.tar.zst", &["--no-seekable"], None),
    ] {
        ok(root, &[&["create", name, "in"], options].concat());
        assert_eq!(frames(&root.join(name)), count, "{name}");
        ok(root, &["test", name]);
        // The second time from the cached index.
        for _ in 0..2 {
            assert_eq!(ok(root, &["cat", name, "in/39.txt"]), last, "{name}");
        }
    }
    // One stream goes with a manifest next to it.
    let args = ["create", "m.tar.zst", "in", "--no-seekable", "--manifest"];
    ok(root, &args);
    ok(root, &["verify", "m.tar.zst", "--members"]);

    for (args, message) in [
        (
            &["create", "a.tar.gz", "in", "--no-seekable"][..],
            "for tar.zst",
        ),
        (&["create", "a.zip", "in", "--frame-size=1M"], "for tar.zst"),
        (
            &["create", "a.tar.zst", "in", "--frame-size=1K"],
            "64K to 1G",
        ),
        (
            &[
                "create",
                "a.tar.zst",
                "in",
                "--frame-size=1M",
                "--no-seekable",
            ],
            "cannot be used with",
        ),
    ] {
        let refused = xc(root, args);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        let text = String::from_utf8_lossy(&refused.stderr).into_owned();
        assert!(text.contains(message), "{text}");
    }
}
