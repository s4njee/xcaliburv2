//! xsfs: the protocol of `xsfs.ko` (`docs/xsfs-protocol.md`), the gate-1 server that
//! speaks it, and a kernel TLS handshake agent for the client side.
//!
//! The plan (`xs-kernel.md`) moves the server into `xs-engine` as `xs-rs --serve-fs`
//! once the protocol settles; until then it is its own binary, `xsfs-server`.

pub mod proto;
pub mod server;
pub mod tlshd;

use std::io;
use std::path::Path;
use std::sync::Arc;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, RootCertStore, ServerConfig};

fn invalid(path: &Path, what: &str, e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{}: {what}: {e}", path.display()))
}

pub fn load_certs(path: &Path) -> io::Result<Vec<CertificateDer<'static>>> {
    let certs = CertificateDer::pem_file_iter(path)
        .map_err(|e| invalid(path, "certificates", e))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| invalid(path, "certificates", e))?;
    if certs.is_empty() {
        return Err(invalid(path, "certificates", "none found"));
    }
    Ok(certs)
}

pub fn load_key(path: &Path) -> io::Result<PrivateKeyDer<'static>> {
    PrivateKeyDer::from_pem_file(path).map_err(|e| invalid(path, "private key", e))
}

fn roots(path: &Path) -> io::Result<RootCertStore> {
    let mut roots = RootCertStore::empty();
    for cert in load_certs(path)? {
        roots.add(cert).map_err(|e| invalid(path, "trust anchor", e))?;
    }
    Ok(roots)
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The server's TLS: 1.3 only, a client certificate from `client_ca` required, and no
/// session tickets (the client's kTLS receive path takes application data only).
pub fn server_tls(cert: &Path, key: &Path, client_ca: &Path) -> io::Result<Arc<ServerConfig>> {
    let tls_err = |e: rustls::Error| io::Error::new(io::ErrorKind::InvalidInput, e.to_string());
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots(client_ca)?), provider())
        .build()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let mut cfg = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(tls_err)?
        .with_client_cert_verifier(verifier)
        .with_single_cert(load_certs(cert)?, load_key(key)?)
        .map_err(tls_err)?;
    cfg.send_tls13_tickets = 0;
    Ok(Arc::new(cfg))
}

/// The handshake agent's TLS: 1.3 only, servers checked against `ca`, this client's
/// certificate presented, and the session keys extractable for kTLS.
pub fn agent_tls(ca: &Path, cert: &Path, key: &Path) -> io::Result<Arc<ClientConfig>> {
    let tls_err = |e: rustls::Error| io::Error::new(io::ErrorKind::InvalidInput, e.to_string());
    let mut cfg = ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(tls_err)?
        .with_root_certificates(roots(ca)?)
        .with_client_auth_cert(load_certs(cert)?, load_key(key)?)
        .map_err(tls_err)?;
    cfg.enable_secret_extraction = true;
    cfg.resumption = rustls::client::Resumption::disabled();
    Ok(Arc::new(cfg))
}
