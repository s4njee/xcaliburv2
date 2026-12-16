use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use iroh::endpoint::{RecvStream, SendStream};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

use crate::LaneCipher;

pub const XS_VERSION: u16 = 1;
pub const PROBE_VERSION: u16 = 1;
pub const PROBE_SERVICE: &str = "xsh.probe";
const HEADER_LIMIT: usize = 4096;
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub service: String,
    pub version: u16,
    pub args: Arguments,
}

#[derive(Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arguments {
    /// Number of parallel data lanes requested by xs. Zero uses its control stream.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub lanes: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fast_aes: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<QuicLane>,
    /// A configured stdio service may accept this exact argument suffix.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub argv: Vec<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuicLane {
    pub transfer: u64,
    pub slot: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaneOffer {
    pub port: u16,
    pub cipher: LaneCipher,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaneMode {
    Tcp,
    Quic,
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

impl Request {
    pub fn probe(tcp: bool, fast_aes: bool) -> Self {
        Self {
            service: PROBE_SERVICE.into(),
            version: PROBE_VERSION,
            args: Arguments {
                lanes: u8::from(tcp),
                fast_aes: tcp && fast_aes,
                ..Default::default()
            },
        }
    }

    pub fn xs() -> Self {
        Self {
            service: "xs".into(),
            version: XS_VERSION,
            args: Arguments::default(),
        }
    }

    pub fn xs_with_lanes(lanes: u8, fast_aes: bool) -> Self {
        let mut request = Self::xs();
        request.args.lanes = lanes;
        request.args.fast_aes = lanes != 0 && fast_aes;
        request
    }

    pub fn xs_quic_lane(transfer: u64, slot: u8) -> Self {
        Self {
            service: "xs.lane".into(),
            version: XS_VERSION,
            args: Arguments {
                lane: Some(QuicLane { transfer, slot }),
                ..Default::default()
            },
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
enum Response {
    Ready,
    LaneOffer(LaneOffer),
    Refused { reason: String },
}

/// A response from the authenticated peer, distinct from a lost stream.
#[derive(Debug)]
pub struct ServiceRefusal(pub String);

impl std::fmt::Display for ServiceRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "service was refused: {}", self.0)
    }
}

impl std::error::Error for ServiceRefusal {}

pub struct Stream {
    send: SendStream,
    recv: RecvStream,
    lane_offer: Option<LaneOffer>,
}

impl Stream {
    /// The QUIC stream number. It is unique within its connection.
    pub fn id(&self) -> u64 {
        self.send.id().into()
    }

    /// Send this stream's data before that of streams with a lower priority. The default is zero.
    pub fn prioritize(&self, priority: i32) {
        let _ = self.send.set_priority(priority);
    }

    pub(crate) fn new(send: SendStream, recv: RecvStream) -> Self {
        Self {
            send,
            recv,
            lane_offer: None,
        }
    }

    /// Ask for a service. `first` follows the request at once, before the answer: the service
    /// reads it only if it accepts, so it must be safe to send to a service that may refuse.
    pub(crate) async fn open(
        send: SendStream,
        recv: RecvStream,
        request: &Request,
        first: &[u8],
    ) -> Result<Self> {
        let mut stream = Self::new(send, recv);
        tokio::time::timeout(HEADER_TIMEOUT, async {
            let mut data = header(request)?;
            data.extend_from_slice(first);
            stream.write_all(&data).await?;
            match read_header::<Response>(&mut stream).await? {
                Response::Ready => Ok(()),
                Response::LaneOffer(offer) => {
                    ensure!(
                        request.args.lanes != 0 && offer.port != 0,
                        "unexpected TCP lane offer"
                    );
                    ensure!(
                        request.args.fast_aes || offer.cipher == LaneCipher::ChaCha20Poly1305,
                        "unexpected AES lane offer"
                    );
                    stream.lane_offer = Some(offer);
                    Ok(())
                }
                Response::Refused { reason } => Err(ServiceRefusal(reason).into()),
            }
        })
        .await
        .context("service handshake timed out")??;
        Ok(stream)
    }

    pub async fn request(&mut self) -> Result<Request> {
        tokio::time::timeout(HEADER_TIMEOUT, read_header(self))
            .await
            .context("service header timed out")?
    }

    pub async fn ready(&mut self) -> Result<()> {
        write_header(self, &Response::Ready).await
    }

    pub fn lane_offer(&self) -> Option<LaneOffer> {
        self.lane_offer
    }

    pub async fn offer_lanes(&mut self, offer: LaneOffer) -> Result<()> {
        write_header(self, &Response::LaneOffer(offer)).await
    }

    pub async fn choose_lanes(&mut self, mode: LaneMode) -> Result<()> {
        Ok(choose_lanes(self, mode).await?)
    }

    pub async fn lane_choice(&mut self) -> Result<LaneMode> {
        match tokio::time::timeout(HEADER_TIMEOUT, self.read_u8()).await?? {
            1 => Ok(LaneMode::Tcp),
            2 => Ok(LaneMode::Quic),
            _ => bail!("invalid TCP lane selection"),
        }
    }

    pub async fn wait_ready(&mut self) -> Result<()> {
        let response =
            tokio::time::timeout(HEADER_TIMEOUT, read_header::<Response>(self)).await??;
        match response {
            Response::Ready => Ok(()),
            Response::Refused { reason } => Err(ServiceRefusal(reason).into()),
            Response::LaneOffer(_) => bail!("unexpected second lane offer"),
        }
    }

    pub async fn refuse(mut self, reason: String) -> Result<()> {
        write_header(&mut self, &Response::Refused { reason }).await?;
        self.shutdown().await?;
        Ok(())
    }

    pub async fn confirmed(&mut self) {
        let _ = tokio::time::timeout(HEADER_TIMEOUT, self.send.stopped()).await;
    }

    /// Signal that this service failed after it was accepted.
    pub fn reset(&mut self) {
        let _ = self.send.reset(1u32.into());
    }
}

/// A header with its length, which is sent in one piece.
fn header(message: &impl Serialize) -> Result<Vec<u8>> {
    let data = serde_json::to_vec(message)?;
    ensure!(
        data.len() <= HEADER_LIMIT,
        "service header exceeds {HEADER_LIMIT} bytes"
    );
    let mut framed = Vec::with_capacity(2 + data.len());
    framed.extend_from_slice(&(data.len() as u16).to_be_bytes());
    framed.extend_from_slice(&data);
    Ok(framed)
}

async fn write_header(stream: &mut Stream, message: &impl Serialize) -> Result<()> {
    stream.write_all(&header(message)?).await?;
    Ok(())
}

async fn read_header<T: DeserializeOwned>(stream: &mut Stream) -> Result<T> {
    let len = stream.read_u16().await? as usize;
    ensure!(
        len <= HEADER_LIMIT,
        "service header exceeds {HEADER_LIMIT} bytes"
    );
    let mut data = vec![0; len];
    stream.read_exact(&mut data).await?;
    serde_json::from_slice(&data).context("invalid service header")
}

/// Answer a lane offer, on the stream that it came on.
pub async fn choose_lanes(
    stream: &mut (impl AsyncWrite + Unpin),
    mode: LaneMode,
) -> io::Result<()> {
    stream
        .write_u8(match mode {
            LaneMode::Tcp => 1,
            LaneMode::Quic => 2,
        })
        .await
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        AsyncRead::poll_read(Pin::new(&mut self.recv), cx, buffer)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.send), cx, buffer)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.send), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.send), cx)
    }
}
