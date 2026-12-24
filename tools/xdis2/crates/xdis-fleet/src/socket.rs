//! Same-user coordinator socket. Hold the lock for the entire lifetime of the listener.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use nix::sys::socket::getsockopt;
use nix::unistd::geteuid;

pub fn default_path() -> PathBuf {
    if let Some(path) = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        path.join("xcalibur/xdis2.sock")
    } else {
        std::env::temp_dir()
            .join(format!("xcalibur-{}", geteuid()))
            .join("xdis2.sock")
    }
}

#[cfg(target_os = "linux")]
fn peer_user(stream: &UnixStream) -> nix::Result<u32> {
    use nix::sys::socket::sockopt::PeerCredentials;
    Ok(getsockopt(stream, PeerCredentials)?.uid())
}

#[cfg(not(target_os = "linux"))]
fn peer_user(stream: &UnixStream) -> nix::Result<u32> {
    Ok(nix::unistd::getpeereid(stream)?.0.as_raw())
}

pub struct Listener {
    address: PathBuf,
    inner: UnixListener,
    identity: Option<(u64, u64)>,
    _lock: File,
}

impl Listener {
    pub fn bind(path: &Path) -> io::Result<Self> {
        // Check for inheritance before opening the lock or allocating any other descriptor.
        let activated = activated_listener()?;
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "socket needs a private parent directory",
                )
            })?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        let meta = fs::symlink_metadata(parent)?;
        if !meta.is_dir() || meta.uid() != geteuid().as_raw() || meta.mode() & 0o777 != 0o700 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} must be owned by you and have mode 0700",
                    parent.display()
                ),
            ));
        }
        let lock = lock_file(&path.with_extension("lock"))?;
        if let Some(inner) = activated {
            let meta = fs::symlink_metadata(path)?;
            if inner.local_addr()?.as_pathname() != Some(path)
                || !meta.file_type().is_socket()
                || meta.uid() != geteuid().as_raw()
                || meta.mode() & 0o777 != 0o600
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "systemd socket address or permissions differ from the fleet configuration",
                ));
            }
            inner.set_nonblocking(true)?;
            return Ok(Self {
                address: path.to_owned(),
                inner,
                identity: None,
                _lock: lock,
            });
        }
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_socket() && meta.uid() == geteuid().as_raw() => {
                match UnixStream::connect(path) {
                    Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                        fs::remove_file(path)?
                    }
                    _ => {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            "a socket is already accepting clients",
                        ));
                    }
                }
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "socket path is occupied by another file",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let inner = UnixListener::bind(path)?;
        let metadata = fs::symlink_metadata(path)?;
        let this = Self {
            address: path.to_owned(),
            inner,
            identity: Some((metadata.dev(), metadata.ino())),
            _lock: lock,
        };
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        this.inner.set_nonblocking(true)?;
        Ok(this)
    }

    pub fn accept(&self) -> io::Result<Option<UnixStream>> {
        loop {
            match self.inner.accept() {
                Ok((stream, _))
                    if peer_user(&stream).is_ok_and(|user| user == geteuid().as_raw()) =>
                {
                    stream.set_nonblocking(false)?;
                    return Ok(Some(stream));
                }
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.address)
            .is_ok_and(|meta| Some((meta.dev(), meta.ino())) == self.identity)
        {
            let _ = fs::remove_file(&self.address);
        }
    }
}

/// Exclude other coordinators and direct local runs using this ledger.
pub fn lock_ledger(database: &Path) -> io::Result<File> {
    let parent = database.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "ledger has no parent directory",
        )
    })?;
    fs::create_dir_all(parent)?;
    let mut lock = database.as_os_str().to_owned();
    lock.push(".coordinator-lock");
    lock_file(Path::new(&lock))
}

fn lock_file(path: &Path) -> io::Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    lock.try_lock().map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("{} is locked by another coordinator", path.display()),
        ),
        std::fs::TryLockError::Error(error) => error,
    })?;
    Ok(lock)
}

#[allow(unsafe_code)]
fn activated_listener() -> io::Result<Option<UnixListener>> {
    use nix::fcntl::{FcntlArg, FdFlag, fcntl};
    use nix::sys::socket::sockopt::AcceptConn;
    use std::os::fd::FromRawFd;

    let current = std::env::var("LISTEN_PID")
        .ok()
        .and_then(|pid| pid.parse::<u32>().ok());
    if current != Some(std::process::id()) {
        return Ok(None);
    }
    if std::env::var("LISTEN_FDS").as_deref() != Ok("1")
        || !fs::metadata("/proc/self/fd/3")?.file_type().is_socket()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected one inherited systemd listener on descriptor 3",
        ));
    }
    // SAFETY: systemd transferred descriptor 3 to this PID. We checked that it is open and a
    // socket before taking ownership, and no other application code claims this descriptor.
    let listener = unsafe { UnixListener::from_raw_fd(3) };
    fcntl(&listener, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
    if !getsockopt(&listener, AcceptConn)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "inherited socket is not listening",
        ));
    }
    Ok(Some(listener))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owns_the_socket_and_reclaims_it_after_an_unclean_exit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run/xdis2.sock");
        let listener = Listener::bind(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert!(matches!(Listener::bind(&path), Err(e) if e.kind() == io::ErrorKind::AddrInUse));
        let _client = UnixStream::connect(&path).unwrap();
        assert!(listener.accept().unwrap().is_some());
        drop(listener);
        assert!(!path.exists());
        drop(UnixListener::bind(&path).unwrap());
        assert!(Listener::bind(&path).is_ok());
    }
}
