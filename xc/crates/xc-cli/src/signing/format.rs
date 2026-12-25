use super::{MINI_PUBLIC_LEN, PublicKeys, hex, slh};
use aws_lc_rs::signature::{ML_DSA_65, ML_DSA_65_SIGNING, VerificationAlgorithm};
use sha2::{Digest, Sha512};
use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use xc_core::{Error, Result};

const V1: &[u8] = b"XCMFSIG\0\x01";
const V2: &[u8] = b"XCMFSIG\0\x02";
const V3: &[u8] = b"XCMFSIG\0\x03";
pub(super) const MINI_LIMIT: usize = 4096;
const NAME_LIMIT: usize = 4096;

pub(super) struct Claim<'a> {
    pub(super) keys: PublicKeys,
    pub(super) name: &'a OsStr,
}

impl<'a> Claim<'a> {
    pub(super) fn new(keys: PublicKeys, name: &'a OsStr) -> Result<Self> {
        let bytes = name.as_bytes();
        if !(1..=NAME_LIMIT).contains(&bytes.len())
            || matches!(bytes, b"." | b"..")
            || bytes.iter().any(|byte| matches!(byte, b'/' | 0))
        {
            return Err(Error::invalid_request(
                "signature needs a valid archive basename",
            ));
        }
        Ok(Self { keys, name })
    }

    fn binding(&self) -> [u8; 64] {
        let mut hash = Sha512::new();
        if self.keys.slh_dsa.is_some() {
            hash.update(b"xc signature v3 keys and basename\0");
        } else {
            hash.update(b"xc signature v2 key and basename\0");
        }
        hash.update(self.keys.ed25519.to_bytes());
        hash.update(&self.keys.ml_dsa);
        if let Some(slh) = &self.keys.slh_dsa {
            hash.update(slh.to_bytes());
        }
        hash.update(self.name.as_bytes());
        hash.finalize().into()
    }
}

pub(super) enum SignatureContext {
    Legacy,
    Hybrid([u8; 64]),
    WithSlh([u8; 64]),
}

impl SignatureContext {
    pub(super) fn new(claim: Option<&Claim<'_>>) -> Self {
        match claim {
            Some(claim) if claim.keys.slh_dsa.is_some() => Self::WithSlh(claim.binding()),
            Some(claim) => Self::Hybrid(claim.binding()),
            None => Self::Legacy,
        }
    }

    pub(super) fn comment(&self) -> Cow<'static, str> {
        match self {
            Self::Legacy => Cow::Borrowed("xc manifest v1"),
            Self::Hybrid(binding) => Cow::Owned(format!("xc manifest v2 {}", hex(binding))),
            Self::WithSlh(binding) => Cow::Owned(format!("xc manifest v3 {}", hex(binding))),
        }
    }

    pub(super) fn message(&self, file: &mut File) -> Result<Vec<u8>> {
        file.rewind()?;
        let mut hash = Sha512::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            xc_core::check_interrupt()?;
            let len = file.read(&mut buffer)?;
            if len == 0 {
                break;
            }
            hash.update(&buffer[..len]);
        }
        let (domain, binding): (&[u8], _) = match self {
            Self::Legacy => (b"xc manifest signature v1\0", None),
            Self::Hybrid(binding) => (b"xc manifest signature v2\0", Some(binding)),
            Self::WithSlh(binding) => (b"xc manifest signature v3\0", Some(binding)),
        };
        let mut message = domain.to_vec();
        if let Some(binding) = binding {
            message.extend_from_slice(binding);
        }
        message.extend_from_slice(&hash.finalize());
        Ok(message)
    }
}

pub(super) struct Signatures<'a> {
    pub(super) minisign: &'a [u8],
    pub(super) ml_dsa: &'a [u8],
    pub(super) slh_dsa: Option<&'a [u8]>,
    pub(super) claim: Option<Claim<'a>>,
}

fn invalid() -> Error {
    Error::corrupt("invalid or incomplete hybrid manifest signature")
}

fn take_sized(bytes: &[u8], limit: usize) -> Result<(&[u8], &[u8])> {
    let (length, payload) = bytes.split_first_chunk::<2>().ok_or_else(invalid)?;
    let length = usize::from(u16::from_le_bytes(*length));
    if !(1..=limit).contains(&length) {
        return Err(invalid());
    }
    payload.split_at_checked(length).ok_or_else(invalid)
}

fn write_sized(mut output: impl Write, bytes: &[u8]) -> io::Result<()> {
    output.write_all(&(bytes.len() as u16).to_le_bytes())?;
    output.write_all(bytes)
}

impl<'a> Signatures<'a> {
    pub(super) fn size_limit() -> usize {
        V3.len()
            + 4
            + NAME_LIMIT
            + MINI_LIMIT
            + MINI_PUBLIC_LEN
            + ML_DSA_65_SIGNING.public_key_len()
            + ML_DSA_65_SIGNING.signature_len()
            + slh::PUBLIC_LEN
            + slh::SIGNATURE_LEN
    }

    pub(super) fn decode(bytes: &'a [u8]) -> Result<Self> {
        let modern = bytes
            .strip_prefix(V3)
            .map(|body| (body, true))
            .or_else(|| bytes.strip_prefix(V2).map(|body| (body, false)));
        let (claim, with_slh, body) = if let Some((body, with_slh)) = modern {
            let (ed25519, body) = body.split_at_checked(MINI_PUBLIC_LEN).ok_or_else(invalid)?;
            let (ml_dsa, body) = body
                .split_at_checked(ML_DSA_65_SIGNING.public_key_len())
                .ok_or_else(invalid)?;
            let (slh_dsa, body) = if with_slh {
                let (slh, body) = body.split_at_checked(slh::PUBLIC_LEN).ok_or_else(invalid)?;
                (Some(slh), body)
            } else {
                (None, body)
            };
            let (name, body) = take_sized(body, NAME_LIMIT)?;
            let keys = PublicKeys::from_parts(ed25519, ml_dsa, slh_dsa)?;
            (
                Some(Claim::new(keys, OsStr::from_bytes(name)).map_err(|_| invalid())?),
                with_slh,
                body,
            )
        } else {
            (None, false, bytes.strip_prefix(V1).ok_or_else(invalid)?)
        };
        let (minisign, proofs) = take_sized(body, MINI_LIMIT)?;
        let (ml_dsa, extra) = proofs
            .split_at_checked(ML_DSA_65_SIGNING.signature_len())
            .ok_or_else(invalid)?;
        let slh_dsa = match (with_slh, extra.len()) {
            (true, slh::SIGNATURE_LEN) => Some(extra),
            (false, 0) => None,
            _ => return Err(invalid()),
        };
        Ok(Self {
            minisign,
            ml_dsa,
            slh_dsa,
            claim,
        })
    }

    pub(super) fn write(&self, mut output: impl Write) -> io::Result<()> {
        if let Some(claim) = &self.claim {
            output.write_all(if claim.keys.slh_dsa.is_some() { V3 } else { V2 })?;
            output.write_all(&claim.keys.ed25519.to_bytes())?;
            output.write_all(&claim.keys.ml_dsa)?;
            if let Some(slh) = &claim.keys.slh_dsa {
                output.write_all(&slh.to_bytes())?;
            }
            write_sized(&mut output, claim.name.as_bytes())?;
        } else {
            output.write_all(V1)?;
        }
        write_sized(&mut output, self.minisign)?;
        output.write_all(self.ml_dsa)?;
        if let Some(slh) = self.slh_dsa {
            output.write_all(slh)?;
        }
        Ok(())
    }

    pub(super) fn minisign_box(&self) -> Result<minisign::SignatureBox> {
        let text = std::str::from_utf8(self.minisign)
            .map_err(|_| Error::corrupt("Ed25519 manifest signature is not UTF-8"))?;
        let signature = minisign::SignatureBox::from_string(text).map_err(minisign_error)?;
        if !signature.is_prehashed() || signature.to_string() != text {
            return Err(Error::corrupt("invalid Minisign signature encoding"));
        }
        Ok(signature)
    }

    pub(super) fn verify(&self, file: &mut File, keys: &PublicKeys) -> Result<()> {
        let signature = self.minisign_box()?;
        let context = SignatureContext::new(self.claim.as_ref());
        if signature.trusted_comment().map_err(minisign_error)? != context.comment() {
            return Err(Error::corrupt(
                "Minisign signature has the wrong manifest context",
            ));
        }
        file.rewind()?;
        minisign::verify(&keys.ed25519, &signature, &mut *file, true, false, false)
            .map_err(minisign_error)?;
        let message = context.message(file)?;
        ML_DSA_65
            .verify_sig(&keys.ml_dsa, &message, self.ml_dsa)
            .map_err(|_| Error::corrupt("ML-DSA-65 manifest signature failed"))?;
        if let Some(slh) = self.slh_dsa {
            let key = keys.slh_dsa.as_ref().ok_or_else(|| {
                Error::corrupt("verification key is missing the SLH-DSA public key")
            })?;
            slh::verify(key, &message, slh)?;
        }
        if self
            .claim
            .as_ref()
            .is_some_and(|claim| !keys.covers(&claim.keys))
        {
            return Err(Error::corrupt(
                "authenticated key differs from the signature's advertised key",
            ));
        }
        file.rewind()?;
        Ok(())
    }
}

/// Read `bytes` as a signature file and as a public key, for the fuzz target.
pub(super) fn fuzz(bytes: &[u8]) {
    if let Ok(keys) = PublicKeys::from_bundle(bytes) {
        let again = PublicKeys::from_bundle(keys.bundle().as_bytes()).expect("what xc writes");
        assert_eq!(again.fingerprint(), keys.fingerprint());
    }
    let Ok(signatures) = Signatures::decode(bytes) else {
        return;
    };
    let mut again = Vec::new();
    signatures.write(&mut again).expect("writing to memory");
    assert_eq!(again, bytes);
    let _ = SignatureContext::new(signatures.claim.as_ref()).comment();
    let _ = signatures.minisign_box();
}

fn minisign_error(error: minisign::PError) -> Error {
    Error::corrupt(format!("Ed25519 manifest signature failed: {error}"))
}
