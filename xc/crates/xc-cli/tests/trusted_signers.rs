use aws_lc_rs::signature::{KeyPair, ML_DSA_65_SIGNING, PqdsaKeyPair};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use sha2::{Digest, Sha512};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn ok(output: Output) -> Output {
    assert!(output.status.success(), "{output:?}");
    output
}

fn error(output: Output, status: i32, code: &str) -> Value {
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    let event = String::from_utf8(output.stderr)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| event["type"] == "error")
        .expect("error event");
    assert_eq!(event["code"], code);
    event
}

fn make_key(root: &Path, name: &str) {
    ok(xc(root, &["key", "new", "--sign", name]));
    let key = ok(xc(root, &["key", "show", "--sign", name])).stdout;
    fs::write(root.join(format!("{name}.pub")), key).unwrap();
}

fn create(root: &Path, archive: &str) {
    fs::write(root.join("member"), b"trusted payload").unwrap();
    ok(xc(root, &["create", archive, "member", "--manifest"]));
}

fn copy_release(root: &Path, from: &str, to: &str) {
    for suffix in ["", ".manifest", ".manifest.sig", ".manifest.minisig"] {
        fs::copy(
            root.join(format!("{from}{suffix}")),
            root.join(format!("{to}{suffix}")),
        )
        .unwrap();
    }
}

#[test]
fn pinned_signer_is_named_and_unknown_keys_carry_a_full_fingerprint() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    make_key(root, "release");
    make_key(root, "other");
    create(root, "archive.tar.zst");
    ok(xc(root, &["sign", "archive.tar.zst", "--key", "release"]));
    ok(xc(root, &["key", "trust", "unrelated", "other.pub"]));
    let rejected = error(
        xc(root, &["verify", "archive.tar.zst", "--progress", "json"]),
        8,
        "unknown_signer",
    );
    let fingerprint = rejected["fingerprint"].as_str().unwrap();
    assert!(fingerprint.starts_with("xc:"));
    assert_eq!(fingerprint.len(), 67);
    let trust = ok(xc(root, &["key", "trust", "releases", "release.pub"]));
    assert!(String::from_utf8_lossy(&trust.stdout).contains(fingerprint));
    // An existing alias cannot be overwritten with a different key.
    let replacement = xc(root, &["key", "trust", "releases", "other.pub"]);
    assert!(!replacement.status.success(), "{replacement:?}");
    fs::remove_file(root.join("release.pub")).unwrap();

    let report = ok(xc(root, &["verify", "archive.tar.zst", "--json"]));
    let report: Value = serde_json::from_slice(&report.stdout).unwrap();
    let schema = serde_json::from_str(include_str!("../../../docs/verify.schema.json")).unwrap();
    jsonschema::validator_for(&schema)
        .unwrap()
        .validate(&report)
        .unwrap();
    assert_eq!(
        report["signer"],
        serde_json::json!({"name": "releases", "fingerprint": fingerprint})
    );
    let human = ok(xc(
        root,
        &["verify", "archive.tar.zst", "--progress", "plain"],
    ));
    assert!(String::from_utf8_lossy(&human.stderr).contains("signed by releases"));

    ok(xc(root, &["extract", "archive.tar.zst", "-C", "restored"]));
    let report = ok(xc(
        root,
        &[
            "verify",
            "--tree",
            "restored",
            "archive.tar.zst.manifest",
            "--json",
        ],
    ));
    let report: Value = serde_json::from_slice(&report.stdout).unwrap();
    let schema =
        serde_json::from_str(include_str!("../../../docs/verify-tree.schema.json")).unwrap();
    jsonschema::validator_for(&schema)
        .unwrap()
        .validate(&report)
        .unwrap();
    assert_eq!(report["signer"]["name"], "releases");
}

#[test]
fn a_scoped_trust_rule_checks_both_signed_and_presented_names() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    make_key(root, "release");
    let allowed = "release-a.tar.zst";
    let other = "private-a.tar.zst";
    for archive in [allowed, other] {
        create(root, archive);
        ok(xc(root, &["sign", archive, "--key", "release"]));
    }
    ok(xc(
        root,
        &[
            "key",
            "trust",
            "distribution",
            "release.pub",
            "--for",
            "release-*.tar.zst",
        ],
    ));
    ok(xc(root, &["verify", allowed]));
    // Each direction of a rename must be rejected when one name is outside the rule.
    let relabeled = "release-relabel.tar.zst";
    copy_release(root, other, relabeled);
    copy_release(root, allowed, "private-relabel.tar.zst");
    for archive in [relabeled, "private-relabel.tar.zst"] {
        let failure = error(
            xc(
                root,
                &[
                    "verify",
                    archive,
                    "--key",
                    "distribution",
                    "--progress",
                    "json",
                ],
            ),
            9,
            "signer_out_of_scope",
        );
        assert!(
            failure["message"]
                .as_str()
                .unwrap()
                .contains("distribution")
        );
        assert!(failure["fingerprint"].as_str().unwrap().starts_with("xc:"));
    }
    error(
        xc(root, &["verify", relabeled, "--progress", "json"]),
        9,
        "signer_out_of_scope",
    );
    ok(xc(root, &["verify", relabeled, "--key", "./release.pub"]));
    // Altering the name inside the signature rather than renaming the file also fails.
    let path = root.join(format!("{relabeled}.manifest.sig"));
    let mut bytes = fs::read(&path).unwrap();
    let position = bytes
        .windows(other.len())
        .position(|bytes| bytes == other.as_bytes())
        .unwrap();
    bytes[position] = b'x';
    fs::write(&path, bytes).unwrap();
    let failure = error(
        xc(root, &["verify", relabeled, "--progress", "json"]),
        5,
        "corrupt",
    );
    assert!(
        failure["message"]
            .as_str()
            .unwrap()
            .contains("wrong manifest context")
    );
}

#[test]
fn version_one_signatures_verify_with_unscoped_pins() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let archive = "legacy.tar.zst";
    create(root, archive);
    let ed = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let ml = PqdsaKeyPair::generate(&ML_DSA_65_SIGNING).unwrap();
    let manifest = fs::read(root.join(format!("{archive}.manifest"))).unwrap();

    let mini = minisign::sign(
        Some(&ed.pk),
        &ed.sk,
        manifest.as_slice(),
        Some("xc manifest v1"),
        None,
    )
    .unwrap()
    .to_string();
    let message = [
        b"xc manifest signature v1\0".as_slice(),
        &Sha512::digest(&manifest),
    ]
    .concat();
    let mut pq_signature = vec![0; ML_DSA_65_SIGNING.signature_len()];
    ml.sign(&message, &mut pq_signature).unwrap();
    let sidecar = [
        b"XCMFSIG\0\x01".as_slice(),
        &(mini.len() as u16).to_le_bytes(),
        mini.as_bytes(),
        &pq_signature,
    ]
    .concat();
    fs::write(root.join(format!("{archive}.manifest.sig")), sidecar).unwrap();

    let ed_bytes = ed.pk.to_bytes();
    let ml_bytes = ml.public_key().as_ref();
    let hash = Sha512::digest(
        [
            b"xc signing public key v1\0".as_slice(),
            &ed_bytes,
            ml_bytes,
        ]
        .concat(),
    );
    fs::write(
        root.join("legacy.pub"),
        format!(
            "untrusted comment: XC signing public key v1 xc:{}-{}\n{}\nml-dsa-65 {}\n",
            hex::encode(&hash[..2]),
            hex::encode(&hash[2..4]),
            STANDARD.encode(ed_bytes),
            STANDARD.encode(ml_bytes)
        ),
    )
    .unwrap();
    let unknown = error(
        xc(root, &["verify", archive, "--progress", "json"]),
        8,
        "unknown_signer",
    );
    assert!(
        unknown["fingerprint"]
            .as_str()
            .unwrap()
            .starts_with("minisign:")
    );
    ok(xc(root, &["verify", archive, "--key", "./legacy.pub"]));
    ok(xc(
        root,
        &[
            "key",
            "trust",
            "only-legacy",
            "legacy.pub",
            "--for",
            archive,
        ],
    ));
    error(
        xc(root, &["verify", archive, "--progress", "json"]),
        9,
        "signer_out_of_scope",
    );
    ok(xc(root, &["key", "trust", "legacy", "legacy.pub"]));
    ok(xc(root, &["verify", archive]));
}
