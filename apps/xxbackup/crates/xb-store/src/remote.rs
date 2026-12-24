//! Object storage over the network, through OpenDAL.

use crate::{Backend, Capabilities, Object, ObjectStat, Store, key};
use opendal::layers::{RetryEvent, RetryLayer, TimeoutLayer};
use opendal::{Buffer, Operator, services};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use tokio::runtime::Runtime;
use url::Url;

/// Upload size. S3 allows 10,000 of these in one object.
const CHUNK: usize = 8 << 20;
/// Chunks of one object that are sent at the same time. Several objects are
/// usually sent at once as well.
const CONCURRENT: usize = 2;
/// Reads start small and grow while they continue where the last one ended.
const MIN_READ: u64 = 256 << 10;
const MAX_READ: u64 = 8 << 20;
/// Smaller objects are read at once. The format reads them twice, first to
/// verify them.
const WHOLE: u64 = 4 << 20;
const RETRIES: usize = 8;
/// For one chunk, so it must suffice on a slow line.
const CHUNK_TIMEOUT: Duration = Duration::from_secs(300);

/// Write-once objects in S3 or storage that is compatible with it.
pub struct RemoteStore {
    /// Without the retry layer.
    operator: Operator,
    retry: RetryLayer,
    runtime: Arc<Runtime>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.into())
}

fn failed(error: opendal::Error) -> io::Error {
    use opendal::ErrorKind as Kind;
    let kind = match error.kind() {
        Kind::NotFound => ErrorKind::NotFound,
        Kind::PermissionDenied => ErrorKind::PermissionDenied,
        Kind::ConditionNotMatch | Kind::AlreadyExists => ErrorKind::AlreadyExists,
        Kind::ConfigInvalid => ErrorKind::InvalidInput,
        Kind::Unsupported => ErrorKind::Unsupported,
        Kind::RangeNotSatisfied => ErrorKind::UnexpectedEof,
        _ => ErrorKind::Other,
    };
    io::Error::new(kind, error)
}

/// The S3 settings in `s3://BUCKET/PREFIX?endpoint=URL&region=NAME&style=path`.
fn s3(address: &str) -> io::Result<services::S3> {
    let url = Url::parse(address).map_err(|error| invalid(format!("{address}: {error}")))?;
    // They would end up in shell histories, logs and process lists.
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid(
            "a repository address must not hold credentials; use AWS_ACCESS_KEY_ID and \
             AWS_SECRET_ACCESS_KEY, or a profile",
        ));
    }
    let bucket = url
        .host_str()
        .filter(|bucket| !bucket.is_empty())
        .ok_or_else(|| invalid("the address names no bucket: s3://BUCKET/PREFIX"))?;
    if url.port().is_some() || url.fragment().is_some() {
        return Err(invalid(
            "name another server with ?endpoint=https://HOST:PORT",
        ));
    }
    let root = url.path().trim_matches('/');
    if !root.is_empty() {
        key::check(root)?;
    }
    let mut builder = services::S3::default()
        .bucket(bucket)
        .root(&format!("/{root}"));
    let (mut endpoint, mut region, mut style) = (None, None, None);
    for (name, value) in url.query_pairs() {
        let setting = match &*name {
            "endpoint" => &mut endpoint,
            "region" => &mut region,
            "style" => &mut style,
            _ => return Err(invalid(format!("unknown setting in the address: {name}"))),
        };
        if value.is_empty() || setting.replace(value.into_owned()).is_some() {
            return Err(invalid(format!("the address needs one value for {name}")));
        }
    }
    let in_host = match style.as_deref() {
        // Certificates do not cover a bucket name with dots, and most other
        // servers have no name for each bucket.
        None => endpoint.is_none() && !bucket.contains('.'),
        Some("path") => false,
        Some("virtual") => true,
        Some(_) => return Err(invalid("style is path or virtual")),
    };
    if in_host {
        builder = builder.enable_virtual_host_style();
    }
    if let Some(endpoint) = &endpoint {
        let parsed =
            Url::parse(endpoint).map_err(|error| invalid(format!("{endpoint}: {error}")))?;
        if !matches!(parsed.scheme(), "http" | "https") || !parsed.username().is_empty() {
            return Err(invalid("endpoint is an http or https address"));
        }
        builder = builder.endpoint(endpoint);
    }
    Ok(match (region, endpoint) {
        (Some(region), _) => builder.region(&region),
        // Most compatible servers accept any region.
        (None, Some(_)) => builder.default_region("us-east-1"),
        (None, None) => builder,
    })
}

impl RemoteStore {
    /// Whether an address names remote storage. Everything else is a path.
    pub fn is_address(address: &str) -> bool {
        address.starts_with("s3://")
    }

    /// Open `s3://BUCKET/PREFIX`. Credentials come from where the AWS tools
    /// look for them: the environment, a profile or the machine's role.
    pub fn open(address: &str) -> io::Result<Self> {
        if !Self::is_address(address) {
            return Err(invalid("the address does not start with s3://"));
        }
        opendal::install_default();
        Self::with_operator(Operator::new(s3(address)?).map_err(failed)?)
    }

    /// Use another OpenDAL service. It needs `write_with_if_not_exists`.
    pub fn with_operator(operator: Operator) -> io::Result<Self> {
        // Without this there are no retries, timeouts or connections.
        opendal::install_default();
        if !operator.info().capability().write_with_if_not_exists() {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "this storage cannot refuse to replace an object",
            ));
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("xb-store")
            .enable_all()
            .build()?;
        Ok(Self {
            operator: operator.layer(TimeoutLayer::new().with_io_timeout(CHUNK_TIMEOUT)),
            retry: RetryLayer::new()
                .with_jitter()
                .with_max_times(RETRIES)
                .with_max_delay(Duration::from_secs(30)),
            runtime: Arc::new(runtime),
        })
    }

    /// Set the waits between attempts. Tests want them short.
    #[must_use]
    pub fn with_retry(mut self, retry: RetryLayer) -> Self {
        self.retry = retry;
        self
    }

    fn operator(&self) -> Operator {
        self.operator.clone().layer(self.retry.clone())
    }

    /// Make sure that the server refuses to replace an object. Some
    /// compatible servers ignore the condition, and two backups could then
    /// destroy each other's data.
    pub fn check_write_once(&self) -> io::Result<()> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
        let name = format!("probe-{:032x}", u128::from_ne_bytes(random));
        self.put_once(&name, &mut b"first".as_slice())?;
        let second = self.put_once(&name, &mut b"second".as_slice());
        self.delete(&name)?;
        match second {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error),
            Ok(()) => Err(io::Error::new(
                ErrorKind::Unsupported,
                "this server replaces objects although it was told not to (If-None-Match), so it \
                 cannot hold a repository",
            )),
        }
    }

    /// Whether the object holds exactly the bytes with this hash.
    fn holds(&self, key: &str, size: u64, hash: &blake3::Hash) -> io::Result<bool> {
        let mut object = self.open_object(key)?;
        if object.size != size {
            return Ok(false);
        }
        let mut hasher = blake3::Hasher::new();
        io::copy(&mut object, &mut hasher)?;
        Ok(hasher.finalize() == *hash)
    }

    fn open_object(&self, name: &str) -> io::Result<RemoteObject> {
        let size = self.stat(name)?.size;
        Ok(RemoteObject {
            operator: self.operator(),
            runtime: Arc::clone(&self.runtime),
            key: name.to_owned(),
            size,
            position: 0,
            start: 0,
            data: Vec::new(),
            next: MIN_READ,
        })
    }
}

/// Fill the buffer as far as the input goes.
fn read_chunk(data: &mut dyn Read) -> io::Result<Vec<u8>> {
    let mut chunk = Vec::new();
    data.take(CHUNK as u64).read_to_end(&mut chunk)?;
    Ok(chunk)
}

impl Store for RemoteStore {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        Ok(Box::new(self.open_object(key)?))
    }

    fn put_once(&self, name: &str, data: &mut dyn Read) -> io::Result<()> {
        key::check(name)?;
        let retried = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&retried);
        let retry = self
            .retry
            .clone()
            .with_notify(move |_: RetryEvent<'_>| seen.store(true, Ordering::Relaxed));
        let operator = self.operator.clone().layer(retry);
        let mut writer = self
            .runtime
            .block_on(async {
                operator
                    .writer_with(name)
                    .if_not_exists(true)
                    .chunk(CHUNK)
                    .concurrent(CONCURRENT)
                    .await
            })
            .map_err(failed)?;
        let mut hasher = blake3::Hasher::new();
        let mut size = 0;
        let error = loop {
            let chunk = match read_chunk(data) {
                Ok(chunk) => chunk,
                Err(error) => break error,
            };
            let last = chunk.len() < CHUNK;
            hasher.update(&chunk);
            size += chunk.len() as u64;
            let sent = self.runtime.block_on(async {
                if !chunk.is_empty() {
                    writer.write(chunk).await?;
                }
                if last {
                    writer.close().await?;
                }
                Ok(())
            });
            match sent {
                Err(error) => break failed(error),
                Ok(()) if last => return Ok(()),
                Ok(()) => {}
            }
        };
        // Otherwise the server keeps, and charges for, the chunks it has.
        let _ = self.runtime.block_on(writer.abort());
        // An attempt whose answer was lost can have stored the object, and
        // the next one then finds it there.
        if error.kind() == ErrorKind::AlreadyExists && retried.load(Ordering::Relaxed) {
            io::copy(data, &mut CountAndHash(&mut hasher, &mut size))?;
            if self.holds(name, size, &hasher.finalize())? {
                return Ok(());
            }
        }
        Err(error)
    }

    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        let entries = self
            .runtime
            .block_on(self.operator().list("snapshots/"))
            .map_err(failed)?;
        Ok(entries
            .iter()
            .filter(|entry| entry.metadata().is_dir())
            .filter_map(|entry| entry.path().strip_prefix("snapshots/"))
            .map(|name| name.trim_end_matches('/'))
            .filter(|name| key::valid_segment(name))
            .map(str::to_owned)
            .collect())
    }
}

impl Backend for RemoteStore {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            atomic_create: true,
            range_read: true,
            // STO-3 and STO-8 use these.
            object_lock: false,
            storage_classes: false,
        }
    }

    fn get_range(&self, name: &str, range: Range<u64>) -> io::Result<Box<dyn Read>> {
        let length = range
            .end
            .checked_sub(range.start)
            .ok_or_else(|| invalid("reversed object range"))?;
        let mut object = self.open_object(name)?;
        if range.end > object.size {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "object range past end of file",
            ));
        }
        object.position = range.start;
        // Nothing past the range is needed.
        object.size = range.end;
        object.next = length.clamp(1, MAX_READ);
        Ok(Box::new(object))
    }

    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        key::check_prefix(prefix)?;
        let operator = self.operator();
        let entries = self
            .runtime
            .block_on(async { operator.list_with(prefix).recursive(true).await })
            .map_err(failed)?;
        let mut keys: Vec<_> = entries
            .into_iter()
            .filter(|entry| entry.metadata().is_file())
            .map(|entry| entry.path().to_owned())
            .filter(|name| name.starts_with(prefix) && key::check(name).is_ok())
            .collect();
        keys.sort_unstable();
        Ok(keys)
    }

    fn delete(&self, name: &str) -> io::Result<()> {
        // S3 does not say whether there was something to delete.
        self.stat(name)?;
        self.runtime
            .block_on(self.operator().delete(name))
            .map_err(failed)
    }

    fn stat(&self, name: &str) -> io::Result<ObjectStat> {
        key::check(name)?;
        let metadata = self
            .runtime
            .block_on(self.operator().stat(name))
            .map_err(failed)?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "repository object is not a regular file",
            ));
        }
        Ok(ObjectStat {
            size: metadata.content_length(),
            modified: metadata
                .last_modified()
                .map_or(SystemTime::UNIX_EPOCH, SystemTime::from),
        })
    }
}

struct CountAndHash<'a>(&'a mut blake3::Hasher, &'a mut u64);

impl io::Write for CountAndHash<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.update(data);
        *self.1 += data.len() as u64;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// An object that is read in ranges, a window at a time.
struct RemoteObject {
    operator: Operator,
    runtime: Arc<Runtime>,
    key: String,
    size: u64,
    position: u64,
    /// Where `data` starts in the object.
    start: u64,
    data: Vec<u8>,
    /// How much to read next.
    next: u64,
}

impl RemoteObject {
    fn fill(&mut self) -> io::Result<()> {
        let end = self.start + self.data.len() as u64;
        let whole = self.size <= WHOLE;
        let start = if whole { 0 } else { self.position };
        if !whole && !self.data.is_empty() {
            self.next = if self.position == end {
                (self.next * 2).min(MAX_READ)
            } else {
                MIN_READ
            };
        }
        let stop = if whole {
            self.size
        } else {
            self.size.min(start + self.next)
        };
        // Free the last window first.
        self.data = Vec::new();
        let read: Buffer = self
            .runtime
            .block_on(async { self.operator.read_with(&self.key).range(start..stop).await })
            .map_err(failed)?;
        if read.len() as u64 != stop - start {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "the storage returned less than was asked for",
            ));
        }
        self.start = start;
        self.data = read.to_vec();
        Ok(())
    }
}

impl Read for RemoteObject {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.size || output.is_empty() {
            return Ok(0);
        }
        let held = self.start..self.start + self.data.len() as u64;
        if !held.contains(&self.position) {
            self.fill()?;
        }
        let from = (self.position - self.start) as usize;
        let count = output.len().min(self.data.len() - from);
        output[..count].copy_from_slice(&self.data[from..from + count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for RemoteObject {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let position = match to {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::End(offset) => self.size.checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        };
        self.position = position.ok_or_else(|| invalid("seek before the start of an object"))?;
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked() {
        for good in [
            "s3://bucket",
            "s3://bucket/",
            "s3://bucket/some/prefix?region=eu-west-1",
            "s3://bucket/p?endpoint=http://127.0.0.1:9000&style=path",
        ] {
            assert!(s3(good).is_ok(), "{good}");
        }
        for bad in [
            "s3://",
            "s3://key:secret@bucket/p",
            "s3://bucket:9000/p",
            "s3://bucket/a//b",
            "s3://bucket/p?secret=x",
            "s3://bucket/p?region=",
            "s3://bucket/p?region=a&region=b",
            "s3://bucket/p?style=other",
            "s3://bucket/p?endpoint=ftp://host",
        ] {
            assert!(s3(bad).is_err(), "{bad}");
        }
        let error = s3("s3://key:hunter2@bucket/p").unwrap_err().to_string();
        assert!(!error.contains("hunter2"), "{error}");
    }
}
