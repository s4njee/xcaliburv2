//! The first TLS application record binds a TCP lane to one authorized QUIC service stream.

use std::collections::{HashMap, hash_map::Entry};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, oneshot};
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};
use zeroize::{Zeroize, Zeroizing};

use crate::lane_tls::{self, Trust};
use crate::records::LaneSocket;
use crate::{EndpointId, LaneCipher, LaneOffer, SecretKey};

pub const MAX_LANES: usize = 16;
const SELECTOR_LEN: usize = 16;
const PROOF_LEN: usize = 32;
const PREFACE_LEN: usize = SELECTOR_LEN + 1 + PROOF_LEN;
const PROOF_LABEL: &[u8] = b"EXPORTER-xcalibur-xsh-tcp-proof-v1";
const ACK: u8 = 1;
const DIAL_LIMIT: Duration = Duration::from_secs(3);
const ACCEPT_LIMIT: Duration = Duration::from_secs(5);

/// How much it encrypts before it writes.
const WRITE_BUFFER: usize = 256 << 10;

pub type LaneStream = TlsStream<LaneSocket>;

pub struct LaneCredentials {
    pub(crate) selector: [u8; SELECTOR_LEN],
    pub(crate) secret: Zeroizing<[u8; PROOF_LEN]>,
}

impl LaneCredentials {
    fn context(&self, slot: u8) -> Zeroizing<[u8; 1 + PROOF_LEN]> {
        let mut context = Zeroizing::new([0; 1 + PROOF_LEN]);
        context[0] = slot;
        context[1..].copy_from_slice(self.secret.as_ref());
        context
    }
}

/// What another process of the same user needs to open a lane for a stream that this one holds.
/// It holds a secret, so it may only travel over a private socket.
#[derive(Serialize, Deserialize)]
pub struct LaneTicket {
    pub port: u16,
    pub cipher: LaneCipher,
    selector: [u8; SELECTOR_LEN],
    secret: [u8; PROOF_LEN],
}

impl LaneTicket {
    pub(crate) fn new(offer: LaneOffer, credentials: &LaneCredentials) -> Self {
        Self {
            port: offer.port,
            cipher: offer.cipher,
            selector: credentials.selector,
            secret: *credentials.secret,
        }
    }

    pub fn credentials(&self) -> LaneCredentials {
        LaneCredentials {
            selector: self.selector,
            secret: Zeroizing::new(self.secret),
        }
    }
}

impl Drop for LaneTicket {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

pub struct LaneClient {
    tls: TlsConnector,
    peer: EndpointId,
    cipher: LaneCipher,
    detachable: bool,
}

impl LaneClient {
    pub fn new(key: &SecretKey, peer: EndpointId, cipher: LaneCipher) -> Result<Self> {
        Ok(Self {
            tls: TlsConnector::from(lane_tls::client(key, peer, cipher)?),
            peer,
            cipher,
            detachable: false,
        })
    }

    /// Open lanes that [`DetachedLane`](crate::DetachedLane) can take from rustls.
    pub fn detachable(mut self) -> Self {
        self.detachable = true;
        self
    }

    pub async fn open(
        &self,
        address: SocketAddr,
        credentials: &LaneCredentials,
        slot: u8,
    ) -> Result<LaneStream> {
        ensure!(usize::from(slot) < MAX_LANES, "invalid xsh lane slot");
        tokio::time::timeout(DIAL_LIMIT, self.open_inner(address, credentials, slot))
            .await
            .context("TCP lane timed out")?
    }

    async fn open_inner(
        &self,
        address: SocketAddr,
        credentials: &LaneCredentials,
        slot: u8,
    ) -> Result<LaneStream> {
        let tcp = TcpStream::connect(address).await?;
        tcp.set_nodelay(true)?;
        let server_name = rustls::pki_types::ServerName::IpAddress(address.ip().into());
        let socket = if self.detachable {
            LaneSocket::followed(tcp)
        } else {
            LaneSocket::dialed(tcp)
        };
        let mut tls = self
            .tls
            .connect(server_name, socket)
            .await
            .context("authenticate TCP lane")?;
        let state = tls.get_ref().1;
        ensure!(
            lane_tls::identity(state)? == self.peer,
            "TCP lane peer did not match the pin"
        );
        ensure!(self.cipher.negotiated(state), "unexpected TCP lane cipher");
        let mut frame = Zeroizing::new([0; PREFACE_LEN]);
        frame[..SELECTOR_LEN].copy_from_slice(&credentials.selector);
        frame[SELECTOR_LEN] = slot;
        state.export_keying_material(
            &mut frame[SELECTOR_LEN + 1..],
            PROOF_LABEL,
            Some(credentials.context(slot).as_ref()),
        )?;
        tls.write_all(frame.as_ref()).await?;
        tls.flush().await?;
        ensure!(tls.read_u8().await? == ACK, "TCP lane was refused");
        tls.get_mut().1.set_buffer_limit(Some(WRITE_BUFFER));
        Ok(tls.into())
    }
}

type Registry = Arc<Mutex<HashMap<[u8; SELECTOR_LEN], Arc<Offer>>>>;

struct Offer {
    peer: EndpointId,
    cipher: LaneCipher,
    credentials: LaneCredentials,
    slots: Mutex<Vec<Option<oneshot::Sender<LaneStream>>>>,
}

struct Registration {
    registry: Registry,
    offer: Arc<Offer>,
}

pub struct PendingLanes {
    registration: Arc<Registration>,
    incoming: Vec<Option<oneshot::Receiver<LaneStream>>>,
}

impl PendingLanes {
    pub fn cipher(&self) -> LaneCipher {
        self.registration.offer.cipher
    }

    /// Take an authenticated slot while keeping the other slots registered.
    /// A timed-out or cancelled wait leaves the slot available for a later wait.
    pub async fn receive(&mut self, slot: u8) -> Result<LaneStream> {
        let entry = self
            .incoming
            .get_mut(usize::from(slot))
            .context("invalid TCP lane slot")?;
        receive(entry).await
    }

    /// Hand responsibility for this slot to one lane worker. Its offer stays
    /// registered until the transfer and all of its workers have let go.
    pub fn take_slot(&mut self, slot: u8) -> Result<LaneSlot> {
        let incoming = self
            .incoming
            .get_mut(usize::from(slot))
            .context("invalid TCP lane slot")?
            .take()
            .context("TCP lane slot has already been taken")?;
        Ok(LaneSlot {
            registration: self.registration.clone(),
            slot,
            incoming: Some(incoming),
        })
    }

    /// Finish a fixed-lane offer, returning its remaining sockets in slot order.
    pub async fn collect(mut self) -> Result<Vec<LaneStream>> {
        let mut streams = Vec::with_capacity(self.incoming.len());
        tokio::time::timeout(ACCEPT_LIMIT, async {
            for lane in self.incoming.drain(..).flatten() {
                streams.push(lane.await.context("TCP lane was cancelled")?);
            }
            Ok(streams)
        })
        .await
        .context("TCP lanes did not arrive")?
    }
}

pub struct LaneSlot {
    registration: Arc<Registration>,
    slot: u8,
    incoming: Option<oneshot::Receiver<LaneStream>>,
}

impl LaneSlot {
    pub async fn receive(&mut self) -> Result<LaneStream> {
        receive(&mut self.incoming).await
    }

    /// Allow one replacement after the service has stopped using its old socket.
    /// The new socket needs a fresh TLS exporter proof for this slot and control stream.
    pub fn allow_replacement(&mut self) -> Result<()> {
        ensure!(self.incoming.is_none(), "the TCP lane has not been taken");
        let mut slots = self.registration.offer.slots.lock().unwrap();
        let slot = &mut slots[usize::from(self.slot)];
        ensure!(slot.is_none(), "the TCP lane already has an offer");
        let (send, receive) = oneshot::channel();
        *slot = Some(send);
        self.incoming = Some(receive);
        Ok(())
    }
}

async fn receive(entry: &mut Option<oneshot::Receiver<LaneStream>>) -> Result<LaneStream> {
    let incoming = entry
        .as_mut()
        .context("TCP lane slot has already been taken")?;
    let lane = tokio::time::timeout(ACCEPT_LIMIT, incoming)
        .await
        .context("TCP lane did not arrive")?;
    *entry = None;
    lane.context("TCP lane was cancelled")
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.registry
            .lock()
            .unwrap()
            .remove(&self.offer.credentials.selector);
    }
}

pub struct LaneListener {
    tcp: TcpListener,
    tls: TlsAcceptor,
    trust: Trust,
    fast_aes: bool,
    registry: Registry,
}

impl LaneListener {
    pub async fn bind(
        address: SocketAddr,
        key: &SecretKey,
        fast_aes: bool,
        trust: impl Fn(EndpointId) -> bool + Send + Sync + 'static,
    ) -> Result<Self> {
        let tcp = TcpListener::bind(address)
            .await
            .with_context(|| format!("bind TCP lanes on {address}"))?;
        Self::from_listener(tcp, key, fast_aes, trust)
    }

    pub fn from_listener(
        tcp: TcpListener,
        key: &SecretKey,
        fast_aes: bool,
        trust: impl Fn(EndpointId) -> bool + Send + Sync + 'static,
    ) -> Result<Self> {
        let trust: Trust = Arc::new(trust);
        let tls = TlsAcceptor::from(lane_tls::server(key, fast_aes, trust.clone())?);
        Ok(Self {
            tcp,
            tls,
            trust,
            fast_aes,
            registry: Registry::default(),
        })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.tcp.local_addr()
    }

    pub fn register(
        &self,
        peer: EndpointId,
        credentials: LaneCredentials,
        count: usize,
        peer_fast_aes: bool,
    ) -> Result<PendingLanes> {
        ensure!((1..=MAX_LANES).contains(&count), "invalid xsh lane count");
        ensure!((self.trust)(peer), "TCP lane peer is not allowed");
        let selector = credentials.selector;
        let cipher = if self.fast_aes && peer_fast_aes {
            LaneCipher::Aes256Gcm
        } else {
            LaneCipher::ChaCha20Poly1305
        };
        let (senders, incoming) = (0..count)
            .map(|_| {
                let (send, receive) = oneshot::channel();
                (Some(send), Some(receive))
            })
            .unzip();
        let mut registry = self.registry.lock().unwrap();
        let Entry::Vacant(slot) = registry.entry(selector) else {
            anyhow::bail!("TCP lanes are already registered")
        };
        let offer = Arc::new(Offer {
            peer,
            cipher,
            credentials,
            slots: Mutex::new(senders),
        });
        slot.insert(offer.clone());
        Ok(PendingLanes {
            registration: Arc::new(Registration {
                registry: self.registry.clone(),
                offer,
            }),
            incoming,
        })
    }

    pub async fn serve(self: Arc<Self>) -> std::io::Result<()> {
        let handshakes = Arc::new(Semaphore::new(128));
        loop {
            let (socket, _) = self.tcp.accept().await?;
            let Ok(permit) = handshakes.clone().try_acquire_owned() else {
                continue;
            };
            let listener = self.clone();
            tokio::spawn(async move {
                let _permit = permit;
                // A failed TLS handshake or proof is an ordinary refusal. In particular the
                // listener does not log tokens or parse application records on that socket.
                let _ = tokio::time::timeout(ACCEPT_LIMIT, listener.authenticate(socket)).await;
            });
        }
    }

    async fn authenticate(&self, socket: TcpStream) -> Result<()> {
        socket.set_nodelay(true)?;
        let mut tls = self.tls.accept(LaneSocket::followed(socket)).await?;
        let peer = lane_tls::identity(tls.get_ref().1)?;
        ensure!((self.trust)(peer), "TCP lane peer is not allowed");
        let mut frame = Zeroizing::new([0; PREFACE_LEN]);
        tls.read_exact(frame.as_mut()).await?;
        let selector: [u8; SELECTOR_LEN] = frame[..SELECTOR_LEN].try_into().unwrap();
        let offer = self
            .registry
            .lock()
            .unwrap()
            .get(&selector)
            .cloned()
            .context("no live TCP lane offer")?;
        ensure!(offer.peer == peer, "TCP lane peer did not match the offer");
        ensure!(
            offer.cipher.negotiated(tls.get_ref().1),
            "TCP lane cipher did not match the offer"
        );

        let slot = frame[SELECTOR_LEN];
        let context = offer.credentials.context(slot);
        let mut proof = Zeroizing::new([0; PROOF_LEN]);
        tls.get_ref().1.export_keying_material(
            proof.as_mut(),
            PROOF_LABEL,
            Some(context.as_ref()),
        )?;
        aws_lc_rs::constant_time::verify_slices_are_equal(
            proof.as_ref(),
            &frame[SELECTOR_LEN + 1..],
        )
        .context("TCP lane proof did not match")?;
        ensure!((self.trust)(peer), "TCP lane peer is not allowed");
        let delivery = offer
            .slots
            .lock()
            .unwrap()
            .get_mut(usize::from(slot))
            .and_then(Option::take)
            .context("TCP lane slot is unavailable")?;
        tls.write_u8(ACK).await?;
        tls.flush().await?;
        tls.get_mut().1.set_buffer_limit(Some(WRITE_BUFFER));
        delivery
            .send(tls.into())
            .map_err(|_| anyhow::anyhow!("TCP lane offer was cancelled"))?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "lanes_tests.rs"]
mod tests;
