use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use iroh::{EndpointId, endpoint::Connection};
use rustix::fs::{CWD, FlockOperation, OFlags, RenameFlags, flock, renameat_with};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;
use tokio_util::io::SyncIoBridge;

use crate::trust::private_dir;

const PARTIALS: &str = ".xsend-partials";
const STREAM_MARKER: &[u8] = b"xs inbox v1\n";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    name: Vec<u8>,
    digest: [u8; 32],
}

impl Offer {
    pub fn name(&self) -> Result<&OsStr> {
        let name = OsStr::from_bytes(&self.name);
        ensure!(valid_basename(name), "unsafe offered name");
        Ok(name)
    }
}

pub fn prepare(path: PathBuf, recursive: bool) -> Result<(PathBuf, Offer)> {
    let name = path
        .file_name()
        .filter(|name| valid_basename(name))
        .context("source needs a file or directory name")?;
    // Strip a trailing slash so xs sends the directory itself as the sole root entry.
    let source = path.parent().unwrap_or(Path::new(".")).join(name);
    let meta =
        fs::symlink_metadata(&source).with_context(|| format!("opening {}", source.display()))?;
    ensure!(!meta.is_dir() || recursive, "use -r to send a directory");
    let hash = digest(&source)?;
    Ok((
        source,
        Offer {
            name: name.as_bytes().to_vec(),
            digest: *hash.as_bytes(),
        },
    ))
}

fn valid_basename(name: &OsStr) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 255
        && !bytes.contains(&0)
        && !bytes.contains(&b'/')
        && name != "."
        && name != ".."
        && name != PARTIALS
}

fn digest(path: &Path) -> Result<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    hash.update(b"xsend tree v1\0");
    hash_entry(path, &mut hash)?;
    Ok(hash.finalize())
}

fn hash_entry(path: &Path, hash: &mut blake3::Hasher) -> Result<()> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("reading {}", path.display()))?;
    if meta.is_file() {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(path)?;
        ensure!(
            file.metadata()?.is_file(),
            "{} changed while reading",
            path.display()
        );
        let mut content = blake3::Hasher::new();
        content.update_reader(file)?;
        hash.update(b"f").update(content.finalize().as_bytes());
    } else if meta.is_dir() {
        let mut children = fs::read_dir(path)?.collect::<io::Result<Vec<_>>>()?;
        children.sort_unstable_by_key(|entry| entry.file_name());
        hash.update(b"d")
            .update(&(children.len() as u64).to_le_bytes());
        for child in children {
            let name = child.file_name();
            hash.update(&(name.len() as u64).to_le_bytes())
                .update(name.as_bytes());
            hash_entry(&child.path(), hash)?;
        }
    } else {
        bail!(
            "{} is neither a regular file nor a directory",
            path.display()
        );
    }
    Ok(())
}

pub struct Stage {
    dir: PathBuf,
    _lock: File,
    output: PathBuf,
    offer: Offer,
}

impl Stage {
    pub fn open(output: PathBuf, offer: Offer, user: EndpointId) -> Result<Self> {
        let name = offer.name()?;
        fs::create_dir_all(&output)?;
        match fs::symlink_metadata(output.join(name)) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "a received item already has that name",
                )
                .into());
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let partials = output.join(PARTIALS);
        private_dir(&partials)?;
        let key = blake3::Hasher::new()
            .update(user.as_bytes())
            .update(&offer.digest)
            .update(name.as_bytes())
            .finalize();
        let dir = partials.join(key.to_hex().as_str());
        private_dir(&dir)?;
        let lock = File::open(&dir)?;
        flock(&lock, FlockOperation::NonBlockingLockExclusive)
            .context("this item is already being received")?;
        Ok(Self {
            dir,
            _lock: lock,
            output,
            offer,
        })
    }

    pub async fn receive(self, connection: &Connection) -> Result<PathBuf> {
        let (send, mut recv) = timeout(Duration::from_secs(15), connection.accept_bi()).await??;
        let mut marker = [0; STREAM_MARKER.len()];
        timeout(Duration::from_secs(15), recv.read_exact(&mut marker)).await??;
        ensure!(marker == STREAM_MARKER, "invalid xs stream");
        let send = SyncIoBridge::new(send);
        let recv = SyncIoBridge::new(recv);
        tokio::task::spawn_blocking(move || {
            let code = xs_engine::inbox::receive(recv, send, &self.dir, self.offer.name.clone())?;
            ensure!(
                code == 0,
                "xs receive failed (exit {code}); retry to resume"
            );
            self.publish()
        })
        .await?
    }

    fn publish(self) -> Result<PathBuf> {
        let name = OsString::from_vec(self.offer.name);
        let staged = self.dir.join(&name);
        let matches = digest(&staged).is_ok_and(|hash| *hash.as_bytes() == self.offer.digest);
        if !matches {
            fs::remove_dir_all(&self.dir)
                .context("discarding data that failed BLAKE3 verification")?;
            bail!("received content failed BLAKE3 verification; retry from the beginning");
        }
        let destination = self.output.join(&name);
        let directory = File::open(&self.output)?;
        renameat_with(CWD, &staged, &directory, &name, RenameFlags::NOREPLACE)
            .map_err(io::Error::from)
            .with_context(|| format!("publishing {}", destination.display()))?;
        directory.sync_all()?;
        // A successful publish is final even if removing an empty staging folder fails.
        let _ = fs::remove_dir_all(&self.dir);
        Ok(destination)
    }
}

pub async fn send(connection: &Connection, source: PathBuf) -> Result<()> {
    let (mut send, recv) = connection.open_bi().await?;
    send.write_all(STREAM_MARKER).await?;
    let send = SyncIoBridge::new(send);
    let recv = SyncIoBridge::new(recv);
    let code =
        tokio::task::spawn_blocking(move || xs_engine::inbox::send(recv, send, &source)).await??;
    ensure!(code == 0, "xs send failed (exit {code}); retry to resume");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct Cutoff {
        stream: UnixStream,
        remaining: usize,
        written: Arc<AtomicUsize>,
    }

    impl Write for Cutoff {
        fn write(&mut self, contents: &[u8]) -> io::Result<usize> {
            if self.remaining == 0 {
                self.stream.shutdown(Shutdown::Write)?;
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let n = self
                .stream
                .write(&contents[..contents.len().min(self.remaining)])?;
            self.remaining -= n;
            self.written.fetch_add(n, Ordering::Relaxed);
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn run_xs(stage: &Stage, source: &Path, limit: usize) -> (bool, usize) {
        let (client, server) = UnixStream::pair().unwrap();
        let written = Arc::new(AtomicUsize::new(0));
        let cutoff = Cutoff {
            stream: client.try_clone().unwrap(),
            remaining: limit,
            written: written.clone(),
        };
        let success = std::thread::scope(|scope| {
            let input = server.try_clone().unwrap();
            let receive = scope.spawn(move || {
                xs_engine::inbox::receive(input, server, &stage.dir, stage.offer.name.clone())
            });
            let sent = xs_engine::inbox::send(client, cutoff, source).is_ok_and(|code| code == 0);
            let received = receive.join().unwrap().is_ok_and(|code| code == 0);
            sent && received
        });
        (success, written.load(Ordering::Relaxed))
    }

    #[test]
    fn a_broken_stream_keeps_a_private_prefix_and_resumes_with_less_data() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("sample.gz");
        let mut bytes = vec![0; 8 << 20];
        getrandom::fill(&mut bytes).unwrap();
        fs::write(&source, &bytes).unwrap();
        let (source, offer) = prepare(source, false).unwrap();
        let inbox = root.path().join("inbox");
        let peer = iroh::SecretKey::generate().public();
        let stage = Stage::open(inbox.clone(), offer.clone(), peer).unwrap();
        assert!(!run_xs(&stage, &source, 4 << 20).0);
        assert!(!inbox.join("sample.gz").exists());
        let prefix = fs::metadata(stage.dir.join("sample.gz")).unwrap().len();
        assert!(
            prefix > 1 << 20 && prefix < bytes.len() as u64,
            "prefix size {prefix}"
        );
        drop(stage);

        let stage = Stage::open(inbox.clone(), offer, peer).unwrap();
        let (success, sent) = run_xs(&stage, &source, usize::MAX);
        assert!(success);
        assert!(
            (sent as u64) < bytes.len() as u64 - prefix / 2,
            "sent {sent} after a {prefix}-byte prefix"
        );
        let path = stage.publish().unwrap();
        assert_eq!(path, inbox.join("sample.gz"));
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}
