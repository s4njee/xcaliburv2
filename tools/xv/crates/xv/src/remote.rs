//! Transports Streetlight's control and media UDP over an authenticated iroh connection.
//! Streetlight still handles its own pairing, grants, and stream encryption inside the tunnel.

use std::collections::HashMap;
use std::io::{ErrorKind, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use iroh::endpoint::{BindOpts, Connection, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey};
use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::Semaphore;

const ALPN: &[u8] = b"xv/udp/1";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const DIRECT_WAIT: Duration = Duration::from_millis(1500);
const LOOPBACK: Ipv4Addr = Ipv4Addr::LOCALHOST;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub relay: Option<RelayUrl>,
    pub port: Option<u16>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PeerConfig {
    pub endpoint: EndpointId,
    pub relay: Option<RelayUrl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<SocketAddr>,
}

fn runtime() -> Result<Runtime> {
    Ok(Builder::new_multi_thread()
        .thread_name("xv-remote")
        .worker_threads(2)
        .enable_all()
        .build()?)
}

async fn endpoint(
    key: SecretKey,
    relay: Option<&RelayUrl>,
    port: Option<u16>,
    listen: bool,
) -> Result<Endpoint> {
    // Minimal supplies a TLS provider without public relays or endpoint discovery.
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .ca_tls_config(iroh::tls::CaTlsConfig::system())
        .relay_mode(match relay {
            Some(url) => RelayMode::custom([url.clone()]),
            None => RelayMode::Disabled,
        });
    if listen {
        builder = builder.alpns(vec![ALPN.to_vec()]);
    }
    if let Some(port) = port {
        builder = builder
            .bind_addr((Ipv4Addr::UNSPECIFIED, port))?
            .bind_addr_with_opts(
                (std::net::Ipv6Addr::UNSPECIFIED, port),
                BindOpts::default().set_is_required(false),
            )?;
    }
    Ok(builder.bind().await?)
}

fn key(dir: &Path) -> Result<SecretKey> {
    let path = dir.join("remote.key");
    let load = || -> Result<SecretKey> {
        let bytes = std::fs::read(&path)?;
        let bytes = <[u8; 32]>::try_from(bytes.as_slice())
            .ok()
            .context("invalid remote key")?;
        Ok(SecretKey::from_bytes(&bytes))
    };
    match load() {
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == ErrorKind::NotFound) =>
        {
            let key = SecretKey::generate();
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            file.write_all(&key.to_bytes())?;
            file.as_file().sync_all()?;
            match file.persist_noclobber(&path) {
                Ok(_) => Ok(key),
                Err(error) if error.error.kind() == ErrorKind::AlreadyExists => load(),
                Err(error) => Err(error.into()),
            }
        }
        result => result,
    }
}

pub(crate) struct Server {
    endpoint: Endpoint,
    rt: Runtime,
}

/// Maps the host-facing loopback socket back to its authenticated iroh path.
#[derive(Default)]
pub(crate) struct ForwardedPeers(Mutex<HashMap<SocketAddr, Connection>>);

impl ForwardedPeers {
    fn track(&self, socket: SocketAddr, connection: Connection) -> ForwardedPeer<'_> {
        let id = connection.stable_id();
        self.0.lock().unwrap().insert(socket, connection);
        ForwardedPeer {
            peers: self,
            socket,
            id,
        }
    }

    /// The peer's plain address, and its iroh connection if it came through one.
    fn find(&self, control_peer: SocketAddr) -> (SocketAddr, Option<Connection>) {
        let socket = match control_peer {
            SocketAddr::V6(peer) => peer
                .ip()
                .to_ipv4_mapped()
                .map_or(control_peer, |ip| SocketAddr::from((ip, peer.port()))),
            SocketAddr::V4(_) => control_peer,
        };
        let forwarded = self.0.lock().unwrap().get(&socket).cloned();
        (socket, forwarded)
    }

    /// Where a viewer really is, in words.
    pub fn describe(&self, control_peer: SocketAddr) -> String {
        match self.find(control_peer) {
            (socket, None) => socket.ip().to_string(),
            (_, Some(connection)) => match selected_direct(&connection) {
                Some(address) => format!("{} (iroh)", address.ip()),
                None => "an iroh relay".into(),
            },
        }
    }

    pub fn off_lan(&self, control_peer: SocketAddr) -> bool {
        let (socket, forwarded) = self.find(control_peer);
        match forwarded {
            Some(connection) => !selected_direct(&connection).is_some_and(crate::iface::on_lan),
            None => !crate::iface::on_lan(socket),
        }
    }
}

struct ForwardedPeer<'a> {
    peers: &'a ForwardedPeers,
    socket: SocketAddr,
    id: usize,
}

impl Drop for ForwardedPeer<'_> {
    fn drop(&mut self) {
        let mut peers = self.peers.0.lock().unwrap();
        if peers
            .get(&self.socket)
            .is_some_and(|connection| connection.stable_id() == self.id)
        {
            peers.remove(&self.socket);
        }
    }
}

fn selected_direct(connection: &Connection) -> Option<SocketAddr> {
    connection
        .paths()
        .iter()
        .find_map(|path| match path.remote_addr() {
            iroh::TransportAddr::Ip(address) if path.is_selected() => Some(*address),
            _ => None,
        })
}

impl Server {
    pub fn start(
        config: &ServerConfig,
        dir: &Path,
        ports: [u16; 2],
        forwarded: Arc<ForwardedPeers>,
    ) -> Result<Self> {
        let rt = runtime()?;
        let endpoint = rt.block_on(endpoint(
            key(dir)?,
            config.relay.as_ref(),
            config.port,
            true,
        ))?;
        rt.spawn({
            let endpoint = endpoint.clone();
            async move {
                let slots = Arc::new(Semaphore::new(32));
                while let Some(incoming) = endpoint.accept().await {
                    let Ok(permit) = slots.clone().try_acquire_owned() else {
                        incoming.refuse();
                        continue;
                    };
                    let forwarded = forwarded.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let result = async {
                            let conn = incoming.await?;
                            let sockets = [
                                UdpSocket::bind((LOOPBACK, 0)).await?,
                                UdpSocket::bind((LOOPBACK, 0)).await?,
                            ];
                            let peers = ports.map(|port| SocketAddr::from((LOOPBACK, port)));
                            for (socket, peer) in sockets.iter().zip(peers) {
                                socket.connect(peer).await?;
                            }
                            let _peer = forwarded.track(sockets[0].local_addr()?, conn.clone());
                            forward(conn, sockets, peers.map(Some)).await
                        }
                        .await;
                        if let Err(error) = result {
                            tracing::debug!(%error, "remote tunnel ended");
                        }
                    });
                }
            }
        });
        Ok(Self { endpoint, rt })
    }

    pub fn id(&self) -> EndpointId {
        self.endpoint.id()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.rt.block_on(self.endpoint.close());
    }
}

pub(crate) struct Tunnel {
    endpoint: Endpoint,
    connection: Connection,
    rt: Runtime,
    pub ports: [SocketAddr; 2],
}

impl Tunnel {
    pub fn connect(config: &PeerConfig, viewer_dir: &Path) -> Result<Self> {
        Self::connect_with(config, key(viewer_dir)?, CONNECT_TIMEOUT)
    }

    /// Wake can hold an active helper tunnel while probing the target through the same relay.
    /// Separate transport keys prevent either connection from displacing the other at the relay.
    /// The Streetlight device identity is still loaded from the same viewer directory.
    pub fn connect_for_wake(config: &PeerConfig, timeout: Duration) -> Result<Self> {
        Self::connect_with(config, SecretKey::generate(), timeout)
    }

    fn connect_with(config: &PeerConfig, key: SecretKey, timeout: Duration) -> Result<Self> {
        ensure!(
            config.relay.is_some() || !config.addresses.is_empty(),
            "remote access needs a relay or a direct endpoint address"
        );
        let rt = runtime()?;
        let endpoint = rt.block_on(endpoint(key, config.relay.as_ref(), None, false))?;
        let connection = rt.block_on(async {
            let mut addr = EndpointAddr::new(config.endpoint);
            for &address in &config.addresses {
                addr = addr.with_ip_addr(address);
            }
            if let Some(relay) = &config.relay {
                addr = addr.with_relay_url(relay.clone());
            }
            let connection = tokio::time::timeout(timeout, endpoint.connect(addr, ALPN))
                .await
                .context("remote endpoint did not answer")??;
            // A relay can introduce the peers before iroh has finished checking direct paths.
            let _ = tokio::time::timeout(DIRECT_WAIT.min(timeout), async {
                while !connection
                    .paths()
                    .iter()
                    .any(|path| path.is_selected() && path.is_ip())
                {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await;
            let sockets = [
                UdpSocket::bind((LOOPBACK, 0)).await?,
                UdpSocket::bind((LOOPBACK, 0)).await?,
            ];
            anyhow::Ok((connection, sockets))
        });
        let (connection, sockets) = match connection {
            Ok(connection) => connection,
            Err(error) => {
                rt.block_on(endpoint.close());
                return Err(error);
            }
        };
        let ports = [sockets[0].local_addr()?, sockets[1].local_addr()?];
        rt.spawn({
            let connection = connection.clone();
            async move {
                if let Err(error) = forward(connection.clone(), sockets, [None; 2]).await {
                    tracing::debug!(%error, "remote tunnel ended");
                    connection.close(0u32.into(), b"xv tunnel closed");
                }
            }
        });
        Ok(Self {
            endpoint,
            connection,
            rt,
            ports,
        })
    }

    pub fn path(&self) -> String {
        self.connection
            .paths()
            .iter()
            .find(|path| path.is_selected())
            .map_or_else(
                || "iroh path pending".to_string(),
                |path| match path.remote_addr() {
                    iroh::TransportAddr::Ip(addr) => format!("iroh direct {addr}"),
                    iroh::TransportAddr::Relay(url) => {
                        format!("iroh relay {}", url.origin().ascii_serialization())
                    }
                    other => format!("iroh {other:?}"),
                },
            )
    }

    pub fn closed(&self) -> bool {
        self.connection.close_reason().is_some()
    }

    pub fn direct_address(&self) -> Option<SocketAddr> {
        selected_direct(&self.connection)
    }

    pub fn client(
        &self,
        options: xv_viewer::core::ConnectOptions,
        expected: Option<&str>,
    ) -> Result<(xv_viewer::core::Client, xv_viewer::core::Welcome)> {
        xv_viewer::core::Client::connect_forwarded(options, expected, self.ports[0], self.ports[1])
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.rt.block_on(self.endpoint.close());
    }
}

// Keep every outer datagram below QUIC's minimum usable path MTU. The inner
// socket still sees a complete UDP packet, with loss and no retransmission.
const CHUNK: usize = 1024;
const HEADER: usize = 8;
const MAX_PACKET: usize = 4096;
const PENDING: usize = 64;

pub(crate) fn fit_media_datagram(request: &mut xv_viewer::core::StreamRequest) {
    use streetlight_proto::media::{HEADER_LEN, TAG_LEN};
    request.max_shard_bytes = request
        .max_shard_bytes
        .min((CHUNK - HEADER_LEN - TAG_LEN) as u16);
}

async fn forward(
    connection: Connection,
    sockets: [UdpSocket; 2],
    mut peers: [Option<SocketAddr>; 2],
) -> Result<()> {
    let upstream = peers;
    let mut sequence = 0u32;
    let mut assembler = Assembler::default();
    let mut control = [0; MAX_PACKET + 1];
    let mut media = [0; MAX_PACKET + 1];
    loop {
        let (channel, packet, sender) = tokio::select! {
            received = receive(&sockets[0], upstream[0], &mut control) => {
                let (n, sender) = received?;
                (0, &control[..n], sender)
            }
            received = receive(&sockets[1], upstream[1], &mut media) => {
                let (n, sender) = received?;
                (1, &media[..n], sender)
            }
            datagram = connection.read_datagram() => {
                if let Some((channel, packet)) = assembler.receive(&datagram?)
                    && let Some(peer) = peers[channel]
                {
                    if upstream[channel].is_some() {
                        sockets[channel].send(&packet).await?;
                    } else {
                        sockets[channel].send_to(&packet, peer).await?;
                    }
                }
                continue;
            }
        };
        if packet.is_empty() || packet.len() > MAX_PACKET {
            continue;
        }
        peers[channel] = Some(sender);
        sequence = sequence.wrapping_add(1);
        for (index, chunk) in packet.chunks(CHUNK).enumerate() {
            let mut wire = Vec::with_capacity(HEADER + chunk.len());
            wire.extend_from_slice(&sequence.to_le_bytes());
            wire.extend_from_slice(&(packet.len() as u16).to_le_bytes());
            wire.extend_from_slice(&[channel as u8, index as u8]);
            wire.extend_from_slice(chunk);
            connection.send_datagram(wire.into())?;
        }
    }
}

async fn receive(
    socket: &UdpSocket,
    upstream: Option<SocketAddr>,
    buf: &mut [u8],
) -> std::io::Result<(usize, SocketAddr)> {
    match upstream {
        Some(peer) => Ok((socket.recv(buf).await?, peer)),
        None => socket.recv_from(buf).await,
    }
}

struct Partial {
    sequence: u32,
    channel: usize,
    seen: u8,
    bytes: Vec<u8>,
}

struct Assembler([Option<Partial>; PENDING]);

impl Default for Assembler {
    fn default() -> Self {
        Self(std::array::from_fn(|_| None))
    }
}

impl Assembler {
    fn receive(&mut self, wire: &[u8]) -> Option<(usize, Vec<u8>)> {
        let (header, data) = wire.split_at_checked(HEADER)?;
        let sequence = u32::from_le_bytes(header[..4].try_into().unwrap());
        let length = usize::from(u16::from_le_bytes([header[4], header[5]]));
        let (channel, index) = (usize::from(header[6]), usize::from(header[7]));
        let parts = length.div_ceil(CHUNK);
        if channel >= 2
            || length > MAX_PACKET
            || index >= parts
            || data.len() != (length - index * CHUNK).min(CHUNK)
        {
            return None;
        }
        if parts == 1 {
            return Some((channel, data.to_vec()));
        }
        let slot = &mut self.0[sequence as usize % PENDING];
        if slot
            .as_ref()
            .is_none_or(|packet| packet.sequence != sequence)
        {
            *slot = Some(Partial {
                sequence,
                channel,
                seen: 0,
                bytes: vec![0; length],
            });
        }
        let packet = slot.as_mut().unwrap();
        if packet.channel != channel || packet.bytes.len() != length {
            return None;
        }
        let offset = index * CHUNK;
        packet.bytes[offset..offset + data.len()].copy_from_slice(data);
        packet.seen |= 1 << index;
        if packet.seen == (1 << parts) - 1 {
            return slot.take().map(|packet| (channel, packet.bytes));
        }
        None
    }
}
