use aws_lc_rs::signature::{
    KeyPair, ML_DSA_65, ML_DSA_65_SIGNING, PqdsaKeyPair, VerificationAlgorithm,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

#[path = "support/signing.rs"]
mod signing;

const MANIFEST: &str = "archive.tar.zst.manifest";
const HYBRID: &str = "archive.tar.zst.manifest.sig";
const PORTABLE: &str = "archive.tar.zst.manifest.minisig";
const SIGN: &[&str] = &["sign", "archive.tar.zst", "--key", "release"];
const VERIFY: &[&str] = &["verify", "archive.tar.zst", "--key", "release"];

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("XDG_CONFIG_HOME", root.join("test-config"))
        .env("XDG_DATA_HOME", root.join("test-data"))
        .env("SOURCE_DATE_EPOCH", "1600000000")
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn success(output: Output) {
    assert!(output.status.success(), "{output:?}");
}

fn failure(output: Output, expected: &str) {
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(expected),
        "{output:?}"
    );
}

fn create(root: &Path) {
    fs::write(root.join("member"), b"archive contents").unwrap();
    success(xc(
        root,
        &["create", "archive.tar.zst", "member", "--manifest"],
    ));
}

#[test]
fn create_signs_with_a_protected_named_key_in_the_same_run() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("password"), "release passphrase\n").unwrap();
    fs::write(root.join("member"), b"signed content").unwrap();
    success(xc(
        root,
        &[
            "key",
            "new",
            "--sign",
            "release",
            "--protect",
            "--weak-ok",
            "--password-file",
            "password",
        ],
    ));
    success(xc(
        root,
        &[
            "create",
            "archive.tar.zst",
            "member",
            "--sign",
            "release",
            "--password-file",
            "password",
        ],
    ));
    success(xc(root, VERIFY));
    assert!(!root.join("SHA256SUMS").exists());
    for args in [
        &["create", "-", "member", "--sign", "release"][..],
        &[
            "create",
            "a.tar",
            "member",
            "--sign",
            "release",
            "--no-manifest",
        ],
        &[
            "create",
            "a.tar",
            "member",
            "--sign",
            "release",
            "--split-size",
            "1M",
        ],
        &[
            "create",
            "a.zip",
            "member",
            "--sign",
            "release",
            "--encrypt",
            "aes",
        ],
    ] {
        assert!(!xc(root, args).status.success(), "{args:?}");
    }
}

#[test]
fn signed_release_sums_cover_the_archive_manifest_and_both_signatures() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    signing::signing_keys(root, "release");
    fs::write(root.join("member"), b"release content").unwrap();
    for (folder, name) in [
        ("tar", "release archive.tar.zst"),
        ("zip", "release archive.zip"),
    ] {
        fs::create_dir(root.join(folder)).unwrap();
        let archive = format!("{folder}/{name}");
        let args = [
            "create",
            &archive,
            "member",
            "--reproducible",
            "--manifest",
            "--sign",
            "release",
            "--verify",
            "--checksum",
        ];
        success(xc(root, &args));
        success(xc(
            root,
            &["verify", &archive, "--key", "release", "--members"],
        ));
        let files = [
            name.to_owned(),
            format!("{name}.manifest"),
            format!("{name}.manifest.sig"),
            format!("{name}.manifest.minisig"),
        ];
        let path = root.join(folder);
        let check_sums = || {
            let sums = fs::read_to_string(path.join("SHA256SUMS")).unwrap();
            let expected: String = files
                .iter()
                .map(|leaf| {
                    let hash = Sha256::digest(fs::read(path.join(leaf)).unwrap());
                    format!("{hash:x}  {leaf}\n")
                })
                .collect();
            assert_eq!(sums, expected);
            assert_eq!(
                fs::read_to_string(path.join(format!("{name}.sha256"))).unwrap(),
                sums.lines().next().unwrap().to_owned() + "\n"
            );
        };
        check_sums();
        let previous = files[..2]
            .iter()
            .map(|leaf| fs::read(path.join(leaf)).unwrap())
            .collect::<Vec<_>>();
        success(xc(root, &[args.as_slice(), &["--overwrite"]].concat()));
        check_sums();
        for (leaf, before) in files[..2].iter().zip(previous) {
            assert_eq!(fs::read(path.join(leaf)).unwrap(), before);
        }
    }
}

#[test]
fn failed_signed_creation_leaves_new_and_existing_outputs_intact() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("member"), b"release content").unwrap();
    let outputs = ["archive.tar.zst", MANIFEST, HYBRID, PORTABLE, "SHA256SUMS"];
    let args = [
        "create",
        "archive.tar.zst",
        "member",
        "--reproducible",
        "--manifest",
        "--sign",
    ];
    let create = |flags: &[&str]| xc(root, &[args.as_slice(), flags].concat());
    assert!(!create(&["missing"]).status.success());
    for name in outputs {
        assert!(!root.join(name).exists(), "{name}");
    }
    signing::signing_keys(root, "release");
    fs::write(root.join("SHA256SUMS"), b"existing sums").unwrap();
    failure(create(&["release"]), "SHA256SUMS already exists");
    assert_eq!(fs::read(root.join("SHA256SUMS")).unwrap(), b"existing sums");
    for name in &outputs[..4] {
        assert!(!root.join(name).exists(), "{name}");
    }
    success(create(&["release", "--overwrite"]));
    let before = outputs.map(|name| fs::read(root.join(name)).unwrap());
    fs::write(root.join("member"), b"replacement content").unwrap();
    assert!(!create(&["missing", "--overwrite"]).status.success());
    for (name, bytes) in outputs.into_iter().zip(before) {
        assert_eq!(fs::read(root.join(name)).unwrap(), bytes);
    }
    success(xc(root, VERIFY));
}

#[test]
fn extended_release_verifies_all_three_proofs_and_detects_stripping() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("member"), b"archived content").unwrap();
    fs::write(root.join("password"), "archival passphrase\n").unwrap();
    success(xc(
        root,
        &[
            "key",
            "new",
            "--sign",
            "archive",
            "--sign-also",
            "slh-dsa",
            "--protect",
            "--weak-ok",
            "--password-file",
            "password",
        ],
    ));
    success(xc(
        root,
        &[
            "create",
            "archive.tar.zst",
            "member",
            "--reproducible",
            "--sign",
            "archive",
            "--sign-also",
            "slh-dsa",
            "--password-file",
            "password",
        ],
    ));
    let public = xc(root, &["key", "show", "--sign", "archive"]);
    assert!(public.status.success(), "{public:?}");
    fs::write(root.join("archive.pub"), public.stdout).unwrap();
    success(xc(
        root,
        &[
            "key",
            "trust",
            "archivist",
            "archive.pub",
            "--for",
            "*.tar.zst",
        ],
    ));
    let verification = xc(root, &["verify", "archive.tar.zst", "--members", "--json"]);
    assert!(verification.status.success(), "{verification:?}");
    let report: serde_json::Value = serde_json::from_slice(&verification.stdout).unwrap();
    let schema = serde_json::from_str(include_str!("../../../docs/verify.schema.json")).unwrap();
    jsonschema::validator_for(&schema)
        .unwrap()
        .validate(&report)
        .unwrap();
    assert_eq!(report["signer"]["name"], "archivist");
    assert_eq!(report["signer"]["slh_dsa"], "slh-dsa-sha2-192f");

    success(xc(root, &["extract", "archive.tar.zst", "-C", "restored"]));
    let verification = xc(
        root,
        &[
            "verify",
            "--tree",
            "restored",
            MANIFEST,
            // --reproducible records owner 0, which only root's extraction restores.
            "--content-only",
            "--json",
            "--key",
            "./archive.pub",
        ],
    );
    assert!(verification.status.success(), "{verification:?}");
    let tree_report: serde_json::Value = serde_json::from_slice(&verification.stdout).unwrap();
    let schema =
        serde_json::from_str(include_str!("../../../docs/verify-tree.schema.json")).unwrap();
    jsonschema::validator_for(&schema)
        .unwrap()
        .validate(&tree_report)
        .unwrap();
    assert_eq!(
        tree_report["signer"]["fingerprint"],
        report["signer"]["fingerprint"]
    );
    assert_eq!(tree_report["signer"]["slh_dsa"], "slh-dsa-sha2-192f");

    let original = fs::read(root.join(HYBRID)).unwrap();
    assert!(original.starts_with(b"XCMFSIG\0\x03"));
    let sums = fs::read_to_string(root.join("SHA256SUMS")).unwrap();
    assert!(
        sums.lines()
            .any(|line| line == format!("{:x}  {HYBRID}", Sha256::digest(&original)))
    );
    let verify = || xc(root, &["verify", "archive.tar.zst", "--key", "archivist"]);
    let mut changed = original.clone();
    *changed.last_mut().unwrap() ^= 1;
    fs::write(root.join(HYBRID), &changed).unwrap();
    failure(verify(), "SLH-DSA manifest signature failed");

    let mut stripped = original;
    stripped.truncate(stripped.len() - 35_664);
    fs::write(root.join(HYBRID), &stripped).unwrap();
    failure(verify(), "invalid or incomplete hybrid manifest signature");
    let slh_public_start = b"XCMFSIG\0\x03".len() + 42 + ML_DSA_65_SIGNING.public_key_len();
    stripped.drain(slh_public_start..slh_public_start + 48);
    stripped[8] = 2;
    fs::write(root.join(HYBRID), &stripped).unwrap();
    failure(verify(), "wrong manifest context");
}

#[test]
fn recovered_extended_key_can_sign_with_or_without_slh_dsa() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    create(root);
    success(xc(root, &["key", "new", "--sign", "ordinary"]));
    let missing = xc(
        root,
        &[
            "create",
            "missing.tar",
            "member",
            "--sign",
            "ordinary",
            "--sign-also",
            "slh-dsa",
        ],
    );
    failure(missing, "signing key has no SLH-DSA key");
    assert!(!root.join("missing.tar").exists());
    failure(
        xc(
            root,
            &["create", "missing.tar", "member", "--sign-also", "slh-dsa"],
        ),
        "--sign <KEY>",
    );

    success(xc(
        root,
        &["key", "new", "--sign", "original", "--sign-also", "slh-dsa"],
    ));
    let backup = xc(root, &["key", "export", "--sign", "--paper", "original"]);
    assert!(
        backup.status.success(),
        "{}",
        String::from_utf8_lossy(&backup.stderr)
    );
    fs::write(root.join("paper"), backup.stdout).unwrap();
    success(xc(
        root,
        &[
            "key",
            "import",
            "--sign",
            "--paper",
            "--input",
            "paper",
            "recovered",
        ],
    ));
    fs::remove_file(root.join("paper")).unwrap();
    let original = xc(root, &["key", "show", "--sign", "original"]);
    let recovered = xc(root, &["key", "show", "--sign", "recovered"]);
    assert!(original.status.success() && recovered.status.success());
    assert_eq!(original.stdout, recovered.stdout);
    fs::write(root.join("archive.pub"), recovered.stdout).unwrap();

    success(xc(root, &["sign", "archive.tar.zst", "--key", "recovered"]));
    assert!(
        fs::read(root.join(HYBRID))
            .unwrap()
            .starts_with(b"XCMFSIG\0\x02")
    );
    let verify = || {
        xc(
            root,
            &[
                "verify",
                "archive.tar.zst",
                "--key",
                "./archive.pub",
                "--json",
            ],
        )
    };
    let plain = verify();
    assert!(plain.status.success(), "{plain:?}");
    let plain: serde_json::Value = serde_json::from_slice(&plain.stdout).unwrap();
    assert!(plain["signer"].get("slh_dsa").is_none());
    fs::remove_file(root.join(HYBRID)).unwrap();
    fs::remove_file(root.join(PORTABLE)).unwrap();
    success(xc(
        root,
        &[
            "sign",
            "archive.tar.zst",
            "--key",
            "recovered",
            "--sign-also",
            "slh-dsa",
        ],
    ));
    let extended = verify();
    assert!(extended.status.success(), "{extended:?}");
    let extended: serde_json::Value = serde_json::from_slice(&extended.stdout).unwrap();
    assert_eq!(extended["signer"]["slh_dsa"], "slh-dsa-sha2-192f");
    assert_ne!(
        plain["signer"]["fingerprint"],
        extended["signer"]["fingerprint"]
    );
}

#[test]
fn signed_manifest_requires_both_proofs_and_an_expected_public_key() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    create(root);
    signing::signing_keys(root, "release");
    failure(xc(root, VERIFY), "missing hybrid manifest signature");
    success(xc(root, SIGN));
    fs::remove_file(root.join("release.ed25519.key")).unwrap();
    fs::remove_file(root.join("release.ml-dsa.key")).unwrap();
    success(xc(root, VERIFY));
    failure(
        xc(root, &["verify", "archive.tar.zst"]),
        "unknown signer xc:",
    );
    success(xc(root, &["extract", "archive.tar.zst", "-C", "restored"]));
    success(xc(
        root,
        &[
            "verify",
            "--tree",
            "restored",
            MANIFEST,
            "--key",
            "release",
            "--content-only",
        ],
    ));

    let hybrid = fs::read(root.join(HYBRID)).unwrap();
    let portable = fs::read(root.join(PORTABLE)).unwrap();
    fs::remove_file(root.join(PORTABLE)).unwrap();
    let mut damage = hybrid.clone();
    *damage.last_mut().unwrap() ^= 1;
    fs::write(root.join(HYBRID), &damage).unwrap();
    failure(xc(root, VERIFY), "ML-DSA-65 manifest signature failed");

    let mut damage = hybrid.clone();
    let text_offset = hybrid
        .windows(portable.len())
        .position(|bytes| bytes == portable)
        .unwrap();
    let comment_end = text_offset
        + damage[text_offset..]
            .iter()
            .position(|&byte| byte == b'\n')
            .unwrap();
    let sig_byte = &mut damage[comment_end + 26];
    *sig_byte = if *sig_byte == b'A' { b'B' } else { b'A' };
    fs::write(root.join(HYBRID), damage).unwrap();
    failure(xc(root, VERIFY), "Ed25519 manifest signature failed");

    fs::write(root.join(HYBRID), &hybrid).unwrap();
    success(xc(root, VERIFY));
    signing::signing_keys(root, "wrong");
    failure(
        xc(root, &["verify", "archive.tar.zst", "--key", "wrong"]),
        "Ed25519 manifest signature failed",
    );
    fs::copy(
        root.join("wrong.ml-dsa.key.pub"),
        root.join("release.ml-dsa.key.pub"),
    )
    .unwrap();
    failure(xc(root, VERIFY), "ML-DSA-65 manifest signature failed");
}

#[test]
fn signing_materializes_an_embedded_manifest_and_refuses_existing_sidecars() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    create(root);
    signing::signing_keys(root, "release");
    let original = fs::read(root.join(MANIFEST)).unwrap();
    fs::remove_file(root.join(MANIFEST)).unwrap();
    fs::write(root.join(HYBRID), b"already there").unwrap();
    failure(xc(root, SIGN), "already exists");
    assert!(!root.join(MANIFEST).exists());
    assert!(!root.join(PORTABLE).exists());
    assert_eq!(fs::read(root.join(HYBRID)).unwrap(), b"already there");
    fs::remove_file(root.join(HYBRID)).unwrap();

    success(xc(root, SIGN));
    assert_eq!(fs::read(root.join(MANIFEST)).unwrap(), original);
    let mut bad = original;
    bad.push(b'\n');
    fs::write(root.join(MANIFEST), bad).unwrap();
    failure(xc(root, VERIFY), "Ed25519 manifest signature failed");
    fs::remove_file(root.join(MANIFEST)).unwrap();
    success(xc(root, VERIFY));

    let portable = fs::read(root.join(PORTABLE)).unwrap();
    fs::write(root.join(PORTABLE), b"changed").unwrap();
    failure(xc(root, VERIFY), "standalone Minisign signature differs");
    fs::write(root.join(PORTABLE), portable).unwrap();
    fs::remove_file(root.join(HYBRID)).unwrap();
    failure(
        xc(root, &["verify", "archive.tar.zst"]),
        "missing hybrid manifest signature",
    );
}

#[test]
fn signing_refuses_a_manifest_for_different_archive_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    create(root);
    signing::signing_keys(root, "release");
    let mut archive = fs::read(root.join("archive.tar.zst")).unwrap();
    archive[16] ^= 1;
    let path = root.join("archive.tar.zst");
    fs::write(&path, &archive).unwrap();
    failure(xc(root, SIGN), "archive digest does not match the manifest");
    assert!(!root.join(HYBRID).exists());
    assert!(!root.join(PORTABLE).exists());
    archive[16] ^= 1;
    fs::write(&path, &archive).unwrap();
    success(xc(root, SIGN));
    archive[16] ^= 1;
    fs::write(&path, archive).unwrap();
    failure(
        xc(root, VERIFY),
        "archive digests or length did not match the manifest",
    );
}

#[test]
fn stock_minisign_accepts_the_ed25519_signature() {
    if Command::new("minisign").arg("-v").output().is_err() {
        assert!(
            std::env::var_os("XC_REQUIRE_MINISIGN").is_none(),
            "minisign is required"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    create(root);
    signing::ml_dsa_keys(root, "release");
    success(
        Command::new("minisign")
            .current_dir(root)
            .args([
                "-G",
                "-W",
                "-p",
                "release.ed25519.pub",
                "-s",
                "release.ed25519.key",
            ])
            .output()
            .unwrap(),
    );
    success(xc(root, SIGN));
    success(xc(root, VERIFY));
    success(
        Command::new("minisign")
            .current_dir(root)
            .args([
                "-V",
                "-m",
                MANIFEST,
                "-p",
                "release.ed25519.pub",
                "-x",
                PORTABLE,
            ])
            .output()
            .unwrap(),
    );
}

#[test]
fn aws_lc_matches_nist_ml_dsa_65_known_answers() {
    let keys = include_bytes!("fixtures/signatures/ml-dsa65-keygen.bin");
    let records = keys.chunks_exact(32 + ML_DSA_65_SIGNING.public_key_len());
    assert!(records.remainder().is_empty());
    assert_eq!(records.len(), 25);
    for (index, record) in records.enumerate() {
        let (seed, expected) = record.split_at(32);
        let key = PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, seed).unwrap();
        assert_eq!(
            key.public_key().as_ref(),
            expected,
            "keyGen case {}",
            index + 26
        );
    }

    #[derive(serde::Deserialize)]
    struct Vector {
        #[serde(rename = "tcId")]
        id: u64,
        pk: String,
        message: String,
        signature: String,
        #[serde(rename = "testPassed")]
        valid: bool,
    }
    let vectors: Vec<Vector> =
        serde_json::from_str(include_str!("fixtures/signatures/ml-dsa65-sigver.json")).unwrap();
    for vector in vectors {
        let verified = ML_DSA_65.verify_sig(
            &hex::decode(vector.pk).unwrap(),
            &hex::decode(vector.message).unwrap(),
            &hex::decode(vector.signature).unwrap(),
        );
        assert_eq!(verified.is_ok(), vector.valid, "sigVer case {}", vector.id);
    }
}
