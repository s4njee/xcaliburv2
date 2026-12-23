//! Login shells and remote commands (backlog SH).
//!
//! Three processes take part. The client (`xsh HOST`) owns the local terminal. The daemon
//! authenticates the peer, checks its `login` grant and then only carries bytes. A holder process,
//! one per session, owns the far terminal and the shell in it, so a session outlives both the
//! connection and the daemon. A command that carries a lot moves to a TCP lane, which the daemon
//! gives to the holder.

pub(crate) mod args;
pub(crate) mod client;
mod handover;
pub(crate) mod holder;
pub(crate) mod proto;
pub(crate) mod server;
mod stdio;
mod terminal;
mod terminfo;
