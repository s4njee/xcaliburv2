//! Extraction through libarchive (plan-extract.md E1): every common format, hostile archives,
//! passwords, damage and disk-full. Formats whose writer isn't installed are skipped (bsdtar
//! and 7z are on the owner's machine); RAR archives are built here, stored, since no free tool
//! writes RAR.

use std::fs;
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use xx_ops::JobControl;
use xx_ops::archive::{self, Format, MemberOutcome, Progress, ReadOptions};

/// On Windows the fixture account may lack permission to create a filesystem symlink.
fn fixture_link(target: &str, link: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let result = std::os::windows::fs::symlink_file(target, link);
    match result {
        Ok(()) => Ok(true),
        #[cfg(windows)]
        Err(error) if error.raw_os_error() == Some(1314) => Ok(false),
        Err(error) => Err(error),
    }
}

/// "The disk is full".
#[cfg(unix)]
const NO_SPACE: i32 = 28;
#[cfg(windows)]
const NO_SPACE: i32 = 112;

const PW: &str = "correct-horse";
const WIDE_NAME: &str = "ünïcödé — 日本語.txt";

fn quiet(_: Progress) -> io::Result<()> {
    Ok(())
}

/// Windows has one of its own, and may have another program called `tar` first.
fn bsdtar() -> Command {
    Command::new(if cfg!(windows) {
        r"C:\Windows\System32\tar.exe"
    } else {
        "bsdtar"
    })
}

fn have(tool: &str) -> bool {
    Command::new(tool)
        .arg("--help")
        .output()
        .is_ok_and(|o| o.status.success() || !o.stdout.is_empty() || !o.stderr.is_empty())
}

/// The tree every archive holds: a non-ASCII name, a nested file, a symlink, an empty folder.
fn tree(root: &Path) -> PathBuf {
    tree_with_name(root, WIDE_NAME)
}

fn tree_with_name(root: &Path, name: &str) -> PathBuf {
    let t = root.join("src/tree");
    fs::create_dir_all(t.join("sub/deeper")).unwrap();
    fs::create_dir_all(t.join("empty")).unwrap();
    fs::write(t.join("hello.txt"), b"hello\n").unwrap();
    fs::write(t.join("sub").join(name), b"unicode\n").unwrap();
    fs::write(t.join("sub/deeper/data.bin"), vec![7u8; 300_000]).unwrap();
    fixture_link(
        if cfg!(windows) {
            r"..\hello.txt"
        } else {
            "../hello.txt"
        },
        &t.join("sub/link"),
    )
    .unwrap();
    t
}

fn check_tree(out: &Path, what: &str) {
    check_named_tree(out, what, WIDE_NAME);
}

fn check_named_tree(out: &Path, what: &str, name: &str) {
    let t = out.join("tree");
    assert_eq!(fs::read(t.join("hello.txt")).unwrap(), b"hello\n", "{what}");
    assert_eq!(
        fs::read(t.join("sub").join(name)).unwrap(),
        b"unicode\n",
        "{what}: the named member {name}"
    );
    assert_eq!(
        fs::read(t.join("sub/deeper/data.bin")).unwrap().len(),
        300_000,
        "{what}"
    );
    assert!(
        t.join("empty").is_dir() || what.contains("no-empty"),
        "{what}: the empty folder"
    );
}

fn run(cmd: &mut Command) -> bool {
    let Ok(output) = cmd.output() else {
        return false;
    };
    if !output.status.success() {
        let program = cmd.get_program().display();
        println!("{program}: {}", String::from_utf8_lossy(&output.stderr));
    }
    output.status.success()
}

/// `src/tree` packed as a tar that has to be read from its start, as `name` without its suffix.
fn streamed(src: &Path, name: &Path) -> PathBuf {
    if cfg!(windows) {
        // Windows' own tar can't store a name outside the computer's code page.
        let path = name.with_extension("tar.gz");
        let tree = [src.join("tree")];
        let control = JobControl::default();
        archive::compress(
            &tree,
            &path,
            Format::from_path(&path).unwrap(),
            &control,
            quiet,
        )
        .unwrap();
        return path;
    }
    let path = name.with_extension("tar.zst");
    assert!(run(bsdtar()
        .current_dir(src)
        .args(["-c", "--zstd", "-f"])
        .arg(&path)
        .arg("tree")));
    path
}

#[test]
fn every_common_format_extracts_the_same_tree() {
    let f = tempfile::tempdir().unwrap();
    tree(f.path());
    let src = f.path().join("src");
    let a = f.path().join("a");
    fs::create_dir(&a).unwrap();
    let mut made = Vec::new();
    if run(bsdtar().arg("--version")) {
        // Windows' bundled tar can reject names outside the active code page.
        // Keep its external format coverage with an ASCII fixture and exercise wide names below.
        let (tar_src, tar_name) = if cfg!(windows) {
            let ascii = f.path().join("ascii");
            tree_with_name(&ascii, "named.txt");
            (ascii.join("src"), "named.txt")
        } else {
            (src.clone(), WIDE_NAME)
        };
        for (name, flags) in [
            ("t.tar", &[][..]),
            ("t.tar.gz", &["-z"][..]),
            ("t.tar.zst", &["--zstd"][..]),
            ("t.tar.xz", &["-J"][..]),
            ("t.tar.bz2", &["-j"][..]),
            ("t.tar.lz4", &["--lz4"][..]),
            ("t.tar.lz", &["--lzip"][..]),
            ("t.cpio", &["--format", "cpio"][..]),
            ("t.iso", &["--format", "iso9660"][..]),
            ("t.xar", &["--format", "xar"][..]),
            ("t.zip", &["--format", "zip"][..]),
        ] {
            let out = a.join(name);
            // A UTF-8 locale: under C, bsdtar can't put the non-ASCII name in a xar and
            // writes a member with none.
            if run(bsdtar()
                .current_dir(&tar_src)
                .env("LC_ALL", "C.UTF-8")
                .arg("-cf")
                .arg(&out)
                .args(flags)
                .arg("tree"))
            {
                made.push((out, tar_name));
            }
        }
    }
    if cfg!(windows) {
        // Exercise Unicode member names with every native writer.
        for format in Format::WRITABLE {
            let out = a.join(format!("own.{}", format.extension()));
            let tree = [src.join("tree")];
            archive::compress(&tree, &out, format, &JobControl::default(), quiet).unwrap();
            made.push((out, WIDE_NAME));
        }
    }
    if have("7z") {
        for (name, args) in [
            // -snl: store symlinks as links (7-Zip follows them otherwise).
            ("t.7z", &["-t7z", "-snl"][..]),
            ("t-ppmd.7z", &["-t7z", "-snl", "-m0=PPMd"][..]),
            ("t-7zip.zip", &["-tzip", "-snl"][..]),
            ("t-lzma.zip", &["-tzip", "-snl", "-mm=LZMA"][..]),
        ] {
            let out = a.join(name);
            if run(Command::new("7z")
                .current_dir(&src)
                .arg("a")
                .args(args)
                .arg(&out)
                .arg("tree"))
            {
                made.push((out, WIDE_NAME));
            }
        }
    }
    let control = JobControl::default();
    for (archive_path, member_name) in &made {
        let name = archive_path.file_name().unwrap().to_string_lossy();
        let out = f.path().join(format!("out-{name}"));
        let mut lines = Vec::new();
        archive::extract(archive_path, &out, &control, |e| {
            lines.push(e);
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{name}: {e:#}"));
        // ISO 9660 and xar drop empty folders in some writers; the rest must keep them.
        let what = if name.ends_with(".iso") || name.ends_with(".xar") {
            format!("{name} no-empty")
        } else {
            name.to_string()
        };
        check_named_tree(&out, &what, member_name);
        assert!(
            lines.iter().any(|e| matches!(e, Progress::Opened { .. })),
            "{name}: reports its format"
        );
        assert!(
            lines.iter().any(|e| matches!(e, Progress::Member { .. })),
            "{name}: reports each member"
        );
        if cfg!(windows) {
            let link = out.join("tree/sub/link");
            // 7-Zip on Windows stores what is in a link as a file's contents.
            let made = fs::symlink_metadata(link).ok();
            assert!(made.is_none_or(|m| m.is_file()), "{name}: no link");
        } else if !name.ends_with(".iso") {
            assert_eq!(
                fs::read_link(out.join("tree/sub/link")).unwrap(),
                Path::new("../hello.txt"),
                "{name}: an internal symlink"
            );
        }
    }
    eprintln!("checked {} formats", made.len());
    assert!(
        !cfg!(windows) || made.len() >= 4 + Format::WRITABLE.len(),
        "too few: {made:?}"
    );
}

// --- RAR, built here: no free tool writes it ------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A stored (uncompressed) RAR 4 archive of `files` (name, contents); a name ending in `/`
/// is a folder.
fn rar4(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = b"Rar!\x1a\x07\x00".to_vec();
    let block = |out: &mut Vec<u8>, body: Vec<u8>| {
        let crc = (crc32(&body) & 0xffff) as u16;
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&body);
    };
    // Main header: type, flags, size, reserved.
    let mut main = vec![0x73];
    main.extend_from_slice(&0u16.to_le_bytes());
    main.extend_from_slice(&13u16.to_le_bytes());
    main.extend_from_slice(&[0; 6]);
    block(&mut out, main);
    for (name, data) in files {
        let dir = name.ends_with('/');
        let name = name.trim_end_matches('/');
        let mut h = vec![0x74];
        let flags: u16 = 0x8000 | if dir { 0x00e0 } else { 0 };
        h.extend_from_slice(&flags.to_le_bytes());
        h.extend_from_slice(&((32 + name.len()) as u16).to_le_bytes());
        h.extend_from_slice(&(data.len() as u32).to_le_bytes()); // packed
        h.extend_from_slice(&(data.len() as u32).to_le_bytes()); // unpacked
        h.push(3); // Unix
        h.extend_from_slice(&crc32(data).to_le_bytes());
        h.extend_from_slice(&0x5a21_0000u32.to_le_bytes()); // DOS time, 2025
        h.push(20); // version
        h.push(0x30); // stored
        h.extend_from_slice(&(name.len() as u16).to_le_bytes());
        let mode: u32 = if dir { 0o040755 } else { 0o100644 };
        h.extend_from_slice(&mode.to_le_bytes());
        h.extend_from_slice(name.as_bytes());
        block(&mut out, h);
        out.extend_from_slice(data);
    }
    let mut end = vec![0x7b];
    end.extend_from_slice(&0x4000u16.to_le_bytes());
    end.extend_from_slice(&7u16.to_le_bytes());
    block(&mut out, end);
    out
}

fn vint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// A stored RAR 5 archive of `files`.
fn rar5(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
    let header = |out: &mut Vec<u8>, body: Vec<u8>| {
        let mut sized = Vec::new();
        vint(body.len() as u64, &mut sized);
        sized.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&sized).to_le_bytes());
        out.extend_from_slice(&sized);
    };
    // Main archive header: type 1, no flags, no archive flags.
    header(&mut out, vec![1, 0, 0]);
    for (name, data) in files {
        let dir = name.ends_with('/');
        let name = name.trim_end_matches('/');
        let mut h = Vec::new();
        vint(2, &mut h); // file header
        vint(if dir { 0 } else { 2 }, &mut h); // data area present
        if !dir {
            vint(data.len() as u64, &mut h);
        }
        vint(if dir { 1 } else { 4 }, &mut h); // directory, or CRC32 present
        vint(data.len() as u64, &mut h); // unpacked size
        vint(if dir { 0o040755 } else { 0o100644 }, &mut h); // attributes (Unix mode)
        if !dir {
            h.extend_from_slice(&crc32(data).to_le_bytes());
        }
        vint(0, &mut h); // compression: version 0, stored
        vint(1, &mut h); // Unix
        vint(name.len() as u64, &mut h);
        h.extend_from_slice(name.as_bytes());
        header(&mut out, h);
        if !dir {
            out.extend_from_slice(data);
        }
    }
    header(&mut out, vec![5, 0, 0]); // end of archive
    out
}

/// A RAR 5 header: CRC32, size, body.
fn rar5_header(body: &[u8]) -> Vec<u8> {
    let mut sized = Vec::new();
    vint(body.len() as u64, &mut sized);
    sized.extend_from_slice(body);
    let mut out = crc32(&sized).to_le_bytes().to_vec();
    out.extend_from_slice(&sized);
    out
}

/// A RAR 5 file header for stored data. `split`: 0x08 continued from the previous volume,
/// 0x10 continued in the next; `extra` is the extra area (an encryption record).
fn rar5_file(
    name: &[u8],
    packed: u64,
    unpacked: u64,
    crc: u32,
    split: u64,
    extra: &[u8],
) -> Vec<u8> {
    let mut h = Vec::new();
    vint(2, &mut h); // file header
    vint(
        0x02 | split | if extra.is_empty() { 0 } else { 0x01 },
        &mut h,
    );
    if !extra.is_empty() {
        vint(extra.len() as u64, &mut h);
    }
    vint(packed, &mut h);
    vint(4, &mut h); // CRC32 present
    vint(unpacked, &mut h);
    vint(0o100644, &mut h);
    h.extend_from_slice(&crc.to_le_bytes());
    vint(0, &mut h); // stored
    vint(1, &mut h); // Unix
    vint(name.len() as u64, &mut h);
    h.extend_from_slice(name);
    h.extend_from_slice(extra);
    rar5_header(&h)
}

/// RAR 5 with each file AES-256 encrypted (the RAR 5.0 technote: PBKDF2-HMAC-SHA256 with
/// 2^15 rounds for the key and +32 rounds for the password check, AES-256-CBC over the
/// zero-padded data). There's no free RAR writer; `unrar` and 7-Zip accept these.
fn rar5_encrypted(files: &[(&str, &[u8])], password: &str) -> Vec<u8> {
    use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::NoPadding};
    use sha2::Digest;
    const LG: u8 = 15;
    let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
    out.extend(rar5_header(&[1, 0, 0]));
    for (i, (name, data)) in files.iter().enumerate() {
        let salt = [i as u8 + 1; 16];
        let iv = [i as u8 + 0x40; 16];
        let rounds = 1u32 << LG;
        let (mut key, mut check32) = ([0u8; 32], [0u8; 32]);
        pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), &salt, rounds, &mut key);
        pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), &salt, rounds + 32, &mut check32);
        let mut check = [0u8; 8];
        for (j, b) in check32.iter().enumerate() {
            check[j % 8] ^= b;
        }
        let mut record = Vec::new();
        vint(1, &mut record); // type: encryption
        vint(0, &mut record); // AES-256
        vint(1, &mut record); // password check present
        record.push(LG);
        record.extend_from_slice(&salt);
        record.extend_from_slice(&iv);
        record.extend_from_slice(&check);
        record.extend_from_slice(&sha2::Sha256::digest(check)[..4]);
        let mut extra = Vec::new();
        vint(record.len() as u64, &mut extra);
        extra.extend(record);
        let mut buf = data.to_vec();
        buf.resize(data.len().div_ceil(16) * 16, 0);
        let len = buf.len();
        cbc::Encryptor::<aes::Aes256>::new(&key.into(), &iv.into())
            .encrypt_padded_mut::<NoPadding>(&mut buf, len)
            .unwrap();
        out.extend(rar5_file(
            name.as_bytes(),
            buf.len() as u64,
            data.len() as u64,
            crc32(data),
            0,
            &extra,
        ));
        out.extend(buf);
    }
    out.extend(rar5_header(&[5, 0, 0]));
    out
}

/// One stored file split over `n` RAR 5 volumes (`.part1.rar`…). Each part's CRC is its own
/// data's, the last part's the whole file's, as RAR writes them.
fn rar5_volumes(name: &str, data: &[u8], n: usize) -> Vec<Vec<u8>> {
    let size = data.len().div_ceil(n);
    data.chunks(size)
        .enumerate()
        .map(|(i, part)| {
            let last = i == n - 1;
            let mut v = b"Rar!\x1a\x07\x01\x00".to_vec();
            let mut main = Vec::new();
            vint(1, &mut main);
            vint(0, &mut main);
            vint(if i > 0 { 0x03 } else { 0x01 }, &mut main); // volume (+ number)
            if i > 0 {
                vint(i as u64, &mut main);
            }
            v.extend(rar5_header(&main));
            let split = if i > 0 { 0x08 } else { 0 } | if last { 0 } else { 0x10 };
            let crc = if last { crc32(data) } else { crc32(part) };
            v.extend(rar5_file(
                name.as_bytes(),
                part.len() as u64,
                data.len() as u64,
                crc,
                split,
                &[],
            ));
            v.extend_from_slice(part);
            v.extend(rar5_header(&[5, 0, if last { 0 } else { 1 }]));
            v
        })
        .collect()
}

/// One stored file split over old-style RAR 4 volumes (`.rar`, `.r00`, `.r01`…).
fn rar4_volumes(name: &str, data: &[u8], n: usize) -> Vec<Vec<u8>> {
    let block = |body: &[u8]| {
        let mut b = ((crc32(body) & 0xffff) as u16).to_le_bytes().to_vec();
        b.extend_from_slice(body);
        b
    };
    let size = data.len().div_ceil(n);
    data.chunks(size)
        .enumerate()
        .map(|(i, part)| {
            let last = i == n - 1;
            let mut v = b"Rar!\x1a\x07\x00".to_vec();
            let main_flags: u16 = 0x0001 | if i == 0 { 0x0100 } else { 0 };
            let mut main = vec![0x73];
            main.extend_from_slice(&main_flags.to_le_bytes());
            main.extend_from_slice(&13u16.to_le_bytes());
            main.extend_from_slice(&[0; 6]);
            v.extend(block(&main));
            let split: u16 = if i > 0 { 0x01 } else { 0 } | if last { 0 } else { 0x02 };
            let crc = if last { crc32(data) } else { crc32(part) };
            let mut h = vec![0x74];
            h.extend_from_slice(&(0x8000 | split).to_le_bytes());
            h.extend_from_slice(&((32 + name.len()) as u16).to_le_bytes());
            h.extend_from_slice(&(part.len() as u32).to_le_bytes());
            h.extend_from_slice(&(data.len() as u32).to_le_bytes());
            h.push(3); // Unix
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&0x5a21_0000u32.to_le_bytes());
            h.push(20);
            h.push(0x30); // stored
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&0o100644u32.to_le_bytes());
            h.extend_from_slice(name.as_bytes());
            v.extend(block(&h));
            v.extend_from_slice(part);
            let mut end = vec![0x7b];
            end.extend_from_slice(&(0x4000u16 | if last { 0 } else { 1 }).to_le_bytes());
            end.extend_from_slice(&7u16.to_le_bytes());
            v.extend(block(&end));
            v
        })
        .collect()
}

/// plan-extract E4's RAR exit: an encrypted RAR (passwords missing, wrong, right) and split
/// RAR sets in both naming styles, opened from a middle volume.
#[test]
fn encrypted_and_split_rar_extract() {
    let f = tempfile::tempdir().unwrap();
    let control = JobControl::default();
    if have("7z") || have("unrar") {
        let enc = f.path().join("enc.rar");
        fs::write(
            &enc,
            rar5_encrypted(
                &[("tree/a.txt", b"secret text\n"), ("tree/b.txt", b"bee")],
                PW,
            ),
        )
        .unwrap();
        let e = archive::extract(&enc, &f.path().join("none"), &control, quiet).unwrap_err();
        assert_eq!(
            archive::reader_error(&e),
            Some(&xx_archive::Error::PasswordRequired),
            "{e:#}"
        );
        let wrong = ReadOptions {
            password: Some(b"nope".to_vec()),
            ..ReadOptions::default()
        };
        let e = archive::extract_with(&enc, &f.path().join("wrong"), &wrong, &control, quiet)
            .unwrap_err();
        assert_eq!(
            archive::reader_error(&e),
            Some(&xx_archive::Error::WrongPassword),
            "{e:#}"
        );
        let right = ReadOptions {
            password: Some(PW.as_bytes().to_vec()),
            ..ReadOptions::default()
        };
        archive::extract_with(&enc, &f.path().join("ok"), &right, &control, quiet)
            .unwrap_or_else(|e| panic!("encrypted RAR: {e:#}"));
        assert_eq!(
            fs::read(f.path().join("ok/tree/a.txt")).unwrap(),
            b"secret text\n"
        );
        assert_eq!(fs::read(f.path().join("ok/tree/b.txt")).unwrap(), b"bee");
        assert!(!f.path().join("none").exists() && !f.path().join("wrong").exists());
    }

    let data: Vec<u8> = (0..120_000u32).map(|i| (i % 251) as u8).collect();
    for (i, v) in rar5_volumes("big.bin", &data, 3).into_iter().enumerate() {
        fs::write(f.path().join(format!("set.part{}.rar", i + 1)), v).unwrap();
    }
    let names = ["old.rar", "old.r00", "old.r01"];
    for (name, v) in names.iter().zip(rar4_volumes("old.bin", &data, 3)) {
        fs::write(f.path().join(name), v).unwrap();
    }
    for (from, member) in [("set.part2.rar", "big.bin"), ("old.r00", "old.bin")] {
        let out = f.path().join(format!("out-{from}"));
        archive::extract(&f.path().join(from), &out, &control, quiet)
            .unwrap_or_else(|e| panic!("{from}: {e:#}"));
        assert_eq!(fs::read(out.join(member)).unwrap(), data, "{from}");
    }
    // A missing middle volume: nothing is written.
    fs::remove_file(f.path().join("set.part2.rar")).unwrap();
    let out = f.path().join("gap");
    assert!(archive::extract(&f.path().join("set.part1.rar"), &out, &control, quiet).is_err());
    assert!(!out.exists());
}

/// A RAR with data before its signature (a self-extracting stub, or the stray byte found in a
/// real comic): libarchive gives up, 7-Zip finds it. A plain non-archive is still reported as
/// one, with nothing published.
#[test]
fn archives_after_a_stub_go_to_seven_zip() {
    if !have("7z") {
        return;
    }
    let f = tempfile::tempdir().unwrap();
    let mut bytes = vec![0x02];
    bytes.extend(rar5(&[("tree/", b""), ("tree/a.txt", b"after a stub")]));
    let sfx = f.path().join("comic.cbr");
    fs::write(&sfx, bytes).unwrap();
    let control = JobControl::default();
    archive::extract(&sfx, &f.path().join("out"), &control, quiet)
        .unwrap_or_else(|e| panic!("{e:#}"));
    assert_eq!(
        fs::read(f.path().join("out/tree/a.txt")).unwrap(),
        b"after a stub"
    );

    let junk = f.path().join("junk.rar");
    fs::write(&junk, b"this is not an archive at all").unwrap();
    let e = archive::extract(&junk, &f.path().join("junk"), &control, quiet).unwrap_err();
    assert!(
        matches!(
            archive::reader_error(&e),
            Some(xx_archive::Error::NotAnArchive(_))
        ),
        "{e:#}"
    );
    assert!(!f.path().join("junk").exists());
}

/// unrar, used for RAR when 7-Zip is missing, takes the password on stdin too (spike E0.2 left
/// this open): right, wrong and missing.
#[test]
fn unrar_takes_the_password_on_stdin() {
    let Some(tool) = xx_archive::external::Tool::unrar() else {
        return;
    };
    let f = tempfile::tempdir().unwrap();
    let enc = f.path().join("enc.rar");
    fs::write(&enc, rar5_encrypted(&[("tree/a.txt", b"via unrar")], PW)).unwrap();
    let run = |dir: &str, pw: Option<&[u8]>| {
        let dest = f.path().join(dir);
        fs::create_dir(&dest).unwrap();
        let r = xx_archive::external::extract(&tool, &enc, &dest, pw, &|| false, |_| {});
        (r, dest)
    };
    let (r, dest) = run("ok", Some(PW.as_bytes()));
    r.unwrap();
    assert_eq!(fs::read(dest.join("tree/a.txt")).unwrap(), b"via unrar");
    let (r, _) = run("wrong", Some(b"nope"));
    assert_eq!(r, Err(xx_archive::Error::WrongPassword));
    let (r, _) = run("none", None);
    assert_eq!(r, Err(xx_archive::Error::PasswordRequired));
}

#[test]
fn rar4_and_rar5_extract() {
    let f = tempfile::tempdir().unwrap();
    let files: &[(&str, &[u8])] = &[
        ("pics/", b""),
        ("pics/a.txt", b"first page"),
        ("pics/b.txt", b"second page"),
    ];
    for (name, bytes) in [("v4.rar", rar4(files)), ("v5.rar", rar5(files))] {
        let path = f.path().join(name);
        fs::write(&path, bytes).unwrap();
        let out = f.path().join(format!("out-{name}"));
        let mut format = String::new();
        archive::extract(&path, &out, &JobControl::default(), |e| {
            if let Progress::Opened { format: f, .. } = e {
                format = f;
            }
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert!(format.contains("RAR"), "{name}: {format}");
        assert_eq!(
            fs::read(out.join("pics/b.txt")).unwrap(),
            b"second page",
            "{name}"
        );
        assert_eq!(
            archive::list(&path, &JobControl::default()).unwrap().len(),
            3
        );
    }
}

#[test]
fn a_single_compressed_file_becomes_that_file() {
    let f = tempfile::tempdir().unwrap();
    let path = f.path().join("notes.txt.gz");
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(b"line\n".repeat(1000).as_slice()).unwrap();
    fs::write(&path, enc.finish().unwrap()).unwrap();
    assert_eq!(archive::folder_name(&path), "notes.txt");
    let out = f.path().join(archive::folder_name(&path));
    archive::extract(&path, &out, &JobControl::default(), quiet).unwrap();
    assert!(out.is_file());
    assert_eq!(fs::read(&out).unwrap().len(), 5000);
    // A file that's neither an archive nor compressed is refused, not "extracted".
    let plain = f.path().join("plain.txt");
    fs::write(&plain, b"just text\n").unwrap();
    let error =
        archive::extract(&plain, &f.path().join("x"), &JobControl::default(), quiet).unwrap_err();
    assert!(matches!(
        archive::reader_error(&error),
        Some(xx_archive::Error::NotAnArchive(_))
    ));
}

#[test]
fn output_names_drop_every_archive_suffix() {
    for (name, folder) in [
        ("Holiday Photos.tar.zst", "Holiday Photos"),
        ("x.part1.rar", "x"),
        ("x.part01.rar", "x"),
        ("x.7z.001", "x"),
        ("x.7z.002", "x"),
        ("x.part2.rar", "x"),
        ("x.r00", "x"),
        ("x.z01", "x"),
        ("comic.cbr", "comic"),
        ("img.iso", "img"),
        ("notes.txt.zst", "notes.txt"),
        ("a.tar.lz", "a"),
    ] {
        assert_eq!(archive::folder_name(Path::new(name)), folder, "{name}");
        assert!(archive::is_extractable_name(Path::new(name)), "{name}");
    }
    assert!(!archive::is_extractable_name(Path::new("photo.jpg")));
}

/// EXT-FMT: the formats read through 7-Zip on request. A self-extracting `.exe` and `.zipx`
/// with newer methods extract the same tree; a plain program named `.exe` is refused rather
/// than having its sections unpacked; the names lose their suffixes.
#[test]
fn later_formats_go_through_seven_zip() {
    if !have("7z") {
        return;
    }
    for (name, folder) in [
        ("setup.exe", "setup"),
        ("Tool-x86_64.AppImage", "Tool-x86_64"),
        ("CB8-1.0.3-arm64.dmg", "CB8-1.0.3-arm64"),
        ("rootfs.squashfs", "rootfs"),
        ("base.sqfs", "base"),
        ("new.zipx", "new"),
    ] {
        assert_eq!(archive::folder_name(Path::new(name)), folder, "{name}");
        assert!(archive::is_extractable_name(Path::new(name)), "{name}");
    }
    // A Lightroom-style catalog, not a Snap package.
    assert!(!archive::is_extractable_name(Path::new("catalog.snap")));
    assert!(archive::seven_zip_only(Path::new("x.DMG")));
    assert!(archive::is_program_name(Path::new("x.AppImage")));
    assert!(!archive::seven_zip_only(Path::new("setup.exe")));

    let f = tempfile::tempdir().unwrap();
    tree(f.path());
    let src = f.path().join("src");
    let make = |name: &str, args: &[&str]| {
        let path = f.path().join(name);
        assert!(run(Command::new("7z")
            .current_dir(&src)
            .args(["a", "-bso0", "-bsp0"])
            .args(args)
            .arg(&path)
            .arg("tree")));
        path
    };
    let control = JobControl::default();
    for (i, (archive, what)) in [
        (make("setup.exe", &["-sfx7zCon.sfx"]), "self-extracting 7z"),
        (make("ppmd.zipx", &["-tzip", "-mm=PPMd"]), "zipx, PPMd"),
        (
            make("d64.zipx", &["-tzip", "-mm=Deflate64"]),
            "zipx, Deflate64",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let out = f.path().join(format!("out{i}"));
        archive::extract(&archive, &out, &control, quiet)
            .unwrap_or_else(|e| panic!("{what}: {e:#}"));
        check_tree(&out, what);
    }

    let program = f.path().join("tool.exe");
    let real = if cfg!(windows) {
        r"C:\Windows\System32\where.exe"
    } else {
        "/usr/bin/true"
    };
    fs::copy(real, &program).unwrap();
    let e = archive::extract(&program, &f.path().join("prog"), &control, quiet).unwrap_err();
    assert!(
        matches!(
            archive::reader_error(&e),
            Some(xx_archive::Error::NotAnArchive(m)) if m.contains("program")
        ),
        "{e:#}"
    );
    assert!(!f.path().join("prog").exists(), "nothing published");
}

/// EXT-FMT on real images, which can't be made here (no `mksquashfs`, no `hdiutil`):
/// `XX_EXT_FMT_SAMPLES` lists them, colon-separated; each extracts and publishes something.
/// Run with `TMPDIR` on a disk: a disk image's contents can be large.
#[test]
#[ignore = "needs sample images: XX_EXT_FMT_SAMPLES=a.dmg:b.AppImage"]
fn real_disk_images_extract() {
    let samples = std::env::var_os("XX_EXT_FMT_SAMPLES").expect("XX_EXT_FMT_SAMPLES");
    let f = tempfile::tempdir().unwrap();
    for (i, sample) in std::env::split_paths(&samples).enumerate() {
        let out = f.path().join(format!("out{i}"));
        let mut notes = Vec::new();
        archive::extract(&sample, &out, &JobControl::default(), |p| {
            match p {
                Progress::Note(n) if !n.starts_with("tool: ") => notes.push(n),
                Progress::Member {
                    path,
                    outcome: MemberOutcome::Skipped(why) | MemberOutcome::Warning(why),
                    ..
                } => notes.push(format!("{}: {why}", path.display())),
                _ => {}
            }
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{}: {e:#}", sample.display()));
        let files = walk_count(&out);
        eprintln!("{}: {files} files; {}", sample.display(), notes.join(" | "));
        assert!(files > 0, "{}", sample.display());
    }
}

fn walk_count(dir: &Path) -> usize {
    fs::read_dir(dir).map_or(0, |entries| {
        entries
            .flatten()
            .map(|e| match e.file_type() {
                Ok(t) if t.is_dir() => walk_count(&e.path()),
                _ => 1,
            })
            .sum()
    })
}

/// A stored zip whose names are raw bytes, without the UTF-8 flag (as old Windows and DOS
/// tools wrote them).
fn legacy_zip(files: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let common = |v: &mut Vec<u8>| {
            v.extend_from_slice(&20u16.to_le_bytes()); // version needed
            v.extend_from_slice(&0u16.to_le_bytes()); // flags: no UTF-8 (bit 11)
            v.extend_from_slice(&0u16.to_le_bytes()); // stored
            v.extend_from_slice(&0u32.to_le_bytes()); // time, date
            v.extend_from_slice(&crc.to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&(name.len() as u16).to_le_bytes());
            v.extend_from_slice(&0u16.to_le_bytes()); // extra
        };
        out.extend_from_slice(b"PK\x03\x04");
        common(&mut out);
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes()); // made by (DOS)
        common(&mut central);
        central.extend_from_slice(&[0; 6]); // comment length, disk, internal attributes
        central.extend_from_slice(&0u32.to_le_bytes()); // external attributes
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let start = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// plan-extract §7.3: zip names in a legacy encoding come out right when the encoding is given
/// (Shift-JIS, CP437), and without one nothing is lost or refused: every member extracts.
#[test]
fn legacy_zip_names_follow_the_chosen_encoding() {
    let f = tempfile::tempdir().unwrap();
    // 日本語.txt in Shift-JIS; Äpfel.txt in CP437 (Ä is 0x8E).
    let sjis: &[u8] = b"\x93\xfa\x96\x7b\x8c\xea.txt";
    let cp437: &[u8] = b"\x8epfel.txt";
    let jp = f.path().join("jp.zip");
    fs::write(&jp, legacy_zip(&[(sjis, b"nihongo")])).unwrap();
    let de = f.path().join("de.zip");
    fs::write(&de, legacy_zip(&[(cp437, b"apfel")])).unwrap();
    let control = JobControl::default();
    let with = |cs: &str| ReadOptions {
        zip_charset: Some(cs.into()),
        ..ReadOptions::default()
    };
    archive::extract_with(
        &jp,
        &f.path().join("jp"),
        &with("SHIFT_JIS"),
        &control,
        quiet,
    )
    .unwrap();
    assert_eq!(
        fs::read(f.path().join("jp/日本語.txt")).unwrap(),
        b"nihongo"
    );
    archive::extract_with(&de, &f.path().join("de"), &with("CP437"), &control, quiet).unwrap();
    assert_eq!(fs::read(f.path().join("de/Äpfel.txt")).unwrap(), b"apfel");
    // Automatic preserves the stored names. APFS rejects bytes that are invalid UTF-8.
    #[cfg(target_os = "linux")]
    for (zip, name, data) in [(&jp, sjis, &b"nihongo"[..]), (&de, cp437, &b"apfel"[..])] {
        let out = f.path().join(format!(
            "auto-{}",
            zip.file_stem().unwrap().to_string_lossy()
        ));
        archive::extract(zip, &out, &control, quiet).unwrap();
        let file = out.join(std::ffi::OsStr::from_bytes(name));
        assert_eq!(fs::read(&file).unwrap(), data, "{}", file.display());
    }
    #[cfg(windows)]
    for zip in [&jp, &de] {
        let out = f
            .path()
            .join(format!("auto-{}", zip.file_stem().unwrap().display()));
        archive::extract(zip, &out, &control, quiet).unwrap();
        assert_eq!(walk(&out).len(), 1);
    }
    #[cfg(target_os = "macos")]
    for zip in [&jp, &de] {
        let out = f.path().join("auto");
        assert!(archive::extract(zip, &out, &control, quiet).is_err());
        assert!(!out.exists());
    }
    // An encoding iconv doesn't know is an error up front, not garbled names.
    assert!(
        archive::extract_with(
            &de,
            &f.path().join("x"),
            &with("NOT-A-CHARSET"),
            &control,
            quiet
        )
        .is_err()
    );
    assert!(!f.path().join("x").exists());
}

// --- hostile archives -----------------------------------------------------------------------

/// A tar with one member whose stored name is exactly `name` (bypassing the tar crate's own
/// path checks), of `kind`.
/// (stored name, kind, data, link target, mode)
type RawMember<'a> = (&'a [u8], tar::EntryType, &'a [u8], Option<&'a [u8]>, u32);

fn raw_tar(path: &Path, members: &[RawMember]) {
    let mut b = tar::Builder::new(Vec::new());
    for (name, kind, data, link, mode) in members {
        let mut h = tar::Header::new_old();
        let field = &mut h.as_old_mut().name;
        field.fill(0);
        field[..name.len()].copy_from_slice(name);
        h.set_entry_type(*kind);
        h.set_size(data.len() as u64);
        h.set_mode(*mode);
        if let Some(l) = link {
            let lf = &mut h.as_old_mut().linkname;
            lf.fill(0);
            lf[..l.len()].copy_from_slice(l);
        }
        h.set_cksum();
        b.append(&h, *data).unwrap();
    }
    fs::write(path, b.into_inner().unwrap()).unwrap();
}

#[test]
fn hostile_paths_are_refused_and_nothing_escapes() {
    let f = tempfile::tempdir().unwrap();
    let escape = f.path().join("escaped");
    for (name, member) in [
        ("dotdot.tar", &b"../escaped"[..]),
        ("deep-dotdot.tar", b"a/../../escaped"),
        ("absolute.tar", b"/tmp/xx-extract-test-absolute"),
    ] {
        let path = f.path().join(name);
        raw_tar(
            &path,
            &[(member, tar::EntryType::Regular, b"evil", None, 0o644)],
        );
        let out = f.path().join(format!("out-{name}"));
        assert!(
            archive::extract(&path, &out, &JobControl::default(), quiet).is_err(),
            "{name}"
        );
        assert!(!out.exists(), "{name}: nothing published");
        assert!(!escape.exists() && !Path::new("/tmp/xx-extract-test-absolute").exists());
    }
}

#[test]
fn links_out_specials_and_setuid_are_dropped_with_a_note() {
    let f = tempfile::tempdir().unwrap();
    let path = f.path().join("mixed.tar");
    raw_tar(
        &path,
        &[
            (b"ok.txt", tch(), b"fine", None, 0o644),
            (
                b"out",
                tar::EntryType::Symlink,
                b"",
                Some(b"/etc/passwd"),
                0o777,
            ),
            (b"up", tar::EntryType::Symlink, b"", Some(b"../../x"), 0o777),
            (
                b"inside",
                tar::EntryType::Symlink,
                b"",
                Some(b"ok.txt"),
                0o777,
            ),
            (b"fifo", tar::EntryType::Fifo, b"", None, 0o644),
            (b"suid", tch(), b"#!", None, 0o4755),
        ],
    );
    let out = f.path().join("out");
    let mut skipped = Vec::new();
    let mut warned = Vec::new();
    archive::extract(&path, &out, &JobControl::default(), |e| {
        if let Progress::Member { path, outcome, .. } = e {
            match outcome {
                MemberOutcome::Skipped(_) => skipped.push(path),
                MemberOutcome::Warning(_) => warned.push(path),
                MemberOutcome::Written | MemberOutcome::Failed(_) => {}
            }
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(fs::read(out.join("ok.txt")).unwrap(), b"fine");
    #[cfg(unix)]
    assert_eq!(
        fs::read_link(out.join("inside")).unwrap(),
        Path::new("ok.txt")
    );
    assert!(
        fs::symlink_metadata(out.join("out")).is_err(),
        "a link out isn't made"
    );
    assert!(fs::symlink_metadata(out.join("up")).is_err());
    assert!(fs::symlink_metadata(out.join("fifo")).is_err(), "no FIFO");
    #[cfg(unix)]
    {
        let suid = fs::metadata(out.join("suid")).unwrap().mode();
        assert_eq!(suid & 0o7000, 0, "setuid removed");
        assert_eq!(suid & 0o777, 0o755);
    }
    skipped.sort();
    let mut expected = vec![PathBuf::from("fifo"), "out".into(), "up".into()];
    if cfg!(windows) {
        expected.insert(1, "inside".into());
    }
    assert_eq!(skipped, expected);
    assert_eq!(warned, [PathBuf::from("suid")]);
}

fn tch() -> tar::EntryType {
    tar::EntryType::Regular
}

#[test]
fn an_expansion_bomb_stops_and_publishes_nothing() {
    let f = tempfile::tempdir().unwrap();
    // Not zeros: decompressed zeros look like an empty tar's end marker, and read as one.
    let path = f.path().join("bomb.zst");
    let mut enc = zstd::stream::write::Encoder::new(Vec::new(), 19).unwrap();
    let zeros = vec![b'a'; 1 << 20];
    for _ in 0..64 {
        enc.write_all(&zeros).unwrap();
    }
    fs::write(&path, enc.finish().unwrap()).unwrap();
    let packed = fs::metadata(&path).unwrap().len();
    assert!(
        packed < 64 * 1024,
        "64 MB of zeros packs small ({packed} B)"
    );
    let out = f.path().join("bomb");
    let options = ReadOptions {
        expansion_limit: Some(16 << 20),
        ..ReadOptions::default()
    };
    let error =
        archive::extract_with(&path, &out, &options, &JobControl::default(), quiet).unwrap_err();
    assert!(
        format!("{error:#}").contains("expands far beyond"),
        "{error:#}"
    );
    assert!(!out.exists());
}

// --- passwords, damage, disk full -----------------------------------------------------------

#[test]
fn passwords_missing_wrong_and_right() {
    if !have("7z") {
        return;
    }
    let f = tempfile::tempdir().unwrap();
    tree(f.path());
    let path = f.path().join("secret.zip");
    assert!(run(Command::new("7z")
        .current_dir(f.path().join("src"))
        .args(["a", "-tzip", "-mem=AES256"])
        .arg(format!("-p{PW}"))
        .arg(&path)
        .arg("tree")));
    let control = JobControl::default();
    let e = archive::extract(&path, &f.path().join("a"), &control, quiet).unwrap_err();
    assert_eq!(
        archive::reader_error(&e),
        Some(&xx_archive::Error::PasswordRequired),
        "{e:#}"
    );
    let wrong = ReadOptions {
        password: Some(b"nope".to_vec()),
        ..ReadOptions::default()
    };
    let e = archive::extract_with(&path, &f.path().join("b"), &wrong, &control, quiet).unwrap_err();
    assert!(
        matches!(
            archive::reader_error(&e),
            Some(xx_archive::Error::WrongPassword | xx_archive::Error::Corrupt(_))
        ),
        "{e:#}"
    );
    assert!(!f.path().join("a").exists() && !f.path().join("b").exists());
    let right = ReadOptions {
        password: Some(PW.as_bytes().to_vec()),
        ..ReadOptions::default()
    };
    archive::extract_with(&path, &f.path().join("c"), &right, &control, quiet).unwrap();
    check_tree(&f.path().join("c"), "AES zip");

    // An encrypted 7z: libarchive can't; with `no_external` the error says so.
    let seven = f.path().join("secret.7z");
    assert!(run(Command::new("7z")
        .current_dir(f.path().join("src"))
        .args(["a", "-t7z"])
        .arg(format!("-p{PW}"))
        .arg(&seven)
        .arg("tree")));
    let no_tools = ReadOptions {
        no_external: true,
        ..right.clone()
    };
    let e =
        archive::extract_with(&seven, &f.path().join("d"), &no_tools, &control, quiet).unwrap_err();
    assert!(
        matches!(
            archive::reader_error(&e),
            Some(xx_archive::Error::Unsupported(_))
        ),
        "{e:#}"
    );
    assert!(!f.path().join("d").exists());
}

/// What libarchive can't read goes to 7-Zip: encrypted 7z (contents, and headers too), and
/// Deflate64 zip. Passwords map to the same errors; the staged tree is checked before publishing.
#[test]
fn seven_zip_takes_what_libarchive_cannot() {
    if !have("7z") {
        return;
    }
    let f = tempfile::tempdir().unwrap();
    tree(f.path());
    let src = f.path().join("src");
    let make = |name: &str, args: &[&str]| {
        let path = f.path().join(name);
        assert!(run(Command::new("7z")
            .current_dir(&src)
            .args(["a"])
            .args(args)
            .arg(&path)
            .arg("tree")));
        path
    };
    let pw = format!("-p{PW}");
    let control = JobControl::default();
    let right = ReadOptions {
        password: Some(PW.as_bytes().to_vec()),
        ..ReadOptions::default()
    };
    for (i, (archive, what)) in [
        (make("enc.7z", &["-t7z", &pw]), "encrypted 7z"),
        (
            make("hdr.7z", &["-t7z", &pw, "-mhe=on"]),
            "encrypted-header 7z",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let out = |k: &str| f.path().join(format!("{k}{i}"));
        let e = archive::extract(&archive, &out("none"), &control, quiet).unwrap_err();
        assert_eq!(
            archive::reader_error(&e),
            Some(&xx_archive::Error::PasswordRequired),
            "{what}: {e:#}"
        );
        let wrong = ReadOptions {
            password: Some(b"nope".to_vec()),
            ..ReadOptions::default()
        };
        let e =
            archive::extract_with(&archive, &out("wrong"), &wrong, &control, quiet).unwrap_err();
        assert_eq!(
            archive::reader_error(&e),
            Some(&xx_archive::Error::WrongPassword),
            "{what}: {e:#}"
        );
        let mut notes = Vec::new();
        archive::extract_with(&archive, &out("ok"), &right, &control, |p| {
            if let Progress::Note(n) = p {
                notes.push(n);
            }
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{what}: {e:#}"));
        check_tree(&out("ok"), what);
        assert!(
            notes.iter().any(|n| n.contains("7-Zip")),
            "{what}: {notes:?}"
        );
        for k in ["none", "wrong"] {
            assert!(!out(k).exists(), "{what}: nothing published for {k}");
        }
    }
    // An encrypted split set, opened from its second volume: 7-Zip gets the first.
    make("split.7z", &["-t7z", &pw, "-mx0", "-v64k"]);
    let second = f.path().join("split.7z.002");
    assert!(second.exists());
    archive::extract_with(&second, &f.path().join("split"), &right, &control, quiet)
        .unwrap_or_else(|e| panic!("encrypted split 7z: {e:#}"));
    check_tree(&f.path().join("split"), "encrypted split 7z");
    let deflate64 = make("d64.zip", &["-tzip", "-mm=Deflate64"]);
    archive::extract(&deflate64, &f.path().join("d64"), &control, quiet).unwrap();
    check_tree(&f.path().join("d64"), "Deflate64 zip");
    // No staging left behind.
    let leftovers: Vec<_> = fs::read_dir(f.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().as_encoded_bytes().starts_with(b".xxpart"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn probe_sees_format_and_encryption() {
    if !have("7z") {
        return;
    }
    let f = tempfile::tempdir().unwrap();
    tree(f.path());
    let src = f.path().join("src");
    let pw = format!("-p{PW}");
    for (name, args, family, encrypted) in [
        ("plain.zip", vec!["-tzip"], xx_archive::Family::Zip, false),
        (
            "aes.zip",
            vec!["-tzip", "-mem=AES256", &pw],
            xx_archive::Family::Zip,
            true,
        ),
        (
            "plain.7z",
            vec!["-t7z"],
            xx_archive::Family::SevenZip,
            false,
        ),
        (
            "enc.7z",
            vec!["-t7z", &pw],
            xx_archive::Family::SevenZip,
            true,
        ),
        (
            "hdr.7z",
            vec!["-t7z", &pw, "-mhe=on"],
            xx_archive::Family::SevenZip,
            true,
        ),
    ] {
        let path = f.path().join(name);
        assert!(run(Command::new("7z")
            .current_dir(&src)
            .arg("a")
            .args(&args)
            .arg(&path)
            .arg("tree")));
        let probe = archive::probe(&path).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert_eq!(
            (probe.family, probe.encrypted),
            (family, encrypted),
            "{name}"
        );
    }
}

/// Extract Selected: only the chosen members and what's inside them, with their folders, on
/// both the libarchive path and the 7-Zip one.
#[test]
fn only_the_selected_members_are_extracted() {
    let f = tempfile::tempdir().unwrap();
    tree(f.path());
    let src = f.path().join("src");
    let mut archives = vec![(streamed(&src, &f.path().join("t")), None)];
    if have("7z") {
        let seven = f.path().join("enc.7z");
        assert!(run(Command::new("7z")
            .current_dir(&src)
            .args(["a", "-t7z", "-snl"])
            .arg(format!("-p{PW}"))
            .arg(&seven)
            .arg("tree")));
        archives.push((seven, Some(PW.as_bytes().to_vec())));
    }
    for (i, (archive, password)) in archives.into_iter().enumerate() {
        let out = f.path().join(format!("out{i}"));
        let options = ReadOptions {
            password,
            only: vec![
                PathBuf::from("tree/sub/deeper"),
                PathBuf::from("tree/hello.txt"),
            ],
            ..ReadOptions::default()
        };
        archive::extract_with(&archive, &out, &options, &JobControl::default(), quiet)
            .unwrap_or_else(|e| panic!("{}: {e:#}", archive.display()));
        let t = out.join("tree");
        assert_eq!(fs::read(t.join("hello.txt")).unwrap(), b"hello\n");
        assert_eq!(
            fs::read(t.join("sub/deeper/data.bin")).unwrap().len(),
            300_000
        );
        let mut names: Vec<_> = walk(&out);
        names.sort();
        assert_eq!(
            names,
            [
                "tree",
                "tree/hello.txt",
                "tree/sub",
                "tree/sub/deeper",
                "tree/sub/deeper/data.bin"
            ],
            "{}",
            archive.display()
        );
    }
}

/// The selection is journaled: a job reopened after a crash extracts the same members, not
/// the whole archive.
#[test]
fn a_resumed_extract_selected_keeps_its_selection() {
    let f = tempfile::tempdir().unwrap();
    tree(f.path());
    let archive = streamed(&f.path().join("src"), &f.path().join("t"));
    let jobs = f.path().join("jobs");
    fs::create_dir(&jobs).unwrap();
    let action = archive::Action::Extract {
        source: archive.clone(),
        placement: archive::Placement::Exact,
        only: vec![PathBuf::from("tree/hello.txt")],
    };
    let out = f.path().join("out");
    let path = archive::ArchiveJob::create(&jobs, &action, &out)
        .unwrap()
        .path()
        .to_owned();
    // "Crash": reopen from the journal and run with no options of the caller's.
    let mut job = archive::ArchiveJob::open(&path).unwrap();
    job.run(&JobControl::default(), quiet).unwrap();
    let mut names = walk(&out);
    names.sort();
    assert_eq!(names, ["tree", "tree/hello.txt"]);
}

fn walk(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        for e in fs::read_dir(root.join(&rel)).unwrap() {
            let e = e.unwrap();
            let path = rel.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                stack.push(path.clone());
            }
            out.push(path.to_string_lossy().replace('\\', "/"));
        }
    }
    out
}

/// A zip that holds one symlink, encrypted with AES: nothing here can write one but 7-Zip.
fn zip_with_an_encrypted_link() -> Vec<u8> {
    let (name, data) = (b"link", [0x5a_u8; 25]);
    let extra: &[u8] = &[0x01, 0x99, 7, 0, 2, 0, b'A', b'E', 3, 0, 0];
    let le16 =
        |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let le32 =
        |values: &[u32]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    // Version, flags (encrypted), method (AES), time, date; checksum and sizes; the lengths.
    let mut shared = le16(&[51, 1, 99, 0, 0x21]);
    shared.extend(le32(&[0, data.len() as u32, 5]));
    shared.extend(le16(&[name.len() as u16, extra.len() as u16]));
    let mut zip = [b"PK\x03\x04", &shared[..], name, extra, &data].concat();
    let directory = zip.len() as u32;
    zip.extend(b"PK\x01\x02");
    zip.extend(le16(&[(3 << 8) | 51])); // made on Unix
    zip.extend(&shared);
    zip.extend(le16(&[0, 0, 0]));
    zip.extend(le32(&[0o120_777 << 16, 0]));
    zip.extend([&name[..], extra].concat());
    let length = zip.len() as u32 - directory;
    zip.extend(b"PK\x05\x06");
    zip.extend(le16(&[0, 0, 1, 1]));
    zip.extend(le32(&[length, directory]));
    zip.extend(le16(&[0]));
    zip
}

#[test]
fn an_encrypted_link_in_a_zip_asks_for_the_password() {
    let f = tempfile::tempdir().unwrap();
    let path = f.path().join("link.zip");
    fs::write(&path, zip_with_an_encrypted_link()).unwrap();
    assert!(archive::probe(&path).unwrap().encrypted);
    let control = JobControl::default();
    let e = archive::extract(&path, &f.path().join("out"), &control, quiet).unwrap_err();
    assert_eq!(
        archive::reader_error(&e),
        Some(&xx_archive::Error::PasswordRequired),
        "{e:#}"
    );
}

/// The arguments of every running program.
#[cfg(unix)]
fn command_lines() -> Vec<Vec<u8>> {
    if cfg!(target_os = "linux") {
        let processes = fs::read_dir("/proc").unwrap().filter_map(|e| e.ok());
        return processes
            .filter_map(|entry| fs::read(entry.path().join("cmdline")).ok())
            .collect();
    }
    let listed = Command::new("ps")
        .args(["-axww", "-o", "args="])
        .output()
        .unwrap();
    (listed.stdout.split(|byte| *byte == b'\n'))
        .map(<[u8]>::to_vec)
        .collect()
}

/// plan-extract E4's exit check: while 7-Zip extracts an encrypted archive, no process's
/// arguments hold the password (it goes to the tool's stdin). On Windows, xx-archive's own tests
/// look at the arguments it gives.
#[cfg(unix)]
#[test]
fn the_password_never_reaches_a_command_line() {
    if !have("7z") {
        return;
    }
    let f = tempfile::tempdir().unwrap();
    let src = f.path().join("src/tree");
    fs::create_dir_all(&src).unwrap();
    // Big enough that 7-Zip is still running when its first lines arrive.
    fs::write(src.join("big.bin"), vec![0u8; 256 << 20]).unwrap();
    let archive = f.path().join("big.7z");
    assert!(run(Command::new("7z")
        .current_dir(f.path().join("src"))
        .args(["a", "-t7z", "-mx1"])
        .arg(format!("-p{PW}"))
        .arg(&archive)
        .arg("tree")));
    // Without the folders before it, which macOS reaches by two paths.
    let folder = f.path().file_name().unwrap();
    let needle = Path::new(folder).join("big.7z").into_os_string();
    let needle = needle.as_bytes();
    let mut seen_tool = 0;
    let options = ReadOptions {
        password: Some(PW.as_bytes().to_vec()),
        ..ReadOptions::default()
    };
    archive::extract_with(
        &archive,
        &f.path().join("out"),
        &options,
        &JobControl::default(),
        |p| {
            if matches!(p, Progress::Note(_) | Progress::Reading { .. }) {
                for cmdline in command_lines() {
                    if cmdline.windows(needle.len()).any(|w| w == needle) {
                        seen_tool += 1;
                        assert!(
                            !cmdline.windows(PW.len()).any(|w| w == PW.as_bytes()),
                            "{}",
                            String::from_utf8_lossy(&cmdline)
                        );
                    }
                }
            }
            Ok(())
        },
    )
    .unwrap();
    assert!(seen_tool > 0, "7-Zip's command line was never seen");
    assert_eq!(
        fs::metadata(f.path().join("out/tree/big.bin"))
            .unwrap()
            .len(),
        256 << 20
    );
}

/// A link out of the output, in an archive only 7-Zip reads, is removed before publishing.
#[test]
fn the_seven_zip_path_drops_links_that_leave() {
    if !have("7z") {
        return;
    }
    let f = tempfile::tempdir().unwrap();
    let src = f.path().join("src/tree");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("a.txt"), b"hello").unwrap();
    if !fixture_link("../../../../etc/passwd", &src.join("out")).unwrap()
        || !fixture_link("a.txt", &src.join("in")).unwrap()
    {
        eprintln!("Skipping 7-Zip link fixture: Windows denied symlink creation");
        return;
    }
    let archive = f.path().join("links.7z");
    assert!(run(Command::new("7z")
        .current_dir(f.path().join("src"))
        .args(["a", "-t7z", "-snl"])
        .arg(format!("-p{PW}"))
        .arg(&archive)
        .arg("tree")));
    let right = ReadOptions {
        password: Some(PW.as_bytes().to_vec()),
        ..ReadOptions::default()
    };
    let mut skipped = Vec::new();
    archive::extract_with(
        &archive,
        &f.path().join("o"),
        &right,
        &JobControl::default(),
        |p| {
            if let Progress::Member {
                path,
                outcome: MemberOutcome::Skipped(_),
                ..
            } = p
            {
                skipped.push(path);
            }
            Ok(())
        },
    )
    .unwrap();
    let out = f.path().join("o/tree");
    assert_eq!(fs::read(out.join("a.txt")).unwrap(), b"hello");
    #[cfg(unix)]
    assert!(fs::symlink_metadata(out.join("in")).unwrap().is_symlink());
    assert!(
        fs::symlink_metadata(out.join("out")).is_err(),
        "the link out was removed"
    );
    if cfg!(windows) {
        assert!(fs::symlink_metadata(out.join("in")).is_err());
    } else {
        assert_eq!(skipped, vec![PathBuf::from("tree/out")]);
    }
}

#[test]
fn damage_and_disk_full_publish_nothing() {
    let f = tempfile::tempdir().unwrap();
    let src = tree(f.path());
    let path = f.path().join("t.tar.gz");
    archive::compress(
        std::slice::from_ref(&src),
        &path,
        archive::Format::TarGzip,
        &JobControl::default(),
        quiet,
    )
    .unwrap();
    // Corrupt the middle of the compressed stream.
    let mut bytes = fs::read(&path).unwrap();
    let mid = bytes.len() / 2;
    for b in &mut bytes[mid..mid + 64] {
        *b ^= 0x5a;
    }
    let damaged = f.path().join("damaged.tar.gz");
    fs::write(&damaged, &bytes).unwrap();
    let out = f.path().join("out-damaged");
    assert!(archive::extract(&damaged, &out, &JobControl::default(), quiet).is_err());
    assert!(!out.exists());

    // ENOSPC on the first write: nothing published, no staging left behind.
    let out = f.path().join("out-full");
    let e = archive::extract(&path, &out, &JobControl::default(), |e| {
        if matches!(e, Progress::Member { .. }) {
            return Err(io::Error::from_raw_os_error(NO_SPACE));
        }
        Ok(())
    })
    .unwrap_err();
    assert!(
        e.chain().any(|c| c
            .downcast_ref::<io::Error>()
            .and_then(io::Error::raw_os_error)
            == Some(NO_SPACE)),
        "{e:#}"
    );
    assert!(!out.exists());
    assert!(!fs::read_dir(f.path()).unwrap().flatten().any(|entry| {
        entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(b".xxpart-archive-")
    }));
}

/// `publish_damaged`: in a zip (each member has its own CRC) a damaged member is left out and
/// reported, and the rest is published; without it nothing is.
#[test]
fn a_damaged_zip_member_is_left_out_when_asked() {
    if !have("7z") {
        return;
    }
    let f = tempfile::tempdir().unwrap();
    let src = f.path().join("src/tree");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("a-good.txt"), b"good ".repeat(1000)).unwrap();
    fs::write(src.join("b-bad.txt"), b"BAD!".repeat(5000)).unwrap();
    fs::write(src.join("c-good.txt"), b"also good").unwrap();
    let zip = f.path().join("d.zip");
    assert!(run(Command::new("7z")
        .current_dir(f.path().join("src"))
        .args(["a", "-tzip", "-mx0"])
        .arg(&zip)
        .arg("tree")));
    // Flip bytes inside b-bad.txt's stored data.
    let mut bytes = fs::read(&zip).unwrap();
    let at = bytes.windows(8).position(|w| w == b"BAD!BAD!").unwrap() + 4000;
    for b in &mut bytes[at..at + 16] {
        *b ^= 0x5a;
    }
    fs::write(&zip, &bytes).unwrap();
    let control = JobControl::default();
    assert!(archive::extract(&zip, &f.path().join("strict"), &control, quiet).is_err());
    assert!(!f.path().join("strict").exists());

    let options = ReadOptions {
        publish_damaged: true,
        ..ReadOptions::default()
    };
    let mut failed = Vec::new();
    archive::extract_with(&zip, &f.path().join("out"), &options, &control, |p| {
        if let Progress::Member {
            path,
            outcome: MemberOutcome::Failed(_),
            ..
        } = p
        {
            failed.push(path);
        }
        Ok(())
    })
    .unwrap();
    let t = f.path().join("out/tree");
    assert_eq!(failed, [PathBuf::from("tree/b-bad.txt")]);
    assert!(!t.join("b-bad.txt").exists());
    assert_eq!(
        fs::read(t.join("a-good.txt")).unwrap(),
        b"good ".repeat(1000)
    );
    assert_eq!(fs::read(t.join("c-good.txt")).unwrap(), b"also good");

    // A broken compressed stream (tar.gz) still publishes nothing, even when asked.
    let tgz = f.path().join("t.tar.gz");
    assert!(run(bsdtar()
        .current_dir(f.path().join("src"))
        .args(["-czf"])
        .arg(&tgz)
        .arg("tree")));
    let mut bytes = fs::read(&tgz).unwrap();
    let mid = bytes.len() / 2;
    for b in &mut bytes[mid..mid + 32] {
        *b ^= 0x5a;
    }
    fs::write(&tgz, &bytes).unwrap();
    assert!(archive::extract_with(&tgz, &f.path().join("gz"), &options, &control, quiet).is_err());
    assert!(!f.path().join("gz").exists());
}

// --- where output lands ---------------------------------------------------------------------

#[test]
fn extract_here_lifts_a_single_item_and_folders_many() {
    let f = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let control = JobControl::default();
    // One top-level folder: published as that folder, not "one/tree".
    let one = f.path().join("one.tar");
    raw_tar(
        &one,
        &[
            (b"tree/", tar::EntryType::Directory, b"", None, 0o755),
            (b"tree/a.txt", tar::EntryType::Regular, b"a", None, 0o644),
        ],
    );
    let out = archive::extract_placed(
        &one,
        &f.path().join("one"),
        archive::Placement::Smart,
        &ReadOptions::default(),
        &control,
        quiet,
    )
    .unwrap();
    assert_eq!(out, f.path().join("tree"));
    assert_eq!(fs::read(f.path().join("tree/a.txt")).unwrap(), b"a");
    // Again: the folder exists, so "tree (2)".
    let out = archive::extract_placed(
        &one,
        &f.path().join("one"),
        archive::Placement::Smart,
        &ReadOptions::default(),
        &control,
        quiet,
    )
    .unwrap();
    assert_eq!(out, f.path().join("tree (2)"));

    // Several top-level items: a folder named after the archive.
    let many = f.path().join("many.tar");
    raw_tar(
        &many,
        &[
            (b"a.txt", tar::EntryType::Regular, b"a", None, 0o644),
            (b"b.txt", tar::EntryType::Regular, b"b", None, 0o644),
        ],
    );
    let out = archive::extract_placed(
        &many,
        &f.path().join("many"),
        archive::Placement::Smart,
        &ReadOptions::default(),
        &control,
        quiet,
    )
    .unwrap();
    assert_eq!(out, f.path().join("many"));
    assert_eq!(fs::read(f.path().join("many/b.txt")).unwrap(), b"b");

    // Extract to "name/": always a folder, made unique.
    let out = archive::extract_placed(
        &one,
        &f.path().join("one"),
        archive::Placement::Unique,
        &ReadOptions::default(),
        &control,
        quiet,
    )
    .unwrap();
    assert_eq!(out, f.path().join("one"));
    assert!(f.path().join("one/tree/a.txt").exists());
    let out = archive::extract_placed(
        &one,
        &f.path().join("one"),
        archive::Placement::Unique,
        &ReadOptions::default(),
        &control,
        quiet,
    )
    .unwrap();
    assert_eq!(out, f.path().join("one (2)"));
    // Exact refuses an existing name, as before.
    assert!(archive::extract(&one, &f.path().join("one"), &control, quiet).is_err());
}

#[test]
fn test_archive_finds_damage_and_writes_nothing() {
    let f = tempfile::tempdir().unwrap();
    let src = tree(f.path());
    let path = f.path().join("t.tar.gz");
    archive::compress(
        std::slice::from_ref(&src),
        &path,
        archive::Format::TarGzip,
        &JobControl::default(),
        quiet,
    )
    .unwrap();
    let before: Vec<_> = fs::read_dir(f.path())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    let good = archive::test(
        &path,
        &ReadOptions::default(),
        &JobControl::default(),
        quiet,
    )
    .unwrap();
    assert!(good.damaged.is_empty());
    assert!(good.members >= 5 && good.bytes >= 300_000);
    let after: Vec<_> = fs::read_dir(f.path())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    assert_eq!(before, after, "nothing written");

    let mut bytes = fs::read(&path).unwrap();
    let mid = bytes.len() / 2;
    for b in &mut bytes[mid..mid + 64] {
        *b ^= 0x5a;
    }
    let damaged = f.path().join("damaged.tar.gz");
    fs::write(&damaged, &bytes).unwrap();
    let mut failed = 0;
    let result = archive::test(
        &damaged,
        &ReadOptions::default(),
        &JobControl::default(),
        |e| {
            if let Progress::Member {
                outcome: MemberOutcome::Failed(_),
                ..
            } = e
            {
                failed += 1;
            }
            Ok(())
        },
    );
    assert!(result.is_err() || failed > 0, "damage is reported");
}

/// Damage inside stored (incompressible) data keeps a gzip stream well formed; only its CRC32
/// trailer shows it. libarchive doesn't check that, so xx-ops does (found by the E3 e2e).
#[test]
fn a_gzip_checksum_mismatch_is_caught() {
    let f = tempfile::tempdir().unwrap();
    let src = f.path().join("src");
    fs::create_dir(&src).unwrap();
    let mut data = vec![0u8; 2_000_000];
    let mut x = 0x2545_f491_u32;
    for b in &mut data {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *b = x as u8;
    }
    fs::write(src.join("random.bin"), &data).unwrap();
    let path = f.path().join("r.tar.gz");
    archive::compress(
        std::slice::from_ref(&src),
        &path,
        archive::Format::TarGzip,
        &JobControl::default(),
        quiet,
    )
    .unwrap();
    let mut bytes = fs::read(&path).unwrap();
    let mid = bytes.len() / 2;
    for b in &mut bytes[mid..mid + 64] {
        *b ^= 0x5a;
    }
    fs::write(&path, &bytes).unwrap();
    let summary = archive::test(
        &path,
        &ReadOptions::default(),
        &JobControl::default(),
        quiet,
    )
    .unwrap();
    assert_eq!(summary.damaged.len(), 1, "the test reports it");
    let out = f.path().join("out");
    let e = archive::extract(&path, &out, &JobControl::default(), quiet).unwrap_err();
    assert!(
        matches!(
            archive::reader_error(&e),
            Some(xx_archive::Error::Corrupt(_))
        ),
        "{e:#}"
    );
    assert!(!out.exists(), "nothing published");
}

#[test]
fn split_sets_extract_from_any_volume() {
    if !have("7z") {
        return;
    }
    let f = tempfile::tempdir().unwrap();
    // Use regular files so no Windows symlink privilege is required to exercise split sets.
    let src = f.path().join("tree");
    fs::create_dir(&src).unwrap();
    let data: Vec<u8> = (0..300_000).map(|i| (i % 251) as u8).collect();
    let member = "données.bin";
    fs::write(src.join(member), &data).unwrap();
    // 7-Zip volumes (byte splits) of a 7z and of a zip.
    for (name, kind) in [("set.7z", "-t7z"), ("set.zip", "-tzip")] {
        assert!(run(Command::new("7z")
            .current_dir(f.path())
            .args(["a", kind, "-mx0", "-v100k"])
            .arg(f.path().join(name))
            .arg("tree")));
        let second = f.path().join(format!("{name}.002"));
        let third = f.path().join(format!("{name}.003"));
        assert!(third.exists(), "{name}: split into at least three volumes");
        // From the second volume: the whole set.
        assert_eq!(
            archive::folder_name(&second),
            name.split('.').next().unwrap()
        );
        let out = f.path().join(format!("out-{name}"));
        archive::extract(&second, &out, &JobControl::default(), quiet)
            .unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert_eq!(
            fs::read(out.join("tree").join(member)).unwrap(),
            data,
            "{name}"
        );

        fs::remove_file(&second).unwrap();
        let out = f.path().join("out-missing");
        let jobs = f.path().join("jobs-missing");
        for source in [f.path().join(format!("{name}.001")), third] {
            let error = archive::extract(&source, &out, &JobControl::default(), quiet).unwrap_err();
            let action = archive::Action::Extract {
                source,
                placement: archive::Placement::Exact,
                only: Vec::new(),
            };
            let create_error = archive::ArchiveJob::create(&jobs, &action, &out)
                .err()
                .expect("creating the job should fail");
            for error in [error, create_error] {
                assert!(
                    error.chain().any(|cause| {
                        cause
                            .downcast_ref::<xx_archive::volumes::Missing>()
                            .is_some_and(|missing| missing.0.file_name() == second.file_name())
                    }),
                    "{error:#}"
                );
            }
            assert!(!out.exists(), "nothing published");
            assert!(!jobs.exists(), "no job to recover");
        }
    }
}
