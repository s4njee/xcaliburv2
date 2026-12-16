use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use xc_core::manifest::{Algorithm, Header, Member, Reader};

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn command(root: &Path) -> Command {
    let mut command = Command::new(XC);
    command.current_dir(root).arg("--no-config");
    command
}

fn run(root: &Path, args: &[&str]) -> Output {
    let output = command(root).args(args).output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

fn records(bytes: &[u8]) -> (Header, Vec<Member>) {
    let mut reader = Reader::new(bytes).unwrap();
    let mut members = Vec::new();
    while let Some(member) = reader.next_member().unwrap() {
        members.push(member);
    }
    (reader.header().clone(), members)
}

#[test]
fn large_members_keep_their_hash_and_archive_bytes_at_different_thread_limits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut member = File::create(root.join("member")).unwrap();
    member.write_all(b"first extent").unwrap();
    member
        .seek(SeekFrom::Start(
            xc_core::manifest::PARALLEL_MEMBER_THRESHOLD + 4096,
        ))
        .unwrap();
    member.write_all(b"last extent").unwrap();
    drop(member);

    let create = |name, threads| {
        run(
            root,
            &[
                "create",
                name,
                "member",
                "--hash",
                "blake3,sha256",
                "--threads",
                threads,
                "--memory-limit",
                "256M",
                "-v",
            ],
        )
    };
    create("serial.tar.zst", "1");
    let parallel = create("threaded.tar.zst", "4");
    assert!(
        String::from_utf8_lossy(&parallel.stderr).contains("2 BLAKE3 workers"),
        "{parallel:?}"
    );
    let sidecar = fs::read(root.join("threaded.tar.zst.manifest")).unwrap();
    assert_eq!(
        sidecar,
        fs::read(root.join("serial.tar.zst.manifest")).unwrap()
    );
    assert_eq!(
        fs::read(root.join("threaded.tar.zst")).unwrap(),
        fs::read(root.join("serial.tar.zst")).unwrap()
    );
    assert_eq!(
        run(root, &["manifest", "threaded.tar.zst", "--threads", "1"]).stdout,
        sidecar
    );
    assert_eq!(
        run(root, &["manifest", "threaded.tar.zst", "--threads", "4"]).stdout,
        sidecar
    );
}

#[test]
fn hash_selection_is_canonical_and_matches_reference_digests() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("member"), b"abc").unwrap();
    run(
        root,
        &[
            "create",
            "multi.tar.zst",
            "member",
            "--hash",
            "sha512,sha3-256",
            "--hash",
            "sha256,blake3,sha512",
            "--level",
            "3",
        ],
    );
    let sidecar = fs::read(root.join("multi.tar.zst.manifest")).unwrap();
    let (header, members) = records(&sidecar);
    assert_eq!(
        header.algorithms,
        [
            Algorithm::Blake3,
            Algorithm::Sha256,
            Algorithm::Sha3_256,
            Algorithm::Sha512
        ]
    );
    assert_eq!(members.len(), 1);
    let digests = &members[0].digests;
    assert_eq!(
        digests[&Algorithm::Blake3],
        "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
    );
    assert_eq!(
        digests[&Algorithm::Sha256],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        digests[&Algorithm::Sha3_256],
        "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532"
    );
    assert_eq!(
        digests[&Algorithm::Sha512],
        concat!(
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a219",
            "2992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
        )
    );
    assert_eq!(run(root, &["manifest", "multi.tar.zst"]).stdout, sidecar);
    let stream = command(root)
        .args(["manifest", "-"])
        .stdin(Stdio::from(File::open(root.join("multi.tar.zst")).unwrap()))
        .output()
        .unwrap();
    assert!(stream.status.success(), "{stream:?}");
    assert_eq!(stream.stdout, sidecar);
    let selected = run(root, &["manifest", "multi.tar.zst", "--hash", "sha3-256"]);
    let (selected, members) = records(&selected.stdout);
    assert_eq!(selected.algorithms, [Algorithm::Sha3_256]);
    assert_eq!(selected.settings, header.settings);
    assert_eq!(
        selected.archive.digests[&Algorithm::Sha3_256],
        header.archive.digests[&Algorithm::Sha3_256]
    );
    assert_eq!(members[0].digests.len(), 1);

    let conflict = command(root)
        .args([
            "create",
            "conflict.tar",
            "member",
            "--hash",
            "sha512",
            "--no-manifest",
        ])
        .output()
        .unwrap();
    assert!(!conflict.status.success(), "{conflict:?}");
    assert!(!root.join("conflict.tar").exists());
}

#[test]
fn hashes_survive_edits_and_conversions_with_embedded_or_separate_manifests() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("member"), b"abc").unwrap();
    run(
        root,
        &[
            "create",
            "input.tar.zst",
            "member",
            "--hash",
            "sha512",
            "--level",
            "5",
        ],
    );
    let alternative = run(root, &["manifest", "input.tar.zst", "--hash", "sha3-256"]);
    let (alternative_header, alternative_members) = records(&alternative.stdout);
    assert_eq!(alternative_header.settings["level"], 5);
    fs::write(root.join("input.tar.zst.manifest"), alternative.stdout).unwrap();
    run(root, &["convert", "input.tar.zst", "output.tar"]);
    let manifest = fs::read(root.join("output.tar.manifest")).unwrap();
    let (header, members) = records(&manifest);
    assert_eq!(header.algorithms, [Algorithm::Sha3_256]);
    assert_eq!(members, alternative_members);
    run(root, &["mv", "output.tar", "member", "renamed"]);
    let edited = fs::read(root.join("output.tar.manifest")).unwrap();
    assert_eq!(
        run(root, &["manifest", "output.tar", "--hash", "sha3-256"]).stdout,
        edited
    );
    assert_eq!(records(&edited).1[0].path, "renamed");

    fs::remove_file(root.join("input.tar.zst.manifest")).unwrap();
    run(root, &["mv", "input.tar.zst", "member", "embedded-renamed"]);
    let edited = fs::read(root.join("input.tar.zst.manifest")).unwrap();
    let (header, members) = records(&edited);
    assert_eq!(header.algorithms, [Algorithm::Sha512]);
    assert_eq!(members[0].path, "embedded-renamed");
    assert_eq!(run(root, &["manifest", "input.tar.zst"]).stdout, edited);
}

#[cfg(feature = "libarchive")]
#[test]
fn native_archives_hash_their_bytes_and_their_stored_members() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("member"), b"abc").unwrap();
    for name in ["archive.zip", "archive.7z"] {
        run(
            root,
            &["create", name, "member", "--hash", "sha256,sha3-256"],
        );
        let sidecar = fs::read(root.join(format!("{name}.manifest"))).unwrap();
        assert_eq!(
            run(root, &["manifest", name, "--hash", "sha256,sha3-256"]).stdout,
            sidecar
        );
        let (header, members) = records(&sidecar);
        assert_eq!(
            header.archive.bytes,
            fs::metadata(root.join(name)).unwrap().len()
        );
        assert_eq!(header.algorithms, [Algorithm::Sha256, Algorithm::Sha3_256]);
        assert_eq!(
            members[0].digests[&Algorithm::Sha256],
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}

#[test]
fn outboard_reads_verify_sparse_ranges_and_survive_rewrites() {
    use xc_core::manifest::{OUTBOARD_EXTENSION, write_header, write_member};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let end = 64 * 1024 * 1024 + 4096;
    let boundary = 64 * 1024;
    let mut member = File::create(root.join("member")).unwrap();
    member.seek(SeekFrom::Start(boundary - 2)).unwrap();
    member.write_all(b"abcd").unwrap();
    member.seek(SeekFrom::Start(end)).unwrap();
    member.write_all(b"tail").unwrap();
    drop(member);
    fs::write(root.join("small"), b"short").unwrap();

    run(
        root,
        &[
            "create",
            "proof.tar.zst",
            "member",
            "small",
            "--hash",
            "blake3,sha256",
            "--outboard",
        ],
    );
    let range = format!("{}-{}", boundary - 2, boundary + 1);
    let cat = |archive: &'static str, member: &'static str| {
        ["cat", archive, member, "--range", &range, "--verify"]
    };
    let sidecar = fs::read(root.join("proof.tar.zst.manifest")).unwrap();
    let (header, mut members) = records(&sidecar);
    assert!(header.member_options().outboard);
    assert!(members[0].extensions.contains_key(OUTBOARD_EXTENSION));
    assert!(members[1].extensions.is_empty());
    assert_eq!(
        run(
            root,
            &[
                "manifest",
                "proof.tar.zst",
                "--hash",
                "blake3,sha256",
                "--outboard"
            ]
        )
        .stdout,
        sidecar
    );
    assert_eq!(run(root, &cat("proof.tar.zst", "member")).stdout, b"abcd");
    assert_eq!(
        run(
            root,
            &["cat", "proof.tar.zst", "member", "--tail", "4", "--verify"]
        )
        .stdout,
        b"tail"
    );
    assert_eq!(
        run(
            root,
            &[
                "cat",
                "proof.tar.zst",
                "small",
                "--range",
                "1-3",
                "--verify"
            ]
        )
        .stdout,
        b"hor"
    );

    // A changed root pair is rejected before writing any requested bytes.
    let original = members[0].extensions[OUTBOARD_EXTENSION].as_str().unwrap();
    let mut modified = original.as_bytes().to_vec();
    modified[0] = if modified[0] == b'A' { b'B' } else { b'A' };
    members[0].extensions.insert(
        OUTBOARD_EXTENSION.into(),
        String::from_utf8(modified).unwrap().into(),
    );
    let mut forged = Vec::new();
    write_header(&mut forged, &header).unwrap();
    for member in &members {
        write_member(&mut forged, member, &header.algorithms).unwrap();
    }
    fs::write(root.join("proof.tar.zst.manifest"), forged).unwrap();
    let rejected = command(root)
        .args(cat("proof.tar.zst", "member"))
        .output()
        .unwrap();
    assert!(!rejected.status.success(), "{rejected:?}");
    assert!(rejected.stdout.is_empty());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("invalid BLAKE3 member outboard"));

    fs::remove_file(root.join("proof.tar.zst.manifest")).unwrap();
    assert_eq!(run(root, &cat("proof.tar.zst", "member")).stdout, b"abcd");
    run(root, &["convert", "proof.tar.zst", "proof.tar"]);
    assert_eq!(run(root, &cat("proof.tar", "member")).stdout, b"abcd");
    run(root, &["mv", "proof.tar", "member", "renamed"]);
    assert_eq!(run(root, &cat("proof.tar", "renamed")).stdout, b"abcd");

    let no_outboard = run(root, &["manifest", "proof.tar"]);
    fs::write(root.join("proof.tar.manifest"), no_outboard.stdout).unwrap();
    let rejected = command(root)
        .args(cat("proof.tar", "renamed"))
        .output()
        .unwrap();
    assert!(!rejected.status.success(), "{rejected:?}");
    assert!(rejected.stdout.is_empty());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("--outboard"));

    let rejected = command(root)
        .args([
            "create",
            "invalid.tar",
            "small",
            "--hash",
            "sha256",
            "--outboard",
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success(), "{rejected:?}");
    assert!(!root.join("invalid.tar").exists());
}
