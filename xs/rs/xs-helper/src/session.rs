//! Reaching another computer by its ID, and letting in only those that are known, for programs with
//! a protocol of their own.
//!
//! A protocol names itself in the TLS handshake (its ALPN), so two of them on one endpoint are never
//! mistaken for each other. Both ends know the other's ID once a connection is there, as it is the
//! public key that the handshake proved.
//!
//! ```no_run
//! # async fn example(server: iroh::EndpointId) -> anyhow::Result<()> {
//! use xs_helper::session::{dial, secret_key, Allow, Listener};
//! const ALPN: &[u8] = b"example/1";
//!
//! // On one computer:
//! let key = secret_key("example.key".as_ref())?;
//! let endpoint = xs_helper::endpoint_builder(key, vec![ALPN.to_vec()], false).bind().await?;
//! let listener = Listener::new(endpoint, Allow::Only(["<the other's ID>".parse()?].into()));
//! while let Some(arrival) = listener.next().await {
//!     tokio::spawn(async move {
//!         match arrival.admit().await {
//!             Ok(connection) => drop(connection.accept_bi().await),
//!             Err(refused) => eprintln!("{refused}"),
//!         }
//!     });
//! }
//!
//! // On the other:
//! let key = secret_key("other.key".as_ref())?;
//! let endpoint = xs_helper::endpoint_builder(key, vec![], false).bind().await?;
//! let connection = dial(&endpoint, server, &[ALPN.to_vec()]).await?;
//! let (send, receive) = connection.open_bi().await?;
//! # Ok(()) }
//! ```

use std::collections::HashSet;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use iroh::endpoint::{ConnectOptions, Connection, Incoming};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey};

/// What a refused peer finds as the reason its connection was closed.
pub const NOT_ALLOWED: u32 = 1;

/// The key in `path`: made once and kept there, readable by its owner only, so that this computer's
/// ID stays the same from run to run.
pub fn secret_key(path: &Path) -> anyhow::Result<SecretKey> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let bytes: [u8; 32] = bytes.try_into().map_err(|_| anyhow::anyhow!("{} is not a 32-byte key", path.display()))?;
            return Ok(SecretKey::from_bytes(&bytes));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(anyhow::anyhow!("reading {}: {error}", path.display())),
    }
    let key = SecretKey::generate();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| anyhow::anyhow!("creating {}: {error}", path.display()))?;
    file.write_all(&key.to_bytes())?;
    Ok(key)
}

/// Connect to the computer with this ID, or at this address if more of it is known, offering
/// `alpns` in order of preference. [`Connection::alpn`] says which one the other end took.
pub async fn dial(endpoint: &Endpoint, peer: impl Into<EndpointAddr>, alpns: &[Vec<u8>]) -> anyhow::Result<Connection> {
    let Some((first, rest)) = alpns.split_first() else { anyhow::bail!("no protocol to offer") };
    let options = ConnectOptions::new().with_additional_alpns(rest.to_vec());
    Ok(endpoint.connect_with_opts(peer, first, options).await?.await?)
}

/// Who may connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Allow {
    /// These, and nobody when there are none.
    Only(HashSet<EndpointId>),
    /// Everybody who knows this computer's ID.
    Anyone,
}

impl Allow {
    pub fn permits(&self, peer: EndpointId) -> bool {
        match self {
            Allow::Only(known) => known.contains(&peer),
            Allow::Anyone => true,
        }
    }
}

/// An endpoint that lets in only whom its [`Allow`] permits.
#[derive(Debug)]
pub struct Listener {
    endpoint: Endpoint,
    allow: std::sync::Arc<Allow>,
}

impl Listener {
    pub fn new(endpoint: Endpoint, allow: Allow) -> Listener {
        Listener { endpoint, allow: allow.into() }
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// The next one to knock, or `None` once the endpoint is closed. Hand it to a task of its own for
    /// [`Arrival::admit`], so that a peer that is slow to shake hands keeps no other waiting.
    pub async fn next(&self) -> Option<Arrival> {
        Some(Arrival { incoming: self.endpoint.accept().await?, allow: self.allow.clone() })
    }
}

/// Somebody at the door, not known yet.
pub struct Arrival {
    incoming: Incoming,
    allow: std::sync::Arc<Allow>,
}

impl Arrival {
    /// Shake hands, and close the connection of a peer that is not permitted before any of its
    /// streams is looked at.
    pub async fn admit(self) -> Result<Connection, Refused> {
        let connection = self.incoming.await.map_err(|error| Refused::Handshake(error.into()))?;
        let peer = connection.remote_id();
        if !self.allow.permits(peer) {
            connection.close(NOT_ALLOWED.into(), b"not allowed");
            return Err(Refused::NotAllowed(peer));
        }
        Ok(connection)
    }
}

/// Why nobody was let in.
#[derive(Debug)]
pub enum Refused {
    /// The peer proved this ID, which is not on the list.
    NotAllowed(EndpointId),
    /// The connection never got as far as an ID.
    Handshake(anyhow::Error),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::NotAllowed(peer) => write!(f, "refused {peer}: not allowed"),
            Refused::Handshake(error) => write!(f, "incoming connection failed: {error:#}"),
        }
    }
}

impl std::error::Error for Refused {}
