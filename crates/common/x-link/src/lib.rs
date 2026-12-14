//! Pinned, hybrid-only QUIC connections and the versioned xsh stream header.

mod endpoint;
mod lane_tls;
mod lanes;
mod mdns;
mod replay;
mod wire;

pub use endpoint::provider as hybrid_provider;
pub use endpoint::{Connection, ConnectionInfo, Link, LinkOptions, fingerprint};
pub use iroh::{EndpointAddr, EndpointId, RelayUrl, SecretKey};
pub use lane_tls::LaneCipher;
pub use lanes::{
    LaneClient, LaneCredentials, LaneListener, LaneSlot, LaneStream, MAX_LANES, PendingLanes,
};
pub use replay::{LaneReceive, LaneReplayError, LaneSend};
pub use wire::{
    Arguments, LaneMode, LaneOffer, PROBE_SERVICE, PROBE_VERSION, QuicLane, Request,
    ServiceRefusal, Stream, XS_VERSION,
};
