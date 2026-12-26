//! Who is at the other end of a connection, and what that user may do.

use std::io;
use std::os::unix::net::UnixStream;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Right {
    /// See jobs and settings, which name files of other users.
    Read,
    /// Start and stop jobs and change settings. With hooks this is as good as
    /// being the user that the daemon runs as.
    Manage,
}

impl Right {
    #[cfg(target_os = "linux")]
    fn action(self) -> &'static str {
        match self {
            Self::Read => "dev.xxbackup.daemon.read",
            Self::Manage => "dev.xxbackup.daemon.manage",
        }
    }
}

pub struct Peer {
    pub uid: u32,
    /// Process ID and start time, which together name one process.
    #[cfg(target_os = "linux")]
    process: Option<(i32, u64)>,
}

impl Peer {
    #[cfg(target_os = "linux")]
    pub fn of(stream: &UnixStream) -> io::Result<Self> {
        let peer =
            nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::PeerCredentials)?;
        Ok(Self {
            uid: peer.uid(),
            process: start_time(peer.pid()).map(|start| (peer.pid(), start)),
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn of(stream: &UnixStream) -> io::Result<Self> {
        let (uid, _) = nix::unistd::getpeereid(stream)?;
        Ok(Self { uid: uid.as_raw() })
    }

    /// Root and the user of the daemon may do all. The daemon of the computer
    /// asks polkit about others, which can take as long as someone needs to
    /// type a password. The daemon of a user has nothing for others.
    pub fn may(&self, right: Right, system: bool) -> bool {
        self.uid == 0
            || self.uid == nix::unistd::Uid::effective().as_raw()
            || (system && self.ask_polkit(right))
    }

    #[cfg(target_os = "linux")]
    fn ask_polkit(&self, right: Right) -> bool {
        use std::process::{Command, Stdio};
        let Some((pid, start)) = self.process else {
            return false;
        };
        Command::new("pkcheck")
            .args(["--action-id", right.action(), "--allow-user-interaction"])
            .arg("--process")
            .arg(format!("{pid},{start},{}", self.uid))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    #[cfg(not(target_os = "linux"))]
    fn ask_polkit(&self, _: Right) -> bool {
        false
    }
}

/// Field 22 of `/proc/PID/stat`. The name in field 2 can have spaces and `)`.
#[cfg(target_os = "linux")]
fn start_time(pid: i32) -> Option<u64> {
    let text = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let end = text.iter().rposition(|&byte| byte == b')')?;
    let rest = str::from_utf8(&text[end + 1..]).ok()?;
    rest.split_ascii_whitespace().nth(19)?.parse().ok()
}
