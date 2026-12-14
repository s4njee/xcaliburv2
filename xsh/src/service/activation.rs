use std::io;
use std::net::{TcpListener, UdpSocket};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};

use anyhow::{Context, Result, bail, ensure};

/// Called before the daemon opens its own descriptors or starts runtime threads.
pub(crate) fn inherited_listeners() -> Result<Option<(UdpSocket, TcpListener)>> {
    let pid = std::process::id().to_string();
    if std::env::var_os("LISTEN_PID").as_deref() != Some(pid.as_ref()) {
        return Ok(None);
    }
    ensure!(
        std::env::var_os("LISTEN_FDS").as_deref() == Some("2".as_ref()),
        "xshd expects exactly two systemd sockets"
    );

    let mut udp = None;
    let mut tcp = None;
    for fd in [3, 4] {
        let kind = socket_option(fd, libc::SO_TYPE).context("inspect systemd socket type")?;
        let protocol = socket_option(fd, libc::SO_PROTOCOL).context("inspect systemd protocol")?;
        // SAFETY: fcntl checks that the descriptor is open and takes an integer flag.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error()).context("mark systemd socket close-on-exec");
        }
        // SAFETY: systemd transfers ownership of these descriptors to xshd at exec.
        // No other Rust object has taken their ownership before this entry point.
        let socket = unsafe { OwnedFd::from_raw_fd(fd) };
        match (kind, protocol) {
            (libc::SOCK_DGRAM, libc::IPPROTO_UDP) if udp.is_none() => {
                let socket = UdpSocket::from(socket);
                ensure!(
                    socket
                        .peer_addr()
                        .is_err_and(|error| error.kind() == io::ErrorKind::NotConnected),
                    "systemd UDP socket must be unconnected"
                );
                socket.set_nonblocking(true)?;
                udp = Some(socket);
            }
            (libc::SOCK_STREAM, libc::IPPROTO_TCP) if tcp.is_none() => {
                ensure!(
                    socket_option(fd, libc::SO_ACCEPTCONN)? == 1,
                    "systemd TCP socket must be listening"
                );
                let socket = TcpListener::from(socket);
                socket.set_nonblocking(true)?;
                tcp = Some(socket);
            }
            _ => bail!("xshd expects one UDP socket and one listening TCP socket"),
        }
    }
    Ok(udp.zip(tcp))
}

fn socket_option(fd: RawFd, option: libc::c_int) -> io::Result<libc::c_int> {
    let mut value: libc::c_int = 0;
    let mut len = size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: value and len point to writable storage for this integer socket option.
    if unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            option,
            (&mut value as *mut libc::c_int).cast(),
            &mut len,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(value)
}
