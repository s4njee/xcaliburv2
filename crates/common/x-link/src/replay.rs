//! A unidirectional byte stream over successive authenticated lane sockets.
//! A receipt covers a complete record already handed to the local consumer.
//! Keep the unconfirmed suffix in the sender and the receipt in the receiver.

use std::collections::VecDeque;
use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const RECORD_BYTES: usize = 64 << 10;
const REPLAY_BYTES: u64 = 8 << 20;
// Also bounds very small records, for inputs that arrive a few bytes at a time.
const REPLAY_RECORDS: usize = 1024;
const HEADER_BYTES: usize = 12;
const RECEIPT_BYTES: usize = 9;

#[derive(Debug)]
pub enum LaneReplayError {
    Socket(io::Error),
    Local(io::Error),
    Protocol(&'static str),
}

impl std::fmt::Display for LaneReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Socket(error) => write!(f, "lane socket: {error}"),
            Self::Local(error) => write!(f, "local data pipe: {error}"),
            Self::Protocol(error) => f.write_str(error),
        }
    }
}

impl std::error::Error for LaneReplayError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Socket(error) | Self::Local(error) => Some(error),
            Self::Protocol(_) => None,
        }
    }
}

type Result<T> = std::result::Result<T, LaneReplayError>;

#[derive(Clone, Copy)]
struct Receipt {
    delivered: u64,
    finished: bool,
}

impl Receipt {
    fn decode(data: [u8; RECEIPT_BYTES]) -> Result<Self> {
        let finished = match data[8] {
            0 => false,
            1 => true,
            _ => return Err(LaneReplayError::Protocol("invalid lane receipt")),
        };
        Ok(Self {
            delivered: u64::from_be_bytes(data[..8].try_into().unwrap()),
            finished,
        })
    }

    async fn write(self, socket: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
        let mut data = [0; RECEIPT_BYTES];
        data[..8].copy_from_slice(&self.delivered.to_be_bytes());
        data[8] = u8::from(self.finished);
        socket
            .write_all(&data)
            .await
            .map_err(LaneReplayError::Socket)?;
        socket.flush().await.map_err(LaneReplayError::Socket)
    }
}

fn header(offset: u64, len: u32) -> [u8; HEADER_BYTES] {
    let mut bytes = [0; HEADER_BYTES];
    bytes[..8].copy_from_slice(&offset.to_be_bytes());
    bytes[8..].copy_from_slice(&len.to_be_bytes());
    bytes
}

struct Record {
    end: u64,
    wire: Vec<u8>,
}

/// Sender state for one lane. Keep the same input open when replacing its socket.
#[derive(Default)]
pub struct LaneSend {
    records: VecDeque<Record>,
    queued_end: u64,
    emitted_end: u64,
    delivered: u64,
    input_closed: bool,
    fin_emitted: bool,
}

impl LaneSend {
    fn confirm(&mut self, receipt: Receipt, emitted_end: u64, fin_emitted: bool) -> Result<usize> {
        if receipt.delivered < self.delivered || receipt.delivered > emitted_end {
            return Err(LaneReplayError::Protocol(
                "lane receipt is outside the replay window",
            ));
        }
        if receipt.finished && (!fin_emitted || receipt.delivered != self.queued_end) {
            return Err(LaneReplayError::Protocol(
                "premature lane completion receipt",
            ));
        }
        if receipt.delivered == self.delivered {
            return Ok(0);
        }
        let Some(index) = self
            .records
            .iter()
            .position(|record| record.end == receipt.delivered)
        else {
            return Err(LaneReplayError::Protocol(
                "lane receipt does not end at a record boundary",
            ));
        };
        let count = index + 1;
        self.records.drain(..count);
        self.delivered = receipt.delivered;
        Ok(count)
    }

    /// Send until the receiver confirms EOF or the socket fails. On a socket
    /// error, pass a fresh authenticated socket and the same input to resume.
    /// An interrupted call can only be resumed on a fresh socket.
    pub async fn send(
        &mut self,
        socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
        source: &mut (impl AsyncRead + Unpin),
    ) -> Result<()> {
        let mut receipt = [0; RECEIPT_BYTES];
        socket
            .read_exact(&mut receipt)
            .await
            .map_err(LaneReplayError::Socket)?;
        let first = Receipt::decode(receipt)?;
        self.confirm(first, self.emitted_end, self.fin_emitted)?;
        if first.finished {
            return Ok(());
        }

        let (mut incoming, mut outgoing) = tokio::io::split(socket);
        let mut ack_bytes = 0;
        let mut sent = 0;
        let mut sent_end = self.delivered;
        let mut sent_fin = false;
        let mut written = 0;
        let mut scratch = vec![0; RECORD_BYTES];
        loop {
            let fin = header(self.queued_end, 0);
            let pending = self.records.get(sent);
            let frame = if let Some(record) = pending {
                &record.wire[..]
            } else if self.input_closed && !sent_fin {
                &fin[..]
            } else {
                &[]
            };
            let room = (REPLAY_BYTES - (self.queued_end - self.delivered)).min(RECORD_BYTES as u64)
                as usize;
            tokio::select! {
                biased;
                result = incoming.read(&mut receipt[ack_bytes..]) => {
                    let n = result.map_err(LaneReplayError::Socket)?;
                    if n == 0 {
                        return Err(socket_closed());
                    }
                    ack_bytes += n;
                    if ack_bytes == receipt.len() {
                        ack_bytes = 0;
                        let ack = Receipt::decode(receipt)?;
                        let count = self.confirm(ack, sent_end, sent_fin)?;
                        sent -= count;
                        if ack.finished {
                            return Ok(());
                        }
                    }
                }
                result = outgoing.write(&frame[written.min(frame.len())..]), if !frame.is_empty() => {
                    let n = result.map_err(LaneReplayError::Socket)?;
                    if n == 0 {
                        return Err(LaneReplayError::Socket(io::ErrorKind::WriteZero.into()));
                    }
                    written += n;
                    if written == frame.len() {
                        written = 0;
                        if let Some(record) = pending {
                            sent += 1;
                            sent_end = record.end;
                            self.emitted_end = self.emitted_end.max(sent_end);
                        } else {
                            sent_fin = true;
                            self.fin_emitted = true;
                        }
                        outgoing.flush().await.map_err(LaneReplayError::Socket)?;
                    }
                }
                result = source.read(&mut scratch[..room]), if !self.input_closed && room != 0 && self.records.len() < REPLAY_RECORDS => {
                    let n = result.map_err(LaneReplayError::Local)?;
                    if n == 0 {
                        self.input_closed = true;
                    } else {
                        let mut wire = Vec::with_capacity(HEADER_BYTES + n);
                        wire.extend_from_slice(&header(self.queued_end, n as u32));
                        wire.extend_from_slice(&scratch[..n]);
                        self.queued_end = advance(self.queued_end, n)?;
                        self.records.push_back(Record { end: self.queued_end, wire });
                    }
                }
            }
        }
    }
}

struct PendingOutput {
    bytes: Vec<u8>,
    written: usize,
}

/// Receiver state for one lane. Keep the same output open until it has seen EOF.
#[derive(Default)]
pub struct LaneReceive {
    delivered: u64,
    pending: Option<PendingOutput>,
    scratch: Vec<u8>,
    finished: bool,
}

impl LaneReceive {
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    async fn drain(&mut self, output: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
        if let Some(pending) = &mut self.pending {
            while pending.written < pending.bytes.len() {
                let n = output
                    .write(&pending.bytes[pending.written..])
                    .await
                    .map_err(LaneReplayError::Local)?;
                if n == 0 {
                    return Err(LaneReplayError::Local(io::ErrorKind::WriteZero.into()));
                }
                pending.written += n;
            }
            self.delivered = advance(self.delivered, pending.written)?;
            self.scratch = std::mem::take(&mut pending.bytes);
            self.pending = None;
        }
        Ok(())
    }

    fn receipt(&self) -> Receipt {
        Receipt {
            delivered: self.delivered,
            finished: self.finished,
        }
    }

    /// Receive until EOF, or retry a socket error with the same output. An
    /// interrupted call can only be resumed on a fresh socket. A staged record
    /// whose pipe write began is finished before sending the new receipt.
    pub async fn receive(
        &mut self,
        socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
        output: &mut (impl AsyncWrite + Unpin),
    ) -> Result<()> {
        self.drain(output).await?;
        self.receipt().write(socket).await?;
        while !self.finished {
            let mut header = [0; HEADER_BYTES];
            socket
                .read_exact(&mut header)
                .await
                .map_err(LaneReplayError::Socket)?;
            let offset = u64::from_be_bytes(header[..8].try_into().unwrap());
            let len = u32::from_be_bytes(header[8..].try_into().unwrap()) as usize;
            if offset != self.delivered || len > RECORD_BYTES {
                return Err(LaneReplayError::Protocol(
                    "invalid lane record position or length",
                ));
            }
            if len == 0 {
                output.shutdown().await.map_err(LaneReplayError::Local)?;
                self.finished = true;
            } else {
                let mut bytes = std::mem::take(&mut self.scratch);
                bytes.resize(len, 0);
                socket
                    .read_exact(&mut bytes)
                    .await
                    .map_err(LaneReplayError::Socket)?;
                self.pending = Some(PendingOutput { bytes, written: 0 });
                self.drain(output).await?;
            }
            self.receipt().write(socket).await?;
        }
        Ok(())
    }
}

fn advance(offset: u64, bytes: usize) -> Result<u64> {
    offset
        .checked_add(bytes as u64)
        .ok_or(LaneReplayError::Protocol("lane record position overflow"))
}

fn socket_closed() -> LaneReplayError {
    LaneReplayError::Socket(io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "lane socket closed before completion",
    ))
}

#[cfg(test)]
#[path = "replay_tests.rs"]
mod tests;
