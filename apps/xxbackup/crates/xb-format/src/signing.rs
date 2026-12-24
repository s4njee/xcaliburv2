//! Snapshot signatures in minisign's format (§3.5).

use std::fmt::Write as _;
use std::io::{self, ErrorKind, Read, Seek};
use zeroize::Zeroizing;

/// A signature has two short comments and two lines of base64.
pub(crate) const MAX_SIGNATURE: u64 = 64 << 10;

fn failed(kind: ErrorKind) -> impl Fn(minisign::PError) -> io::Error {
    move |error| io::Error::new(kind, error.to_string())
}

/// The secret half of a minisign key, which has no password: a backup that
/// runs by itself has nobody to ask.
pub struct SigningKey(minisign::SecretKey);

impl SigningKey {
    pub fn generate() -> io::Result<Self> {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().map_err(io::Error::other)?;
        Ok(Self(pair.sk))
    }

    /// Read the text of a secret key file, as `minisign -G -W` makes one.
    pub fn parse(text: &str) -> io::Result<Self> {
        let key = minisign::SecretKeyBox::from_string(text)
            .and_then(minisign::SecretKeyBox::into_unencrypted_secret_key)
            .map_err(|error| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    format!("this is no minisign secret key without a password: {error}"),
                )
            })?;
        Ok(Self(key))
    }

    /// The text of the secret key file.
    pub fn secret_text(&self) -> io::Result<Zeroizing<String>> {
        let text = self
            .0
            .to_box(Some("xxbackup secret key"))
            .map_err(io::Error::other)?;
        Ok(Zeroizing::new(text.into_string()))
    }

    /// The text of the public key file, with a name for who signs.
    pub fn public_text(&self, name: &str) -> io::Result<String> {
        let key = minisign::PublicKey::from_secret_key(&self.0).map_err(io::Error::other)?;
        let mut text = String::new();
        let name = name.replace(char::is_control, " ");
        let _ = writeln!(text, "untrusted comment: {name}\n{}", key.to_base64());
        Ok(text)
    }

    pub(crate) fn sign(&self, data: impl Read, comment: &str) -> io::Result<String> {
        let signature = minisign::sign(
            None,
            &self.0,
            data,
            Some(comment),
            Some("signature of an xxbackup snapshot"),
        );
        Ok(signature.map_err(io::Error::other)?.into_string())
    }
}

/// Public keys that may sign, with their names.
pub struct TrustedKeys(Vec<(String, minisign::PublicKey)>);

impl TrustedKeys {
    /// Read minisign public key files, one after another in one text. The
    /// comment above a key is its name. Empty lines and lines with # are
    /// skipped.
    pub fn parse(text: &str) -> io::Result<Self> {
        let mut keys = Vec::new();
        let mut name = None;
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(comment) = line.strip_prefix("untrusted comment:") {
                name = Some(comment.trim().to_owned());
                continue;
            }
            let key = minisign::PublicKey::from_base64(line).map_err(|error| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    format!("a line is no minisign public key: {error}"),
                )
            })?;
            let name = name.take().unwrap_or_else(|| line.to_owned());
            keys.push((name, key));
        }
        if keys.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "there is no public key",
            ));
        }
        Ok(Self(keys))
    }

    /// The name of the key that made this signature of the data.
    pub(crate) fn verify(&self, signature: &str, mut data: impl Read + Seek) -> io::Result<&str> {
        let signature = minisign::SignatureBox::from_string(signature)
            .map_err(failed(ErrorKind::InvalidData))?;
        // Two keys can have the same number, which nobody vouches for.
        let mut result = Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "the key of the signature is not trusted",
        ));
        for (name, key) in &self.0 {
            if key.keynum() != signature.keynum() {
                continue;
            }
            data.rewind()?;
            match minisign::verify(key, &signature, &mut data, true, false, false) {
                Ok(()) => return Ok(name),
                Err(_) => {
                    result = Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "the signature does not fit the snapshot",
                    ));
                }
            }
        }
        result
    }
}
