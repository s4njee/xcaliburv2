//! The side with the repository.

use super::*;
use crate::key::{self, PENDING_PREFIX};
use crate::{Backend, LocalStore, Store};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::RangeInclusive;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::thread;
use xs_wire::frame::{Frame, read_frame_with_limit, write_frame, write_frame_parts};

/// Requests that are worked on at the same time, and as many wait.
const WORKERS: usize = 16;

/// What clients may do.
#[derive(Clone, Debug, Default)]
pub struct ServeOptions {
    /// Nothing is deleted, and no snapshot is marked for deletion.
    pub append_only: bool,
    /// Nothing changes at all.
    pub read_only: bool,
    /// Only repositories in these directories. Any, if there is none.
    pub restrict: Vec<PathBuf>,
    /// The most bytes that a repository may take.
    pub quota: Option<u64>,
    /// UDP ports for clients that send their data that way. Each needs one at a time.
    pub udp_ports: Option<RangeInclusive<u16>>,
}

fn refused(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, message.into())
}

/// The real place of a path that need not exist yet.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(refused("the path of the repository contains .."));
    }
    for above in path.ancestors() {
        match above.canonicalize() {
            Ok(real) => {
                let rest = path.strip_prefix(above).expect("it is above");
                return Ok(if rest.as_os_str().is_empty() {
                    real
                } else {
                    real.join(rest)
                });
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                // A link that leads nowhere is not a directory to be made.
                if above.symlink_metadata().is_ok() {
                    return Err(refused("the path of the repository has a broken link"));
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(path)
}

struct Server<'a> {
    options: &'a ServeOptions,
    root: PathBuf,
    /// Opened late, because the directory is made for the first object.
    store: OnceLock<LocalStore>,
    /// Bytes that are stored, counted when the first ones come.
    used: OnceLock<AtomicU64>,
}

impl Server<'_> {
    /// `None` if there is no repository yet.
    fn store(&self) -> io::Result<Option<&LocalStore>> {
        if let Some(store) = self.store.get() {
            return Ok(Some(store));
        }
        match LocalStore::open(&self.root) {
            Ok(store) => Ok(Some(self.store.get_or_init(|| store))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn existing(&self) -> io::Result<&LocalStore> {
        self.store()?.ok_or_else(|| ErrorKind::NotFound.into())
    }

    /// The store for new data of this length.
    fn writable(&self, length: usize) -> io::Result<&LocalStore> {
        if self.store()?.is_none() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.root)?;
        }
        let store = self.existing()?;
        if let Some(quota) = self.options.quota {
            let used = match self.used.get() {
                Some(used) => used,
                None => {
                    let mut sum = store.pending_bytes()?;
                    for name in store.list("")? {
                        sum += match store.stat(&name) {
                            Err(error) if error.kind() == ErrorKind::NotFound => 0,
                            stat => stat?.size,
                        };
                    }
                    self.used.get_or_init(|| AtomicU64::new(sum))
                }
            };
            let length = length as u64;
            let before = used.fetch_add(length, Ordering::Relaxed);
            if before.saturating_add(length) > quota {
                used.fetch_sub(length, Ordering::Relaxed);
                return Err(io::Error::new(
                    ErrorKind::QuotaExceeded,
                    "the repository has reached the size that the server allows",
                ));
            }
        }
        Ok(store)
    }

    /// Whether a new object may have this key and this content.
    fn accept(&self, name: &str, b3: &blake3::Hash) -> io::Result<()> {
        key::check(name)?;
        // A thief of the client would otherwise mark all snapshots here and
        // wait for the next prune by someone who is trusted.
        if self.options.append_only && name.starts_with("pending-deletes/") {
            return Err(refused(
                "the server is append-only, so no snapshot can be forgotten from here",
            ));
        }
        // The name of a part is the digest of its bytes. Nobody reads a part
        // with a name that cannot be one.
        if let Some((id, extension)) = name
            .strip_prefix("parts/")
            .and_then(|name| name.rsplit('/').next())
            .and_then(|name| name.split_once('.'))
            && extension.split('.').next() == Some("tar")
            && id.len() == 64
            && id != b3.to_hex().as_str()
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "the content of the part does not match its name",
            ));
        }
        Ok(())
    }

    fn run(&self, op: Op, input: &mut Decoder<'_>) -> io::Result<Vec<u8>> {
        let changes = !matches!(
            op,
            Op::Read | Op::Stat | Op::List | Op::ListStats | Op::Names
        );
        if self.options.read_only && changes {
            return Err(refused("the server is read-only"));
        }
        let mut out = Encoder::new();
        let text = |input: &mut Decoder<'_>| input.text().map_err(bad);
        let var = |input: &mut Decoder<'_>| input.var().map_err(bad);
        // The random part of a pending name.
        let pending = |input: &mut Decoder<'_>| {
            let id = text(input)?;
            if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
                Ok(format!("{PENDING_PREFIX}{id}"))
            } else {
                Err(key::invalid_key())
            }
        };
        match op {
            Op::Put => {
                let (name, b3) = (text(input)?, get_digest(input)?);
                let mut data = input.rest();
                if blake3::hash(data) != b3 {
                    return Err(damaged());
                }
                self.accept(&name, &b3)?;
                self.writable(data.len())?.put_once(&name, &mut data)?;
            }
            Op::Write => {
                let (name, offset) = (pending(input)?, var(input)?);
                let data = input.rest();
                self.writable(data.len())?
                    .write_pending(&name, offset, data)?;
            }
            Op::Publish => {
                let (from, name) = (pending(input)?, text(input)?);
                let (size, b3) = (var(input)?, get_digest(input)?);
                self.accept(&name, &b3)?;
                self.existing()?.publish_pending(&from, &name, |file| {
                    let mut hasher = blake3::Hasher::new();
                    let read = io::copy(file, &mut hasher)?;
                    if read == size && hasher.finalize() == b3 {
                        Ok(())
                    } else {
                        Err(damaged())
                    }
                })?;
            }
            Op::Abort => {
                let name = pending(input)?;
                if let Some(store) = self.store()? {
                    store.remove_pending(&name)?;
                }
            }
            Op::Read => {
                let (name, start, length) = (text(input)?, var(input)?, var(input)?);
                if length > CHUNK as u64 {
                    return Err(ErrorKind::InvalidInput.into());
                }
                let mut object = self.existing()?.open(&name)?;
                out.var(object.seek(SeekFrom::End(0))?);
                object.seek(SeekFrom::Start(start))?;
                object.take(length).read_to_end(&mut out.bytes)?;
            }
            Op::Stat => {
                let name = text(input)?;
                key::check(&name)?;
                let stat = self.existing()?.stat(&name)?;
                out.var(stat.size);
                put_time(&mut out, stat.modified);
            }
            Op::List => {
                let (prefix, after) = (text(input)?, text(input)?);
                key::check_prefix(&prefix)?;
                let names = self.store()?.map(|store| store.list(&prefix));
                page(names.transpose()?.unwrap_or_default(), &after, &mut out);
            }
            Op::ListStats => {
                let (prefix, after) = (text(input)?, text(input)?);
                key::check_prefix(&prefix)?;
                let Some(store) = self.store()? else {
                    return Ok(Vec::new());
                };
                for name in store.list(&prefix)? {
                    if name <= after {
                        continue;
                    }
                    if out.bytes.len() > NAMES {
                        break;
                    }
                    let stat = match store.stat(&name) {
                        Err(error) if error.kind() == ErrorKind::NotFound => continue,
                        stat => stat?,
                    };
                    out.str(&name).var(stat.size);
                    put_time(&mut out, stat.modified);
                }
            }
            Op::Names => {
                let (snapshots, after) = (var(input)? == 1, text(input)?);
                let names = self.store()?.map(|store| {
                    if snapshots {
                        store.snapshot_names()
                    } else {
                        store.checkpoint_names()
                    }
                });
                let mut names = names.transpose()?.unwrap_or_default();
                names.sort_unstable();
                page(names, &after, &mut out);
            }
            Op::Delete => {
                let name = text(input)?;
                key::check(&name)?;
                // `init` tries whether objects can be replaced with this one.
                if self.options.append_only && !name.starts_with("probe-") {
                    return Err(refused("the server is append-only and deletes nothing"));
                }
                self.existing()?.delete(&name)?;
            }
            Op::Clean => {
                let before = get_time(input)?;
                if self.options.append_only {
                    return Err(refused("the server is append-only and deletes nothing"));
                }
                out.var(self.store()?.map_or(Ok(0), |store| store.clean(before))?);
            }
            // The reader of the connection does it.
            Op::Udp => return Err(ErrorKind::Unsupported.into()),
        }
        Ok(out.into_bytes())
    }
}

fn damaged() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "the data was damaged on its way")
}

/// Names after the last one that the client has, which are sorted.
fn page(names: Vec<String>, after: &str, out: &mut Encoder) {
    let start = names.partition_point(|name| name.as_str() <= after);
    for name in &names[if after.is_empty() { 0 } else { start }..] {
        if out.bytes.len() > NAMES {
            break;
        }
        out.str(name);
    }
}

fn greet(input: &mut impl Read, options: &ServeOptions) -> io::Result<PathBuf> {
    let stranger = || io::Error::new(ErrorKind::InvalidData, "this is not a client of xxbackup");
    let hello = read_frame_with_limit(input, 64 << 10)
        .ok()
        .flatten()
        .filter(|frame| frame.kind == HELLO)
        .ok_or_else(stranger)?;
    let mut hello = Decoder::new(&hello.payload);
    if hello.str().ok() != Some(PROTOCOL.as_bytes()) {
        return Err(stranger());
    }
    let version = hello.var().map_err(bad)?;
    if version != VERSION {
        return Err(io::Error::new(
            ErrorKind::Unsupported,
            format!("the server speaks version {VERSION} of the protocol, the client {version}"),
        ));
    }
    let path = hello.text().map_err(bad)?;
    let root = resolve(Path::new(&path))?;
    let allowed = options.restrict.is_empty()
        || options
            .restrict
            .iter()
            .map(|path| resolve(path))
            .filter_map(Result::ok)
            .any(|path| root.starts_with(path));
    if !allowed {
        return Err(refused("the server does not allow this path"));
    }
    Ok(root)
}

/// Serve one client until it closes the connection.
pub fn serve(
    mut input: impl Read,
    output: impl Write + Send,
    options: &ServeOptions,
) -> io::Result<()> {
    let output = Mutex::new(output);
    let send = &|kind: u8, parts: &[&[u8]]| {
        let mut output = output.lock().unwrap();
        write_frame_parts(&mut *output, kind, parts)?;
        output.flush()
    };
    let root = match greet(&mut input, options) {
        Ok(root) => root,
        Err(error) => {
            let mut output = output.lock().unwrap();
            write_frame(&mut *output, REFUSED, error.to_string().as_bytes())?;
            // The client tells the user.
            return output.flush();
        }
    };
    let udp_ports = options.udp_ports.as_ref().filter(|_| !options.read_only);
    let mut features = if options.append_only { APPEND_ONLY } else { 0 };
    if udp_ports.is_some() {
        features |= UDP;
    }
    let mut hello = Encoder::new();
    hello.str(PROTOCOL).var(VERSION).var(features);
    send(HELLO, &[&hello.into_bytes()])?;

    let server = Server {
        options,
        root,
        store: OnceLock::new(),
        used: OnceLock::new(),
    };
    let (sender, receiver) = mpsc::sync_channel::<Frame>(WORKERS);
    let receiver = Mutex::new(receiver);
    let gone = AtomicBool::new(false);
    let work = || {
        loop {
            let next = receiver.lock().unwrap().recv();
            let Ok(frame) = next else { return };
            if gone.load(Ordering::Relaxed) {
                continue;
            }
            let mut input = Decoder::new(&frame.payload);
            let mut number = Encoder::new();
            // Without a number nobody could tell what an answer is for.
            let Ok(id) = input.var() else { continue };
            number.var(id);
            let result = Op::from_kind(frame.kind)
                .ok_or_else(|| ErrorKind::Unsupported.into())
                .and_then(|op| server.run(op, &mut input));
            let sent = match result {
                Ok(result) => send(DONE, &[&number.bytes, &result]),
                Err(error) => {
                    number.byte(number_of(error.kind()));
                    send(FAILED, &[&number.bytes, error.to_string().as_bytes()])
                }
            };
            // The client is gone. What it still sent must not block the
            // reader, which sees the end after it.
            if sent.is_err() {
                gone.store(true, Ordering::Relaxed);
            }
        }
    };
    thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(work);
        }
        // The workers go on until this has ended too. It does so soon after the client.
        let udp = |frame: &Frame, ports| -> io::Result<()> {
            let mut request = Decoder::new(&frame.payload);
            let mut number = Encoder::new();
            number.var(request.var().map_err(bad)?);
            let (mut stream, answer) = match fast::listen(ports, &mut request) {
                Ok(made) => made,
                Err(error) => {
                    number.byte(number_of(error.kind()));
                    return send(FAILED, &[&number.bytes, error.to_string().as_bytes()]);
                }
            };
            let sender = sender.clone();
            scope.spawn(move || {
                loop {
                    match read_frame_with_limit(&mut stream, MAX_FRAME) {
                        Ok(Some(frame)) if frame.kind == Op::Write as u8 => {
                            sender.send(frame).expect("the receiver is there");
                        }
                        Ok(None) => return,
                        // The client may wait for answers to what never came.
                        _ => break,
                    }
                }
                let _ = send(BROKEN, &[]);
            });
            send(DONE, &[&number.bytes, &answer])
        };
        let mut udp_ports = udp_ports;
        let end = loop {
            match read_frame_with_limit(&mut input, MAX_FRAME).map_err(broken) {
                Ok(None) => break Ok(()),
                Ok(Some(frame)) if frame.kind == Op::Udp as u8 => {
                    // One for each connection.
                    if let Err(error) = udp(&frame, udp_ports.take()) {
                        break Err(error);
                    }
                }
                Ok(Some(frame)) => sender.send(frame).expect("the receiver is there"),
                Err(error) => break Err(error),
            }
        };
        drop(sender);
        end
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_resolved_before_they_are_compared() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("allowed")).unwrap();
        std::fs::create_dir_all(root.join("other")).unwrap();
        std::os::unix::fs::symlink(root.join("other"), root.join("allowed/link")).unwrap();
        std::os::unix::fs::symlink(root.join("nowhere"), root.join("allowed/broken")).unwrap();
        let real = |path: &str| resolve(&root.join(path));
        assert_eq!(
            real("allowed/new/repo").unwrap(),
            root.join("allowed/new/repo")
        );
        assert_eq!(real("allowed/link/repo").unwrap(), root.join("other/repo"));
        assert!(real("allowed/broken/repo").is_err());
        assert!(real("allowed/../other").is_err());
    }

    #[test]
    fn names_come_in_pages() {
        let names: Vec<String> = (0..60_000).map(|n| format!("parts/{n:060}")).collect();
        let (mut got, mut after) = (Vec::new(), String::new());
        loop {
            let mut out = Encoder::new();
            page(names.clone(), &after, &mut out);
            let mut input = Decoder::new(&out.bytes);
            if input.is_empty() {
                break;
            }
            while !input.is_empty() {
                got.push(input.text().unwrap());
            }
            after = got.last().unwrap().clone();
        }
        assert!(got == names);
    }
}
