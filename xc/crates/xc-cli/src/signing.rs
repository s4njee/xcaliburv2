//! Detached hybrid signatures for the exact bytes of an XC manifest.
mod format;
mod slh;

use crate::backup::{manifest_path, suffixed};
use crate::diagnostics::Result;
use crate::progress::{self, Job, Kind, Mode};
use crate::trust::{self, Signer};
use age::secrecy::{ExposeSecret, SecretString};
use aws_lc_rs::signature::{KeyPair, ML_DSA_65_SIGNING, PqdsaKeyPair};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha512};
use std::ffi::OsStr;
use std::fs::{self, File, Metadata};
use std::io::{self, BufReader, Read, Seek, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use xc_core::{Error, Result as CoreResult, manifest};
use zeroize::{Zeroize, Zeroizing};

use format::{Claim, SignatureContext, Signatures};

const MINI_PUBLIC_LEN: usize = 42;
const KEY_LIMIT: usize = 16 * 1024;
const XSUM_SECRET: &[u8] = b"XSUMSK\0\x01\x02";
const XSUM_PUBLIC: &[u8] = b"XSUMPK\0\x01\x02";
const PUBLIC_COMMENT: &str = "untrusted comment: XC signing public key v1 ";
const EXTENDED_PUBLIC_COMMENT: &str = "untrusted comment: XC signing public key v2 ";
const ML_PUBLIC_LINE: &str = "ml-dsa-65 ";
const SLH_PUBLIC_LINE: &str = "slh-dsa-sha2-192f ";
const PRIVATE_MAGIC: &[u8] = b"XCSIGSK\0\x01";
const EXTENDED_PRIVATE_MAGIC: &[u8] = b"XCSIGSK\0\x02";
const MINI_SECRET_LEN: usize = 158;

#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum AdditionalSignature {
    SlhDsa,
}

pub(crate) struct Sidecars {
    pub(crate) hybrid: PathBuf,
    pub(crate) minisign: PathBuf,
}

impl Sidecars {
    pub(crate) fn new(manifest: &Path) -> Self {
        Self {
            hybrid: suffixed(manifest, ".sig"),
            minisign: suffixed(manifest, ".minisig"),
        }
    }

    fn protect(&self) -> CoreResult<()> {
        crate::warnings::protect(&self.hybrid)?;
        crate::warnings::protect(&self.minisign)
    }
}

/// See [`crate::fuzz_signature`].
pub(crate) fn fuzz(bytes: &[u8]) {
    format::fuzz(bytes);
}

pub(crate) struct PublicKeys {
    ed25519: minisign::PublicKey,
    ml_dsa: Vec<u8>,
    slh_dsa: Option<slh::PublicKey>,
}

impl PublicKeys {
    pub(crate) fn bundle(&self) -> String {
        let comment = if self.slh_dsa.is_some() {
            EXTENDED_PUBLIC_COMMENT
        } else {
            PUBLIC_COMMENT
        };
        let mut bundle = format!(
            "{comment}{}\n{}\n{ML_PUBLIC_LINE}{}\n",
            self.fingerprint(),
            STANDARD.encode(self.ed25519.to_bytes()),
            STANDARD.encode(&self.ml_dsa)
        );
        if let Some(slh) = &self.slh_dsa {
            use std::fmt::Write as _;
            writeln!(
                bundle,
                "{SLH_PUBLIC_LINE}{}",
                STANDARD.encode(slh.to_bytes())
            )
            .expect("writing to a string");
        }
        bundle
    }

    pub(crate) fn from_bundle(bytes: &[u8]) -> CoreResult<Self> {
        let invalid = || Error::corrupt("invalid XC signing public key");
        let mut lines = std::str::from_utf8(bytes).map_err(|_| invalid())?.lines();
        let comment = lines.next().ok_or_else(invalid)?;
        let (fingerprint, extended) =
            if let Some(fingerprint) = comment.strip_prefix(PUBLIC_COMMENT) {
                (fingerprint, false)
            } else {
                (
                    comment
                        .strip_prefix(EXTENDED_PUBLIC_COMMENT)
                        .ok_or_else(invalid)?,
                    true,
                )
            };
        let ed25519 = STANDARD
            .decode(lines.next().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let ml_dsa = lines
            .next()
            .and_then(|line| line.strip_prefix(ML_PUBLIC_LINE))
            .ok_or_else(invalid)?;
        let ml_dsa = STANDARD.decode(ml_dsa).map_err(|_| invalid())?;
        let slh_dsa = if extended {
            let slh = lines
                .next()
                .and_then(|line| line.strip_prefix(SLH_PUBLIC_LINE))
                .ok_or_else(invalid)?;
            Some(STANDARD.decode(slh).map_err(|_| invalid())?)
        } else {
            None
        };
        if lines.next().is_some() {
            return Err(invalid());
        }
        let keys = Self::from_parts(&ed25519, &ml_dsa, slh_dsa.as_deref())?;
        if keys.fingerprint() != fingerprint {
            return Err(Error::corrupt("XC signing public key fingerprint differs"));
        }
        Ok(keys)
    }

    pub(crate) fn read_bundle(path: &Path) -> CoreResult<Self> {
        crate::warnings::protect(path)?;
        Self::from_bundle(&read_file(path, KEY_LIMIT)?)
    }

    fn from_parts(ed25519: &[u8], ml_dsa: &[u8], slh_dsa: Option<&[u8]>) -> CoreResult<Self> {
        let invalid = || Error::corrupt("invalid XC signing public key");
        if ed25519.len() != MINI_PUBLIC_LEN
            || !ed25519.starts_with(b"Ed")
            || ml_dsa.len() != ML_DSA_65_SIGNING.public_key_len()
        {
            return Err(invalid());
        }
        Ok(Self {
            ed25519: minisign::PublicKey::from_bytes(ed25519).map_err(|_| invalid())?,
            ml_dsa: ml_dsa.to_vec(),
            slh_dsa: slh_dsa
                .map(slh::PublicKey::try_from)
                .transpose()
                .map_err(|_| invalid())?,
        })
    }

    fn digest(&self, include_slh: bool) -> [u8; 64] {
        let slh = self.slh_dsa.as_ref().filter(|_| include_slh);
        let mut hash = Sha512::new();
        if slh.is_some() {
            hash.update(b"xc signing public key v2\0");
        } else {
            hash.update(b"xc signing public key v1\0");
        }
        hash.update(self.ed25519.to_bytes());
        hash.update(&self.ml_dsa);
        if let Some(slh) = slh {
            hash.update(slh.to_bytes());
        }
        hash.finalize().into()
    }

    pub(crate) fn fingerprint(&self) -> String {
        let bytes = self.digest(true);
        format!(
            "xc:{:02x}{:02x}-{:02x}{:02x}",
            bytes[0], bytes[1], bytes[2], bytes[3]
        )
    }

    pub(crate) fn full_fingerprint(&self, include_slh: bool) -> String {
        format!("xc:{}", hex(&self.digest(include_slh)[..32]))
    }

    pub(crate) fn slh_algorithm(&self) -> Option<&'static str> {
        self.slh_dsa.as_ref().map(|_| slh::ID)
    }

    fn covers(&self, claimed: &Self) -> bool {
        self.ed25519.to_bytes() == claimed.ed25519.to_bytes()
            && self.ml_dsa == claimed.ml_dsa
            && claimed
                .slh_dsa
                .as_ref()
                .is_none_or(|slh| self.slh_dsa.as_ref() == Some(slh))
    }

    fn load_legacy(prefix: &Path, include_slh: bool) -> CoreResult<Self> {
        let ed25519 = suffixed(prefix, ".ed25519.pub");
        let ml_dsa = suffixed(prefix, ".ml-dsa.key.pub");
        crate::warnings::protect(&ed25519)?;
        crate::warnings::protect(&ml_dsa)?;
        let bytes = read_file(&ed25519, KEY_LIMIT)?;
        let key = minisign::PublicKeyBox::from_string(std::str::from_utf8(&bytes)?)
            .and_then(minisign::PublicKeyBox::into_public_key)
            .map_err(|error| {
                Error::invalid_request(format!("invalid Ed25519 public key: {error}"))
            })?;
        let bytes = read_file(&ml_dsa, KEY_LIMIT)?;
        let public = bytes
            .strip_prefix(XSUM_PUBLIC)
            .filter(|bytes| bytes.len() == ML_DSA_65_SIGNING.public_key_len())
            .ok_or_else(|| Error::invalid_request("expected an xsum ML-DSA-65 public key"))?;
        Ok(Self {
            ed25519: key,
            ml_dsa: public.to_vec(),
            slh_dsa: if include_slh {
                Some(
                    slh::PublicKey::try_from(read_xsum_slh(prefix, true)?.as_slice())
                        .map_err(|_| Error::invalid_request("invalid SLH-DSA public key"))?,
                )
            } else {
                None
            },
        })
    }
}

pub(crate) struct PrivateKeys {
    ed25519: minisign::SecretKey,
    ml_dsa: PqdsaKeyPair,
    slh_dsa: Option<slh::SecretKey>,
}

impl PrivateKeys {
    pub(crate) fn generate(additional: Option<AdditionalSignature>) -> CoreResult<Self> {
        let ed25519 = minisign::KeyPair::generate_unencrypted_keypair()
            .map_err(|_| Error::new(xc_core::ErrorKind::Other, "could not generate Ed25519 key"))?
            .sk;
        let ml_dsa = PqdsaKeyPair::generate(&ML_DSA_65_SIGNING).map_err(|_| {
            Error::new(
                xc_core::ErrorKind::Other,
                "could not generate ML-DSA-65 key",
            )
        })?;
        let slh_dsa = additional.map(|_| slh::generate()).transpose()?;
        Ok(Self {
            ed25519,
            ml_dsa,
            slh_dsa,
        })
    }

    pub(crate) fn public(&self) -> CoreResult<PublicKeys> {
        Ok(PublicKeys {
            ed25519: minisign::PublicKey::from_secret_key(&self.ed25519)
                .map_err(|_| Error::corrupt("invalid Ed25519 signing key"))?,
            ml_dsa: self.ml_dsa.public_key().as_ref().to_vec(),
            slh_dsa: self.slh_dsa.as_ref().map(|key| key.as_ref().clone()),
        })
    }

    pub(crate) fn encode(&self) -> CoreResult<Zeroizing<Vec<u8>>> {
        let magic = if self.slh_dsa.is_some() {
            EXTENDED_PRIVATE_MAGIC
        } else {
            PRIVATE_MAGIC
        };
        let ml = self
            .ml_dsa
            .to_pkcs8v1()
            .map_err(|_| Error::corrupt("could not encode ML-DSA-65 signing key"))?;
        let extra = self.slh_dsa.as_ref().map_or(0, |_| slh::SECRET_LEN);
        let mut bytes = Zeroizing::new(Vec::with_capacity(
            magic.len() + MINI_SECRET_LEN + extra + ml.as_ref().len(),
        ));
        bytes.extend_from_slice(magic);
        let ed = Zeroizing::new(self.ed25519.to_bytes());
        bytes.extend_from_slice(&ed);
        if let Some(slh) = &self.slh_dsa {
            let mut raw = slh.to_bytes();
            bytes.extend_from_slice(&raw);
            raw.as_mut_slice().zeroize();
        }
        bytes.extend_from_slice(ml.as_ref());
        Ok(bytes)
    }

    pub(crate) fn decode(bytes: &[u8]) -> CoreResult<Self> {
        let invalid = || Error::corrupt("invalid XC signing private key");
        let (body, extended) = if let Some(body) = bytes.strip_prefix(PRIVATE_MAGIC) {
            (body, false)
        } else {
            (
                bytes
                    .strip_prefix(EXTENDED_PRIVATE_MAGIC)
                    .ok_or_else(invalid)?,
                true,
            )
        };
        let (ed, body) = body.split_at_checked(MINI_SECRET_LEN).ok_or_else(invalid)?;
        let (slh_dsa, ml) = if extended {
            let (slh, ml) = body.split_at_checked(slh::SECRET_LEN).ok_or_else(invalid)?;
            (
                Some(slh::SecretKey::try_from(slh).map_err(|_| invalid())?),
                ml,
            )
        } else {
            (None, body)
        };
        if !ed.starts_with(b"Ed\0\0B2") {
            return Err(invalid());
        }
        let keys = Self {
            ed25519: minisign::SecretKey::from_bytes(ed).map_err(|_| invalid())?,
            ml_dsa: PqdsaKeyPair::from_pkcs8(&ML_DSA_65_SIGNING, ml).map_err(|_| invalid())?,
            slh_dsa,
        };
        // Check that an imported Ed25519 seed and its stored public half agree.
        minisign::sign(
            Some(&keys.public()?.ed25519),
            &keys.ed25519,
            &b"xc key check v1"[..],
            None,
            None,
        )
        .map_err(|_| invalid())?;
        Ok(keys)
    }

    fn load_legacy(
        prefix: &Path,
        password: Option<SecretString>,
        include_slh: bool,
    ) -> CoreResult<Self> {
        let ed = suffixed(prefix, ".ed25519.key");
        let ml = suffixed(prefix, ".ml-dsa.key");
        crate::warnings::protect(&ed)?;
        crate::warnings::protect(&ml)?;
        let ed25519 = ed25519_secret(&ed, password)?;
        let ml = read_file(&ml, KEY_LIMIT)?;
        let private = ml
            .strip_prefix(XSUM_SECRET)
            .ok_or_else(|| Error::invalid_request("expected an xsum ML-DSA-65 private key"))?;
        let ml_dsa = PqdsaKeyPair::from_pkcs8(&ML_DSA_65_SIGNING, private)
            .map_err(|_| Error::invalid_request("invalid ML-DSA-65 private key"))?;
        Ok(Self {
            ed25519,
            ml_dsa,
            slh_dsa: if include_slh {
                Some(
                    slh::SecretKey::try_from(read_xsum_slh(prefix, false)?.as_slice())
                        .map_err(|_| Error::invalid_request("invalid SLH-DSA private key"))?,
                )
            } else {
                None
            },
        })
    }
}

fn read_xsum_slh(prefix: &Path, public: bool) -> CoreResult<Zeroizing<Vec<u8>>> {
    let (suffix, marker) = if public {
        (".slh-dsa.key.pub", b"XSUMPK\0\x01\x04")
    } else {
        (".slh-dsa.key", b"XSUMSK\0\x01\x04")
    };
    let path = suffixed(prefix, suffix);
    crate::warnings::protect(&path)?;
    let bytes = read_file(&path, KEY_LIMIT)?;
    let key = bytes.strip_prefix(marker).ok_or_else(|| {
        Error::invalid_request(format!(
            "expected an xsum SLH-DSA-SHA2-192f key in {}",
            path.display()
        ))
    })?;
    Ok(Zeroizing::new(key.to_owned()))
}

fn external_keys(prefix: &Path, include_slh: bool) -> CoreResult<PublicKeys> {
    let public_extension = prefix
        .extension()
        .is_some_and(|extension| extension == "pub");
    if (public_extension || fs::metadata(prefix).is_ok_and(|metadata| metadata.is_file()))
        && let Some(mut file) = regular(prefix)?
    {
        let mut header = [0; PUBLIC_COMMENT.len()];
        let recognized = file.read_exact(&mut header).is_ok()
            && [
                PUBLIC_COMMENT.as_bytes(),
                EXTENDED_PUBLIC_COMMENT.as_bytes(),
            ]
            .contains(&header.as_slice());
        if !public_extension && !recognized {
            return PublicKeys::load_legacy(prefix, include_slh);
        }
        crate::warnings::protect(prefix)?;
        file.rewind()?;
        return PublicKeys::from_bundle(&read_limited(file, KEY_LIMIT, prefix)?);
    }
    PublicKeys::load_legacy(prefix, include_slh)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(2 * bytes.len());
    for byte in bytes {
        write!(output, "{byte:02x}").expect("writing to String");
    }
    output
}

fn regular(path: &Path) -> CoreResult<Option<File>> {
    let file = match File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io(error, "opening", path)),
    };
    if !file.metadata()?.is_file() {
        return Err(Error::invalid_request(format!(
            "{} must be a regular file",
            path.display()
        )));
    }
    Ok(Some(file))
}

fn read_limited(file: File, limit: usize, path: &Path) -> CoreResult<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(Error::corrupt(format!(
            "{} exceeds its size limit",
            path.display()
        )));
    }
    Ok(bytes)
}

fn read_file(path: &Path, limit: usize) -> CoreResult<Zeroizing<Vec<u8>>> {
    let file =
        regular(path)?.ok_or_else(|| Error::io(io::ErrorKind::NotFound.into(), "opening", path))?;
    read_limited(file, limit, path)
}

fn check_source(path: &Path, before: &Metadata) -> CoreResult<()> {
    if fs::metadata(path).is_ok_and(|now| xc_core::entry::unchanged_file(before, &now)) {
        return Ok(());
    }
    Err(Error::source_changed(format!(
        "{} changed while signing",
        path.display()
    )))
}

fn copy_manifest(
    path: &Path,
    detached: Option<&File>,
    archive: Option<&mut File>,
    mut output: impl Write,
) -> CoreResult<()> {
    if let Some(mut detached) = detached {
        let before = detached.metadata()?;
        xc_core::copy(&mut detached, &mut output)?;
        if !xc_core::entry::unchanged_file(&before, &detached.metadata()?) {
            return Err(Error::source_changed("manifest changed while reading it"));
        }
        return Ok(());
    }
    let missing = || {
        Error::invalid_request(format!(
            "{} has no manifest to sign or verify",
            path.display()
        ))
    };
    let mut reader =
        manifest::embedded_tar_zstd(archive.ok_or_else(missing)?)?.ok_or_else(missing)?;
    let header = reader.header().clone();
    manifest::write_header(&mut output, &header)?;
    while let Some(member) = reader.next_member()? {
        xc_core::check_interrupt()?;
        manifest::write_member(&mut output, &member, &header.algorithms)?;
    }
    Ok(())
}

fn ed25519_secret(path: &Path, password: Option<SecretString>) -> CoreResult<minisign::SecretKey> {
    let bytes = read_file(path, KEY_LIMIT)?;
    let text = std::str::from_utf8(&bytes)?;
    let invalid = |error: minisign::PError| {
        Error::invalid_request(format!("cannot open Ed25519 signing key: {error}"))
    };
    let encoded = text
        .lines()
        .nth(1)
        .ok_or_else(|| Error::invalid_request("missing Minisign secret key"))?;
    let raw = Zeroizing::new(
        STANDARD
            .decode(encoded)
            .map_err(|_| Error::invalid_request("invalid Minisign secret key encoding"))?,
    );
    if raw.len() != MINI_SECRET_LEN || !raw.starts_with(b"Ed") || &raw[4..6] != b"B2" {
        return Err(Error::invalid_request(
            "invalid Minisign Ed25519 secret key",
        ));
    }
    if raw[2..4] == [0, 0] {
        // Stock Minisign's unencrypted keys omit the checksum. The signer
        // checks the resulting signature against the supplied public key.
        return minisign::SecretKey::from_bytes(&raw).map_err(invalid);
    }
    minisign::SecretKeyBox::from_string(text)
        .and_then(|key| {
            key.into_secret_key(password.map(|password| password.expose_secret().to_owned()))
        })
        .map_err(invalid)
}

struct SignedSnapshot<'a> {
    claim: Claim<'a>,
    ed25519: String,
    ml_dsa: Vec<u8>,
    slh_dsa: Option<Vec<u8>>,
}

fn sign_snapshot<'a>(
    file: &mut File,
    name: &'a OsStr,
    prefix: &Path,
    password: &crate::passwd::Input,
    additional: Option<AdditionalSignature>,
) -> CoreResult<SignedSnapshot<'a>> {
    let include_slh = additional.is_some();
    let password = crate::keys::supplied(password, false)?;
    let (private, mut keys) = if let Some(stored) = crate::keys::lookup(prefix)? {
        let private = stored.private(password)?;
        let keys = private.public()?;
        (private, keys)
    } else {
        let keys = PublicKeys::load_legacy(prefix, include_slh)?;
        (
            PrivateKeys::load_legacy(prefix, password, include_slh)?,
            keys,
        )
    };
    if private.ml_dsa.public_key().as_ref() != keys.ml_dsa {
        return Err(Error::invalid_request(
            "ML-DSA-65 private and public keys differ",
        ));
    }
    let slh_key = if include_slh {
        let key = private.slh_dsa.as_ref().ok_or_else(|| Error::invalid_request(
            "signing key has no SLH-DSA key; create one with xc key new --sign NAME --sign-also slh-dsa",
        ))?;
        if keys.slh_dsa.as_ref() != Some(key.as_ref()) {
            return Err(Error::invalid_request(
                "SLH-DSA private and public keys differ",
            ));
        }
        Some(key)
    } else {
        keys.slh_dsa = None;
        None
    };
    let claim = Claim::new(keys, name)?;
    let context = SignatureContext::new(Some(&claim));
    let message = context.message(file)?;
    let mut ml_dsa = vec![0; ML_DSA_65_SIGNING.signature_len()];
    private
        .ml_dsa
        .sign(&message, &mut ml_dsa)
        .map_err(|_| Error::new(xc_core::ErrorKind::Other, "ML-DSA-65 signing failed"))?;
    file.rewind()?;
    let ed25519 = minisign::sign(
        Some(&claim.keys.ed25519),
        &private.ed25519,
        &mut *file,
        Some(&context.comment()),
        None,
    )
    .map_err(|error| Error::invalid_request(format!("Ed25519 signing failed: {error}")))?
    .to_string();
    let slh_dsa = slh_key.map(|key| slh::sign(key, &message)).transpose()?;
    Ok(SignedSnapshot {
        claim,
        ed25519,
        ml_dsa,
        slh_dsa,
    })
}

pub(crate) fn stage_signatures(
    manifest: &mut File,
    archive: &Path,
    key: &Path,
    password: &crate::passwd::Input,
    additional: Option<AdditionalSignature>,
) -> CoreResult<(NamedTempFile, NamedTempFile)> {
    let name = archive
        .file_name()
        .ok_or_else(|| Error::invalid_request("signature needs an archive basename"))?;
    let SignedSnapshot {
        claim,
        ed25519,
        ml_dsa,
        slh_dsa,
    } = sign_snapshot(manifest, name, key, password, additional)?;
    let signatures = Signatures {
        minisign: ed25519.as_bytes(),
        ml_dsa: &ml_dsa,
        slh_dsa: slh_dsa.as_deref(),
        claim: Some(claim),
    };
    signatures.verify(
        manifest,
        &signatures
            .claim
            .as_ref()
            .expect("new signature has an issuer")
            .keys,
    )?;
    let paths = Sidecars::new(&crate::backup::manifest_path(archive));
    let mut hybrid = xc_core::stage_output(&paths.hybrid, None)?;
    signatures.write(&mut hybrid)?;
    hybrid.as_file().sync_all()?;
    let mut minisign = xc_core::stage_output(&paths.minisign, None)?;
    minisign.write_all(signatures.minisign)?;
    minisign.as_file().sync_all()?;
    Ok((hybrid, minisign))
}

pub(crate) struct AuthenticatedManifest {
    pub(crate) file: Option<File>,
    pub(crate) signer: Option<Signer>,
}

fn authenticate(
    signatures: &Signatures<'_>,
    snapshot: &mut File,
    name: Option<&OsStr>,
    explicit_key: Option<&Path>,
) -> CoreResult<Signer> {
    let signed_name = signatures.claim.as_ref().map(|claim| claim.name);
    let include_slh = signatures.slh_dsa.is_some();
    if let Some(key) = explicit_key {
        if let Some(entry) = trust::named(key)? {
            signatures.verify(snapshot, &entry.keys)?;
            if !entry.allows(name, signed_name) {
                return Err(entry.out_of_scope(name, signed_name, include_slh));
            }
            return Ok(entry.signer(include_slh));
        }
        if let Some(key_files) = crate::keys::lookup(key)? {
            let keys = key_files.public()?;
            signatures.verify(snapshot, &keys)?;
            return Ok(Signer::new(
                key.to_str().map(str::to_owned),
                &keys,
                include_slh,
            ));
        }
        let keys = external_keys(key, include_slh)?;
        signatures.verify(snapshot, &keys)?;
        return Ok(Signer::new(None, &keys, include_slh));
    }

    let entries = trust::entries()?;
    if let Some(claim) = &signatures.claim {
        signatures.verify(snapshot, &claim.keys)?;
        let mut matching = entries
            .iter()
            .filter(|entry| entry.keys.covers(&claim.keys));
        let Some(first) = matching.next() else {
            return Err(trust::unknown(claim.keys.full_fingerprint(include_slh)));
        };
        return std::iter::once(first)
            .chain(matching)
            .find(|entry| entry.allows(name, signed_name))
            .map(|entry| entry.signer(include_slh))
            .ok_or_else(|| first.out_of_scope(name, signed_name, include_slh));
    }

    // The version 1 appendix has only a Minisign key ID. It can locate
    // candidates, but both signatures must verify against a pinned pair.
    let legacy = signatures.minisign_box()?;
    let mut wrong_signature = None;
    let mut outside_scope = None;
    for entry in entries
        .iter()
        .filter(|entry| entry.keys.ed25519.keynum() == legacy.keynum())
    {
        match signatures.verify(snapshot, &entry.keys) {
            Ok(()) if entry.allows(name, None) => return Ok(entry.signer(false)),
            Ok(()) => outside_scope = Some(entry.out_of_scope(name, None, false)),
            Err(error) if matches!(error.kind(), xc_core::ErrorKind::Corrupt { .. }) => {
                wrong_signature = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(outside_scope.or(wrong_signature).unwrap_or_else(|| {
        let number = u64::from_le_bytes(
            legacy
                .keynum()
                .try_into()
                .expect("eight-byte Minisign key ID"),
        );
        trust::unknown(format!("minisign:{number:016x}"))
    }))
}

/// Whether these are the signatures of a manifest that `xc sign` makes.
pub(crate) fn is_manifest_signature(bytes: &[u8]) -> bool {
    bytes.starts_with(b"XCMFSIG\0")
}

/// The key that must have made a plain minisign signature of the file `name`: the one that `by`
/// names, or a pinned one with the signature's key number.
pub(crate) fn minisign_key(
    signature: &minisign::SignatureBox,
    name: Option<&OsStr>,
    by: Option<&Path>,
) -> CoreResult<minisign::PublicKey> {
    // Such a signature has no signed name to compare with a scope.
    let pinned = |entry: trust::Entry| {
        if entry.allows(name, None) {
            Ok(entry.keys.ed25519)
        } else {
            Err(entry.out_of_scope(name, None, false))
        }
    };
    let Some(by) = by else {
        let number = signature.keynum();
        let mut entries = trust::entries()?.into_iter();
        return match entries.find(|entry| entry.keys.ed25519.keynum() == number) {
            Some(entry) => pinned(entry),
            None => {
                let number = number.iter().rev().map(|byte| format!("{byte:02X}"));
                Err(trust::unknown(format!(
                    "minisign:{}",
                    number.collect::<String>()
                )))
            }
        };
    };
    if let Some(entry) = trust::named(by)? {
        return pinned(entry);
    }
    if let Some(files) = crate::keys::lookup(by)? {
        return Ok(files.public()?.ed25519);
    }
    let invalid =
        || Error::invalid_request(format!("{} is not a minisign public key", by.display()));
    if let Some(file) = regular(by)? {
        let bytes = read_limited(file, KEY_LIMIT, by)?;
        if [PUBLIC_COMMENT, EXTENDED_PUBLIC_COMMENT]
            .iter()
            .any(|comment| bytes.starts_with(comment.as_bytes()))
        {
            return Ok(PublicKeys::from_bundle(&bytes)?.ed25519);
        }
        return std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| minisign::PublicKeyBox::from_string(text).ok())
            .and_then(|key| key.into_public_key().ok())
            .ok_or_else(invalid);
    }
    // As projects print it on their download pages.
    match by.to_str() {
        Some(text) if text.starts_with("RW") => {
            minisign::PublicKey::from_base64(text).map_err(|_| invalid())
        }
        _ => Err(Error::invalid_request(format!(
            "no trusted signer, key or public key file is called {}",
            by.display()
        ))),
    }
}

/// Return the exact authenticated bytes for subsequent archive or tree checks.
/// When neither signature sidecar is present, preserve unsigned verification
/// unless the caller supplied trusted keys and therefore requires signatures.
pub(crate) fn authenticated_manifest(
    path: &Path,
    detached: Option<File>,
    archive: Option<&mut File>,
    name: Option<&OsStr>,
    key: Option<&Path>,
) -> CoreResult<AuthenticatedManifest> {
    let paths = Sidecars::new(path);
    paths.protect()?;
    let hybrid = regular(&paths.hybrid)?;
    let minisign = regular(&paths.minisign)?;
    let Some(hybrid) = hybrid else {
        return if minisign.is_some() || key.is_some() {
            Err(Error::corrupt("missing hybrid manifest signature"))
        } else {
            Ok(AuthenticatedManifest {
                file: detached,
                signer: None,
            })
        };
    };
    let bytes = read_limited(hybrid, Signatures::size_limit(), &paths.hybrid)?;
    let signatures = Signatures::decode(&bytes)?;
    if let Some(minisign) = minisign {
        let copy = read_limited(minisign, format::MINI_LIMIT, &paths.minisign)?;
        if copy.as_slice() != signatures.minisign {
            return Err(Error::corrupt(
                "standalone Minisign signature differs from the hybrid signature",
            ));
        }
    }
    let mut snapshot = tempfile::tempfile()?;
    copy_manifest(path, detached.as_ref(), archive, &mut snapshot)?;
    let signer = authenticate(&signatures, &mut snapshot, name, key)?;
    Ok(AuthenticatedManifest {
        file: Some(snapshot),
        signer: Some(signer),
    })
}

pub(crate) fn run(
    archive: &Path,
    prefix: &Path,
    password: &crate::passwd::Input,
    additional: Option<AdditionalSignature>,
    mode: Mode,
) -> Result<()> {
    if archive == Path::new("-") {
        return Err(Error::invalid_request("xc sign needs a named archive").into());
    }
    let path = manifest_path(archive);
    let paths = Sidecars::new(&path);
    crate::backup::check_output(&paths.hybrid, false)?;
    crate::backup::check_output(&paths.minisign, false)?;
    crate::warnings::protect(archive)?;
    crate::warnings::protect(&path)?;
    let mut archive_file = regular(archive)?
        .ok_or_else(|| Error::io(io::ErrorKind::NotFound.into(), "opening", archive))?;
    let archive_before = archive_file.metadata()?;
    let detached = regular(&path)?;
    let detached_before = detached.as_ref().map(File::metadata).transpose()?;
    let display = progress::terminal(
        mode,
        Job {
            doing: "Signing",
            done: "Signed",
            target: crate::input_name(archive),
            context: None,
            kind: Kind::Inspection,
        },
    );
    let mut snapshot = NamedTempFile::new_in(xc_core::parent_of(&path))?;
    if detached.is_none() && crate::age_args::header(archive)?.is_some() {
        // The digest of the encrypted file covers the manifest inside too.
        let header = manifest::describe_sealed(&archive_file, manifest::DEFAULT_ALGORITHMS)?;
        manifest::write_header(&mut snapshot, &header)?;
    } else {
        copy_manifest(
            &path,
            detached.as_ref(),
            Some(&mut archive_file),
            &mut snapshot,
        )?;
    }
    snapshot.rewind()?;
    let mut reader = manifest::Reader::new(BufReader::new(snapshot.as_file()))?;
    while reader.next_member()?.is_some() {
        xc_core::check_interrupt()?;
    }
    snapshot.rewind()?;
    let report = manifest::verify(
        &mut archive_file,
        Some(snapshot.as_file().try_clone()?),
        false,
        display.progress(),
    )?
    .expect("an explicit manifest was supplied");
    if !report.matches() {
        return Err(
            Error::corrupt("archive digest does not match the manifest to be signed").into(),
        );
    }

    let (hybrid, minisign) = stage_signatures(
        snapshot.as_file_mut(),
        archive,
        prefix,
        password,
        additional,
    )?;
    let mut sides = Vec::new();
    if detached.is_none() {
        snapshot.as_file().sync_all()?;
        sides.push((path.clone(), snapshot));
    }
    sides.push((paths.minisign, minisign));
    xc_core::check_interrupt()?;
    crate::rewrite::publish_new_bundle((paths.hybrid, hybrid), sides, || {
        check_source(archive, &archive_before)?;
        if let Some(before) = detached_before {
            check_source(&path, &before)?;
        }
        Ok(())
    })?;
    display.finish_named(&format!(
        "Signed {} with Ed25519 and ML-DSA-65{}",
        crate::input_name(archive),
        if additional.is_some() {
            " and SLH-DSA-SHA2-192f"
        } else {
            ""
        }
    ));
    Ok(())
}
