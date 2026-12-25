//! Where xq keeps things (plan.md §5.4).
//!
//! - The ledger and the logs: `$XDG_STATE_HOME/xcalibur/xq/` (`~/.local/state/xcalibur/xq/`):
//!   `xq.db`, `logs/<id>.log`, `daemon.log`.
//! - The socket: `$XDG_RUNTIME_DIR/xcalibur/xq.sock` (where systemd's `%t` puts it), else
//!   `xq.sock` in the state folder.
//!
//! `XCAL_XQ_DIR` moves both into one folder (tests use it).

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Paths {
    pub state: PathBuf,
    pub socket: PathBuf,
}

impl Paths {
    pub fn new() -> Result<Paths, String> {
        if let Some(dir) = x_config::var("xq", "dir", &[]).filter(|d| !d.is_empty()) {
            let dir = PathBuf::from(dir);
            return Ok(Paths {
                socket: dir.join("xq.sock"),
                state: dir,
            });
        }
        let dirs = x_config::Dirs::new().ok_or("no home folder: set HOME or XCAL_XQ_DIR")?;
        let state = dirs.state("xq");
        let socket = match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
            Some(run) => PathBuf::from(run).join(x_config::SUITE).join("xq.sock"),
            None => state.join("xq.sock"),
        };
        Ok(Paths { state, socket })
    }

    /// A Unix socket's path has room for about a hundred bytes: a longer one never works, so say
    /// so at once instead of waiting for a daemon that cannot start.
    pub fn check_socket(&self) -> Result<(), String> {
        // SAFETY: an address of zeros is a valid value.
        let room = unsafe { std::mem::zeroed::<libc::sockaddr_un>() }
            .sun_path
            .len()
            - 1;
        let length = self.socket.as_os_str().len();
        if length <= room {
            return Ok(());
        }
        Err(format!(
            "the socket's path is too long ({length} bytes, and {room} fit): {}\n\
             set XCAL_XQ_DIR to a shorter folder",
            self.socket.display()
        ))
    }

    pub fn db(&self) -> PathBuf {
        self.state.join("xq.db")
    }

    pub fn logs(&self) -> PathBuf {
        self.state.join("logs")
    }

    pub fn log(&self, id: i64) -> PathBuf {
        self.logs().join(format!("{id}.log"))
    }

    /// Input that clients saved for jobs on their way into the queue.
    pub fn inputs(&self) -> PathBuf {
        self.state.join("inputs")
    }

    pub fn daemon_log(&self) -> PathBuf {
        self.state.join("daemon.log")
    }

    /// Private ssh configs for the hosts xq runs jobs on.
    pub fn ssh(&self) -> PathBuf {
        self.state.join("ssh")
    }
}
