use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use iroh::{
    EndpointId,
    endpoint::{Connection, RecvStream, SendStream},
};
use ring::hmac;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use streetlight_proto::pair::{PairKey, PairSide};
use tokio::io::AsyncReadExt;
use tokio::time::timeout;

use crate::route::{self, Route};
use crate::transfer::{self, Offer, Stage};
use crate::trust::{Pin, Proof, Side, Trust, channel_binding};
use crate::{Refused, clipboard};

pub const STEP: Duration = Duration::from_secs(15);
const MAX_CONTROL: usize = 8192;

#[derive(Serialize, Deserialize)]
enum Hello {
    Paired,
    Pair { message: Vec<u8>, name: String },
    Guest { mac: Vec<u8> },
}

#[derive(Serialize, Deserialize)]
struct Challenge {
    message: Vec<u8>,
    mac: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
enum Operation {
    File(Offer),
    Clipboard { mime: String, size: usize },
}

#[derive(Serialize, Deserialize)]
struct Failure {
    message: String,
    refused: bool,
}

impl Failure {
    fn from_error(error: &anyhow::Error) -> Self {
        Self {
            refused: error.downcast_ref::<Refused>().is_some(),
            message: format!("{error:#}").chars().take(1024).collect(),
        }
    }

    fn into_error(self) -> anyhow::Error {
        if self.refused {
            Refused(self.message).into()
        } else {
            anyhow!(self.message)
        }
    }
}

type Reply<T> = std::result::Result<T, Failure>;

struct Control {
    send: SendStream,
    recv: RecvStream,
}

impl Control {
    async fn read<T: DeserializeOwned>(&mut self) -> Result<T> {
        let length = timeout(STEP, self.recv.read_u32())
            .await
            .context("waiting for peer")??;
        self.read_body(length).await
    }

    async fn read_body<T: DeserializeOwned>(&mut self, length: u32) -> Result<T> {
        let len = length as usize;
        ensure!(len <= MAX_CONTROL, "oversize control message");
        let mut bytes = vec![0; len];
        timeout(STEP, self.recv.read_exact(&mut bytes)).await??;
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn write<T: Serialize>(&mut self, value: &T) -> Result<()> {
        let bytes = serde_json::to_vec(value)?;
        ensure!(bytes.len() <= MAX_CONTROL, "oversize control message");
        timeout(STEP, async {
            self.send
                .write_all(&(bytes.len() as u32).to_be_bytes())
                .await?;
            self.send.write_all(&bytes).await?;
            Ok(())
        })
        .await
        .context("writing to peer")?
    }

    async fn reply<T: Serialize>(&mut self, result: Result<T>) -> Result<()> {
        let wire: Reply<T> = result.map_err(|err| Failure::from_error(&err));
        self.write(&wire).await
    }

    async fn answer<T: DeserializeOwned>(&mut self) -> Result<T> {
        let reply: Reply<T> = self.read().await?;
        reply.map_err(Failure::into_error)
    }

    async fn publication(&mut self) -> Result<()> {
        // Hashing a large tree can take time. QUIC still detects a disconnected peer.
        let length = self.recv.read_u32().await?;
        let reply: Reply<()> = self.read_body(length).await?;
        reply.map_err(Failure::into_error)
    }

    async fn reject(&mut self, error: anyhow::Error) -> anyhow::Error {
        let _ = self
            .write(&Reply::<()>::Err(Failure::from_error(&error)))
            .await;
        error
    }

    async fn authorize(&mut self, result: Result<()>) -> Result<()> {
        match result {
            Ok(()) => self.reply(Ok(())).await,
            Err(error) => Err(self.reject(error).await),
        }
    }

    async fn close(mut self) {
        if self.send.finish().is_ok() {
            let _ = timeout(Duration::from_secs(2), self.send.stopped()).await;
        }
    }
}

pub enum Destination {
    Named { name: String, route: Route },
    Guest { secret: [u8; 24] },
}

pub enum Payload {
    File { source: PathBuf, offer: Offer },
    Clipboard { mime: String, bytes: Vec<u8> },
}

pub async fn send(
    connection: &Connection,
    destination: Destination,
    payload: Payload,
    trust: &Trust,
) -> Result<()> {
    let (send, recv) = connection.open_bi().await?;
    let mut control = Control { send, recv };
    match destination {
        Destination::Named { name, route } => {
            ensure!(
                route.pin.is_some() || route.xv_fingerprint.is_some(),
                "{name:?} is unpaired; run xrecv --pair there and xsend --pair {name} here"
            );
            control.write(&Hello::Paired).await?;
            let host_proof: Option<Proof> = control.answer().await?;
            if let Some(fingerprint) = &route.xv_fingerprint {
                let verified = host_proof
                    .context("receiver did not prove its xv identity")?
                    .verify(connection, Side::Receiver)?;
                ensure!(
                    verified == *fingerprint,
                    "xv identity for {name:?} has changed"
                );
            }
            let proof = trust.proof(connection, Side::Sender)?;
            control.write(&proof).await?;
            control.answer::<()>().await?;
            if route.pin.is_none() {
                trust.save_sender_pin(
                    &name,
                    &Pin {
                        id: connection.remote_id(),
                        xv: route.xv_fingerprint,
                    },
                )?;
            }
        }
        Destination::Guest { secret } => {
            let key = guest_key(&secret);
            let proof = channel_binding(connection, b"guest")?;
            control
                .write(&Hello::Guest {
                    mac: hmac::sign(&key, &proof).as_ref().to_vec(),
                })
                .await?;
            control.answer::<()>().await?;
        }
    }
    match payload {
        Payload::File { source, offer } => {
            control.write(&Operation::File(offer)).await?;
            control.answer::<()>().await?;
            let result = transfer::send(connection, source).await;
            if result.is_ok() {
                control
                    .publication()
                    .await
                    .context("receiver did not confirm publication")?;
            } else if let Ok(Err(remote)) = timeout(STEP, control.publication()).await {
                return Err(remote);
            }
            result?;
        }
        Payload::Clipboard { mime, bytes } => {
            control
                .write(&Operation::Clipboard {
                    mime,
                    size: bytes.len(),
                })
                .await?;
            control.answer::<()>().await?;
            timeout(STEP, control.send.write_all(&bytes)).await??;
            control.answer::<()>().await?;
        }
    }
    control.close().await;
    Ok(())
}

pub async fn pair(
    connection: &Connection,
    local: EndpointId,
    name: String,
    destination: &str,
    pin: &str,
    trust: &Trust,
) -> Result<()> {
    let (send, recv) = connection.open_bi().await?;
    let mut control = Control { send, recv };
    let (exchange, message) = PairSide::client(pin);
    control.write(&Hello::Pair { message, name }).await?;
    let reply: Challenge = control.answer().await?;
    let key = exchange
        .finish(&reply.message)
        .context("invalid receiver pairing message")?;
    let peer = connection.remote_id();
    let (client_role, host_role) = pairing_roles(connection)?;
    ensure!(
        key.verify(&host_role, local.as_bytes(), peer.as_bytes(), &reply.mac),
        "pairing PIN did not match"
    );
    control
        .write(&key.mac(&client_role, local.as_bytes(), peer.as_bytes()))
        .await?;
    control.answer::<()>().await?;
    trust.save_sender_pin(destination, &Pin { id: peer, xv: None })?;
    control.close().await;
    Ok(())
}

fn pairing_roles(connection: &Connection) -> Result<([u8; 32], [u8; 32])> {
    Ok((
        channel_binding(connection, b"PIN sender")?,
        channel_binding(connection, b"PIN receiver")?,
    ))
}

fn guest_key(secret: &[u8; 24]) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, secret)
}

pub enum Access {
    Paired {
        clipboard: bool,
    },
    Pair {
        pin: String,
        attempted: bool,
    },
    Guest {
        secret: [u8; 24],
        claim: Option<(EndpointId, Offer)>,
    },
}

pub enum Outcome {
    Paired,
    File(PathBuf),
    Clipboard,
}

pub async fn receive(
    connection: &Connection,
    local: EndpointId,
    access: &mut Access,
    output: PathBuf,
    trust: &Trust,
) -> Result<Outcome> {
    let (send, recv) = timeout(STEP, connection.accept_bi()).await??;
    let mut control = Control { send, recv };
    let result = receive_request(connection, local, &mut control, access, output, trust).await;
    control.close().await;
    result
}

async fn receive_request(
    connection: &Connection,
    local: EndpointId,
    control: &mut Control,
    access: &mut Access,
    output: PathBuf,
    trust: &Trust,
) -> Result<Outcome> {
    let peer = connection.remote_id();
    let hello = control.read().await?;
    match (hello, &mut *access) {
        (Hello::Paired, Access::Paired { .. }) => {
            // A rejected sender never gets permission to offer file or clipboard data.
            control
                .reply(trust.proof(connection, Side::Receiver))
                .await?;
            let proof: Option<Proof> = control.read().await?;
            let authorization = (|| {
                let fingerprint = proof
                    .as_ref()
                    .map(|proof| proof.verify(connection, Side::Sender))
                    .transpose()?;
                ensure!(
                    trust.receiver_knows(peer, fingerprint.as_deref())?,
                    "sender is unpaired"
                );
                Ok(())
            })();
            control.authorize(authorization).await?;
        }
        (Hello::Pair { message, name }, Access::Pair { pin, attempted }) => {
            *attempted = true;
            let result =
                receive_pairing(connection, local, control, trust, pin, message, name).await;
            control.authorize(result).await?;
            return Ok(Outcome::Paired);
        }
        (Hello::Guest { mac }, Access::Guest { secret, claim }) => {
            let result = (|| {
                hmac::verify(
                    &guest_key(secret),
                    &channel_binding(connection, b"guest")?,
                    &mac,
                )
                .map_err(|_| anyhow!("incorrect receive code"))?;
                ensure!(
                    claim.as_ref().is_none_or(|(id, _)| *id == peer),
                    "receive code is already in use"
                );
                Ok(())
            })();
            control.authorize(result).await?;
        }
        _ => {
            return Err(control
                .reject(anyhow!(
                    "this receiver is waiting for a different kind of request"
                ))
                .await);
        }
    }
    match control.read().await? {
        Operation::File(offer) => {
            let stage = (|| {
                if let Access::Guest {
                    claim: Some((_, previous)),
                    ..
                } = access
                {
                    ensure!(
                        *previous == offer,
                        "receive code is reserved for the interrupted transfer"
                    );
                }
                Stage::open(output, offer.clone(), peer).map_err(|error| {
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists)
                    {
                        Refused(format!("{error:#}")).into()
                    } else {
                        error
                    }
                })
            })();
            let stage = match stage {
                Ok(stage) => stage,
                Err(error) => return Err(control.reject(error).await),
            };
            if let Access::Guest { claim, .. } = access {
                *claim = Some((peer, offer));
            }
            control.reply(Ok(())).await?;
            match stage.receive(connection).await {
                Ok(path) => {
                    // The file has already been published if the sender disconnected during the ACK.
                    let _ = control.reply(Ok(())).await;
                    Ok(Outcome::File(path))
                }
                Err(error) => Err(control.reject(error).await),
            }
        }
        Operation::Clipboard { mime, size } => {
            let allowed = (|| {
                ensure!(
                    matches!(access, Access::Paired { clipboard: true }),
                    "clipboard reception is disabled"
                );
                ensure!(size <= clipboard::LIMIT, "clipboard is larger than 16 MiB");
                clipboard::validate(&mime, &[])
            })();
            control.authorize(allowed).await?;
            let mut bytes = vec![0; size];
            timeout(STEP, control.recv.read_exact(&mut bytes)).await??;
            let result = tokio::task::spawn_blocking(move || clipboard::write(mime, bytes)).await?;
            control.authorize(result).await?;
            Ok(Outcome::Clipboard)
        }
    }
}

async fn receive_pairing(
    connection: &Connection,
    local: EndpointId,
    control: &mut Control,
    trust: &Trust,
    pin: &str,
    message: Vec<u8>,
    name: String,
) -> Result<()> {
    let (exchange, response) = PairSide::host(pin);
    let peer = connection.remote_id();
    let (client_role, host_role) = pairing_roles(connection)?;
    let key: PairKey = exchange
        .finish(&message)
        .context("invalid sender pairing message")?;
    route::valid_name(&name)?;
    control
        .reply(Ok(Challenge {
            message: response,
            mac: key.mac(&host_role, peer.as_bytes(), local.as_bytes()),
        }))
        .await?;
    let mac: Vec<u8> = control.read().await?;
    ensure!(
        key.verify(&client_role, peer.as_bytes(), local.as_bytes(), &mac),
        "pairing PIN did not match"
    );
    trust.save_receiver_pin(peer, &name)
}
