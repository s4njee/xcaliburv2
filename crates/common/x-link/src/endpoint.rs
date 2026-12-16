use std::collections::HashSet;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use iroh::endpoint::{
    AfterHandshakeOutcome, ConnectOptions, ConnectionError, EndpointHooks, LocalTransportAddr,
    MtuDiscoveryConfig, PathEventStream, PortmapperConfig, QuicTransportConfig, presets,
};
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey};
use rustls::NamedGroup;
use rustls::pki_types::{CertificateDer, pem::PemObject};

use crate::{LaneCredentials, LaneTicket, Request, Stream};

const ALPN: &[u8] = b"xcalibur/x-link/1";
pub(crate) const REQUIRED_GROUP: NamedGroup = NamedGroup::X25519MLKEM768;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const ACTIVE_SILENCE: Duration = Duration::from_secs(13);
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const DEAD_PEER: u32 = 3;

#[derive(Default)]
pub struct LinkOptions {
    pub listen: Option<SocketAddr>,
    pub lan_only: bool,
    /// Disable direct UDP, for a probe that must use a relay.
    pub relay_only: bool,
    pub mdns: bool,
    pub relays: Vec<RelayUrl>,
    pub relay_ca: Option<PathBuf>,
}

pub struct Link {
    endpoint: Endpoint,
    bound: Instant,
    trusted: Arc<dyn Fn(EndpointId) -> bool + Send + Sync>,
    relays: Vec<RelayUrl>,
}

/// When the steps of dialing were done.
#[derive(Clone, Copy, Debug)]
pub struct Dialed {
    pub bound: Instant,
    pub first_packet: Instant,
}

#[derive(Clone)]
pub struct Connection {
    inner: iroh::endpoint::Connection,
    endpoint: Endpoint,
    last_network_change: Arc<Mutex<Option<Instant>>>,
    started_on_relay: bool,
    dialed: Option<Dialed>,
}

#[derive(Debug)]
pub struct ConnectionInfo {
    pub peer: EndpointId,
    pub path: &'static str,
    pub rtt: Option<Duration>,
    pub key_exchange: &'static str,
    /// The cipher of this QUIC connection, as the handshake chose it.
    pub cipher: &'static str,
    /// Only for a connection that this end dialed.
    pub dialed: Option<Dialed>,
}

struct Authenticate(Arc<dyn Fn(EndpointId) -> bool + Send + Sync>);

impl std::fmt::Debug for Authenticate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Authenticate")
    }
}

impl EndpointHooks for Authenticate {
    async fn after_handshake(&self, conn: &iroh::endpoint::Connection) -> AfterHandshakeOutcome {
        if !(self.0)(conn.remote_id()) {
            AfterHandshakeOutcome::Reject {
                error_code: 1u32.into(),
                reason: b"refused".to_vec(),
            }
        } else if negotiated(conn) != Some(REQUIRED_GROUP) {
            AfterHandshakeOutcome::Reject {
                error_code: 2u32.into(),
                reason: b"X25519MLKEM768 required".to_vec(),
            }
        } else {
            AfterHandshakeOutcome::accept()
        }
    }
}

fn negotiated(conn: &iroh::endpoint::Connection) -> Option<NamedGroup> {
    conn.handshake_data()?
        .downcast::<noq::crypto::rustls::HandshakeData>()
        .ok()?
        .negotiated_key_exchange_group
}

pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    provider_for(fast_aes())
}

/// AES-GCM where this processor has AES instructions, and otherwise ChaCha20-Poly1305. A server with AES takes
/// the client's first choice, and one without keeps to its own, so either end without AES makes it ChaCha20.
pub(crate) fn provider_for(fast_aes: bool) -> Arc<rustls::crypto::CryptoProvider> {
    use rustls::crypto::aws_lc_rs::cipher_suite::{
        TLS13_AES_128_GCM_SHA256, TLS13_AES_256_GCM_SHA384, TLS13_CHACHA20_POLY1305_SHA256,
    };
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    provider.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768];
    provider.cipher_suites = if fast_aes {
        vec![
            TLS13_AES_256_GCM_SHA384,
            TLS13_AES_128_GCM_SHA256,
            TLS13_CHACHA20_POLY1305_SHA256,
        ]
    } else {
        // QUIC's first packets need AES-128-GCM. With ChaCha20 first, iroh's server keeps to this order.
        vec![TLS13_CHACHA20_POLY1305_SHA256, TLS13_AES_128_GCM_SHA256]
    };
    Arc::new(provider)
}

/// Whether this processor seals AES-GCM in hardware. The same test as `xs_wire::hardware::has_aes`.
pub fn fast_aes() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("aes")
            && std::arch::is_x86_feature_detected!("pclmulqdq")
    }
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("aes")
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        false
    }
}

fn cipher(conn: &iroh::endpoint::Connection) -> &'static str {
    use rustls::CipherSuite;
    let suite = conn
        .handshake_data()
        .and_then(|data| data.downcast::<noq::crypto::rustls::HandshakeData>().ok())
        .and_then(|data| data.negotiated_cipher_suite);
    match suite {
        Some(CipherSuite::TLS13_AES_256_GCM_SHA384) => "AES-256-GCM",
        Some(CipherSuite::TLS13_AES_128_GCM_SHA256) => "AES-128-GCM",
        Some(CipherSuite::TLS13_CHACHA20_POLY1305_SHA256) => "ChaCha20-Poly1305",
        _ => "unknown cipher",
    }
}

/// The largest packet worth sending and accepting, on a machine with a jumbo interface.
///
/// QUIC finds out what each path carries, so this is only the limit of that search. The receive
/// buffer grows with it, which is why other machines keep the default.
fn largest_payload() -> Option<u16> {
    let mtus = std::fs::read_dir("/sys/class/net")
        .ok()?
        .flatten()
        .filter(|interface| interface.file_name() != "lo")
        .filter_map(|interface| std::fs::read_to_string(interface.path().join("mtu")).ok())
        .filter_map(|mtu| mtu.trim().parse().ok());
    jumbo_payload(mtus)
}

fn jumbo_payload(mtus: impl Iterator<Item = u32>) -> Option<u16> {
    let mtu = mtus.max().filter(|mtu| *mtu > ETHERNET_MTU)?;
    u16::try_from((mtu - IP_AND_UDP).min(LARGEST_PAYLOAD)).ok()
}

const ETHERNET_MTU: u32 = 1500;
/// The headers of an IPv6 packet and a UDP datagram.
const IP_AND_UDP: u32 = 48;
/// noq hands the kernel 10 packets at a time, and the kernel refuses more than 64 KiB. Larger
/// packets would lose whole batches, and QUIC would then fall back to the smallest ones.
const LARGEST_PAYLOAD: u32 = 6500;

impl Link {
    pub async fn bind(
        key: SecretKey,
        trusted: HashSet<EndpointId>,
        options: LinkOptions,
    ) -> Result<Self> {
        Self::bind_with_policy(key, move |id| trusted.contains(&id), options).await
    }

    pub async fn bind_with_policy(
        key: SecretKey,
        trusted: impl Fn(EndpointId) -> bool + Send + Sync + 'static,
        options: LinkOptions,
    ) -> Result<Self> {
        Self::with_provider(key, Arc::new(trusted), options, provider()).await
    }

    async fn with_provider(
        key: SecretKey,
        trusted: Arc<dyn Fn(EndpointId) -> bool + Send + Sync>,
        options: LinkOptions,
        crypto: Arc<rustls::crypto::CryptoProvider>,
    ) -> Result<Self> {
        let largest = largest_payload();
        let mut discovery = MtuDiscoveryConfig::default();
        if let Some(payload) = largest {
            discovery.upper_bound(payload);
        }
        let config = QuicTransportConfig::builder()
            .mtu_discovery_config(Some(discovery))
            .max_concurrent_bidi_streams(256u32.into())
            .max_concurrent_uni_streams(0u32.into())
            .keep_alive_interval(Duration::from_secs(25))
            .build();
        ensure!(
            !options.relay_only || (!options.lan_only && options.listen.is_none()),
            "relay-only probes cannot listen or use LAN-only mode"
        );
        let server = options.listen.is_some();
        let relays = if options.lan_only {
            Vec::new()
        } else {
            options.relays
        };
        let mut builder = if options.lan_only {
            Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled)
        } else if !relays.is_empty() {
            Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::custom(relays.iter().cloned()))
        } else {
            Endpoint::builder(presets::N0)
        }
        .secret_key(key)
        .crypto_provider(crypto)
        .hooks(Authenticate(trusted.clone()))
        .transport_config(config)
        .path_selector(Arc::new(crate::paths::FastestLink))
        .alpns(if server { vec![ALPN.to_vec()] } else { vec![] });
        if let Some(payload) = largest {
            builder = builder.max_udp_payload_size(payload);
        }
        if options.lan_only {
            // No router has to let anyone in.
            builder = builder.portmapper_config(PortmapperConfig::Disabled);
        }
        if let Some(addr) = options.listen {
            builder = builder.clear_ip_transports().bind_addr(addr)?;
        } else {
            // Dial at once. Other paths are for later, and take a while to find.
            builder = builder.discover_interfaces_later(true);
        }
        if options.relay_only {
            builder = builder.clear_ip_transports();
        } else if options.mdns {
            builder = builder.address_lookup(crate::mdns::LanLookup { advertise: server });
        }
        if !relays.is_empty()
            && let Some(path) = options.relay_ca
        {
            let roots = CertificateDer::pem_file_iter(&path)
                .and_then(Iterator::collect::<Result<Vec<_>, _>>)
                .with_context(|| format!("read relay CA certificates from {}", path.display()))?;
            ensure!(
                !roots.is_empty(),
                "relay CA file {} is empty",
                path.display()
            );
            builder = builder.ca_tls_config(CaTlsConfig::custom_roots(roots));
        }
        let endpoint = builder.bind().await.context("bind x-link endpoint")?;
        Ok(Self {
            endpoint,
            bound: Instant::now(),
            trusted,
            relays,
        })
    }

    pub fn id(&self) -> EndpointId {
        self.endpoint.id()
    }

    pub fn sockets(&self) -> Vec<SocketAddr> {
        self.endpoint.bound_sockets()
    }

    pub async fn dial(&self, peer: EndpointAddr) -> Result<Connection> {
        ensure!((self.trusted)(peer.id), "peer is not paired");
        let peer = self
            .relays
            .iter()
            .cloned()
            .fold(peer, EndpointAddr::with_relay_url);
        let mut first_packet = self.bound;
        let connect = async {
            let connecting = self
                .endpoint
                .connect_with_opts(peer, ALPN, ConnectOptions::default())
                .await
                .context("cannot dial")?;
            first_packet = Instant::now();
            connecting
                .await
                .context("x-link requires X25519MLKEM768 with a paired endpoint")
        };
        let conn = tokio::time::timeout(HANDSHAKE_TIMEOUT, connect)
            .await
            .context("x-link dial timed out")??;
        ensure!(
            negotiated(&conn) == Some(REQUIRED_GROUP),
            "unexpected negotiated key exchange"
        );
        let dialed = Dialed {
            bound: self.bound,
            first_packet,
        };
        Ok(Connection {
            dialed: Some(dialed),
            ..Connection::new(conn, self.endpoint.clone())
        })
    }

    pub async fn accept(
        &self,
    ) -> Option<impl Future<Output = Result<Connection>> + Send + 'static> {
        let incoming = self.endpoint.accept().await?;
        let endpoint = self.endpoint.clone();
        Some(async move {
            let conn = tokio::time::timeout(HANDSHAKE_TIMEOUT, incoming)
                .await
                .context("incoming handshake timed out")?
                .context("refused")?;
            Ok(Connection::new(conn, endpoint))
        })
    }

    pub async fn close(&self) {
        self.endpoint.close().await;
    }
}

impl Connection {
    fn new(connection: iroh::endpoint::Connection, endpoint: Endpoint) -> Self {
        let via_relay = connection
            .paths()
            .iter()
            .any(|path| path.id() == noq::PathId::ZERO && path.is_relay());
        Self {
            inner: connection,
            endpoint,
            last_network_change: Arc::default(),
            started_on_relay: via_relay,
            dialed: None,
        }
    }

    /// Give QUIC a hint when a TCP lane detects that its local IP disappeared.
    pub async fn network_change(&self) {
        {
            let mut last = self.last_network_change.lock().unwrap();
            let now = Instant::now();
            if last.is_some_and(|last| now.duration_since(last) < Duration::from_millis(500)) {
                return;
            }
            *last = Some(now);
        }
        self.endpoint.network_change().await;
    }

    /// Derive credentials for one service stream, separate from every other stream and connection.
    pub fn lane_credentials(&self, stream: &Stream) -> Result<LaneCredentials> {
        let context = stream.id().to_be_bytes();
        let mut selector = [0; 16];
        self.inner
            .export_keying_material(
                &mut selector,
                b"EXPORTER-xcalibur-xsh-lane-selector-v1",
                &context,
            )
            .map_err(|_| anyhow::anyhow!("cannot export a lane selector"))?;
        let mut secret = zeroize::Zeroizing::new([0; 32]);
        self.inner
            .export_keying_material(
                secret.as_mut(),
                b"EXPORTER-xcalibur-xsh-lane-secret-v1",
                &context,
            )
            .map_err(|_| anyhow::anyhow!("cannot export a lane secret"))?;
        Ok(LaneCredentials { selector, secret })
    }

    /// Everything a lane for this stream needs, if the peer offered one.
    pub fn lane_ticket(&self, stream: &Stream) -> Result<Option<LaneTicket>> {
        stream
            .lane_offer()
            .map(|offer| Ok(LaneTicket::new(offer, &self.lane_credentials(stream)?)))
            .transpose()
    }

    pub fn direct_addr(&self) -> Option<SocketAddr> {
        self.direct_path().map(|(_, _, address)| address)
    }

    pub fn direct_path(&self) -> Option<(noq::PathId, Option<IpAddr>, SocketAddr)> {
        let paths = self.inner.paths();
        let path = paths.iter().find(|p| p.is_selected())?;
        match path.remote_addr() {
            iroh::TransportAddr::Ip(address) => {
                let local = match path.local_addr() {
                    LocalTransportAddr::Ip(local) => *local,
                    _ => None,
                };
                Some((path.id(), local, *address))
            }
            _ => None,
        }
    }

    pub fn peer(&self) -> EndpointId {
        self.inner.remote_id()
    }

    pub fn close(&self, code: u32, reason: &[u8]) {
        self.inner.close(code.into(), reason);
    }

    /// Watch a connection with requests in flight. Iroh's path keepalives also
    /// reach the peer while its service is busy on TCP lanes. Only authenticated
    /// QUIC frames count as activity, and sampling sends no additional packets.
    pub async fn watch_active(&self) -> io::Error {
        let timeout = || io::Error::new(io::ErrorKind::TimedOut, "peer stopped responding");
        let stalled = async {
            use tokio::time::{Instant, sleep_until};
            let mut last = self.inner.stats().frame_rx;
            let mut deadline = Instant::now() + ACTIVE_SILENCE;
            loop {
                sleep_until(deadline.min(Instant::now() + SAMPLE_INTERVAL)).await;
                let frames = self.inner.stats().frame_rx;
                if frames != last {
                    last = frames;
                    deadline = Instant::now() + ACTIVE_SILENCE;
                } else if Instant::now() >= deadline {
                    break;
                }
            }
        };
        tokio::select! {
            biased;
            reason = self.inner.closed() => match reason {
                ConnectionError::TimedOut => timeout(),
                ConnectionError::ApplicationClosed(reason) if reason.error_code == DEAD_PEER.into() => timeout(),
                reason => reason.into(),
            },
            () = stalled => {
                self.close(DEAD_PEER, b"peer stopped responding");
                timeout()
            }
        }
    }

    /// Why the connection ended, once it has.
    pub async fn closed(&self) -> io::Error {
        self.inner.closed().await.into()
    }

    pub fn is_closed(&self) -> bool {
        self.inner.close_reason().is_some()
    }

    /// Completes if the peer sends nothing for this long, and otherwise never. The caller has just
    /// sent something, which a living peer acknowledges.
    pub async fn silent(&self, limit: Duration) {
        let before = self.inner.stats().frame_rx;
        tokio::time::sleep(limit).await;
        if self.inner.stats().frame_rx != before {
            std::future::pending().await
        }
    }

    pub fn info(&self) -> ConnectionInfo {
        let paths = self.inner.paths();
        let selected = paths.iter().find(|p| p.is_selected()).or_else(|| {
            let mut paths = paths.iter();
            if paths.len() == 1 { paths.next() } else { None }
        });
        ConnectionInfo {
            peer: self.peer(),
            path: selected.as_ref().map_or("unknown", |p| {
                if p.is_relay() {
                    "relayed"
                } else if self.started_on_relay {
                    "punched"
                } else {
                    "direct"
                }
            }),
            rtt: selected.map(|p| p.rtt()),
            key_exchange: "X25519MLKEM768",
            cipher: cipher(&self.inner),
            dialed: self.dialed,
        }
    }

    pub fn path_events(&self) -> PathEventStream {
        self.inner.path_events()
    }

    pub async fn open(&self, request: &Request) -> Result<Stream> {
        self.open_with(request, &[]).await
    }

    /// Open a stream, and send `first` right behind the request, so that the service has it one
    /// round trip sooner. The service may refuse and never read it.
    pub async fn open_with(&self, request: &Request, first: &[u8]) -> Result<Stream> {
        let (send, recv) = self.inner.open_bi().await?;
        Stream::open(send, recv, request, first).await
    }

    pub async fn accept(&self) -> Result<Stream> {
        let (send, recv) = self.inner.accept_bi().await?;
        Ok(Stream::new(send, recv))
    }
}

pub fn fingerprint(id: EndpointId) -> String {
    x_term::fmt::peer_fingerprint(blake3::hash(id.as_bytes()).to_hex().as_str())
        .expect("a BLAKE3 digest is 64 hex digits")
}

#[cfg(test)]
#[path = "endpoint_tests.rs"]
mod tests;
