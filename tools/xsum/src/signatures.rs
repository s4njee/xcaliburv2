use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use aws_lc_rs::signature::{self as aws, KeyPair, VerificationAlgorithm};
use rand::{SeedableRng, rngs::StdRng};
use slh_dsa::{Sha2_192f, Signature, SigningKey, VerifyingKey};
use zeroize::{Zeroize, Zeroizing};

use crate::hash::Algorithm;
use crate::manifest::Manifest;

const PRIVATE: &[u8] = b"XSUMSK\0\x01";
const PUBLIC: &[u8] = b"XSUMPK\0\x01";
const SIGNATURE: &[u8] = b"XSUMSG\0\x01";
const DOMAIN: &[u8] = b"xsum manifest signature v1\0";
const FILE_LIMIT: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Scheme {
    #[value(name = "ml-dsa-44")]
    MlDsa44,
    #[default]
    #[value(name = "ml-dsa-65")]
    MlDsa65,
    #[value(name = "ml-dsa-87")]
    MlDsa87,
    #[value(name = "slh-dsa-sha2-192f")]
    SlhDsaSha2_192f,
}

impl Scheme {
    fn id(self) -> u8 {
        match self {
            Self::MlDsa44 => 1,
            Self::MlDsa65 => 2,
            Self::MlDsa87 => 3,
            Self::SlhDsaSha2_192f => 4,
        }
    }

    fn parse(id: u8) -> Result<Self> {
        use clap::ValueEnum;
        Self::value_variants()
            .iter()
            .copied()
            .find(|scheme| scheme.id() == id)
            .context("unknown signature algorithm")
    }

    fn ml_signer(self) -> Option<&'static aws::PqdsaSigningAlgorithm> {
        Some(match self {
            Self::MlDsa44 => &aws::ML_DSA_44_SIGNING,
            Self::MlDsa65 => &aws::ML_DSA_65_SIGNING,
            Self::MlDsa87 => &aws::ML_DSA_87_SIGNING,
            Self::SlhDsaSha2_192f => return None,
        })
    }

    fn ml_verifier(self) -> Option<&'static aws::PqdsaVerificationAlgorithm> {
        Some(match self {
            Self::MlDsa44 => &aws::ML_DSA_44,
            Self::MlDsa65 => &aws::ML_DSA_65,
            Self::MlDsa87 => &aws::ML_DSA_87,
            Self::SlhDsaSha2_192f => return None,
        })
    }
}

pub fn keygen(path: &Path, scheme: Scheme) -> Result<PathBuf> {
    let mut public_path = OsString::from(path);
    public_path.push(".pub");
    let public_path = PathBuf::from(public_path);
    let (secret, public) = if let Some(algorithm) = scheme.ml_signer() {
        let key = aws::PqdsaKeyPair::generate(algorithm)
            .map_err(|e| anyhow::anyhow!("generate ML-DSA key: {e}"))?;
        let secret = key
            .to_pkcs8v1()
            .map_err(|_| anyhow::anyhow!("encode ML-DSA secret key"))?;
        (
            Zeroizing::new(secret.as_ref().to_vec()),
            key.public_key().as_ref().to_vec(),
        )
    } else {
        let mut seed = Zeroizing::new([0; 32]);
        aws_lc_rs::rand::fill(&mut *seed)
            .map_err(|_| anyhow::anyhow!("obtain secure random bytes"))?;
        let key = SigningKey::<Sha2_192f>::new(&mut StdRng::from_seed(*seed));
        let mut raw = key.to_bytes();
        let secret = Zeroizing::new(raw.to_vec());
        raw.as_mut_slice().zeroize();
        (secret, key.as_ref().to_bytes().to_vec())
    };
    let temporary_key = stage(path, PRIVATE, scheme, &secret)?;
    let temporary_public = stage(&public_path, PUBLIC, scheme, &public)?;
    // Publish the private key last. A concurrent keygen never overwrites either file.
    temporary_public
        .persist_noclobber(&public_path)
        .with_context(|| format!("create {public_path:?}"))?;
    if let Err(error) = temporary_key.persist_noclobber(path) {
        let _ = std::fs::remove_file(&public_path);
        return Err(error).with_context(|| format!("create {path:?}"));
    }
    Ok(public_path)
}

pub fn sign(manifest: &Manifest, key_path: &Path, output: &Path) -> Result<()> {
    let message = message(manifest)?;
    let key = read(key_path)?;
    let (scheme, key) = unpack(&key, PRIVATE)?;
    let signature = if let Some(algorithm) = scheme.ml_signer() {
        let key = aws::PqdsaKeyPair::from_pkcs8(algorithm, key)
            .map_err(|_| anyhow::anyhow!("invalid ML-DSA private key"))?;
        let mut signature = vec![0; algorithm.signature_len()];
        let written = key
            .sign(&message, &mut signature)
            .map_err(|_| anyhow::anyhow!("ML-DSA signing failed"))?;
        signature.truncate(written);
        signature
    } else {
        let key = SigningKey::<Sha2_192f>::try_from(key)
            .map_err(|_| anyhow::anyhow!("invalid SLH-DSA private key"))?;
        let mut random = Zeroizing::new([0; 24]);
        aws_lc_rs::rand::fill(&mut *random)
            .map_err(|_| anyhow::anyhow!("obtain secure random bytes"))?;
        key.try_sign_with_context(&message, b"", Some(&*random))
            .map_err(|_| anyhow::anyhow!("SLH-DSA signing failed"))?
            .to_bytes()
            .to_vec()
    };
    stage(output, SIGNATURE, scheme, &signature)?
        .persist_noclobber(output)
        .with_context(|| format!("create {output:?}"))?;
    Ok(())
}

pub fn verify(manifest: &Manifest, public_path: &Path, signature_path: &Path) -> Result<()> {
    let message = message(manifest)?;
    let public = read(public_path)?;
    let signature = read(signature_path)?;
    let (scheme, public) = unpack(&public, PUBLIC)?;
    let (signature_scheme, signature) = unpack(&signature, SIGNATURE)?;
    ensure!(
        scheme == signature_scheme,
        "public key and signature algorithms differ"
    );
    let valid = if let Some(algorithm) = scheme.ml_verifier() {
        algorithm.verify_sig(public, &message, signature).is_ok()
    } else {
        let key = VerifyingKey::<Sha2_192f>::try_from(public)
            .map_err(|_| anyhow::anyhow!("invalid SLH-DSA public key"))?;
        let signature = Signature::<Sha2_192f>::try_from(signature)
            .map_err(|_| anyhow::anyhow!("invalid SLH-DSA signature"))?;
        key.try_verify_with_context(&message, b"", &signature)
            .is_ok()
    };
    ensure!(valid, NotSigned);
    Ok(())
}

/// The answer "no" to whether a key signed a manifest, and not a failure to find out.
#[derive(Debug)]
pub struct NotSigned;

impl std::fmt::Display for NotSigned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("manifest signature verification failed")
    }
}

impl std::error::Error for NotSigned {}

fn message(manifest: &Manifest) -> Result<Vec<u8>> {
    ensure!(
        manifest.algorithm != Algorithm::Xxh3,
        "manifest signatures require a cryptographic file hash"
    );
    let mut message = DOMAIN.to_vec();
    message.extend_from_slice(manifest.algorithm.name().as_bytes());
    message.push(0);
    message.extend_from_slice(manifest.fingerprint.as_ref());
    Ok(message)
}

fn read(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    File::open(path)
        .with_context(|| format!("open {path:?}"))?
        .take(FILE_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= FILE_LIMIT,
        "key or signature exceeds size limit"
    );
    Ok(bytes)
}

fn unpack<'a>(bytes: &'a [u8], magic: &[u8]) -> Result<(Scheme, &'a [u8])> {
    let (id, payload) = bytes
        .strip_prefix(magic)
        .and_then(|bytes| bytes.split_first())
        .context("incorrect xsum key or signature format")?;
    Ok((Scheme::parse(*id)?, payload))
}

fn stage(
    path: &Path,
    magic: &[u8],
    scheme: Scheme,
    bytes: &[u8],
) -> Result<tempfile::NamedTempFile> {
    let directory = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file =
        tempfile::NamedTempFile::new_in(directory).with_context(|| format!("prepare {path:?}"))?;
    file.write_all(magic)?;
    file.write_all(&[scheme.id()])?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}
