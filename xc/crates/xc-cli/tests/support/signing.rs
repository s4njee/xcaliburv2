use aws_lc_rs::signature::{KeyPair, ML_DSA_65_SIGNING, PqdsaKeyPair};
use std::fs;
use std::path::Path;

pub fn ml_dsa_keys(root: &Path, name: &str) {
    let ml = PqdsaKeyPair::generate(&ML_DSA_65_SIGNING).unwrap();
    let secret = ml.to_pkcs8v1().unwrap();
    fs::write(
        root.join(format!("{name}.ml-dsa.key")),
        [b"XSUMSK\0\x01\x02".as_slice(), secret.as_ref()].concat(),
    )
    .unwrap();
    fs::write(
        root.join(format!("{name}.ml-dsa.key.pub")),
        [b"XSUMPK\0\x01\x02".as_slice(), ml.public_key().as_ref()].concat(),
    )
    .unwrap();
}

pub fn signing_keys(root: &Path, name: &str) {
    let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    fs::write(
        root.join(format!("{name}.ed25519.pub")),
        pk.to_box().unwrap().into_string(),
    )
    .unwrap();
    fs::write(
        root.join(format!("{name}.ed25519.key")),
        sk.to_box(None).unwrap().into_string(),
    )
    .unwrap();
    ml_dsa_keys(root, name);
}
