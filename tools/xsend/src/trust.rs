use std::fs::{self, DirBuilder};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, ensure};
use iroh::{EndpointId, SecretKey, endpoint::Connection};
use ring::signature;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use streetlight_client_core::store::KnownHosts;
use streetlight_proto::pair;

pub struct Trust {
    state: PathBuf,
    xv: PathBuf,
}

#[derive(Serialize, Deserialize)]
pub struct Pin {
    pub id: EndpointId,
    /// An xv pin remains valid only while xv still trusts that certificate.
    pub xv: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Proof {
    cert: Vec<u8>,
    signature: Vec<u8>,
}

#[derive(Clone, Copy)]
pub enum Side {
    Sender,
    Receiver,
}

impl Side {
    fn role(self) -> &'static [u8] {
        match self {
            Self::Sender => b"xsend sender",
            Self::Receiver => b"xrecv receiver",
        }
    }

    fn location(self) -> (&'static str, &'static str) {
        match self {
            Self::Sender => ("viewer", "client"),
            Self::Receiver => ("server", "host"),
        }
    }
}

impl Trust {
    pub fn new(xv: Option<PathBuf>) -> Result<Self> {
        let dirs = x_config::Dirs::new().context("cannot find the xcalibur state directory")?;
        let xv = xv.map(Ok).unwrap_or_else(|| {
            directories::BaseDirs::new()
                .map(|dirs| dirs.config_dir().join("xv"))
                .context("cannot find the xv config directory")
        })?;
        Ok(Self {
            state: dirs.state("xsend"),
            xv,
        })
    }

    pub fn key(&self, side: Side) -> Result<SecretKey> {
        let path = self.state.join(match side {
            Side::Sender => "sender.key",
            Side::Receiver => "receiver.key",
        });
        private_dir(&self.state)?;
        if let Some(bytes) = read_optional(&path)? {
            return decode_key(bytes);
        }
        let key = SecretKey::generate();
        let mut file = tempfile::NamedTempFile::new_in(&self.state)?;
        file.write_all(&key.to_bytes())?;
        file.as_file().sync_all()?;
        match file.persist_noclobber(&path) {
            Ok(_) => Ok(key),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => decode_key(fs::read(path)?),
            Err(e) => Err(e.error.into()),
        }
    }

    pub fn sender_pin(&self, name: &str) -> Result<Option<Pin>> {
        read_json(&self.sender_pin_path(name))
    }

    pub fn save_sender_pin(&self, name: &str, pin: &Pin) -> Result<()> {
        save_json(&self.sender_pin_path(name), pin)
    }

    fn sender_pin_path(&self, name: &str) -> PathBuf {
        let key = blake3::hash(name.to_ascii_lowercase().as_bytes());
        self.state.join("hosts").join(key.to_hex().as_str())
    }

    pub fn save_receiver_pin(&self, id: EndpointId, name: &str) -> Result<()> {
        save_json(&self.receiver_pin_path(id), &name)
    }

    pub fn receiver_knows(&self, id: EndpointId, xv_fingerprint: Option<&str>) -> Result<bool> {
        if self.receiver_pin_path(id).is_file() {
            return Ok(true);
        }
        #[derive(Deserialize)]
        struct Client {
            fingerprint: String,
        }
        let Some(fingerprint) = xv_fingerprint else {
            return Ok(false);
        };
        let clients: Vec<Client> =
            read_json(&self.xv.join("server/clients.json"))?.unwrap_or_default();
        Ok(clients
            .iter()
            .any(|client| client.fingerprint == fingerprint))
    }

    fn receiver_pin_path(&self, id: EndpointId) -> PathBuf {
        self.state.join("devices").join(id.to_string())
    }

    pub fn known_xv_host(
        &self,
        name: &str,
        cached_fingerprint: Option<&str>,
    ) -> Result<Option<String>> {
        let hosts = KnownHosts::load(&self.xv.join("viewer"));
        if let Some(fingerprint) = cached_fingerprint {
            ensure!(
                hosts.get(fingerprint).is_some(),
                "the xv pin for {name:?} has been removed"
            );
            return Ok(Some(fingerprint.to_string()));
        }
        let mut matches = hosts.hosts.iter().filter(|host| {
            host.display_name
                .as_deref()
                .unwrap_or(&host.name)
                .eq_ignore_ascii_case(name)
        });
        let first = matches.next();
        ensure!(
            matches.next().is_none(),
            "multiple xv hosts are named {name:?}; rename one with xv hosts"
        );
        Ok(first.map(|host| host.fingerprint.clone()))
    }

    pub fn proof(&self, connection: &Connection, side: Side) -> Result<Option<Proof>> {
        let (dir, label) = side.location();
        let Some(cert) = read_optional(&self.xv.join(dir).join(format!("{label}.crt.der")))? else {
            return Ok(None);
        };
        let key = fs::read(self.xv.join(dir).join(format!("{label}.key.der")))?;
        let rng = ring::rand::SystemRandom::new();
        // Streetlight uses rcgen's default curve. Older identities used P-256.
        let key = [
            &signature::ECDSA_P384_SHA384_ASN1_SIGNING,
            &signature::ECDSA_P256_SHA256_ASN1_SIGNING,
        ]
        .into_iter()
        .find_map(|algorithm| signature::EcdsaKeyPair::from_pkcs8(algorithm, &key, &rng).ok())
        .context("invalid or unsupported xv identity key")?;
        let proof = key
            .sign(&rng, &channel_binding(connection, side.role())?)
            .map_err(|_| anyhow!("could not sign with the xv identity"))?;
        Ok(Some(Proof {
            cert,
            signature: proof.as_ref().to_vec(),
        }))
    }
}

impl Proof {
    pub fn verify(&self, connection: &Connection, side: Side) -> Result<String> {
        let (remaining, cert) = x509_parser::parse_x509_certificate(&self.cert)
            .map_err(|_| anyhow!("invalid xv certificate"))?;
        ensure!(remaining.is_empty(), "trailing bytes in xv certificate");
        let binding = channel_binding(connection, side.role())?;
        let key = cert.public_key().subject_public_key.data.as_ref();
        let verified = [
            &signature::ECDSA_P384_SHA384_ASN1,
            &signature::ECDSA_P256_SHA256_ASN1,
        ]
        .into_iter()
        .any(|algorithm| {
            signature::UnparsedPublicKey::new(algorithm, key)
                .verify(&binding, &self.signature)
                .is_ok()
        });
        ensure!(verified, "xv identity proof did not verify");
        Ok(pair::fingerprint_hex(&pair::fingerprint(&self.cert)))
    }
}

pub fn channel_binding(connection: &Connection, role: &[u8]) -> Result<[u8; 32]> {
    let mut bytes = [0; 32];
    connection
        .export_keying_material(&mut bytes, b"xsend v1 authentication", role)
        .map_err(|_| anyhow!("could not bind authentication to the QUIC connection"))?;
    Ok(bytes)
}

pub fn private_dir(path: &Path) -> Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
        "{} must be a private directory (mode 0700)",
        path.display()
    );
    Ok(())
}

fn decode_key(bytes: Vec<u8>) -> Result<SecretKey> {
    let bytes = bytes
        .try_into()
        .map_err(|_| anyhow!("invalid xsend identity key length"))?;
    Ok(SecretKey::from_bytes(&bytes))
}

fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    read_optional(path)?
        .map(|bytes| {
            serde_json::from_slice(&bytes).with_context(|| format!("invalid {}", path.display()))
        })
        .transpose()
}

fn save_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("pin has no parent directory")?;
    private_dir(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(file.as_file_mut(), value)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
