//! Linux socket diagnostics and procfs ownership. A socket's inode joins the two snapshots.

#![cfg(target_os = "linux")]

mod diag;
mod process;

pub use diag::{
    InetSocket, SocketId, TcpCounters, Transport, UnixSocket, inet_sockets, unix_sockets,
};
pub use process::{
    Descriptor, Mapping, Process, ProcessFiles, ProcessId, ProcessSnapshot, SocketOwners,
    process_files, socket_owners,
};
