//! Manifests of archives inside age (MF5): what is beside the archive, what is in it, and who can
//! check which.

mod people;

use age::secrecy::ExposeSecret;
use people::{MARKER, fails, ok, person, reads, root, xc};
use std::fs;
use std::io::Write;
use std::path::Path;
use xc_core::manifest::{Algorithm, Reader};

const A: &str = "a.tar.zst.age";
const BESIDE: &str = "a.tar.zst.age.manifest";

fn member() -> String {
    format!("src/{MARKER}.txt")
}

/// The digest of the one file, in the manifest that `ann` reads out of an archive.
fn digest(root: &Path, archive: &str) -> (Algorithm, String) {
    let text = ok(root, "ann", &["manifest", "--inside", archive]);
    let mut reader = Reader::new(text.as_bytes()).unwrap();
    while let Some(record) = reader.next_member().unwrap() {
        if record.path.contains(MARKER) {
            return record.digests.into_iter().next().unwrap();
        }
    }
    panic!("{text}");
}

fn plain_digest(root: &Path, file: &str) -> String {
    blake3::hash(&fs::read(root.join(file)).unwrap())
        .to_hex()
        .to_string()
}

#[test]
fn the_file_beside_tells_nothing_and_the_records_are_inside() {
    let (_dir, root) = root();
    let root = root.as_path();
    person(root, "ann", false);
    let made = [
        "create",
        A,
        "src",
        "-R",
        "ann.pub",
        "--manifest",
        "--verify",
    ];
    ok(root, "ann", &made);

    // Anyone can check the encrypted file, also with b3sum.
    let beside = fs::read_to_string(root.join(BESIDE)).unwrap();
    let header = Reader::new(beside.as_bytes()).unwrap().header().clone();
    assert_eq!(beside.lines().count(), 1);
    assert_eq!(header.format, "age");
    assert!(header.settings.is_empty() && header.extensions.is_empty());
    assert_eq!(ok(root, "zoe", &["manifest", A]), beside);
    ok(root, "zoe", &["verify", A]);
    let sum = ok(root, "zoe", &["manifest", BESIDE, "--export", "b3sum"]);
    assert_eq!(sum, format!("{}  {A}\n", plain_digest(root, A)));

    // What is in it takes the key.
    fails(root, "zoe", &["verify", A, "--members"], "encrypted");
    fails(root, "zoe", &["manifest", A, "--inside"], "encrypted");
    let said = ok(root, "ann", &["verify", A, "--members", "--json"]);
    assert!(
        said.contains(r#""ok":true"#) && said.contains(r#""checked":2"#),
        "{said}"
    );
    ok(root, "ann", &["manifest", A, "--dupes"]);

    // The digests depend on the archive, unless someone asks for ones to compare.
    let (algorithm, first) = digest(root, A);
    assert_eq!(algorithm, Algorithm::Blake3Keyed);
    let again = [
        "create",
        "b.tar.zst.age",
        "src",
        "-R",
        "ann.pub",
        "--manifest",
    ];
    ok(root, "ann", &again);
    assert_ne!(digest(root, "b.tar.zst.age").1, first);
    let again = [
        "create",
        "c.tar.zst.age",
        "src",
        "-R",
        "ann.pub",
        "--plain-hashes",
        "--no-pad",
    ];
    ok(root, "ann", &again);
    let plain = (Algorithm::Blake3, plain_digest(root, &member()));
    assert_eq!(digest(root, "c.tar.zst.age"), plain);
    let sums = ok(root, "ann", &["manifest", A, "--export", "b3sum"]);
    assert!(sums.contains(&plain.1), "{sums}");
    ok(root, "ann", &["verify", "c.tar.zst.age", "--members"]);
    let refused = ["create", "d.tar.zst", "src", "--plain-hashes"];
    fails(root, "ann", &refused, "inside age");

    // Extraction checks both.
    ok(root, "ann", &["extract", A, "-C", "out"]);
    let there = fs::read(root.join("out").join(member())).unwrap();
    assert_eq!(there, fs::read(root.join(member())).unwrap());
    let other = beside.replace(&plain_digest(root, A), &"0".repeat(64));
    fs::write(root.join(BESIDE), other).unwrap();
    fails(
        root,
        "ann",
        &["extract", A, "-C", "none"],
        "digest mismatch",
    );
    assert!(!root.join("none").join("src").exists());
    fails(root, "zoe", &["verify", A], "did not match");
    fs::remove_file(root.join(BESIDE)).unwrap();
    // With nothing beside it, only the inside can be checked.
    assert!(ok(root, "ann", &["verify", A, "--json"]).contains(r#""checked":2"#));
    fails(root, "zoe", &["verify", A], "encrypted");
}

#[test]
fn a_changed_file_is_refused_without_its_key() {
    let (_dir, root) = root();
    let root = root.as_path();
    person(root, "ann", false);
    ok(
        root,
        "ann",
        &["create", A, "src", "-R", "ann.pub", "--manifest"],
    );
    let whole = fs::read(root.join(A)).unwrap();
    for change in [whole.len() - 3, 30] {
        let mut bytes = whole.clone();
        bytes[change] ^= 1;
        fs::write(root.join(A), bytes).unwrap();
        fails(root, "zoe", &["verify", A], "did not match");
        fails(root, "ann", &["verify", A, "--members"], "did not match");
    }
    let mut longer = whole;
    longer.push(b'\n');
    fs::write(root.join(A), longer).unwrap();
    fails(root, "zoe", &["verify", A], "unexpected bytes");
}

#[test]
fn other_archives_get_only_the_file_beside_them() {
    let (_dir, root) = root();
    let root = root.as_path();
    person(root, "ann", false);
    for name in ["b.tar.gz.age", "b.zip.age"] {
        if name.contains("zip") && cfg!(not(feature = "libarchive")) {
            continue;
        }
        ok(
            root,
            "ann",
            &[
                "create",
                name,
                "src",
                "-R",
                "ann.pub",
                "--manifest",
                "--verify",
            ],
        );
        ok(root, "zoe", &["verify", name]);
        let beside = fs::read_to_string(root.join(format!("{name}.manifest"))).unwrap();
        assert!(!beside.contains(MARKER), "{beside}");
        fails(
            root,
            "ann",
            &["verify", name, "--members"],
            "no manifest inside",
        );
        ok(
            root,
            "ann",
            &["extract", name, "-C", name.split('.').nth(1).unwrap()],
        );
    }
    // Text, and the hashes that were asked for.
    let text = [
        "create",
        "t.tar.zst.age",
        "src",
        "-R",
        "ann.pub",
        "--armor",
        "--hash",
        "sha256",
    ];
    ok(root, "ann", &text);
    let beside = fs::read_to_string(root.join("t.tar.zst.age.manifest")).unwrap();
    assert!(
        beside.contains(r#""sha256":"#) && !beside.contains("blake3"),
        "{beside}"
    );
    ok(root, "zoe", &["verify", "t.tar.zst.age"]);
    ok(root, "ann", &["verify", "t.tar.zst.age", "--members"]);
}

#[test]
fn a_signature_covers_the_file_and_what_is_inside() {
    let (_dir, root) = root();
    let root = root.as_path();
    person(root, "ann", false);
    ok(root, "ann", &["key", "new", "--sign", "release"]);
    let public = ok(root, "ann", &["key", "show", "--sign", "release"]);
    fs::write(root.join("release.pub"), public).unwrap();
    ok(
        root,
        "ann",
        &["create", A, "src", "-R", "ann.pub", "--sign", "release"],
    );
    // An archive that has no manifest beside it gets one.
    ok(
        root,
        "ann",
        &[
            "create",
            "b.tar.zst.age",
            "src",
            "-R",
            "ann.pub",
            "--no-manifest",
        ],
    );
    ok(root, "ann", &["sign", "b.tar.zst.age", "--key", "release"]);
    for archive in [A, "b.tar.zst.age"] {
        ok(root, "zoe", &["verify", archive, "--key", "release.pub"]);
    }
    ok(
        root,
        "ann",
        &["verify", A, "--members", "--key", "release.pub"],
    );

    // The file and its manifest changed together still fail, and so does another archive.
    for file in [A, BESIDE, "a.tar.zst.age.manifest.sig"] {
        fs::copy(root.join(file), root.join(format!("{file}.kept"))).unwrap();
    }
    fs::copy(root.join("b.tar.zst.age"), root.join(A)).unwrap();
    fs::copy(root.join("b.tar.zst.age.manifest"), root.join(BESIDE)).unwrap();
    let checked = ["verify", A, "--members", "--key", "release.pub"];
    fails(root, "ann", &checked, "signature");
    for file in [A, BESIDE] {
        fs::rename(root.join(format!("{file}.kept")), root.join(file)).unwrap();
    }
    ok(root, "ann", &checked);
}

#[test]
fn rekeying_keeps_both_manifests_right() {
    let (_dir, root) = root();
    let root = root.as_path();
    for who in ["ann", "bob"] {
        person(root, who, false);
    }
    ok(root, "ann", &["key", "new", "--sign", "release"]);
    ok(
        root,
        "ann",
        &["create", A, "src", "-R", "ann.pub", "--sign", "release"],
    );
    let to_bob = ["rekey", A, "--add", "-R", "bob.pub"];
    fails(root, "ann", &to_bob, "signs the archive");
    fs::remove_file(root.join("a.tar.zst.age.manifest.sig")).unwrap();
    fs::remove_file(root.join("a.tar.zst.age.manifest.minisig")).unwrap();

    let (_, first) = digest(root, A);
    ok(root, "ann", &to_bob);
    ok(root, "zoe", &["verify", A]);
    ok(root, "bob", &["verify", A, "--members"]);
    assert_eq!(digest(root, A).1, first);

    // Another key gives other digests, in as many bytes.
    let inside = ok(root, "ann", &["manifest", A, "--inside"]);
    let fresh = ["rekey", A, "-R", "ann.pub", "--fresh-key"];
    ok(root, "ann", &fresh);
    ok(root, "zoe", &["verify", A]);
    ok(root, "ann", &["verify", A, "--members"]);
    let after = ok(root, "ann", &["manifest", A, "--inside"]);
    assert_ne!(digest(root, A).1, first);
    assert_eq!(after.len(), inside.len());
    assert!(reads(root, "ann", A) && !reads(root, "bob", A));
    ok(root, "ann", &["test", A]);

    // A manifest that lists what is inside doesn't belong there.
    fs::write(root.join(BESIDE), after).unwrap();
    fails(root, "ann", &fresh, "does not describe");
    assert!(!xc(root, "zoe", &["verify", A]).status.success());
}

/// DD3.1: `add`, `rm`, `mv` and `append` keep who can open an archive, and the manifests right.
#[test]
fn an_archive_inside_age_can_be_changed() {
    let (_dir, root) = root();
    let root = root.as_path();
    for name in ["ann", "bob"] {
        person(root, name, false);
    }
    fs::write(root.join("extra"), "more").unwrap();
    let file = member();
    let formats: &[&str] = if cfg!(feature = "libarchive") {
        &["tar.zst", "tar.gz", "zip"]
    } else {
        &["tar.zst", "tar.gz"]
    };
    for format in formats {
        for options in [
            &[][..],
            &["--no-pad"],
            &["--armor"],
            &["--manifest", "--checksum"],
        ] {
            let archive = format!("a.{format}.age");
            let mut args = vec!["create", &archive, "src", "--overwrite"];
            args.extend(["-R", "ann.pub", "-R", "bob.pub"]);
            args.extend(options);
            ok(root, "ann", &args);
            let before = fs::read(root.join(&archive)).unwrap();
            fails(root, "zoe", &["rm", &archive, &file], "encrypted");
            assert_eq!(fs::read(root.join(&archive)).unwrap(), before);

            ok(root, "ann", &["add", &archive, "extra"]);
            ok(root, "bob", &["mv", &archive, &file, "moved"]);
            let said = ok(root, "ann", &["rm", &archive, "extra", "--json"]);
            assert!(said.contains(r#""command":"rm","success":true"#), "{said}");
            assert!(said.contains(r#""removed":1"#), "{said}");
            let after = fs::read(root.join(&archive)).unwrap();
            assert_ne!(after, before);
            let text = b"-----BEGIN AGE";
            assert_eq!(after.starts_with(text), before.starts_with(text));
            if options.is_empty() && *format != "zip" {
                assert_eq!(after.len(), before.len(), "both have the same padding");
            }
            for name in ["ann", "bob"] {
                let listed = ok(root, name, &["list", &archive]);
                assert!(listed.contains("moved"), "{listed}");
                assert!(!listed.contains(MARKER) && !listed.contains("extra"));
            }
            assert!(!reads(root, "zoe", &archive));
            let append = &["append", &archive, "extra"];
            if *format == "tar.zst" {
                fails(root, "zoe", append, "encrypted");
                assert_eq!(fs::read(root.join(&archive)).unwrap(), after);
                ok(root, "bob", append);
                assert!(ok(root, "ann", &["list", &archive]).contains("extra"));
                ok(root, "ann", &["test", &archive]);
                let longer = fs::read(root.join(&archive)).unwrap();
                assert_eq!(longer.starts_with(text), before.starts_with(text));
                if options.is_empty() {
                    assert_eq!(longer.len(), before.len(), "both have the same padding");
                }
                assert!(!reads(root, "zoe", &archive));
            } else if *format == "tar.gz" {
                fails(root, "ann", append, "seekable tar.zst");
                assert_eq!(fs::read(root.join(&archive)).unwrap(), after);
            }
            if options.contains(&"--manifest") {
                ok(root, "zoe", &["verify", &archive]);
                let sum = fs::read_to_string(root.join(format!("{archive}.sha256"))).unwrap();
                let now = ok(root, "zoe", &["manifest", &archive, "--hash", "sha256"]);
                assert!(now.contains(sum.split(' ').next().unwrap()), "{sum} {now}");
                if *format == "tar.zst" {
                    ok(root, "ann", &["verify", &archive, "--members"]);
                    let inside = ok(root, "ann", &["manifest", "--inside", &archive]);
                    assert!(inside.contains("moved") && inside.contains("extra"));
                    assert!(inside.contains("blake3-keyed"), "{inside}");
                }
                for end in ["manifest", "sha256"] {
                    fs::remove_file(root.join(format!("{archive}.{end}"))).unwrap();
                }
            }
        }
    }
    // Nothing about the members is left on the disk in the clear.
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() && path.extension().is_some_and(|end| end == "age") {
            let bytes = fs::read(&path).unwrap();
            assert!(
                !bytes
                    .windows(MARKER.len())
                    .any(|part| part == MARKER.as_bytes())
            );
        }
    }

    // xc makes no 7z inside age, but reads one that someone else made.
    if cfg!(feature = "libarchive") {
        ok(root, "ann", &["create", "b.7z", "src"]);
        let (key, recipient) = xc_core::envelope::generate_identity(false);
        fs::write(root.join("key"), key.expose_secret()).unwrap();
        let output = fs::File::create(root.join("b.7z.age")).unwrap();
        let seal = xc_core::envelope::Seal::Recipients(vec![recipient]);
        let mut sealer = seal.wrap(output).unwrap();
        sealer
            .write_all(&fs::read(root.join("b.7z")).unwrap())
            .unwrap();
        sealer.finish().unwrap();
        let before = fs::read(root.join("b.7z.age")).unwrap();
        let remove = &["rm", "b.7z.age", &file, "--identity", "key"];
        fails(root, "ann", remove, "not encrypted");
        assert_eq!(fs::read(root.join("b.7z.age")).unwrap(), before);
    }

    // A signature is for the archive as it was.
    ok(root, "ann", &["key", "new", "sig", "--sign"]);
    ok(
        root,
        "ann",
        &[
            "create",
            "s.tar.zst.age",
            "src",
            "-R",
            "ann.pub",
            "--sign",
            "sig",
        ],
    );
    fails(
        root,
        "ann",
        &["rm", "s.tar.zst.age", &file],
        "signs the archive",
    );
}
