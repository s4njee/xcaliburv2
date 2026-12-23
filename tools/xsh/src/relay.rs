use std::net::SocketAddr;
use std::path::Path;

use anyhow::{Context, Result};
use iroh_relay::defaults::DEFAULT_RELAY_QUIC_PORT;
use iroh_relay::server::{CertConfig, QuicConfig, RelayConfig, Server, ServerConfig, TlsConfig};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};

pub(crate) async fn serve(listen: SocketAddr, cert: &Path, key: &Path) -> Result<()> {
    let certificates = CertificateDer::pem_file_iter(cert)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .with_context(|| format!("read certificates from {}", cert.display()))?;
    let key = PrivateKeyDer::from_pem_file(key)
        .with_context(|| format!("read private key from {}", key.display()))?;
    let tls = rustls::ServerConfig::builder_with_provider(x_link::hybrid_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(certificates, key)?;
    // Iroh uses its separate plain HTTP listener only for captive portal probes.
    let mut relay = RelayConfig::new(SocketAddr::new(listen.ip(), 0));
    relay.tls = Some(TlsConfig::new(
        listen,
        CertConfig::Manual { server_config: tls },
    ));
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    config.quic = Some(QuicConfig::new(SocketAddr::new(
        listen.ip(),
        DEFAULT_RELAY_QUIC_PORT,
    )));

    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut server = Server::spawn(config).await.context("start Iroh relay")?;
    eprintln!(
        "xsh: relay listening on {} with QUIC address discovery on {}",
        server.https_addr().context("missing HTTPS listener")?,
        server.quic_addr().context("missing QUIC listener")?
    );
    tokio::select! {
        result = server.join() => result.context("relay task failed")?.context("relay stopped"),
        result = tokio::signal::ctrl_c() => {
            result?;
            server.shutdown().await.context("stop relay")
        }
        _ = terminate.recv() => server.shutdown().await.context("stop relay"),
    }
}
