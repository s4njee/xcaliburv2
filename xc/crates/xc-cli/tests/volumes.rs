//! Split archives (FMT-1), as other programs write them.
#![cfg(feature = "libarchive")]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn xc(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let output = xc(dir, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// What `args`, which have to fail, say.
fn fails(dir: &Path, args: &[&str]) -> String {
    let output = xc(dir, args);
    assert!(!output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stderr).unwrap()
}

/// Bytes that do not compress, so that every volume is needed.
fn noise(len: usize, mut state: u64) -> Vec<u8> {
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

fn tree(dir: &Path) {
    fs::create_dir_all(dir.join("t/sub")).unwrap();
    fs::write(dir.join("t/one.bin"), noise(150_000, 1)).unwrap();
    fs::write(dir.join("t/sub/two.bin"), noise(90_000, 2)).unwrap();
    fs::write(dir.join("t/note.txt"), "a note\n").unwrap();
}

/// Cut `name` into pieces, as `split` and 7-Zip do, and remove it. Returns how many there are.
fn cut(dir: &Path, name: &str, size: usize) -> usize {
    let bytes = fs::read(dir.join(name)).unwrap();
    fs::remove_file(dir.join(name)).unwrap();
    for (at, piece) in bytes.chunks(size).enumerate() {
        fs::write(dir.join(format!("{name}.{:03}", at + 1)), piece).unwrap();
    }
    bytes.len().div_ceil(size)
}

/// Every way to read the set by one of its volumes.
fn reads(dir: &Path, volume: &str) {
    let names = ok(dir, &["list", volume]);
    assert!(names.contains("t/one.bin") && names.contains("t/sub/two.bin"));
    ok(dir, &["test", volume]);
    let shown = xc(dir, &["cat", volume, "t/sub/two.bin"]);
    assert_eq!(shown.stdout, noise(90_000, 2), "{volume}: {shown:?}");
    let _ = fs::remove_dir_all(dir.join("out"));
    ok(dir, &["extract", volume, "-C", "out"]);
    for name in ["t/one.bin", "t/sub/two.bin", "t/note.txt"] {
        assert_eq!(
            fs::read(dir.join(name)).unwrap(),
            fs::read(dir.join("out").join(name)).unwrap(),
            "{volume}: {name}"
        );
    }
    let _ = fs::remove_dir_all(dir.join("some"));
    ok(dir, &["extract", volume, "t/note.txt", "-C", "some"]);
    assert_eq!(fs::read(dir.join("some/t/note.txt")).unwrap(), b"a note\n");
}

#[test]
fn pieces_of_any_archive_open_from_any_of_them() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    for name in ["a.7z", "a.zip", "a.tar.gz", "a.tar.zst", "a.tar"] {
        ok(root, &["create", name, "t"]);
        let count = cut(root, name, 60_000);
        assert!(count > 3, "{name}");
        for n in [1, 2, count] {
            reads(root, &format!("{name}.{n:03}"));
        }
        let info = ok(root, &["info", &format!("{name}.002")]);
        assert!(info.contains("Volumes") && info.contains(&count.to_string()));
        let whole = ["convert", &format!("{name}.001"), "whole.tar.zst"];
        ok(root, &whole);
        assert!(ok(root, &["list", "whole.tar.zst"]).contains("t/one.bin"));
        fs::remove_file(root.join("whole.tar.zst")).unwrap();
    }
}

#[test]
fn the_folder_is_named_after_the_whole_archive() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("x"), noise(9_000, 1)).unwrap();
    fs::write(root.join("y"), "y").unwrap();
    ok(root, &["create", "set.tar.gz", "x", "y"]);
    cut(root, "set.tar.gz", 4_000);
    ok(root, &["extract", "set.tar.gz.002"]);
    assert_eq!(fs::read(root.join("set/x")).unwrap(), noise(9_000, 1));
}

#[test]
fn a_missing_volume_is_named() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    for name in ["a.7z", "a.zip"] {
        ok(root, &["create", name, "t"]);
        let count = cut(root, name, 60_000);
        let volume = |n: usize| format!("{name}.{n:03}");
        for (gone, asked) in [(2, 1), (1, 3), (count, 1), (count, 2)] {
            fs::rename(root.join(volume(gone)), root.join("away")).unwrap();
            for command in ["list", "test", "extract", "info"] {
                let said = fails(root, &[command, &volume(asked)]);
                assert!(
                    said.contains(&format!("{} is missing", volume(gone))),
                    "{command} without {gone}: {said}"
                );
            }
            fs::rename(root.join("away"), root.join(volume(gone))).unwrap();
        }
    }
    assert!(!root.join("a").exists());
}

#[test]
fn a_number_at_the_end_of_a_name_is_no_volume_by_itself() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    // A whole archive, whose name happens to look like it, beside unrelated files.
    ok(root, &["create", "a.zip", "t"]);
    fs::rename(root.join("a.zip"), root.join("backup.005")).unwrap();
    fs::write(root.join("backup.001"), "text\n").unwrap();
    assert!(ok(root, &["list", "backup.005"]).contains("t/one.bin"));
    // Volumes of an older archive beside a ZIP that is whole.
    ok(root, &["create", "b.zip", "t"]);
    fs::write(root.join("b.z01"), noise(1_000, 3)).unwrap();
    assert!(ok(root, &["list", "b.zip"]).contains("t/one.bin"));
}

#[test]
fn a_split_archive_is_not_changed_in_place() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    ok(root, &["create", "a.zip", "t"]);
    cut(root, "a.zip", 60_000);
    let before = fs::read(root.join("a.zip.001")).unwrap();
    let said = fails(root, &["add", "a.zip.001", "t/note.txt"]);
    assert!(said.contains("split archive"), "{said}");
    assert_eq!(fs::read(root.join("a.zip.001")).unwrap(), before);
}

/// Info-ZIP's own split archives: `.z01`, `.z02`, … and `.zip`.
#[test]
fn info_zip_sets_open_from_any_volume() {
    if Command::new("zip").arg("-v").output().is_err() {
        eprintln!("skipped: no zip on PATH");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    // More members than one, so that some start in later volumes and their offsets count from there.
    for n in 0..40 {
        fs::write(root.join(format!("t/sub/{n}")), noise(4_000, n + 9)).unwrap();
    }
    let status = Command::new("zip")
        .current_dir(root)
        .args(["-q", "-r", "-s", "64k", "s.zip", "t"])
        .status()
        .unwrap();
    assert!(status.success());
    assert!(root.join("s.z05").exists());
    for volume in ["s.zip", "s.z01", "s.z03"] {
        reads(root, volume);
    }
    fs::rename(root.join("s.z02"), root.join("away")).unwrap();
    let said = fails(root, &["list", "s.zip"]);
    assert!(said.contains("s.z02 is missing"), "{said}");
    fs::rename(root.join("away"), root.join("s.z02")).unwrap();
    fs::remove_file(root.join("s.zip")).unwrap();
    let said = fails(root, &["extract", "s.z01"]);
    assert!(said.contains("s.zip is missing"), "{said}");
}

/// RAR volumes with one stored file, `data.bin`, written after RARLAB's description of the format.
/// No program that writes RAR was at hand to compare with.
mod rar {
    pub fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0u32, |mut crc, &byte| {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
            }
            crc
        })
    }

    fn vint(mut n: u64) -> Vec<u8> {
        let mut out = Vec::new();
        while n >= 0x80 {
            out.push(n as u8 | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
        out
    }

    fn block(body: &[u8]) -> Vec<u8> {
        let mut sized = vint(body.len() as u64);
        sized.extend_from_slice(body);
        let mut out = crc32(&sized).to_le_bytes().to_vec();
        out.extend(sized);
        out
    }

    pub fn five(data: &[u8], size: usize) -> Vec<Vec<u8>> {
        let count = data.len().div_ceil(size);
        data.chunks(size)
            .enumerate()
            .map(|(at, piece)| {
                let last = at + 1 == count;
                let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
                let mut main = vec![1, 0, if at == 0 { 1 } else { 3 }];
                if at > 0 {
                    main.extend(vint(at as u64));
                }
                out.extend(block(&main));
                let flags = 2 | u8::from(at > 0) << 3 | u8::from(!last) << 4;
                let mut file = vec![2, flags];
                file.extend(vint(piece.len() as u64));
                file.push(4);
                file.extend(vint(data.len() as u64));
                file.extend(vint(0o100_644));
                let crc = crc32(if last { data } else { piece });
                file.extend(crc.to_le_bytes());
                file.extend([0, 1, 8]);
                file.extend(b"data.bin");
                out.extend(block(&file));
                out.extend(piece);
                out.extend(block(&[5, 4, u8::from(!last)]));
                out
            })
            .collect()
    }

    pub fn four(data: &[u8], size: usize) -> Vec<Vec<u8>> {
        let head = |kind: u8, flags: u16, rest: &[u8]| {
            let mut body = vec![kind];
            body.extend(flags.to_le_bytes());
            body.extend((7 + rest.len() as u16).to_le_bytes());
            body.extend(rest);
            let mut out = (crc32(&body) as u16).to_le_bytes().to_vec();
            out.extend(body);
            out
        };
        let count = data.len().div_ceil(size);
        data.chunks(size)
            .enumerate()
            .map(|(at, piece)| {
                let last = at + 1 == count;
                let mut out = b"Rar!\x1a\x07\x00".to_vec();
                out.extend(head(0x73, 1 | u16::from(at == 0) << 8, &[0; 6]));
                let mut file = (piece.len() as u32).to_le_bytes().to_vec();
                file.extend((data.len() as u32).to_le_bytes());
                file.push(3);
                file.extend(crc32(if last { data } else { piece }).to_le_bytes());
                file.extend(0x5a21_0000u32.to_le_bytes());
                file.extend([20, 0x30]);
                file.extend(8u16.to_le_bytes());
                file.extend(0o100_644u32.to_le_bytes());
                file.extend(b"data.bin");
                let flags = 0x8000 | u16::from(at > 0) | u16::from(!last) << 1;
                out.extend(head(0x74, flags, &file));
                out.extend(piece);
                out.extend(head(0x7b, 0x4000 | u16::from(!last), &[]));
                out
            })
            .collect()
    }
}

#[test]
fn rar_sets_open_from_any_volume() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let data = noise(50_000, 5);
    let parts = |n: usize| format!("new.part{n}.rar");
    let old = |n: usize| match n {
        1 => "old.rar".to_owned(),
        n => format!("old.r{:02}", n - 2),
    };
    type Name<'a> = &'a dyn Fn(usize) -> String;
    let sets: [(Vec<Vec<u8>>, Name); 2] = [
        (rar::five(&data, 15_000), &parts),
        (rar::four(&data, 15_000), &old),
    ];
    for (volumes, name) in sets {
        for (at, bytes) in volumes.iter().enumerate() {
            fs::write(root.join(name(at + 1)), bytes).unwrap();
        }
        for n in 1..=4 {
            let volume = name(n);
            assert_eq!(ok(root, &["list", &volume]).trim(), "data.bin");
            ok(root, &["test", &volume]);
            assert_eq!(xc(root, &["cat", &volume, "data.bin"]).stdout, data);
            let _ = fs::remove_dir_all(root.join("out"));
            ok(root, &["extract", &volume, "-C", "out"]);
            assert_eq!(fs::read(root.join("out/data.bin")).unwrap(), data);
        }
        for gone in [1, 2, 4] {
            let gone = name(gone);
            fs::rename(root.join(&gone), root.join("away")).unwrap();
            let said = fails(root, &["list", &name(3)]);
            assert!(said.contains(&format!("{gone} is missing")), "{said}");
            fs::rename(root.join("away"), root.join(&gone)).unwrap();
        }
    }
}

#[test]
fn create_writes_volumes_that_join_to_the_archive() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    for name in ["a.7z", "a.zip", "a.tar.zst"] {
        let create = ["create", name, "t", "--volume-size", "70k", "--verify"];
        ok(root, &create);
        assert!(!root.join(name).exists());
        let volume = |n: usize| root.join(format!("{name}.{n:03}"));
        let sizes: Vec<_> = (1..=4)
            .map(|n| fs::metadata(volume(n)).unwrap().len())
            .collect();
        assert_eq!(sizes[..3], [70 << 10; 3]);
        assert!(sizes[3] < 70 << 10 && !volume(5).exists());
        reads(root, &format!("{name}.003"));

        // Joined with cat, it is the archive.
        let joined: Vec<u8> = (1..=4).flat_map(|n| fs::read(volume(n)).unwrap()).collect();
        fs::write(root.join(format!("joined-{name}")), joined).unwrap();
        ok(root, &["test", &format!("joined-{name}")]);

        let said = fails(root, &create);
        assert!(said.contains("already exists"), "{said}");
        // A shorter set leaves nothing of the longer one.
        ok(
            root,
            &["create", name, "t", "--volume-size", "150k", "--overwrite"],
        );
        assert!(volume(2).exists() && !volume(3).exists() && !volume(4).exists());
        reads(root, &format!("{name}.001"));
    }
}

#[test]
fn volumes_of_an_encrypted_archive_open_with_its_password() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    fs::write(root.join("password"), "correct horse battery staple").unwrap();
    let password = ["--password-file", "password"];
    let with = |args: &[&str]| ok(root, &[args, &password[..]].concat());
    with(&[
        "create",
        "a.zip",
        "t",
        "--encrypt",
        "aes",
        "--volume-size",
        "100k",
    ]);
    with(&["extract", "a.zip.002", "-C", "out"]);
    assert_eq!(
        fs::read(root.join("out/t/one.bin")).unwrap(),
        noise(150_000, 1)
    );
}

#[test]
fn the_volumes_of_an_earlier_run_are_not_packed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    let create = ["create", "t/a.tar", "t", "--volume-size", "100k"];
    ok(root, &create);
    ok(root, &[&create[..], &["--overwrite"]].concat());
    assert!(!ok(root, &["list", "t/a.tar.001"]).contains("a.tar"));
}

#[test]
fn what_a_split_archive_cannot_do_is_said() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    ok(root, &["create", "a.tar.zst", "t", "--volume-size", "100k"]);
    let before = fs::read(root.join("a.tar.zst.001")).unwrap();
    for args in [
        &["append", "a.tar.zst.001", "t/note.txt"][..],
        &["rm", "a.tar.zst.001", "t/note.txt"],
        &["mv", "a.tar.zst.001", "t/note.txt", "t/other"],
        &["manifest", "a.tar.zst.001"],
    ] {
        let said = fails(root, args);
        assert!(said.contains("split archive"), "{args:?}: {said}");
    }
    assert_eq!(fs::read(root.join("a.tar.zst.001")).unwrap(), before);
    let said = fails(root, &["create", "b.tar", "t", "--volume-size", "1"]);
    assert!(said.contains("volumes, more than"), "{said}");
    assert!(!root.join("b.tar.001").exists());
}

/// The second member starts past 4 GiB of the joined archive, where the list needs ZIP64 fields
/// that the split one had no use for.
#[test]
fn a_member_past_four_gib_of_a_split_zip_is_found() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let le = |values: &[(u32, usize)]| -> Vec<u8> {
        (values.iter())
            .flat_map(|&(value, len)| value.to_le_bytes()[..len].to_vec())
            .collect()
    };
    let facts = |bytes: &[u8]| {
        let len = bytes.len() as u32;
        // Stored, 1980-01-01, CRC, both sizes, a name of one byte and no extra field.
        let mut out = le(&[(20, 2), (0, 2), (0, 2), (0, 2), (0x21, 2)]);
        out.extend(le(&[
            (rar::crc32(bytes), 4),
            (len, 4),
            (len, 4),
            (1, 2),
            (0, 2),
        ]));
        out
    };
    let local = |name: &str, bytes: &[u8]| {
        [&b"PK\x03\x04"[..], &facts(bytes), name.as_bytes(), bytes].concat()
    };
    let listed = |name: &str, bytes: &[u8], disk: u32| {
        let mut out = [&b"PK\x01\x02\x14\0"[..], &facts(bytes)].concat();
        out.extend(le(&[(0, 2), (disk, 2), (0, 2), (0, 4), (0, 4)]));
        out.extend(name.as_bytes());
        out
    };
    let first = root.join("s.z01");
    fs::write(&first, local("a", b"first")).unwrap();
    let file = fs::File::options().write(true).open(&first).unwrap();
    file.set_len((4 << 30) + 12_345).unwrap();
    let mut last = local("b", b"second");
    let at = last.len() as u32;
    last.extend(listed("a", b"first", 0));
    last.extend(listed("b", b"second", 1));
    let size = last.len() as u32 - at;
    last.extend(b"PK\x05\x06");
    last.extend(le(&[
        (1, 2),
        (1, 2),
        (2, 2),
        (2, 2),
        (size, 4),
        (at, 4),
        (0, 2),
    ]));
    fs::write(root.join("s.zip"), last).unwrap();
    assert_eq!(ok(root, &["list", "s.zip"]), "a\nb\n");
    assert_eq!(ok(root, &["cat", "s.z01", "a"]), "first");
    assert_eq!(ok(root, &["cat", "s.zip", "b"]), "second");
}
