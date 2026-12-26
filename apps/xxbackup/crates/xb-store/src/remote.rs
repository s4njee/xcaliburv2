//! Object storage over the network, through OpenDAL.

use crate::cloud::{self, Cloud, Publish};
use crate::cold::{self, Azure};
use crate::key::PENDING_PREFIX;
use crate::object_lock::{self, Credentials, Locking};
use crate::rclone::{self, Rclone};
use crate::requests;
use crate::window::{CountAndHash, WHOLE, Window, holds, read_chunk};
use crate::{
    Backend, Capabilities, Cold, Object, ObjectLock, ObjectStat, Store, Thaw, key, random_name,
};
use futures_util::future::{Either, select};
use futures_util::{StreamExt, TryStreamExt, stream};
use opendal::layers::{RetryEvent, RetryLayer, TimeoutLayer};
use opendal::{Buffer, HttpTransporter, OperationContext, Operator, services};
use std::io::{self, ErrorKind, Read};
use std::ops::Range;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};
use tokio::runtime::Runtime;
use tokio::sync::Notify;
use url::Url;

/// Upload size. S3 allows 10,000 of these in one object.
const CHUNK: usize = 8 << 20;
/// Chunks of one object that are sent at the same time. Several objects are
/// usually sent at once as well.
const CONCURRENT: usize = 2;
const RETRIES: usize = 8;
/// For one chunk, so it must suffice on a slow line.
/// For a request without content.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const CHUNK_TIMEOUT: Duration = Duration::from_secs(300);

/// Directories that are listed at the same time.
const LISTED: usize = 8;

/// Write-once objects in S3, storage that is compatible with it, and others.
pub struct RemoteStore {
    /// Without the retry layer.
    operator: Operator,
    retry: RetryLayer,
    publish: Publish,
    runtime: Arc<Runtime>,
    /// The same operator with the storage class of parts, if they have one.
    parts: Option<Operator>,
    /// For objects that storage has to keep.
    locked: Option<Locked>,
    azure: Option<Azure>,
    /// Whether the storage has classes that need time.
    archives: bool,
    /// The server behind the operator.
    _rclone: Option<Rclone>,
}

struct Locked {
    /// Without the retry layer. It adds a date once `lock` is set.
    operator: Operator,
    parts: Option<Operator>,
    credentials: Credentials,
    lock: Arc<OnceLock<ObjectLock>>,
}

pub(crate) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.into())
}

pub(crate) fn failed(error: opendal::Error) -> io::Error {
    if let Some(error) = cold::frozen(&error.to_string()) {
        return error;
    }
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

/// The S3 settings in `s3://BUCKET/PREFIX?endpoint=URL&region=NAME&style=path`,
/// and the storage class of parts.
fn s3(address: &str) -> io::Result<(services::S3, Option<String>)> {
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
    let (mut endpoint, mut region, mut style, mut class) = (None, None, None, None);
    for (name, value) in url.query_pairs() {
        let setting = match &*name {
            "endpoint" => &mut endpoint,
            "region" => &mut region,
            "style" => &mut style,
            "class" => &mut class,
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
    if let Some(class) = &class {
        cold::class(class)?;
    }
    let builder = match (region, endpoint) {
        (Some(region), _) => builder.region(&region),
        // Most compatible servers accept any region.
        (None, Some(_)) => builder.default_region("us-east-1"),
        (None, None) => builder,
    };
    Ok((builder, class))
}

pub(crate) fn place(address: &str) -> io::Result<crate::Place> {
    // It checks everything.
    s3(address)?;
    let url = Url::parse(address).map_err(|error| invalid(format!("{address}: {error}")))?;
    let region = url.query_pairs().find(|(name, _)| name == "region");
    Ok(crate::Place::S3 {
        bucket: url.host_str().unwrap_or_default().to_owned(),
        prefix: url.path().trim_matches('/').to_owned(),
        region: region.map(|(_, region)| region.into_owned()),
    })
}

fn counted(operator: Operator) -> Operator {
    let context = OperationContext::new().with_http_transport(requests::transport());
    operator.with_context(context)
}

fn timeout() -> TimeoutLayer {
    TimeoutLayer::new().with_io_timeout(CHUNK_TIMEOUT)
}

impl RemoteStore {
    /// Whether an address names remote storage. Everything else is a path.
    pub fn is_address(address: &str) -> bool {
        cloud::is_address(address) || rclone::is_address(address)
    }

    /// Open the storage at an address like `s3://BUCKET/PREFIX`. Credentials come from where the AWS tools
    /// look for them, such as the environment, a profile or the machine's role.
    pub fn open(address: &str) -> io::Result<Self> {
        opendal::install_default();
        if rclone::is_address(address) {
            let program = std::env::var_os("XXB_RCLONE").unwrap_or_else(|| "rclone".into());
            let (operator, publish, rclone) = rclone::open(address, &program)?;
            let mut store = Self::with(operator, publish)?;
            store._rclone = Some(rclone);
            return Ok(store);
        }
        if !address.starts_with("s3://") {
            let Cloud {
                operator,
                publish,
                parts,
                azure,
            } = cloud::open(address)?;
            let mut store = Self::with(operator, publish)?;
            store.parts = parts.map(|parts| counted(parts).layer(timeout()));
            store.archives = azure.is_some();
            store.azure = azure;
            return Ok(store);
        }
        let (builder, class) = s3(address)?;
        // Others that speak S3 have no archives, unless somebody says so.
        let archives = class.is_some() || !address.contains("endpoint=");
        // Those for parts have their class.
        let with_class = |builder: services::S3| {
            let class = class.as_deref()?;
            Some(builder.default_storage_class(class))
        };
        let parts = with_class(s3(address)?.0);
        let parts = parts.map(Operator::new).transpose().map_err(failed)?;
        let mut store = Self::with_operator(Operator::new(builder).map_err(failed)?)?;
        store.parts = parts.map(|parts| counted(parts).layer(timeout()));
        store.archives = archives;
        let credentials = Credentials::new();
        let lock = Arc::default();
        let locking = Locking {
            credentials: credentials.clone(),
            lock: Arc::clone(&lock),
        };
        let locking = HttpTransporter::new(locking);
        let builder = || {
            let (builder, _) = s3(address)?;
            io::Result::Ok(
                builder
                    .credential_provider(credentials.clone())
                    // S3 locks nothing that came without a checksum.
                    .checksum_algorithm("crc32c"),
            )
        };
        let operator = |builder: services::S3| {
            let context = OperationContext::new().with_http_transport(locking.clone());
            let operator = Operator::new(builder).map_err(failed)?;
            io::Result::Ok(operator.with_context(context).layer(timeout()))
        };
        store.locked = Some(Locked {
            parts: with_class(builder()?).map(operator).transpose()?,
            operator: operator(builder()?)?,
            credentials,
            lock,
        });
        Ok(store)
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
        Self::with(operator, Publish::Conditional)
    }

    /// The same for one without it.
    pub fn with_look(operator: Operator) -> io::Result<Self> {
        opendal::install_default();
        Self::with(operator, Publish::Look)
    }

    fn with(operator: Operator, publish: Publish) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("xb-store")
            .enable_all()
            .build()?;
        let publish = match publish {
            Publish::Move { operator, atomic } => Publish::Move {
                operator: counted(operator),
                atomic,
            },
            other => other,
        };
        Ok(Self {
            operator: counted(operator).layer(timeout()),
            retry: RetryLayer::new()
                .with_jitter()
                .with_max_times(RETRIES)
                .with_max_delay(Duration::from_secs(30)),
            publish,
            runtime: Arc::new(runtime),
            parts: None,
            locked: None,
            azure: None,
            archives: false,
            _rclone: None,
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

    /// The versions of an object that storage has, also of a hidden one.
    pub fn versions(&self, name: &str) -> io::Result<Vec<String>> {
        key::check(name)?;
        let operator = self.operator();
        let entries = self
            .runtime
            .block_on(async { operator.list_with(name).versions(true).await })
            .map_err(failed)?;
        Ok(entries
            .iter()
            .filter(|entry| entry.path() == name)
            .filter_map(|entry| entry.metadata().version().map(str::to_owned))
            .collect())
    }

    pub fn read_version(&self, name: &str, version: &str) -> io::Result<Vec<u8>> {
        key::check(name)?;
        let operator = self.operator();
        let read = async { operator.read_with(name).version(version).await };
        Ok(self.runtime.block_on(read).map_err(failed)?.to_vec())
    }

    pub fn delete_version(&self, name: &str, version: &str) -> io::Result<()> {
        key::check(name)?;
        let operator = self.operator();
        let delete = async { operator.delete_with(name).version(version).await };
        self.runtime.block_on(delete).map_err(failed)
    }

    /// What locks objects, if this repository does.
    fn locked(&self) -> Option<(&Locked, ObjectLock)> {
        let locked = self.locked.as_ref()?;
        Some((locked, *locked.lock.get()?))
    }

    fn open_object(&self, name: &str) -> io::Result<Window> {
        let (size, data) = if crate::read_in_pieces(name) {
            (self.stat(name)?.size, None)
        } else {
            self.start_reading(name)?
        };
        let (operator, runtime) = (self.operator(), Arc::clone(&self.runtime));
        let key = name.to_owned();
        let window = Window::new(size, move |range| {
            let read: Buffer = runtime
                .block_on(async { operator.read_with(&key).range(range).await })
                .map_err(failed)?;
            Ok(read.to_vec())
        });
        Ok(match data {
            Some(data) => window.with_data(data),
            None => window,
        })
    }

    /// Ask for a whole object, which tells its size without another request.
    /// The content is kept if it is small.
    fn start_reading(&self, name: &str) -> io::Result<(u64, Option<Vec<u8>>)> {
        key::check(name)?;
        let operator = self.operator();
        let read = async {
            let mut stream = operator.reader(name).await?.into_stream(..).await?;
            let size = stream.metadata().await?.content_length();
            if size > WHOLE {
                return Ok((size, None));
            }
            let mut data = Vec::with_capacity(size as usize);
            while let Some(chunk) = stream.try_next().await? {
                data.extend_from_slice(&chunk.to_bytes());
                if data.len() as u64 > size {
                    break;
                }
            }
            Ok((size, Some(data)))
        };
        let (size, data) = self.runtime.block_on(read).map_err(failed)?;
        if data.as_ref().is_some_and(|data| data.len() as u64 != size) {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "the storage did not send the object as long as it said",
            ));
        }
        Ok((size, data))
    }

    fn entries(&self, prefix: &str) -> io::Result<Vec<opendal::Entry>> {
        key::check_prefix(prefix)?;
        let entries = if matches!(self.publish, Publish::Move { .. }) {
            self.walk(prefix)?
        } else {
            let operator = self.operator();
            self.runtime
                .block_on(async { operator.list_with(prefix).recursive(true).await })
                .map_err(failed)?
        };
        let mut entries: Vec<_> = entries
            .into_iter()
            .filter(|entry| entry.metadata().is_file())
            .filter(|entry| entry.path().starts_with(prefix) && key::check(entry.path()).is_ok())
            .collect();
        entries.sort_unstable_by(|a, b| a.path().cmp(b.path()));
        Ok(entries)
    }

    /// All below a prefix, also what is no object, from storage that lists one
    /// directory at a time.
    fn walk(&self, prefix: &str) -> io::Result<Vec<opendal::Entry>> {
        let operator = &self.operator();
        let list = |directory: String| async move {
            match operator.list(&directory).await {
                Ok(mut entries) => {
                    let own = directory.trim_matches('/');
                    entries.retain(|entry| entry.path().trim_matches('/') != own);
                    Ok(entries)
                }
                Err(error) if error.kind() == opendal::ErrorKind::NotFound => Ok(Vec::new()),
                Err(error) => Err(error),
            }
        };
        let top = prefix.rfind('/').map_or("", |slash| &prefix[..=slash]);
        let mut level = vec![top.to_owned()];
        let mut found = Vec::new();
        while !level.is_empty() {
            let listed: Vec<_> = self
                .runtime
                .block_on(
                    stream::iter(std::mem::take(&mut level))
                        .map(list)
                        .buffer_unordered(LISTED)
                        .try_collect(),
                )
                .map_err(failed)?;
            for entry in listed.into_iter().flatten() {
                if !entry.path().starts_with(prefix) {
                    continue;
                }
                if entry.metadata().is_dir() {
                    level.push(entry.path().to_owned());
                }
                found.push(entry);
            }
        }
        Ok(found)
    }

    /// Store an object under another name first, and then give it its own.
    fn put_and_move(&self, raw: &Operator, name: &str, data: &mut dyn Read) -> io::Result<()> {
        let mut whole = Vec::new();
        data.read_to_end(&mut whole)?;
        let size = whole.len() as u64;
        let hash = blake3::hash(&whole);
        // It goes as one request.
        let time = CHUNK_TIMEOUT * (1 + (size / CHUNK as u64) as u32);
        let retried = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&retried);
        let retry = self
            .retry
            .clone()
            .with_notify(move |_: RetryEvent<'_>| seen.store(true, Ordering::Relaxed));
        let operator = raw
            .clone()
            .layer(TimeoutLayer::new().with_timeout(time).with_io_timeout(time))
            .layer(retry);
        let pending = random_name(PENDING_PREFIX)?;
        let sent = self.runtime.block_on(async {
            operator.write(&pending, whole).await?;
            retried.store(false, Ordering::Relaxed);
            operator
                .rename_with(&pending, name)
                .if_not_exists(true)
                .await
        });
        let Err(error) = sent else {
            return Ok(());
        };
        let _ = self.runtime.block_on(self.operator().delete(&pending));
        let error = failed(error);
        // An attempt whose answer was lost can have moved it already.
        if matches!(error.kind(), ErrorKind::AlreadyExists | ErrorKind::NotFound)
            && retried.load(Ordering::Relaxed)
            && let Ok(mut there) = self.open_object(name)
            && holds(&mut there, size, &hash)?
        {
            return Ok(());
        }
        Err(error)
    }
}

impl Store for RemoteStore {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        Ok(Box::new(self.open_object(key)?))
    }

    fn put_once(&self, name: &str, data: &mut dyn Read) -> io::Result<()> {
        key::check(name)?;
        match &self.publish {
            Publish::Conditional => {}
            Publish::Move { operator, .. } => return self.put_and_move(operator, name, data),
            Publish::Look => match self.stat(name) {
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
                Ok(_) => return Err(ErrorKind::AlreadyExists.into()),
            },
        }
        let conditional = matches!(self.publish, Publish::Conditional);
        let retried = Arc::new(AtomicBool::new(false));
        let again = Arc::new(Notify::new());
        let (seen, wake) = (Arc::clone(&retried), Arc::clone(&again));
        let retry = self.retry.clone().with_notify(move |_: RetryEvent<'_>| {
            seen.store(true, Ordering::Relaxed);
            wake.notify_one();
        });
        let (operator, parts) = match self.locked() {
            Some((locked, _)) if object_lock::applies(name) => (&locked.operator, &locked.parts),
            _ => (&self.operator, &self.parts),
        };
        let parts = parts.as_ref().filter(|_| cold::applies(name));
        let operator = parts.unwrap_or(operator);
        let operator = operator.clone().layer(retry);
        let mut writer = self
            .runtime
            .block_on(async {
                operator
                    .writer_with(name)
                    .if_not_exists(conditional)
                    .chunk(CHUNK)
                    .concurrent(CONCURRENT)
                    .await
            })
            .map_err(failed)?;
        let mut hasher = blake3::Hasher::new();
        let mut size = 0;
        let error = loop {
            let chunk = match read_chunk(data, CHUNK) {
                Ok(chunk) => chunk,
                Err(error) => break error,
            };
            let last = chunk.len() < CHUNK;
            hasher.update(&chunk);
            size += chunk.len() as u64;
            let send = async {
                if !chunk.is_empty() {
                    writer.write(chunk).await?;
                }
                if last {
                    writer.close().await?;
                }
                Ok(())
            };
            let sent = self.runtime.block_on(async {
                if !conditional {
                    return Some(send.await);
                }
                match select(pin!(send), pin!(self.appears(name, &again))).await {
                    Either::Left((sent, _)) => Some(sent),
                    Either::Right(_) => None,
                }
            });
            match sent {
                Some(Err(error)) => break failed(error),
                Some(Ok(())) if last => return self.put_away(name),
                Some(Ok(())) => {}
                None => break ErrorKind::AlreadyExists.into(),
            }
        };
        // Otherwise the server keeps, and charges for, the chunks it has.
        let _ = self.runtime.block_on(writer.abort());
        // An attempt whose answer was lost can have stored the object, and
        // the next one then finds it there.
        if error.kind() == ErrorKind::AlreadyExists && retried.load(Ordering::Relaxed) {
            io::copy(data, &mut CountAndHash(&mut hasher, &mut size))?;
            // One in cold storage is whole, since it came with one request.
            let there = match self.cold(name)? {
                Some(_) => self.stat(name)?.size == size,
                None => holds(&mut self.open_object(name)?, size, &hasher.finalize())?,
            };
            if there {
                return self.put_away(name);
            }
        }
        Err(error)
    }

    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        self.in_snapshots(true)
    }

    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        self.in_snapshots(false)
    }

    fn may_be_cold(&self) -> bool {
        self.archives
    }

    fn cold(&self, name: &str) -> io::Result<Option<Cold>> {
        if !self.archives {
            return Ok(None);
        }
        key::check(name)?;
        self.again(|| async {
            match (&self.azure, &self.locked) {
                (Some(azure), _) => azure.cold(name).await,
                (None, Some(s3)) => cold::s3_cold(&s3.operator, name).await,
                (None, None) => Ok(None),
            }
        })
    }

    fn thaw(&self, name: &str, how: Thaw) -> io::Result<()> {
        key::check(name)?;
        self.again(|| async {
            match (&self.azure, &self.locked) {
                (Some(azure), _) => azure.thaw(name, how).await,
                (None, Some(s3)) => cold::s3_thaw(&s3.operator, &s3.credentials, name, how).await,
                (None, None) => Ok(()),
            }
        })
    }
}

impl RemoteStore {
    /// Requests without OpenDAL's retry layer, a few times.
    fn again<T, F: Future<Output = io::Result<T>>>(
        &self,
        request: impl Fn() -> F,
    ) -> io::Result<T> {
        self.runtime.block_on(async {
            let mut wait = Duration::from_millis(500);
            loop {
                match tokio::time::timeout(REQUEST_TIMEOUT, request()).await {
                    Ok(Err(error))
                        if error.kind() == ErrorKind::Other && wait < Duration::from_secs(10) => {}
                    Err(_) if wait < Duration::from_secs(10) => {}
                    Ok(result) => return result,
                    Err(_) => return Err(ErrorKind::TimedOut.into()),
                }
                tokio::time::sleep(wait).await;
                wait *= 2;
            }
        })
    }

    /// Wait until an object is there, and look whenever an attempt to write it has failed. A server can refuse
    /// it before it has read everything and close the connection. The client then sees no answer, only an
    /// error like any other, and would send it all again each time.
    async fn appears(&self, name: &str, failed: &Notify) {
        loop {
            failed.notified().await;
            if self.operator.stat(name).await.is_ok() {
                return;
            }
        }
    }

    /// Give a new object the class that parts have, where a write cannot.
    fn put_away(&self, name: &str) -> io::Result<()> {
        match &self.azure {
            Some(azure) => self.again(|| azure.put_away(name)),
            None => Ok(()),
        }
    }

    fn in_snapshots(&self, directories: bool) -> io::Result<Vec<String>> {
        let entries = match self.runtime.block_on(self.operator().list("snapshots/")) {
            Err(error) if error.kind() == opendal::ErrorKind::NotFound => Vec::new(),
            entries => entries.map_err(failed)?,
        };
        Ok(entries
            .iter()
            .filter(|entry| entry.metadata().is_dir() == directories)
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
            atomic_create: match self.publish {
                Publish::Conditional => true,
                Publish::Look => false,
                Publish::Move { atomic, .. } => atomic,
            },
            range_read: true,
            object_lock: self.locked.is_some(),
            storage_classes: self.archives,
        }
    }

    fn get_range(&self, name: &str, range: Range<u64>) -> io::Result<Box<dyn Read>> {
        Ok(Box::new(self.open_object(name)?.only(range)?))
    }

    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        let entries = self.entries(prefix)?;
        Ok(entries
            .iter()
            .map(|entry| entry.path().to_owned())
            .collect())
    }

    fn list_stats(&self, prefix: &str) -> io::Result<Vec<(String, ObjectStat)>> {
        let mut found = Vec::new();
        for entry in self.entries(prefix)? {
            let name = entry.path().to_owned();
            // S3 always says when.
            let stat = match entry.metadata().last_modified() {
                Some(modified) => ObjectStat {
                    size: entry.metadata().content_length(),
                    modified: modified.into(),
                },
                None => match self.stat(&name) {
                    Err(error) if error.kind() == ErrorKind::NotFound => continue,
                    stat => stat?,
                },
            };
            found.push((name, stat));
        }
        Ok(found)
    }

    fn delete(&self, name: &str) -> io::Result<()> {
        // S3 does not say whether there was something to delete.
        key::check(name)?;
        let operator = self.operator();
        let stat = self.runtime.block_on(operator.stat(name));
        let metadata = stat.map_err(failed)?;
        // Without the version S3 only hides an object that has versions, and
        // so also one that is locked.
        let version = metadata.version().filter(|_| self.locked().is_some());
        self.runtime
            .block_on(async {
                match version {
                    Some(version) => operator.delete_with(name).version(version).await,
                    None => operator.delete(name).await,
                }
            })
            .map_err(failed)
    }

    fn lock_objects(&self, lock: ObjectLock) -> io::Result<()> {
        let Some(locked) = &self.locked else {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "this storage cannot lock objects",
            ));
        };
        if *locked.lock.get_or_init(|| lock) == lock {
            Ok(())
        } else {
            Err(invalid("the lock is set already"))
        }
    }

    fn extend_lock(&self, name: &str) -> io::Result<bool> {
        key::check(name)?;
        let Some((locked, lock)) = self.locked().filter(|_| object_lock::applies(name)) else {
            return Ok(false);
        };
        let operator = locked.operator.clone().layer(self.retry.clone());
        self.runtime.block_on(async {
            // Not every time, because it costs more than to ask.
            let enough =
                SystemTime::now() + Duration::from_secs(u64::from(lock.days) * 86400 / 4 * 3);
            let until = object_lock::retained(&operator, name).await?;
            if until.is_some_and(|until| SystemTime::from(until) >= enough) {
                return Ok(false);
            }
            object_lock::extend(&operator, &locked.credentials, lock, name).await?;
            Ok(true)
        })
    }

    fn clean(&self, before: SystemTime) -> io::Result<u64> {
        // Only this storage has unfinished files and real directories.
        if !matches!(self.publish, Publish::Move { .. }) {
            return Ok(0);
        }
        let operator = self.operator();
        let mut removed = 0;
        let mut empty = std::collections::BTreeSet::new();
        let mut full = std::collections::BTreeSet::new();
        for entry in self.walk("")? {
            let path = entry.path();
            let trimmed = path.trim_end_matches('/');
            let (parent, name) = trimmed.rsplit_once('/').unwrap_or(("", trimmed));
            if entry.metadata().is_file()
                && name.starts_with(PENDING_PREFIX)
                && entry
                    .metadata()
                    .last_modified()
                    .is_some_and(|time| SystemTime::from(time) < before)
            {
                self.runtime
                    .block_on(operator.delete(path))
                    .map_err(failed)?;
                removed += 1;
                continue;
            }
            full.insert(parent.to_owned());
            if entry.metadata().is_dir() && parent == "snapshots" {
                empty.insert(trimmed.to_owned());
            }
        }
        for directory in empty.difference(&full) {
            self.runtime
                .block_on(operator.delete(&format!("{directory}/")))
                .map_err(failed)?;
        }
        Ok(removed)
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
            "s3://bucket/p?class=DEEP_ARCHIVE",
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
            "s3://bucket/p?class=deep archive",
            "s3://bucket/p?endpoint=ftp://host",
        ] {
            assert!(s3(bad).is_err(), "{bad}");
        }
        let error = s3("s3://key:hunter2@bucket/p").unwrap_err().to_string();
        assert!(!error.contains("hunter2"), "{error}");
    }
}
