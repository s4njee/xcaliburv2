//! How the daemon gives a client's lane to the holder of its session, which then serves the client
//! without a process between.
//!
//! The daemon has authorized the lane and keeps the connection to the holder open beside it. The
//! holder drops the lane when that connection ends, so a daemon that stops, or a peer that loses
//! its grant, ends the lane as before.

use std::io::{self, IoSlice, IoSliceMut};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

use anyhow::{Context, Result, ensure};
use nix::sys::socket::{ControlMessage, ControlMessageOwned, MsgFlags, recvmsg, sendmsg};
use tokio::io::{AsyncWriteExt, Interest};
use tokio::net::{TcpStream, UnixStream};
use x_link::{DetachedLane, LaneReader, LaneStream, LaneWriter};
use zeroize::Zeroizing;

use super::proto::{self, Attach, Frame};

/// Give the lane away, and attach its client.
pub(crate) async fn give(
    session: &mut UnixStream,
    attach: &Attach,
    lane: LaneStream,
) -> Result<()> {
    let attach = serde_json::to_vec(attach)?;
    let length = (attach.len() as u32).to_be_bytes();
    let (tcp, state) = DetachedLane::new(lane).await?;
    let frame = Zeroizing::new(proto::frame(
        proto::LANE,
        &[&length, &attach, &state.to_bytes()],
    )?);
    let (first, rest) = frame.split_at(1);
    let sent = session
        .async_io(Interest::WRITABLE, || {
            Ok(sendmsg::<()>(
                session.as_raw_fd(),
                &[IoSlice::new(first)],
                &[ControlMessage::ScmRights(&[tcp.as_raw_fd()])],
                MsgFlags::empty(),
                None,
            )?)
        })
        .await?;
    ensure!(sent == 1, "the session holder went away");
    session.write_all(rest).await?;
    Ok(())
}

/// The first frame of a connection, and the socket that came with it.
pub(crate) async fn first(session: &mut UnixStream) -> Result<(Frame, Option<OwnedFd>)> {
    let (kind, socket) = session
        .async_io(Interest::READABLE, || receive(session))
        .await?;
    let kind = kind.context("the daemon closed the connection")?;
    Ok((proto::rest(kind, session).await?, socket))
}

fn receive(session: &UnixStream) -> io::Result<(Option<u8>, Option<OwnedFd>)> {
    #[cfg(target_os = "linux")]
    let flags = MsgFlags::MSG_CMSG_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let flags = MsgFlags::empty();
    let mut byte = [0];
    let mut room = nix::cmsg_space!([RawFd; 1]);
    let mut parts = [IoSliceMut::new(&mut byte)];
    let message = recvmsg::<()>(session.as_raw_fd(), &mut parts, Some(&mut room), flags)?;
    let count = message.bytes;
    let mut socket = None;
    for item in message.cmsgs()? {
        if let ControlMessageOwned::ScmRights(descriptors) = item {
            for descriptor in descriptors {
                // SAFETY: the kernel made this descriptor for this message, and nothing else has it.
                socket = Some(unsafe { OwnedFd::from_raw_fd(descriptor) });
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    if let Some(socket) = &socket {
        use nix::fcntl::{FcntlArg, FdFlag, fcntl};
        fcntl(socket, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
    }
    Ok(((count == 1).then_some(byte[0]), socket))
}

/// What [`give`] sent.
pub(crate) fn take(
    frame: Frame,
    socket: Option<OwnedFd>,
) -> Result<(Attach, LaneReader, LaneWriter)> {
    let body = Zeroizing::new(frame.body);
    let (length, rest) = body.split_first_chunk().context("short shell frame")?;
    let (attach, state) = rest
        .split_at_checked(u32::from_be_bytes(*length) as usize)
        .context("short shell frame")?;
    let attach = serde_json::from_slice(attach).context("invalid shell message")?;
    let socket = std::net::TcpStream::from(socket.context("the lane has no socket")?);
    let (reader, writer) = DetachedLane::from_bytes(state)?.resume(TcpStream::from_std(socket)?)?;
    Ok((attach, reader, writer))
}
