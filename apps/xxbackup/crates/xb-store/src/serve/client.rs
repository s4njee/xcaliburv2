//! The side that makes backups.

use super::*;
use crate::key;
use crate::ssh::Target;
use crate::window::{Window, holds, read_chunk};
use crate::{Backend, Capabilities, Object, ObjectStat, Store};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::ops::Range;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use xs_wire::frame::{Frame, read_frame_with_limit, write_frame, write_frame_parts};

const ATTEMPTS: u32 = 8;
/// Chunks of one object that are on their way at a time, in either
/// direction. A line of 400 MB/s with 40 ms there and back holds this much.
const AHEAD: usize = 16;
/// So often may a UDP stream break off before all goes over the connection.
const BREAKS: u32 = 3;

/// A stream to a server, and the process that carries it.
pub struct Connection {
    pub input: Box<dyn Read + Send>,
    pub output: Box<dyn Write + Send>,
    pub process: Option<Child>,
}

type Connect = dyn Fn() -> io::Result<Connection> + Send + Sync;
/// The kind and the content of an answer. No answer comes when the
/// connection is lost.
type Answer = mpsc::Receiver<(u8, Vec<u8>)>;
/// `None` once the connection is lost.
type Waiting = Arc<Mutex<Option<HashMap<u64, mpsc::Sender<(u8, Vec<u8>)>>>>>;

/// The way of large objects over UDP, for a store that wants it.
struct Udp {
    host: Box<dyn Fn() -> String + Send + Sync>,
    /// How often it failed. After [`BREAKS`] it is not tried again.
    failed: AtomicU32,
}

impl Udp {
    fn give_up(&self, why: &str) {
        if self.failed.swap(BREAKS, Ordering::Relaxed) < BREAKS {
            eprintln!("xxbackup: sending without UDP: {why}");
        }
    }

    fn broke(&self) {
        if self.failed.fetch_add(1, Ordering::Relaxed) + 1 == BREAKS {
            eprintln!("xxbackup: sending without UDP, because it broke off {BREAKS} times");
        }
    }
}

enum Fast {
    /// Not needed so far.
    Unasked,
    Open(xs_blast::Sender),
    Closed,
}

struct Link {
    output: Mutex<Box<dyn Write + Send>>,
    features: u64,
    fast: Mutex<Fast>,
    /// Something went over UDP, so the end of that stream is the end of the link.
    fast_used: Arc<AtomicBool>,
    waiting: Waiting,
    next: AtomicU64,
    process: Option<Mutex<Child>>,
}

impl Drop for Link {
    fn drop(&mut self) {
        let fast = std::mem::replace(self.fast.get_mut().unwrap(), Fast::Closed);
        if let Fast::Open(stream) = fast
            && self.waiting.lock().unwrap().is_some()
        {
            // Tells the server that no more comes.
            let _ = stream.finish();
        }
        if let Some(process) = &self.process {
            let mut process = process.lock().unwrap();
            // It has nothing more to do, and could wait for a dead line.
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

fn lost() -> io::Error {
    io::Error::new(
        ErrorKind::ConnectionAborted,
        "the connection to the server is lost",
    )
}

impl Link {
    /// Greet the server.
    fn open(mut connection: Connection, path: &str, udp: Option<Arc<Udp>>) -> io::Result<Self> {
        let mut hello = Encoder::new();
        hello.str(PROTOCOL).var(VERSION).str(path);
        let output = &mut connection.output;
        let sent = write_frame(output, HELLO, &hello.into_bytes()).and_then(|()| output.flush());
        let answer = sent
            .and_then(|()| read_frame_with_limit(&mut connection.input, 64 << 10).map_err(broken));
        let process_free = connection.process.is_none();
        let process = connection.process.map(Mutex::new);
        let made = |input, waiting: Waiting| {
            let link = Self {
                output: Mutex::new(connection.output),
                waiting,
                next: AtomicU64::new(0),
                process,
                features: 0,
                fast: Mutex::new(Fast::Unasked),
                fast_used: Arc::default(),
            };
            (link, input)
        };
        let (mut link, mut input) =
            made(connection.input, Arc::new(Mutex::new(Some(HashMap::new()))));
        let refused = |message: &str| io::Error::new(ErrorKind::ConnectionRefused, message);
        match answer {
            Ok(Some(Frame {
                kind: HELLO,
                payload,
            })) => {
                let mut hello = Decoder::new(&payload);
                if hello.str().map_err(bad)? != PROTOCOL.as_bytes()
                    || hello.var().map_err(bad)? != VERSION
                {
                    return Err(refused("the server speaks another protocol"));
                }
                link.features = hello.var().map_err(bad)?;
            }
            Ok(Some(Frame {
                kind: REFUSED,
                payload,
            })) => return Err(refused(&String::from_utf8_lossy(&payload))),
            // A way without ssh knows why.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionRefused | ErrorKind::ConnectionAborted
                ) && process_free =>
            {
                return Err(error);
            }
            _ => {
                return Err(refused(
                    "the server did not start `xxbackup serve`. Is xxbackup installed there?",
                ));
            }
        }
        let waiting = Arc::clone(&link.waiting);
        let fast_used = Arc::clone(&link.fast_used);
        thread::Builder::new()
            .name("xb-serve".into())
            .spawn(move || {
                while let Ok(Some(frame)) = read_frame_with_limit(&mut input, MAX_FRAME) {
                    if frame.kind == BROKEN {
                        if !fast_used.load(Ordering::Relaxed) {
                            continue;
                        }
                        if let Some(udp) = &udp {
                            udp.broke();
                        }
                        break;
                    }
                    let mut content = Decoder::new(&frame.payload);
                    let Ok(number) = content.var() else { break };
                    let rest = content.rest().to_vec();
                    let mut waiting = waiting.lock().unwrap();
                    let sender = waiting.as_mut().and_then(|all| all.remove(&number));
                    if let Some(sender) = sender {
                        // Nobody may want it any more.
                        let _ = sender.send((frame.kind, rest));
                    }
                }
                // All who wait learn it, because their senders go.
                *waiting.lock().unwrap() = None;
            })?;
        Ok(link)
    }

    /// Ask for a UDP stream and begin it.
    fn open_fast(&self, udp: &Udp) -> io::Result<xs_blast::Sender> {
        if self.features & UDP == 0 {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "the server allows none. Give `xxbackup serve` --udp-ports there",
            ));
        }
        let answer = self.send(Op::Udp, &fast::request(), &[])?;
        match answer.recv() {
            Ok((DONE, answer)) => fast::connect(&(udp.host)(), &answer),
            Ok((_, error)) => Err(failure(&error)),
            Err(mpsc::RecvError) => Err(lost()),
        }
    }

    /// Send part of a large object over UDP, or else over the connection.
    fn send_large(&self, udp: &Udp, op: Op, head: &[u8], data: &[u8]) -> io::Result<Answer> {
        let mut fast = self.fast.lock().unwrap();
        if matches!(*fast, Fast::Unasked) {
            *fast = Fast::Closed;
            if udp.failed.load(Ordering::Relaxed) < BREAKS {
                match self.open_fast(udp) {
                    Ok(stream) => {
                        *fast = Fast::Open(stream);
                        self.fast_used.store(true, Ordering::Relaxed);
                    }
                    Err(error) if error.kind() == ErrorKind::ConnectionAborted => {
                        return Err(error);
                    }
                    // All ports are taken for now.
                    Err(error) if error.kind() == ErrorKind::AddrInUse => {}
                    Err(error) => udp.give_up(&error.to_string()),
                }
            }
        }
        let Fast::Open(stream) = &mut *fast else {
            drop(fast);
            return self.send(op, head, data);
        };
        let (number, answer) = self.expect()?;
        let sent = write_frame_parts(stream, op as u8, &[&number, head, data])
            .and_then(|()| stream.flush());
        if sent.is_err() {
            // Others wait for what was on its way. They must send it again.
            *fast = Fast::Closed;
            if self.waiting.lock().unwrap().take().is_some() {
                udp.broke();
            }
            return Err(lost());
        }
        Ok(answer)
    }

    /// A number for a request, and where its answer comes.
    fn expect(&self) -> io::Result<(Vec<u8>, Answer)> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, answer) = mpsc::channel();
        match &mut *self.waiting.lock().unwrap() {
            Some(waiting) => waiting.insert(id, sender),
            None => return Err(lost()),
        };
        let mut number = Encoder::new();
        number.var(id);
        Ok((number.into_bytes(), answer))
    }

    fn send(&self, op: Op, head: &[u8], data: &[u8]) -> io::Result<Answer> {
        let (number, answer) = self.expect()?;
        let mut output = self.output.lock().unwrap();
        write_frame_parts(&mut *output, op as u8, &[&number, head, data])
            .and_then(|()| output.flush())
            .map_err(|_| lost())?;
        Ok(answer)
    }
}

/// The error in an answer.
fn failure(answer: &[u8]) -> io::Error {
    let (kind, message) = answer.split_first().unwrap_or((&0, &[]));
    let message = String::from_utf8_lossy(message).into_owned();
    io::Error::new(kind_of(*kind), message)
}

struct Shared {
    connect: Box<Connect>,
    path: String,
    udp: Option<Arc<Udp>>,
    link: Mutex<Option<Arc<Link>>>,
    /// The first connection is not tried again: the address can be wrong, or
    /// the user has just refused to give a password.
    connected: AtomicBool,
}

/// A request that was sent, and can be sent again.
struct Sent {
    op: Op,
    head: Vec<u8>,
    data: Vec<u8>,
    answer: Option<(Arc<Link>, Answer)>,
    retried: bool,
}

impl Shared {
    fn link(&self) -> io::Result<Arc<Link>> {
        let mut link = self.link.lock().unwrap();
        if let Some(link) = &*link {
            return Ok(Arc::clone(link));
        }
        let made = Arc::new(Link::open((self.connect)()?, &self.path, self.udp.clone())?);
        self.connected.store(true, Ordering::Relaxed);
        *link = Some(Arc::clone(&made));
        Ok(made)
    }

    fn drop_link(&self, old: &Arc<Link>) {
        let mut link = self.link.lock().unwrap();
        if link.as_ref().is_some_and(|link| Arc::ptr_eq(link, old)) {
            *link = None;
        }
    }

    fn send(&self, link: &Link, op: Op, head: &[u8], data: &[u8]) -> io::Result<Answer> {
        match &self.udp {
            Some(udp) if op == Op::Write => link.send_large(udp, op, head, data),
            _ => link.send(op, head, data),
        }
    }

    /// Send without waiting for the answer. If this fails, [`Self::wait`]
    /// sends it again.
    fn start(&self, op: Op, head: Encoder, data: Vec<u8>) -> Sent {
        let head = head.into_bytes();
        let answer = self.link().ok().and_then(|link| {
            let answer = self.send(&link, op, &head, &data).ok()?;
            Some((link, answer))
        });
        Sent {
            op,
            head,
            data,
            answer,
            retried: false,
        }
    }

    fn wait(&self, sent: &mut Sent) -> io::Result<Vec<u8>> {
        let mut attempt = 0;
        loop {
            let error = match sent.answer.take() {
                Some((link, answer)) => match answer.recv() {
                    Ok((DONE, result)) => return Ok(result),
                    Ok((_, error)) => return Err(failure(&error)),
                    Err(mpsc::RecvError) => {
                        self.drop_link(&link);
                        lost()
                    }
                },
                None => {
                    let link = match self.link() {
                        Err(error) if !self.connected.load(Ordering::Relaxed) => return Err(error),
                        link => link,
                    };
                    let answer = link.and_then(|link| {
                        match self.send(&link, sent.op, &sent.head, &sent.data) {
                            Ok(answer) => Ok((link, answer)),
                            Err(error) => {
                                self.drop_link(&link);
                                Err(error)
                            }
                        }
                    });
                    match answer {
                        Ok(answer) => {
                            sent.answer = Some(answer);
                            continue;
                        }
                        Err(error) => error,
                    }
                }
            };
            attempt += 1;
            if attempt == ATTEMPTS {
                return Err(error);
            }
            sent.retried = true;
            // 0.1 s, then twice as long each time.
            // Fuzzing has no server to wait for.
            if !cfg!(fuzzing) {
                thread::sleep(Duration::from_millis(50 << attempt));
            }
        }
    }

    fn call(&self, op: Op, head: Encoder) -> io::Result<Vec<u8>> {
        self.wait(&mut self.start(op, head, Vec::new()))
    }

    fn stat(&self, name: &str) -> io::Result<ObjectStat> {
        key::check(name)?;
        let mut head = Encoder::new();
        head.str(name);
        let result = self.call(Op::Stat, head)?;
        get_stat(&mut Decoder::new(&result))
    }
}

fn get_stat(input: &mut Decoder<'_>) -> io::Result<ObjectStat> {
    Ok(ObjectStat {
        size: input.var().map_err(bad)?,
        modified: get_time(input)?,
    })
}

/// The size of an object, and a piece of it.
fn sized(answer: &[u8]) -> io::Result<(u64, Vec<u8>)> {
    let mut answer = Decoder::new(answer);
    Ok((answer.var().map_err(bad)?, answer.rest().to_vec()))
}

/// Reads one object in chunks, and asks for the next ones early when it is
/// read in order.
struct Ahead {
    shared: Arc<Shared>,
    name: String,
    size: u64,
    /// Where the last range ended.
    end: u64,
    /// Chunks from this one on have been asked for.
    first: u64,
    chunks: VecDeque<Chunk>,
}

enum Chunk {
    Coming(Sent),
    Here(Vec<u8>),
}

impl Ahead {
    fn ask(&self, chunk: u64) -> Sent {
        let start = chunk * CHUNK as u64;
        let mut head = Encoder::new();
        head.str(&self.name)
            .var(start)
            .var(self.size.saturating_sub(start).min(CHUNK as u64));
        self.shared.start(Op::Read, head, Vec::new())
    }

    fn read(&mut self, range: Range<u64>) -> io::Result<Vec<u8>> {
        let size = CHUNK as u64;
        let (first, end) = (range.start / size, range.end.div_ceil(size));
        let known = self.first..=self.first + self.chunks.len() as u64;
        if !known.contains(&first) {
            self.chunks.clear();
            self.first = first;
        }
        while self.first < first {
            self.chunks.pop_front();
            self.first += 1;
        }
        let mut until = end;
        if range.start == self.end && range.start > 0 {
            until = (end + AHEAD as u64).min(self.size.div_ceil(size));
        }
        while self.first + (self.chunks.len() as u64) < until {
            let sent = self.ask(self.first + self.chunks.len() as u64);
            self.chunks.push_back(Chunk::Coming(sent));
        }
        let mut data = Vec::with_capacity((range.end - range.start) as usize);
        for chunk in first..end {
            let chunk_data = self.chunks.pop_front().expect("it was asked for");
            self.first += 1;
            let got = match chunk_data {
                Chunk::Coming(mut sent) => sized(&self.shared.wait(&mut sent)?)?.1,
                Chunk::Here(data) => data,
            };
            let start = chunk * size;
            let from = (range.start.max(start) - start) as usize;
            let to = (range.end.min(start + size) - start) as usize;
            let part = got.get(from..to).ok_or_else(|| {
                io::Error::new(ErrorKind::UnexpectedEof, "the object became shorter")
            })?;
            data.extend_from_slice(part);
            // The next range can start in the middle of this one.
            if to < got.len() && chunk + 1 == end {
                self.chunks.push_front(Chunk::Here(got));
                self.first -= 1;
            }
        }
        self.end = range.end;
        Ok(data)
    }
}

/// Write-once objects on another computer that runs `xxbackup serve`.
pub struct ServeStore {
    shared: Arc<Shared>,
}

impl ServeStore {
    /// Open `ssh://[USER@]HOST[:PORT]/PATH` with the system's `ssh`. Set
    /// `XXB_SSH` to use another program.
    pub fn open(address: &str) -> io::Result<Self> {
        let program = std::env::var_os("XXB_SSH").filter(|program| !program.is_empty());
        Self::with_program(address, program.unwrap_or_else(|| "ssh".into()))
    }

    pub fn with_program(address: &str, program: OsString) -> io::Result<Self> {
        let (address, udp) = crate::over_udp(address);
        let target = Target::parse("ssh://", &address)?;
        let path = target.root.clone();
        let (alias, asked) = (target.clone(), program.clone());
        let connect = move || {
            let mut process = Command::new(&program)
                .args(target.arguments())
                .args(["--", &target.host, "xxbackup serve"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .map_err(|error| {
                    io::Error::new(error.kind(), format!("cannot run ssh: {error}"))
                })?;
            Ok(Connection {
                input: Box::new(process.stdout.take().expect("it is piped")),
                output: Box::new(process.stdin.take().expect("it is piped")),
                process: Some(process),
            })
        };
        let store = Self::with_connection(&path, connect);
        Ok(if udp {
            store.with_udp(move || alias.real_host(&asked))
        } else {
            store
        })
    }

    /// Send large objects over UDP if the server allows it. `host` tells where the server is.
    pub fn with_udp(self, host: impl Fn() -> String + Send + Sync + 'static) -> Self {
        let mut shared = Arc::into_inner(self.shared).expect("nothing is open yet");
        shared.udp = Some(Arc::new(Udp {
            host: Box::new(host),
            failed: AtomicU32::new(0),
        }));
        Self {
            shared: Arc::new(shared),
        }
    }

    /// Use another way to a server. `connect` is called again when the
    /// connection is lost.
    pub fn with_connection(
        path: &str,
        connect: impl Fn() -> io::Result<Connection> + Send + Sync + 'static,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                connect: Box::new(connect),
                path: path.to_owned(),
                udp: None,
                link: Mutex::new(None),
                connected: AtomicBool::new(false),
            }),
        }
    }

    fn open_object(&self, name: &str) -> io::Result<Window> {
        key::check(name)?;
        let first = if crate::read_in_pieces(name) {
            0
        } else {
            CHUNK as u64
        };
        let mut head = Encoder::new();
        head.str(name).var(0).var(first);
        let (size, data) = sized(&self.shared.call(Op::Read, head)?)?;
        // Then the first chunk is here already.
        let chunks = if first > 0 && data.len() as u64 == size.min(first) {
            VecDeque::from([Chunk::Here(data)])
        } else {
            VecDeque::new()
        };
        let ahead = Mutex::new(Ahead {
            shared: Arc::clone(&self.shared),
            name: name.to_owned(),
            size,
            end: 0,
            first: 0,
            chunks,
        });
        Ok(Window::new(size, move |range| {
            ahead.lock().unwrap().read(range)
        }))
    }

    /// Names of which the server sends some at a time, sorted.
    fn names(&self, op: Op, request: impl Fn(&mut Encoder)) -> io::Result<Vec<String>> {
        let names = self.pages(op, request, |_| Ok(()))?;
        Ok(names.into_iter().map(|(name, ())| name).collect())
    }

    /// The same with what comes after each name.
    fn pages<T>(
        &self,
        op: Op,
        request: impl Fn(&mut Encoder),
        more: impl Fn(&mut Decoder<'_>) -> io::Result<T>,
    ) -> io::Result<Vec<(String, T)>> {
        let mut names: Vec<(String, T)> = Vec::new();
        loop {
            let mut head = Encoder::new();
            request(&mut head);
            head.str(names.last().map_or("", |(name, _)| name));
            let result = self.shared.call(op, head)?;
            let mut result = Decoder::new(&result);
            if result.is_empty() {
                return Ok(names);
            }
            while !result.is_empty() {
                let name = result.text().map_err(bad)?;
                if names.last().is_some_and(|(last, _)| *last >= name) {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "the server lists objects out of order",
                    ));
                }
                names.push((name, more(&mut result)?));
            }
        }
    }

    /// Send the first chunk and the rest of a large object. Gives its size
    /// and digest.
    fn upload(
        &self,
        id: &str,
        first: Vec<u8>,
        data: &mut dyn Read,
        hasher: &mut blake3::Hasher,
        size: &mut u64,
    ) -> io::Result<()> {
        let mut sent = VecDeque::new();
        let mut chunk = first;
        while !chunk.is_empty() {
            hasher.update(&chunk);
            let length = chunk.len();
            let mut head = Encoder::new();
            head.str(id).var(*size);
            *size += length as u64;
            if sent.len() == AHEAD {
                self.shared
                    .wait(&mut sent.pop_front().expect("it is not empty"))?;
            }
            sent.push_back(self.shared.start(Op::Write, head, chunk));
            chunk = if length < CHUNK {
                Vec::new()
            } else {
                read_chunk(data, CHUNK)?
            };
        }
        for mut sent in sent {
            self.shared.wait(&mut sent)?;
        }
        Ok(())
    }
}

impl Store for ServeStore {
    fn open(&self, name: &str) -> io::Result<Box<dyn Object>> {
        Ok(Box::new(self.open_object(name)?))
    }

    fn put_once(&self, name: &str, data: &mut dyn Read) -> io::Result<()> {
        key::check(name)?;
        let first = read_chunk(data, CHUNK)?;
        let mut size = first.len() as u64;
        let mut head = Encoder::new();
        let (mut last, b3) = if first.len() < CHUNK {
            let b3 = blake3::hash(&first);
            head.str(name).raw(b3.as_bytes());
            (self.shared.start(Op::Put, head, first), b3)
        } else {
            let id = crate::random_name("")?;
            let mut hasher = blake3::Hasher::new();
            size = 0;
            let sent = self.upload(&id, first, data, &mut hasher, &mut size);
            let abort = || {
                let mut head = Encoder::new();
                head.str(&id);
                let _ = self.shared.call(Op::Abort, head);
            };
            if let Err(error) = sent {
                abort();
                return Err(error);
            }
            let b3 = hasher.finalize();
            head.str(&id).str(name).var(size).raw(b3.as_bytes());
            let mut publish = self.shared.start(Op::Publish, head, Vec::new());
            match self.shared.wait(&mut publish) {
                Ok(_) => return Ok(()),
                Err(error) => {
                    abort();
                    // The first attempt can have succeeded without an answer.
                    if publish.retried
                        && matches!(error.kind(), ErrorKind::NotFound | ErrorKind::AlreadyExists)
                    {
                        let found = self
                            .open_object(name)
                            .and_then(|mut object| holds(&mut object, size, &b3));
                        match found {
                            Ok(true) => return Ok(()),
                            Ok(false) => {}
                            Err(other) if other.kind() == ErrorKind::NotFound => {}
                            Err(other) => return Err(other),
                        }
                    }
                    return Err(error);
                }
            }
        };
        match self.shared.wait(&mut last) {
            Err(error)
                if last.retried
                    && error.kind() == ErrorKind::AlreadyExists
                    && holds(&mut self.open_object(name)?, size, &b3)? =>
            {
                Ok(())
            }
            result => result.map(drop),
        }
    }

    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        self.names(Op::Names, |head| {
            head.var(1);
        })
    }

    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        self.names(Op::Names, |head| {
            head.var(0);
        })
    }
}

impl Backend for ServeStore {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            atomic_create: true,
            range_read: true,
            object_lock: false,
            storage_classes: false,
        }
    }

    fn get_range(&self, name: &str, range: Range<u64>) -> io::Result<Box<dyn Read>> {
        Ok(Box::new(self.open_object(name)?.only(range)?))
    }

    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        key::check_prefix(prefix)?;
        self.names(Op::List, |head| {
            head.str(prefix);
        })
    }

    fn list_stats(&self, prefix: &str) -> io::Result<Vec<(String, ObjectStat)>> {
        key::check_prefix(prefix)?;
        let request = |head: &mut Encoder| {
            head.str(prefix);
        };
        self.pages(Op::ListStats, request, get_stat)
    }

    fn delete(&self, name: &str) -> io::Result<()> {
        key::check(name)?;
        let mut head = Encoder::new();
        head.str(name);
        let mut sent = self.shared.start(Op::Delete, head, Vec::new());
        match self.shared.wait(&mut sent) {
            // The answer to the first attempt was lost.
            Err(error) if sent.retried && error.kind() == ErrorKind::NotFound => Ok(()),
            result => result.map(drop),
        }
    }

    fn stat(&self, name: &str) -> io::Result<ObjectStat> {
        self.shared.stat(name)
    }

    fn clean(&self, before: SystemTime) -> io::Result<u64> {
        let mut head = Encoder::new();
        put_time(&mut head, before);
        let result = self.shared.call(Op::Clean, head)?;
        Decoder::new(&result).var().map_err(bad)
    }
}
