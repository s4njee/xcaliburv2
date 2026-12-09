//! `-S`/`--sparse`, `--preallocate` and `--fsync`: how the receiver writes, whichever side
//! that is. The contents never change; with `-S` runs of zeros stay holes.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs-rs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

/// A 4 MiB file with data only at each end, a small file that is mostly zeros, and a
/// file that is one hole.
fn fixture(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("xs-rs-layout-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(root.join("src")).unwrap();
    let mut big = vec![0u8; 4 << 20];
    for (index, byte) in big[..65536].iter_mut().enumerate() {
        *byte = (index % 251) as u8 + 1;
    }
    let end = big.len() - 1;
    big[end] = 9;
    fs::write(root.join("src/big"), &big).unwrap();
    let mut small = vec![0u8; 150_000];
    small[100_000] = b'x';
    fs::write(root.join("src/small"), &small).unwrap();
    fs::File::create(root.join("src/hole")).unwrap().set_len(3 << 20).unwrap();
    root
}

fn sync(root: &Path, args: &[&str], push: Option<&Path>, pull: Option<&Path>) -> Output {
    let mut command = Command::new(xs_rs());
    command.env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").args(args);
    let (src, dst) = (format!("{}/src/", root.display()), format!("{}/dst/", root.display()));
    match (push, pull) {
        (Some(server), _) => command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", server.display())).arg(src).arg(format!("fake:{dst}")),
        (_, Some(server)) => command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", server.display())).arg(format!("fake:{src}")).arg(dst),
        _ => command.arg(src).arg(dst),
    };
    command.output().unwrap()
}

/// Bytes on disk, in 512-byte blocks.
fn allocated(path: &Path) -> u64 {
    fs::metadata(path).unwrap().blocks() * 512
}

/// Whether this file system keeps holes at all (a hole-free one would fail the test for
/// nothing).
fn holes_supported(root: &Path) -> bool {
    allocated(&root.join("src/hole")) < 1 << 20
}

fn same_contents(root: &Path) {
    for name in ["big", "small", "hole"] {
        assert_eq!(fs::read(root.join("src").join(name)).unwrap(), fs::read(root.join("dst").join(name)).unwrap(), "{name}");
    }
}

#[test]
fn sparse_leaves_zeros_as_holes_in_every_direction() {
    let mut cases: Vec<(Option<PathBuf>, Option<PathBuf>)> = vec![(None, None), (Some(xs_rs()), None), (None, Some(xs_rs()))];
    if let Some(cpp) = std::env::var_os("XS_BIN").map(PathBuf::from) {
        cases.push((Some(cpp.clone()), None));
        cases.push((None, Some(cpp)));
    }
    for (push, pull) in cases {
        let root = fixture("sparse");
        if !holes_supported(&root) {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let output = sync(&root, &["-aS"], push.as_deref(), pull.as_deref());
        assert!(output.status.success(), "{push:?} {pull:?}: {}", String::from_utf8_lossy(&output.stderr));
        same_contents(&root);
        let label = format!("{push:?} {pull:?}");
        assert!(allocated(&root.join("dst/big")) <= 1 << 20, "{label}: {}", allocated(&root.join("dst/big")));
        assert!(allocated(&root.join("dst/small")) <= 64 << 10, "{label}: {}", allocated(&root.join("dst/small")));
        assert_eq!(allocated(&root.join("dst/hole")), 0, "{label}");
        assert_eq!(fs::metadata(root.join("dst/hole")).unwrap().len(), 3 << 20, "{label}");

        // A delta against the sparse copy stays sparse: copied zero blocks are punched out.
        if push.is_some() || pull.is_some() {
            let mut big = fs::read(root.join("src/big")).unwrap();
            big[10] ^= 0xff;
            fs::write(root.join("src/big"), &big).unwrap();
            // A different second, or the quick check (size and mtime) would skip it.
            let earlier = UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
            fs::File::options().write(true).open(root.join("src/big")).unwrap().set_modified(earlier).unwrap();
            let output = sync(&root, &["-aS", "--no-W", "--stats"], push.as_deref(), pull.as_deref());
            assert!(output.status.success(), "{label}: {}", String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stdout).contains("Matched data: 4,"), "{label}: {}", String::from_utf8_lossy(&output.stdout));
            same_contents(&root);
            assert!(allocated(&root.join("dst/big")) <= 1 << 20, "{label}: {}", allocated(&root.join("dst/big")));
        }
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn fsync_and_preallocate_write_the_same_files() {
    for push in [None, Some(xs_rs())] {
        let root = fixture("fsync");
        let output = sync(&root, &["-a", "--fsync", "--preallocate"], push.as_deref(), None);
        assert!(output.status.success(), "{push:?}: {}", String::from_utf8_lossy(&output.stderr));
        same_contents(&root);
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn a_receiver_that_cannot_fsync_is_refused() {
    let Some(cpp) = std::env::var_os("XS_BIN").map(PathBuf::from) else { return };
    let root = fixture("refuse");
    let output = sync(&root, &["-a", "--fsync"], Some(&cpp), None);
    assert_eq!(output.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&output.stderr).contains("peer does not support --fsync"));
    assert!(!root.join("dst").exists());
    // Pulling, this side writes, so the sender need not know the option.
    let output = sync(&root, &["-a", "--fsync"], None, Some(&cpp));
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    same_contents(&root);
    let _ = fs::remove_dir_all(&root);
}
