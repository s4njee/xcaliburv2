//! The queue addressed by an xq client, through a local socket or a paired xsh peer.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use x_term::exit;

use crate::{connect_with, paths::Paths};

pub(crate) enum Queue {
    Local(Paths),
    Peer(String),
}

impl Queue {
    pub(crate) fn local(&self) -> bool {
        matches!(self, Self::Local(_))
    }

    pub(crate) fn connect(&self) -> Result<Connection, (String, i32)> {
        match self {
            Self::Local(paths) => connect_with(paths, || {
                std::env::current_exe()
                    .map_err(|e| (format!("the client executable: {e}"), exit::UNAVAILABLE))
            })
            .map(Connection::Local),
            Self::Peer(peer) => Peer::connect(peer)
                .map(Connection::Peer)
                .map_err(|e| (format!("xq on {peer}: {e}"), exit::UNAVAILABLE)),
        }
    }
}

pub(crate) enum Connection {
    Local(UnixStream),
    Peer(Peer),
}

impl Read for Connection {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Local(socket) => socket.read(bytes),
            Self::Peer(peer) => peer.reply.read(bytes),
        }
    }
}

impl Write for Connection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self {
            Self::Local(socket) => socket.write(bytes),
            Self::Peer(peer) => peer.input.as_mut().expect("connector stdin").write(bytes),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Local(socket) => socket.flush(),
            Self::Peer(peer) => peer.input.as_mut().expect("connector stdin").flush(),
        }
    }
}

pub(crate) struct Peer {
    child: Child,
    input: Option<ChildStdin>,
    reply: ChildStdout,
}

impl Peer {
    fn connect(host: &str) -> io::Result<Self> {
        let program = std::env::var_os("XS_XSH_BIN")
            .filter(|program| !program.is_empty())
            .unwrap_or_else(|| "xsh".into());
        let mut child = Command::new(program)
            .args(["__stdio", "--", host, "xq"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut peer = Self {
            input: child.stdin.take(),
            reply: child.stdout.take().expect("piped xsh stdout"),
            child,
        };
        let mut ready = [0];
        peer.reply.read_exact(&mut ready).map_err(|error| {
            io::Error::new(error.kind(), format!("xsh did not open the queue: {error}"))
        })?;
        if ready != [0] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid queue response from xsh",
            ));
        }
        Ok(peer)
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        drop(self.input.take());
        if matches!(self.child.try_wait(), Ok(None)) {
            // The child's PID remains reserved until it is reaped.
            unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline && matches!(self.child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
