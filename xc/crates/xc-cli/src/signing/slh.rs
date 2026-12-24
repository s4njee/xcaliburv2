use slh_dsa::{Sha2_192f, Signature, SigningKey, VerifyingKey};
use zeroize::Zeroizing;

use xc_core::{Error, ErrorKind, Result};

pub(super) type SecretKey = SigningKey<Sha2_192f>;
pub(super) type PublicKey = VerifyingKey<Sha2_192f>;
pub(super) const ID: &str = "slh-dsa-sha2-192f";
pub(super) const PUBLIC_LEN: usize = 48;
pub(super) const SECRET_LEN: usize = 96;
pub(super) const SIGNATURE_LEN: usize = 35_664;
const SEED_LEN: usize = 24;
const CONTEXT: &[u8] = b"xc manifest signature v3";

fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>> {
    let mut bytes = Zeroizing::new([0; N]);
    aws_lc_rs::rand::fill(bytes.as_mut())
        .map_err(|_| Error::new(ErrorKind::Other, "could not get random bytes for SLH-DSA"))?;
    Ok(bytes)
}

pub(super) fn generate() -> Result<SecretKey> {
    let seeds = random::<{ 3 * SEED_LEN }>()?;
    let (sk_seed, seeds) = seeds.split_at(SEED_LEN);
    let (sk_prf, pk_seed) = seeds.split_at(SEED_LEN);
    Ok(SecretKey::slh_keygen_internal(sk_seed, sk_prf, pk_seed))
}

pub(super) fn sign(key: &SecretKey, message: &[u8]) -> Result<Vec<u8>> {
    let randomizer = random::<SEED_LEN>()?;
    key.try_sign_with_context(message, CONTEXT, Some(randomizer.as_ref()))
        .map(|sig| sig.to_bytes().to_vec())
        .map_err(|_| Error::new(ErrorKind::Other, "SLH-DSA manifest signing failed"))
}

pub(super) fn verify(key: &PublicKey, message: &[u8], signature: &[u8]) -> Result<()> {
    let signature = Signature::<Sha2_192f>::try_from(signature)
        .map_err(|_| Error::corrupt("invalid SLH-DSA manifest signature"))?;
    key.try_verify_with_context(message, CONTEXT, &signature)
        .map_err(|_| Error::corrupt("SLH-DSA manifest signature failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// NIST's ACVP vectors for key generation, which hold most of the hashing in SLH-DSA.
    #[test]
    fn keys_are_the_ones_nist_expects() {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Vector {
            tc_id: u64,
            sk_seed: String,
            sk_prf: String,
            pk_seed: String,
            pk: String,
        }
        fn bytes(hex: &str) -> Vec<u8> {
            (0..hex.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
                .collect()
        }
        let vectors: Vec<Vector> = serde_json::from_str(include_str!(
            "../../tests/fixtures/signatures/slh-dsa-sha2-192f-keygen.json"
        ))
        .unwrap();
        assert_eq!(vectors.len(), 10);
        for vector in vectors {
            let [seed, prf, public] =
                [&vector.sk_seed, &vector.sk_prf, &vector.pk_seed].map(|hex| bytes(hex));
            let key = SecretKey::slh_keygen_internal(&seed, &prf, &public);
            let made: &PublicKey = key.as_ref();
            assert_eq!(
                made.to_bytes().to_vec(),
                bytes(&vector.pk),
                "case {}",
                vector.tc_id
            );
        }
    }
}
