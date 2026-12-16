use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::shared::{self, Ask, Pool};

const DEADLINE: Duration = Duration::from_secs(3);
/// The answer to [`OPEN`], at once, while the peer may still have to be found.
const ACCEPTED: u8 = 4;
const MAX_RESPONSE: usize = 16 << 20;
const MAX_ERROR: usize = 8192;
const MAX_CONFIG_PATH: usize = 4096;

#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum Command {
    Reload = 1,
    Status = 2,
    Peers = 3,
}

/// Asks for a stream to a peer, over a connection that the daemon keeps.
const OPEN: u8 = 4;

pub(crate) struct Request {
    pub command: Command,
    pub reply: oneshot::Sender<Result<Vec<u8>>>,
}

pub(crate) struct Control {
    listener: UnixListener,
    path: PathBuf,
    _lock: File,
}

impl Control {
    pub fn bind(path: &Path) -> Result<Self> {
        let directory = path.parent().context("invalid xsh control socket path")?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
        let metadata = fs::symlink_metadata(directory)?;
        ensure!(
            metadata.is_dir() && metadata.uid() == uid() && metadata.mode() & 0o022 == 0,
            "{directory:?} must be owned by this user and writable only by its owner"
        );
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(lock_path)?;
        let metadata = lock.metadata()?;
        ensure!(
            metadata.is_file() && metadata.uid() == uid() && metadata.mode() & 0o077 == 0,
            "invalid xsh control lock for {path:?}"
        );
        lock.try_lock()
            .with_context(|| format!("lock xsh control socket at {path:?}"))?;
        match fs::symlink_metadata(path) {
            Ok(metadata) => {
                ensure!(
                    metadata.file_type().is_socket() && metadata.uid() == uid(),
                    "refusing to replace {path:?}"
                );
                fs::remove_file(path)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let control = Self {
            listener: UnixListener::bind(path).with_context(|| format!("listen on {path:?}"))?,
            path: path.to_owned(),
            _lock: lock,
        };
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(control)
    }

    pub async fn serve(
        &self,
        config: &Path,
        requests: mpsc::Sender<Request>,
        pool: Arc<Pool>,
    ) -> Result<()> {
        // These end with the daemon, and with them the streams that they carry.
        let mut clients = JoinSet::new();
        loop {
            let stream = tokio::select! {
                accepted = self.listener.accept() => accepted?.0,
                Some(_) = clients.join_next(), if !clients.is_empty() => continue,
            };
            let (config, requests, pool) = (config.to_owned(), requests.clone(), pool.clone());
            clients.spawn(async move {
                let mut stream = stream;
                // Bound the time that an incomplete local request is waited for.
                if let Ok(Ok(Some(ask))) =
                    timeout(DEADLINE, reply(&mut stream, &config, &requests)).await
                {
                    let _ = pool.serve(stream, ask).await;
                }
            });
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

async fn reply(
    stream: &mut UnixStream,
    config: &Path,
    requests: &mpsc::Sender<Request>,
) -> Result<Option<Ask>> {
    authorize(stream)?;
    let command = match stream.read_u8().await? {
        1 => Some(Command::Reload),
        2 => Some(Command::Status),
        3 => Some(Command::Peers),
        OPEN => None,
        _ => bail!("unknown xsh control request"),
    };
    let length = usize::from(stream.read_u16().await?);
    ensure!(
        length <= MAX_CONFIG_PATH,
        "xsh configuration path is too long"
    );
    let mut requested = vec![0; length];
    stream.read_exact(&mut requested).await?;
    let known = requested == config.as_os_str().as_bytes();
    let Some(command) = command else {
        ensure!(known, "this client has another configuration");
        let ask = shared::receive(stream).await?;
        stream.write_u8(ACCEPTED).await?;
        return Ok(Some(ask));
    };
    let result = if known {
        let (sender, receiver) = oneshot::channel();
        requests
            .send(Request {
                command,
                reply: sender,
            })
            .await
            .context("daemon stopped")?;
        receiver.await?
    } else {
        Err(anyhow::anyhow!(
            "this xshd uses configuration at {config:?}"
        ))
    };
    let (status, message) = match result {
        Ok(message) if message.len() <= MAX_RESPONSE => (0, message),
        Ok(_) => (1, b"xshd control response is too large".to_vec()),
        Err(error) => {
            let mut message = format!("{error:#}").into_bytes();
            message.truncate(MAX_ERROR);
            (1, message)
        }
    };
    stream.write_u8(status).await?;
    stream.write_all(&message).await?;
    Ok(None)
}

/// Ask the local daemon for a stream. Without one that understands this, there is none.
pub(crate) async fn open(
    path: &Path,
    config: &Path,
    ask: &Ask,
    first: &[u8],
) -> Option<UnixStream> {
    let config = config.as_os_str().as_bytes();
    let length = u16::try_from(config.len()).ok()?;
    let asked = async {
        let mut stream = UnixStream::connect(path).await?;
        authorize(&stream)?;
        let mut request = vec![OPEN];
        request.extend_from_slice(&length.to_be_bytes());
        request.extend_from_slice(config);
        shared::append(&mut request, ask)?;
        request.extend_from_slice(first);
        stream.write_all(&request).await?;
        ensure!(stream.read_u8().await? == ACCEPTED, "not accepted");
        Ok(stream)
    };
    timeout(DEADLINE, asked).await.ok()?.ok()
}

pub(crate) async fn reload(path: &Path, config: &Path) -> Result<()> {
    let response = query(path, config, Command::Reload).await?;
    println!("{}", String::from_utf8_lossy(&response));
    Ok(())
}

pub(crate) async fn query(path: &Path, config: &Path, command: Command) -> Result<Vec<u8>> {
    let config = config.as_os_str().as_bytes();
    ensure!(
        config.len() <= MAX_CONFIG_PATH,
        "xsh configuration path is too long"
    );
    timeout(DEADLINE, async {
        let mut stream = UnixStream::connect(path)
            .await
            .with_context(|| format!("connect to the local xshd at {path:?}"))?;
        authorize(&stream)?;
        stream.write_u8(command as u8).await?;
        stream.write_u16(config.len() as u16).await?;
        stream.write_all(config).await?;
        let status = stream
            .read_u8()
            .await
            .context("read response from local xshd")?;
        let mut response = Vec::new();
        stream
            .take(MAX_RESPONSE as u64 + 1)
            .read_to_end(&mut response)
            .await?;
        ensure!(
            response.len() <= MAX_RESPONSE,
            "xshd control response is too large"
        );
        if status != 0 {
            bail!("{}", String::from_utf8_lossy(&response));
        }
        Ok(response)
    })
    .await
    .context("local xshd did not answer the control request")?
}

fn authorize(stream: &UnixStream) -> Result<()> {
    ensure!(
        stream.peer_cred()?.uid() == uid(),
        "xsh control requires the daemon owner's uid"
    );
    Ok(())
}

fn uid() -> u32 {
    // SAFETY: geteuid has no arguments or side effects.
    unsafe { libc::geteuid() }
}
