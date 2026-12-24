//! `-S`/`--sparse`, `--preallocate` and `--fsync`: how the receiver writes, whichever side
//! that is. The contents never change; with `-S` runs of zeros stay holes.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

mod support;

fn xs_rs() -> PathBuf {
    support::xs_rs().to_path_buf()
}

fn fakessh() -> PathBuf {
    support::fakessh().to_path_buf()
}

/// APFS keeps a hole only in a file of more than about 16 MB.
const BIG: usize = if cfg!(target_os = "macos") { 32 << 20 } else { 4 << 20 };
/// All of it but the blocks that differ.
const MATCHED: &str = if cfg!(target_os = "macos") { "Matched data: 33," } else { "Matched data: 4," };

/// A big file with data only at each end, a small file that is mostly zeros, and a
/// file that is one hole.
fn fixture(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("xs-layout-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(root.join("src")).unwrap();
    let mut big = vec![0u8; BIG];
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

#[derive(Debug)]
enum Way {
    Local,
    Ssh(PathBuf, bool),
    Xsh(String, bool),
}

fn rust_directions() -> Vec<Way> {
    let mut ways = vec![Way::Local, Way::Ssh(xs_rs(), false), Way::Ssh(xs_rs(), true)];
    if let Ok(peer) = std::env::var("XS_TEST_XSH_PEER") {
        ways.extend([Way::Xsh(peer.clone(), false), Way::Xsh(peer, true)]);
    }
    ways
}

fn sync(root: &Path, args: &[&str], way: &Way) -> Output {
    let mut command = Command::new(xs_rs());
    command.env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").args(args);
    let (src, dst) = (format!("{}/src/", root.display()), format!("{}/dst/", root.display()));
    match way {
        Way::Local => {
            command.arg(src).arg(dst);
        }
        Way::Ssh(server, pull) => {
            command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", server.display()));
            if *pull {
                command.arg(format!("fake:{src}")).arg(dst);
            } else {
                command.arg(src).arg(format!("fake:{dst}"));
            }
        }
        Way::Xsh(peer, pull) => support::xsh_paths(&mut command, peer, &root.join("src"), &root.join("dst"), *pull),
    }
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
    let mut cases = rust_directions();
    if let Some(cpp) = std::env::var_os("XS_BIN").map(PathBuf::from) {
        cases.extend([Way::Ssh(cpp.clone(), false), Way::Ssh(cpp, true)]);
    }
    for way in cases {
        let root = fixture("sparse");
        if !holes_supported(&root) {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let output = sync(&root, &["-aS"], &way);
        assert!(output.status.success(), "{way:?}: {}", String::from_utf8_lossy(&output.stderr));
        same_contents(&root);
        let label = format!("{way:?}");
        assert!(allocated(&root.join("dst/big")) <= 1 << 20, "{label}: {}", allocated(&root.join("dst/big")));
        assert!(
            cfg!(target_os = "macos") || allocated(&root.join("dst/small")) <= 64 << 10,
            "{label}: {}",
            allocated(&root.join("dst/small"))
        );
        assert_eq!(allocated(&root.join("dst/hole")), 0, "{label}");
        assert_eq!(fs::metadata(root.join("dst/hole")).unwrap().len(), 3 << 20, "{label}");

        // A delta against the sparse copy stays sparse: copied zero blocks are punched out.
        if !matches!(way, Way::Local) {
            let mut big = fs::read(root.join("src/big")).unwrap();
            big[10] ^= 0xff;
            fs::write(root.join("src/big"), &big).unwrap();
            // A different second, or the quick check (size and mtime) would skip it.
            let earlier = UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
            fs::File::options().write(true).open(root.join("src/big")).unwrap().set_modified(earlier).unwrap();
            let output = sync(&root, &["-aS", "--no-W", "--stats"], &way);
            assert!(output.status.success(), "{label}: {}", String::from_utf8_lossy(&output.stderr));
            assert!(
                String::from_utf8_lossy(&output.stdout).contains(MATCHED),
                "{label}: {}",
                String::from_utf8_lossy(&output.stdout)
            );
            same_contents(&root);
            assert!(allocated(&root.join("dst/big")) <= 1 << 20, "{label}: {}", allocated(&root.join("dst/big")));
        }
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn sparse_inplace_preserves_aliases_and_reuses_an_immutable_delta_basis() {
    for way in rust_directions() {
        let root = fixture("sparse-inplace");
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir(&dst).unwrap();

        let mut large = fs::read(src.join("big")).unwrap();
        let mut basis = large.clone();
        basis.rotate_right(2 << 20);
        fs::write(dst.join("big"), basis).unwrap();
        large.resize(large.len() + 8192, 0);
        fs::write(src.join("big"), large).unwrap();
        fs::write(dst.join("small"), vec![0xab; 200_000]).unwrap();
        fs::write(dst.join("hole"), vec![0xab; 2 << 20]).unwrap();
        for name in ["big", "small", "hole"] {
            fs::hard_link(dst.join(name), root.join(name)).unwrap();
        }

        // Use delta for the relocated blocks and a small WHOLE record for the shorter file.
        let output = sync(&root, &["-aS", "--inplace", "--no-whole-file", "--stats", "-j3"], &way);
        assert!(output.status.success(), "{way:?}: {}", String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains(MATCHED), "{way:?}");
        same_contents(&root);
        for name in ["big", "small", "hole"] {
            let inode = fs::metadata(root.join(name)).unwrap().ino();
            assert_eq!(fs::metadata(dst.join(name)).unwrap().ino(), inode, "{name}");
        }
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn fsync_and_preallocate_write_the_same_files() {
    for way in rust_directions() {
        let root = fixture("fsync");
        let output = sync(&root, &["-a", "--fsync", "--preallocate"], &way);
        assert!(output.status.success(), "{way:?}: {}", String::from_utf8_lossy(&output.stderr));
        same_contents(&root);
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn a_receiver_that_cannot_fsync_is_refused() {
    let Some(cpp) = std::env::var_os("XS_BIN").map(PathBuf::from) else { return };
    let root = fixture("refuse");
    let output = sync(&root, &["-a", "--fsync"], &Way::Ssh(cpp.clone(), false));
    assert_eq!(output.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&output.stderr).contains("peer does not support --fsync"));
    assert!(!root.join("dst").exists());
    // Pulling, this side writes, so the sender need not know the option.
    let output = sync(&root, &["-a", "--fsync"], &Way::Ssh(cpp, true));
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    same_contents(&root);
    let _ = fs::remove_dir_all(&root);
}
