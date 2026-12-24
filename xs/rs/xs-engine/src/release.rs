//! Authenticate a release manifest before looking at any digest or asset.

use std::fs::File;
use std::io::{self, Read, Seek};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use aws_lc_rs::signature::{UnparsedPublicKey, VerificationAlgorithm, ED25519, ML_DSA_65};
use sha2::{Digest, Sha256};
use url::Url;

const RELEASES: &str = "https://github.com/s4njee/xsyncv4/releases";
const MANIFEST: &str = "SHA256SUMS";
const ED_SIGNATURE: &str = "SHA256SUMS.ed25519.sig";
const ML_SIGNATURE: &str = "SHA256SUMS.ml-dsa-65.sig";
const MANIFEST_LIMIT: u64 = 64 * 1024;
const ED_SIGNATURE_SIZE: u64 = 64;
const ML_SIGNATURE_SIZE: u64 = 3309;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

struct Keys<'a> {
    ed25519: &'a [u8],
    ml_dsa_65: &'a [u8],
}

impl Keys<'_> {
    fn embedded() -> io::Result<Keys<'static>> {
        let keys = Keys {
            ed25519: include_bytes!(concat!(env!("OUT_DIR"), "/ed25519.der")),
            ml_dsa_65: include_bytes!(concat!(env!("OUT_DIR"), "/ml-dsa-65.der")),
        };
        if keys.ed25519.is_empty() || keys.ml_dsa_65.is_empty() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "this build has no trusted release public keys"));
        }
        Ok(keys)
    }

    fn verify(&self, manifest: &[u8], ed: &[u8], ml: &[u8], verbose: bool) -> io::Result<()> {
        let signatures = [
            ("Ed25519", &ED25519 as &dyn VerificationAlgorithm, self.ed25519, ed),
            ("ML-DSA-65", &ML_DSA_65 as &dyn VerificationAlgorithm, self.ml_dsa_65, ml),
        ];
        for (name, algorithm, key, signature) in signatures {
            let started = verbose.then(Instant::now);
            UnparsedPublicKey::new(algorithm, key)
                .verify(manifest, signature)
                .map_err(|_| invalid(format!("invalid {name} signature on the release SHA256SUMS")))?;
            if let Some(started) = started {
                eprintln!("xs: verified release {name} signature in {:.3} ms", started.elapsed().as_secs_f64() * 1000.0);
            }
        }
        Ok(())
    }
}

pub(crate) struct Mirror {
    base: Url,
    protocols: &'static str,
    redirects: &'static str,
}

pub(crate) struct SignedRelease<'a> {
    mirror: &'a Mirror,
    directory: tempfile::TempDir,
    manifest: String,
    version: String,
}

pub(crate) fn version_components(version: &str) -> Option<[u64; 3]> {
    let mut numbers = version.split('.');
    let parts = [numbers.next()?, numbers.next()?, numbers.next()?];
    if numbers.next().is_some() || parts.iter().any(|part| part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit())) {
        return None;
    }
    Some([parts[0].parse().ok()?, parts[1].parse().ok()?, parts[2].parse().ok()?])
}

impl Mirror {
    pub(crate) fn configured(insecure: bool) -> io::Result<Option<Self>> {
        std::env::var_os("XSYNC_RELEASE_URL")
            .map(|value| Self::new(value.to_str().ok_or_else(|| invalid("XSYNC_RELEASE_URL is not UTF-8"))?, insecure))
            .transpose()
    }

    pub(crate) fn default(version: &str) -> Self {
        Self::new(&format!("{RELEASES}/download/{version}"), false).expect("valid built-in release URL")
    }

    pub(crate) fn latest() -> Self {
        Self::new(&format!("{RELEASES}/latest/download"), false).expect("valid built-in release URL")
    }

    pub(crate) fn has_trusted_keys() -> bool {
        Keys::embedded().is_ok()
    }

    fn new(base: &str, insecure: bool) -> io::Result<Self> {
        let mut base = Url::parse(base).map_err(|_| invalid("invalid release mirror URL"))?;
        let (protocols, redirects) = match base.scheme() {
            "https" => ("=https", "=https"),
            "http" if insecure => ("=http,https", "=http,https"),
            "file" if insecure => ("=file", "=https"),
            "http" | "file" => return Err(invalid("HTTP and file release mirrors require --insecure-mirror")),
            _ => return Err(invalid("release mirror must use HTTPS, HTTP or file")),
        };
        if base.query().is_some() || base.fragment().is_some() {
            return Err(invalid("release mirror URL must name the artifact directory"));
        }
        if !base.path().ends_with('/') {
            base.path_segments_mut().map_err(|_| invalid("invalid release mirror path"))?.push("");
        }
        Ok(Self { base, protocols, redirects })
    }

    fn fetch(&self, directory: &Path, name: &str, limit: Option<u64>) -> io::Result<(PathBuf, Url)> {
        let target = directory.join(name);
        let url = self.base.join(name).map_err(|_| invalid("invalid release asset URL"))?;
        let mut curl = Command::new("curl");
        curl.args([
            "--disable",
            "-fsSL",
            "--globoff",
            "--retry",
            "2",
            "--proto",
            self.protocols,
            "--proto-redir",
            self.redirects,
        ]);
        if let Some(limit) = limit {
            curl.arg("--max-filesize").arg(limit.to_string());
        }
        let status = curl
            .arg("-o")
            .arg(&target)
            .arg("--")
            .arg(url.as_str())
            .status()
            .map_err(|error| io::Error::other(format!("cannot run curl: {error}")))?;
        if !status.success() {
            return Err(io::Error::other(format!("could not download release asset {name}")));
        }
        Ok((target, url))
    }

    fn read_metadata(&self, directory: &Path, name: &str, limit: u64) -> io::Result<Vec<u8>> {
        let (path, _) = self.fetch(directory, name, Some(limit))?;
        let mut bytes = Vec::new();
        File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(invalid(format!("release metadata exceeds its size limit: {name}")));
        }
        Ok(bytes)
    }

    pub(crate) fn download(&self, asset: &str, version: &str, verbose: bool) -> io::Result<(File, String)> {
        self.signed_release(verbose)?.versioned_asset(version, asset)
    }

    pub(crate) fn signed_release(&self, verbose: bool) -> io::Result<SignedRelease<'_>> {
        self.signed_with(Keys::embedded()?, verbose)
    }

    fn signed_with(&self, keys: Keys<'_>, verbose: bool) -> io::Result<SignedRelease<'_>> {
        let directory =
            tempfile::Builder::new().prefix("xs-install-").permissions(std::fs::Permissions::from_mode(0o700)).tempdir()?;
        let path = directory.path();
        let manifest = self.read_metadata(path, MANIFEST, MANIFEST_LIMIT)?;
        let ed = self.read_metadata(path, ED_SIGNATURE, ED_SIGNATURE_SIZE).map_err(|error| invalid(error.to_string()))?;
        let ml = self.read_metadata(path, ML_SIGNATURE, ML_SIGNATURE_SIZE).map_err(|error| invalid(error.to_string()))?;
        keys.verify(&manifest, &ed, &ml, verbose)?;
        let manifest = String::from_utf8(manifest).map_err(|_| invalid("release SHA256SUMS is not UTF-8"))?;
        let version = manifest
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("# xs-rs release "))
            .filter(|version| version_components(version).is_some())
            .ok_or_else(|| invalid("release SHA256SUMS has no valid xs version"))?
            .to_owned();
        Ok(SignedRelease { mirror: self, directory, manifest, version })
    }
}

impl SignedRelease<'_> {
    pub(crate) fn version(&self) -> &str {
        &self.version
    }

    fn versioned_asset(&self, version: &str, asset: &str) -> io::Result<(File, String)> {
        if version != self.version {
            return Err(invalid(format!("release SHA256SUMS does not identify xs {version}")));
        }
        self.asset(asset)
    }

    pub(crate) fn asset(&self, asset: &str) -> io::Result<(File, String)> {
        let expected = expected_digest(&self.manifest, asset)?;

        let (binary, mut url) = self.mirror.fetch(self.directory.path(), asset, None)?;
        let mut binary = File::open(binary)?;
        let mut sha256 = Sha256::new();
        io::copy(&mut binary, &mut sha256)?;
        if !format!("{:x}", sha256.finalize()).eq_ignore_ascii_case(expected) {
            return Err(invalid(format!("{asset} does not match the release's SHA256SUMS")));
        }
        binary.rewind()?;
        let _ = url.set_password(None);
        let _ = url.set_username("");
        Ok((binary, url.into()))
    }
}

fn expected_digest<'a>(manifest: &'a str, asset: &str) -> io::Result<&'a str> {
    let mut matches = manifest
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(char::is_whitespace))
        .filter(|(_, name)| name.trim_start().trim_start_matches('*') == asset);
    match (matches.next(), matches.next()) {
        (Some((hash, _)), None) if hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()) => Ok(hash),
        _ => Err(invalid(format!("expected one valid SHA-256 for {asset} in the release's SHA256SUMS"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair, PqdsaKeyPair, ML_DSA_65_SIGNING};

    #[test]
    fn mirror_schemes_own_the_redirect_policy() {
        for insecure in [false, true] {
            let mirror = Mirror::new("https://example.test/releases/0.1.0", insecure).unwrap();
            assert_eq!((mirror.protocols, mirror.redirects), ("=https", "=https"));
            assert_eq!(mirror.base.join(MANIFEST).unwrap().as_str(), "https://example.test/releases/0.1.0/SHA256SUMS");
        }
        assert!(Mirror::new("http://example.test", false).is_err());
        assert!(Mirror::new("file:///tmp", false).is_err());
        assert!(Mirror::new("ftp://example.test", true).is_err());
        let mirror = Mirror::new("http://example.test", true).unwrap();
        assert_eq!((mirror.protocols, mirror.redirects), ("=http,https", "=http,https"));
    }

    #[test]
    fn signed_manifest_and_asset_are_bound_to_the_release() {
        if Command::new("curl").arg("--version").output().is_err() {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let asset = "xs-rs-linux-amd64";
        let version = "0.1.0";
        let binary = b"fixture release asset";
        let sum = format!("{:x}", Sha256::digest(binary));
        let manifest = format!("# xs-rs release {version}\n{sum}  {asset}\n");
        let ed = Ed25519KeyPair::generate().unwrap();
        let ml = PqdsaKeyPair::generate(&ML_DSA_65_SIGNING).unwrap();
        let keys = || Keys { ed25519: ed.public_key().as_ref(), ml_dsa_65: ml.public_key().as_ref() };
        let sign = |text: &str| {
            let mut sig = [0; ML_SIGNATURE_SIZE as usize];
            let len = ml.sign(text.as_bytes(), &mut sig).unwrap();
            std::fs::write(root.join(MANIFEST), text).unwrap();
            std::fs::write(root.join(ED_SIGNATURE), ed.sign(text.as_bytes()).as_ref()).unwrap();
            std::fs::write(root.join(ML_SIGNATURE), &sig[..len]).unwrap();
        };
        sign(&manifest);
        std::fs::write(root.join(asset), binary).unwrap();
        let mirror = Mirror::new(Url::from_directory_path(root).unwrap().as_str(), true).unwrap();
        let fetch = |version| mirror.signed_with(keys(), false)?.versioned_asset(version, asset);
        let latest = mirror.signed_with(keys(), false).unwrap();
        assert_eq!(latest.version(), version);
        let (mut verified, _) = latest.asset(asset).unwrap();
        let mut downloaded = Vec::new();
        verified.read_to_end(&mut downloaded).unwrap();
        assert_eq!(downloaded, binary);
        let error = fetch("0.2.0").unwrap_err();
        assert!(error.to_string().contains("does not identify"));

        std::fs::write(root.join(MANIFEST), manifest.replace(&sum, &"0".repeat(64))).unwrap();
        std::fs::remove_file(root.join(asset)).unwrap();
        let error = fetch(version).unwrap_err();
        assert!(error.to_string().contains("Ed25519 signature"));

        sign(&manifest);
        std::fs::write(root.join(ML_SIGNATURE), vec![0; ML_SIGNATURE_SIZE as usize]).unwrap();
        let error = fetch(version).unwrap_err();
        assert!(error.to_string().contains("ML-DSA-65 signature"));

        sign(&manifest);
        std::fs::write(root.join(asset), b"corrupt fixture").unwrap();
        let error = fetch(version).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("does not match"));
    }
}
