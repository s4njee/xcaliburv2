//! Pinned, hybrid-only QUIC connections and the versioned xsh stream header.

mod endpoint;
mod lane_tls;
mod lanes;
mod mdns;
mod paths;
mod records;
mod replay;
mod wire;

pub use endpoint::fast_aes;
pub use endpoint::provider as hybrid_provider;
pub use endpoint::{Connection, ConnectionInfo, Dialed, Link, LinkOptions, fingerprint};
pub use iroh::{EndpointAddr, EndpointId, RelayUrl, SecretKey};
pub use lane_tls::LaneCipher;
pub use lanes::{
    LaneClient, LaneCredentials, LaneListener, LaneSlot, LaneStream, LaneTicket, MAX_LANES,
    PendingLanes,
};
pub use paths::by_link;
pub use records::{DetachedLane, LaneCount, LaneReader, LaneSocket, LaneWriter};
pub use replay::{LaneReceive, LaneReplayError, LaneSend};
pub use wire::{
    Arguments, LaneMode, LaneOffer, PROBE_SERVICE, PROBE_VERSION, QuicLane, Request,
    ServiceRefusal, Stream, XS_VERSION, choose_lanes,
};
