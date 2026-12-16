use std::sync::Arc;

use anyhow::{Result, ensure};
use aws_lc_rs::signature::Ed25519KeyPair;
use rustls::{
    CertificateError, ClientConfig, CommonState, DigitallySignedStruct, DistinguishedName, Error,
    ServerConfig, SignatureScheme,
    client::{
        AlwaysResolvesClientRawPublicKeys,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{WebPkiSupportedAlgorithms, verify_tls13_signature_with_raw_key},
    pki_types::{
        CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime,
    },
    server::{
        AlwaysResolvesServerRawPublicKeys,
        danger::{ClientCertVerified, ClientCertVerifier},
    },
    sign::{CertifiedKey, public_key_to_spki},
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    EndpointId, SecretKey,
    endpoint::{REQUIRED_GROUP, provider},
};

const ALPN: &[u8] = b"xcalibur/xsh-lane/1";
pub(crate) type Trust = Arc<dyn Fn(EndpointId) -> bool + Send + Sync>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneCipher {
    Aes256Gcm,
    ChaCha20Poly1305,
}

impl LaneCipher {
    pub fn name(self) -> &'static str {
        match self {
            Self::Aes256Gcm => "AES-256-GCM",
            Self::ChaCha20Poly1305 => "ChaCha20-Poly1305",
        }
    }

    pub(crate) fn suite(self) -> rustls::SupportedCipherSuite {
        use rustls::crypto::aws_lc_rs::cipher_suite;
        match self {
            Self::Aes256Gcm => cipher_suite::TLS13_AES_256_GCM_SHA384,
            Self::ChaCha20Poly1305 => cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
        }
    }

    pub(crate) fn negotiated(self, state: &CommonState) -> bool {
        state.negotiated_cipher_suite() == Some(self.suite())
    }
}

fn certified_key(key: &SecretKey) -> Result<Arc<CertifiedKey>> {
    let seed = Zeroizing::new(key.to_bytes());
    let signer = Ed25519KeyPair::from_seed_unchecked(seed.as_ref())?;
    let der = signer.to_pkcs8v1()?;
    let private = PrivatePkcs8KeyDer::from(der.as_ref());
    let signing = rustls::crypto::aws_lc_rs::sign::any_eddsa_type(&private)?;
    let public = signing
        .public_key()
        .ok_or_else(|| Error::General("missing lane public key".into()))?;
    Ok(Arc::new(CertifiedKey::new(
        vec![CertificateDer::from(public.as_ref().to_vec())],
        signing,
    )))
}

pub(crate) fn identity(state: &CommonState) -> Result<EndpointId> {
    ensure!(state.alpn_protocol() == Some(ALPN), "missing xsh lane ALPN");
    ensure!(
        state
            .negotiated_key_exchange_group()
            .map(|group| group.name())
            == Some(REQUIRED_GROUP),
        "xsh lane requires X25519MLKEM768"
    );
    let certs = state.peer_certificates().unwrap_or_default();
    let [cert] = certs else {
        anyhow::bail!("missing xsh lane identity")
    };
    Ok(endpoint(cert.as_ref())?)
}

pub(crate) fn client(
    key: &SecretKey,
    expected: EndpointId,
    cipher: LaneCipher,
) -> Result<Arc<ClientConfig>> {
    let mut crypto = provider().as_ref().clone();
    crypto.cipher_suites = vec![cipher.suite()];
    let pins = Pins {
        trust: Arc::new(move |id| id == expected),
        schemes: crypto.signature_verification_algorithms,
    };
    let mut config = ClientConfig::builder_with_provider(Arc::new(crypto))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(pins))
        .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
            certified_key(key)?,
        )));
    config.alpn_protocols = vec![ALPN.to_vec()];
    // The peer is pinned by raw key. Its DNS routing name does not participate in TLS.
    config.enable_sni = false;
    config.enable_early_data = false;
    config.enable_secret_extraction = true;
    Ok(Arc::new(config))
}

pub(crate) fn server(key: &SecretKey, fast_aes: bool, trust: Trust) -> Result<Arc<ServerConfig>> {
    let mut crypto = provider().as_ref().clone();
    crypto.cipher_suites = vec![LaneCipher::ChaCha20Poly1305.suite()];
    if fast_aes {
        crypto
            .cipher_suites
            .insert(0, LaneCipher::Aes256Gcm.suite());
    }
    let pins = Pins {
        trust,
        schemes: crypto.signature_verification_algorithms,
    };
    let mut config = ServerConfig::builder_with_provider(Arc::new(crypto))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(pins))
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
            certified_key(key)?,
        )));
    config.alpn_protocols = vec![ALPN.to_vec()];
    config.max_early_data_size = 0;
    // A lane can move to another process of this user.
    config.enable_secret_extraction = true;
    Ok(Arc::new(config))
}

fn untrusted() -> Error {
    Error::InvalidCertificate(CertificateError::UnknownIssuer)
}

fn endpoint(der: &[u8]) -> Result<EndpointId, Error> {
    let bytes: &[u8; 32] = der.last_chunk().ok_or_else(untrusted)?;
    let id = EndpointId::from_bytes(bytes).map_err(|_| untrusted())?;
    let spki = public_key_to_spki(&rustls::pki_types::alg_id::ED25519, id.as_bytes());
    if spki.as_ref() != der {
        return Err(untrusted());
    }
    Ok(id)
}

struct Pins {
    trust: Trust,
    schemes: WebPkiSupportedAlgorithms,
}

impl std::fmt::Debug for Pins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("xsh lane pins")
    }
}

impl Pins {
    fn verify_key(
        &self,
        key: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
    ) -> Result<(), Error> {
        if !chain.is_empty() || !(self.trust)(endpoint(key.as_ref())?) {
            return Err(untrusted());
        }
        Ok(())
    }

    fn verify_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        if signed.scheme != SignatureScheme::ED25519 {
            return Err(untrusted());
        }
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(key.as_ref()),
            signed,
            &self.schemes,
        )
    }
}

impl ServerCertVerifier for Pins {
    fn verify_server_cert(
        &self,
        key: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.verify_key(key, chain)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        data: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.verify_signature(data, key, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for Pins {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        key: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.verify_key(key, chain)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        data: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        ServerCertVerifier::verify_tls12_signature(self, data, key, signed)
    }

    fn verify_tls13_signature(
        &self,
        data: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.verify_signature(data, key, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}
