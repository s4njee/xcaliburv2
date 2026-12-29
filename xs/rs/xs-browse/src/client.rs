//! The client end of a browse session. Blocking and thread-safe: any number of threads may ask
//! at once, and each waits only for its own replies.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use xs_wire::frame::{read_frame_with_limit, write_frame};
use xs_wire::{Decoder, Encoder};

use crate::{
    Attributes, Entry, Failure, OpenHow, Replace, Space, CANCEL, CLOSE, COPIED, COPY, DATA, END, ENTRIES, ENTRY, ERROR, HARDLINK,
    HELLO, LIST, MAX_READ, MAX_REPLY, MAX_WRITE, MKDIR, OLDEST, OPEN, OPENED, READ, REMOVE, RENAME, SETATTR, SPACE, STAT, STATFS,
    SYMLINK, SYNC, SYNCDIR, VERSION, WRITE, WRITE_ENV,
};

/// How long the server may take to start (ssh's own connect timeout is shorter).
const START: Duration = Duration::from_secs(30);
/// How long a request may go without a reply frame before it is given up.
const QUIET: Duration = Duration::from_secs(60);
/// How long a file may take to reach a slow disk.
const SYNCING: Duration = Duration::from_secs(600);
/// The last bytes of the server's stderr kept for error messages.
const STDERR_TAIL: usize = 4096;

/// Where a session goes.
#[derive(Clone, Debug)]
pub enum Target {
    /// A host from `~/.config/xcalibur/hosts.toml`.
    Host(x_hosts::Host),
    /// An ssh destination: an address, `user@address`, or an `~/.ssh/config` alias.
    Ssh(String),
}

impl Target {
    /// `name` as hosts.toml names it, else as an ssh destination.
    pub fn resolve(name: &str) -> io::Result<Target> {
        let hosts = x_hosts::Hosts::load().map_err(|error| io::Error::other(error.to_string()))?;
        match hosts.as_ref().and_then(|hosts| hosts.get(name)) {
            Some(host) if host.is_local() => Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{name} is this machine"))),
            Some(host) => Ok(Target::Host(host.clone())),
            None => Ok(Target::Ssh(name.to_owned())),
        }
    }

    /// The name to show: the host's, or the destination.
    pub fn label(&self) -> &str {
        match self {
            Target::Host(host) => &host.name,
            Target::Ssh(destination) => destination,
        }
    }

    /// The ssh command that starts `xs --browse` there. ssh's private config for it goes in
    /// `config_dir`; `program` names the remote xs when it is not on the usual paths, else
    /// this machine's `$XSYNC_REMOTE_PATH` does (as for xs transfers), else the remote's.
    pub fn command(&self, config_dir: &Path, program: Option<&OsStr>) -> io::Result<Command> {
        let local = std::env::var_os("XSYNC_REMOTE_PATH");
        let program = program.or(local.as_deref());
        let ssh = match self {
            Target::Host(host) => x_hosts::ssh::Ssh::for_host(config_dir, host)?,
            Target::Ssh(destination) => x_hosts::ssh::Ssh::new(config_dir, &config_name(destination), destination)?,
        };
        Ok(ssh.command_os(&lookup_script(program)))
    }
}

/// A file name for a destination's ssh config.
fn config_name(destination: &str) -> String {
    let clean: String = destination
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '-' | '_' => c,
            _ => '_',
        })
        .collect();
    format!("browse-{clean}")
}

/// The remote script: `program` if given, then `xs-rs` on the PATH and `~/.local/bin/xs-rs`
/// (the name before MONO-7, which `xs --install` now links to `xs`), `$XSYNC_REMOTE_PATH`, then
/// `xs` the same two ways; exit 127 when none is there. An `xs` that is the retired C++ engine
/// refuses `--browse`, which the session reports. The session may change files; an xs from before
/// that ignores the variable, and says so in its hello.
pub fn lookup_script(program: Option<&OsStr>) -> OsString {
    let mut script = OsString::from(format!("set -- --browse; export {WRITE_ENV}=1; "));
    if let Some(program) = program.filter(|p| !p.is_empty()) {
        script.push("p=");
        script.push(x_hosts::ssh::sh_quote_os(program));
        script.push(
            "; case \"$p\" in '~/'*) p=\"$HOME/${p#??}\";; esac; \
             if [ -x \"$p\" ]; then exec \"$p\" \"$@\"; fi; ",
        );
    }
    script.push(
        "if command -v xs-rs >/dev/null 2>&1; then exec xs-rs \"$@\"; fi; \
         if [ -x \"$HOME/.local/bin/xs-rs\" ]; then exec \"$HOME/.local/bin/xs-rs\" \"$@\"; fi; \
         p=${XSYNC_REMOTE_PATH:-}; case \"$p\" in '~/'*) p=\"$HOME/${p#??}\";; esac; \
         if [ -n \"$p\" ] && [ -x \"$p\" ]; then exec \"$p\" \"$@\"; fi; \
         if command -v xs >/dev/null 2>&1; then exec xs \"$@\"; fi; \
         if [ -x \"$HOME/.local/bin/xs\" ]; then exec \"$HOME/.local/bin/xs\" \"$@\"; fi; exit 127",
    );
    script
}

enum Reply {
    Entry(Entry),
    Entries(Vec<Entry>),
    Data(u64, Vec<u8>),
    Space(Space),
    Opened(u64),
    Copied(u64),
    End,
    Error(Failure, String),
}

impl Reply {
    fn last(&self) -> bool {
        !matches!(self, Reply::Entries(_) | Reply::Data(..))
    }
}

struct Shared {
    writer: Mutex<Box<dyn Write + Send>>,
    next: AtomicU64,
    pending: Mutex<HashMap<u64, mpsc::Sender<Reply>>>,
    /// Why the connection ended, once it has.
    closed: Mutex<Option<String>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    label: String,
}

impl Shared {
    fn gone(&self) -> io::Error {
        let why = self.closed.lock().unwrap().clone();
        let tail = tail_text(&self.stderr.lock().unwrap());
        let mut message = format!("the connection to {} closed", self.label);
        if let Some(why) = why.filter(|w| !w.is_empty()) {
            message.push_str(&format!(" ({why})"));
        }
        if !tail.is_empty() {
            message.push_str(&format!(": {tail}"));
        }
        io::Error::new(io::ErrorKind::ConnectionAborted, message)
    }
}

/// The last line or two of what the server said on stderr.
fn tail_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines[lines.len().saturating_sub(2)..].join(" · ")
}

/// An open browse session.
pub struct Client {
    shared: Arc<Shared>,
    child: Mutex<Option<Child>>,
    home: Vec<u8>,
    server_version: String,
    max_read: u64,
    writes: bool,
}

impl Client {
    /// Open a session to `target` (see [`Target::command`]).
    pub fn connect(target: &Target, config_dir: &Path, program: Option<&OsStr>) -> io::Result<Client> {
        Client::spawn(target.command(config_dir, program)?, target.label())
    }

    /// Open a session by running `command`, whose stdin and stdout reach `xs --browse`.
    pub fn spawn(mut command: Command, label: &str) -> io::Result<Client> {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let kept = Arc::new(Mutex::new(Vec::new()));
        let keep = kept.clone();
        thread::Builder::new().name("xs-browse-stderr".into()).spawn(move || {
            let mut buffer = [0u8; 1024];
            while let Ok(n) = stderr.read(&mut buffer) {
                if n == 0 {
                    break;
                }
                let mut kept = keep.lock().unwrap();
                kept.extend_from_slice(&buffer[..n]);
                let over = kept.len().saturating_sub(STDERR_TAIL);
                kept.drain(..over);
            }
        })?;
        match Client::start(stdout, stdin, kept.clone(), label) {
            Ok(mut client) => {
                client.child = Mutex::new(Some(child));
                Ok(client)
            }
            Err(error) => {
                let _ = child.kill();
                let status = child.wait().ok();
                // Let the stderr thread take what the server said before it went.
                thread::sleep(Duration::from_millis(50));
                Err(explain(error, status, &kept.lock().unwrap(), label))
            }
        }
    }

    /// Open a session over a stream already connected to a server (tests, other transports).
    pub fn over(input: impl Read + Send + 'static, output: impl Write + Send + 'static, label: &str) -> io::Result<Client> {
        Client::start(input, output, Arc::default(), label)
    }

    fn start(
        mut input: impl Read + Send + 'static,
        mut output: impl Write + Send + 'static,
        stderr: Arc<Mutex<Vec<u8>>>,
        label: &str,
    ) -> io::Result<Client> {
        let mut e = Encoder::new();
        e.var(VERSION).str("xs-browse");
        write_frame(&mut output, HELLO, &e.into_bytes())?;
        output.flush()?;
        // The hello is read on its own thread, so a server that never answers times out.
        let (answer, hello) = mpsc::channel();
        let reader = thread::Builder::new().name("xs-browse".into()).spawn(move || {
            let first = read_frame_with_limit(&mut input, MAX_REPLY);
            let _ = answer.send(first.map(|frame| (frame, ())));
            input
        })?;
        let frame = match hello.recv_timeout(START) {
            Ok(Ok((Some(frame), ()))) => frame,
            Ok(Ok((None, ()))) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            Ok(Err(error)) => return Err(io::Error::other(error.to_string())),
            Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, format!("{label} didn't answer"))),
        };
        let input = reader.join().map_err(|_| io::Error::other("reader failed"))?;
        if frame.kind != HELLO {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the remote program doesn't speak the browse protocol"));
        }
        let mut d = Decoder::new(&frame.payload);
        let bad = |e: xs_wire::DecodeError| io::Error::new(io::ErrorKind::InvalidData, e.to_string());
        let version = d.var().map_err(bad)?;
        if version < OLDEST {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{label} speaks browse version {version}; {OLDEST} is needed"),
            ));
        }
        let max_read = d.var().map_err(bad)?.clamp(4096, MAX_READ);
        let home = d.str().map_err(bad)?.to_vec();
        let server_version = d.text().map_err(bad)?;
        let writes = version >= 2 && d.byte().map_err(bad)? != 0;

        let shared = Arc::new(Shared {
            writer: Mutex::new(Box::new(output)),
            next: AtomicU64::new(1),
            pending: Mutex::default(),
            closed: Mutex::default(),
            stderr,
            label: label.to_owned(),
        });
        let reading = shared.clone();
        thread::Builder::new().name("xs-browse".into()).spawn(move || read_replies(input, &reading))?;
        Ok(Client { shared, child: Mutex::new(None), home, server_version, max_read, writes })
    }

    /// The remote user's home folder.
    pub fn home(&self) -> &[u8] {
        &self.home
    }

    /// The remote xs's version.
    pub fn server_version(&self) -> &str {
        &self.server_version
    }

    /// The longest single read the server serves.
    pub fn max_read(&self) -> u64 {
        self.max_read
    }

    /// Whether the session may change files.
    pub fn writes(&self) -> bool {
        self.writes
    }

    /// The name shown for the other end.
    pub fn label(&self) -> &str {
        &self.shared.label
    }

    /// Whether the connection has ended.
    pub fn is_closed(&self) -> bool {
        self.shared.closed.lock().unwrap().is_some()
    }

    fn request(&self, kind: u8, build: impl FnOnce(&mut Encoder)) -> io::Result<Request<'_>> {
        if self.is_closed() {
            return Err(self.shared.gone());
        }
        let id = self.shared.next.fetch_add(1, Ordering::Relaxed);
        let (tell, replies) = mpsc::channel();
        self.shared.pending.lock().unwrap().insert(id, tell);
        let mut e = Encoder::new();
        e.var(id);
        build(&mut e);
        let sent = {
            let mut writer = self.shared.writer.lock().unwrap();
            write_frame(&mut *writer, kind, &e.into_bytes()).and_then(|()| writer.flush())
        };
        if let Err(error) = sent {
            self.shared.pending.lock().unwrap().remove(&id);
            *self.shared.closed.lock().unwrap() = Some(error.to_string());
            return Err(self.shared.gone());
        }
        Ok(Request { client: self, id, replies, done: false })
    }

    /// The item at `path`; with `follow`, what a final symlink points to.
    pub fn stat(&self, path: &[u8], follow: bool) -> io::Result<Entry> {
        let mut request = self.request(STAT, |e| {
            e.str(path).byte(u8::from(follow));
        })?;
        match request.next()? {
            Reply::Entry(entry) => Ok(entry),
            _ => Err(unexpected()),
        }
    }

    /// The folder at `path`, all of it.
    pub fn list(&self, path: &[u8]) -> io::Result<Vec<Entry>> {
        let mut all = Vec::new();
        self.list_each(path, |batch| all.extend(batch))?;
        Ok(all)
    }

    /// The folder at `path`, a batch at a time as the server sends them.
    pub fn list_each(&self, path: &[u8], mut each: impl FnMut(Vec<Entry>)) -> io::Result<()> {
        let mut request = self.request(LIST, |e| {
            e.str(path);
        })?;
        loop {
            match request.next()? {
                Reply::Entries(batch) => each(batch),
                Reply::End => return Ok(()),
                _ => return Err(unexpected()),
            }
        }
    }

    /// Up to `len` bytes of the file at `path` from `offset`; fewer only at the end of the file.
    pub fn read(&self, path: &[u8], offset: u64, len: u64) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        let mut at = offset;
        let end = offset.saturating_add(len);
        while at < end {
            let want = (end - at).min(self.max_read);
            let before = data.len();
            let mut request = self.request(READ, |e| {
                e.str(path).var(at).var(want);
            })?;
            loop {
                match request.next()? {
                    Reply::Data(from, bytes) if from == offset + data.len() as u64 => data.extend_from_slice(&bytes),
                    Reply::End => break,
                    _ => return Err(unexpected()),
                }
            }
            let got = (data.len() - before) as u64;
            if got < want {
                break;
            }
            at += got;
        }
        Ok(data)
    }

    /// A request that is done, or isn't.
    fn change(&self, kind: u8, within: Duration, build: impl FnOnce(&mut Encoder)) -> io::Result<()> {
        if !self.writes {
            // One from before version 2 would end the session over it.
            return Err(Failure::ReadOnly.into_error("this session is read-only"));
        }
        match self.request(kind, build)?.next_within(within)? {
            Reply::End => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// Open the file at `path` for changes, making it with `mode` if `how` says so. Close the
    /// handle with [`Client::close`].
    pub fn open(&self, path: &[u8], how: OpenHow, mode: u32) -> io::Result<u64> {
        if !self.writes {
            return Err(Failure::ReadOnly.into_error("this session is read-only"));
        }
        let mut request = self.request(OPEN, |e| {
            e.str(path).byte(how.byte()).var(u64::from(mode));
        })?;
        match request.next()? {
            Reply::Opened(handle) => Ok(handle),
            _ => Err(unexpected()),
        }
    }

    /// Write all of `data` at `offset`.
    pub fn write(&self, handle: u64, offset: u64, data: &[u8]) -> io::Result<()> {
        for (n, part) in data.chunks(MAX_WRITE).enumerate() {
            self.change(WRITE, QUIET, |e| {
                e.var(handle).var(offset + (n * MAX_WRITE) as u64).raw(part);
            })?;
        }
        Ok(())
    }

    /// Copy up to `len` bytes of the file at `path` into an open one, without them leaving the
    /// server. How much it copied: less than `len` for a long part, none at the file's end.
    pub fn copy_range(&self, path: &[u8], from: u64, handle: u64, to: u64, len: u64) -> io::Result<u64> {
        if !self.writes {
            return Err(Failure::ReadOnly.into_error("this session is read-only"));
        }
        let mut request = self.request(COPY, |e| {
            e.str(path).var(from).var(handle).var(to).var(len);
        })?;
        match request.next()? {
            Reply::Copied(count) if count <= len => Ok(count),
            _ => Err(unexpected()),
        }
    }

    /// Bring what was written to the disk there.
    pub fn sync(&self, handle: u64) -> io::Result<()> {
        self.change(SYNC, SYNCING, |e| {
            e.var(handle);
        })
    }

    pub fn close(&self, handle: u64) -> io::Result<()> {
        self.change(CLOSE, QUIET, |e| {
            e.var(handle);
        })
    }

    /// Bring a folder's names to the disk there.
    pub fn sync_dir(&self, path: &[u8]) -> io::Result<()> {
        self.change(SYNCDIR, SYNCING, |e| {
            e.str(path);
        })
    }

    /// Change the item at `path`, never what a link there points to; through `handle` if it is open.
    pub fn set_attributes(&self, path: &[u8], handle: Option<u64>, to: &Attributes) -> io::Result<()> {
        self.change(SETATTR, QUIET, |e| {
            e.str(path).var(handle.unwrap_or(0));
            to.put(e);
        })
    }

    pub fn make_dir(&self, path: &[u8], mode: u32) -> io::Result<()> {
        self.change(MKDIR, QUIET, |e| {
            e.str(path).var(u64::from(mode));
        })
    }

    /// Remove the file or link at `path`.
    pub fn remove_file(&self, path: &[u8]) -> io::Result<()> {
        self.change(REMOVE, QUIET, |e| {
            e.str(path).byte(0);
        })
    }

    /// Remove the folder at `path`, which must be empty.
    pub fn remove_dir(&self, path: &[u8]) -> io::Result<()> {
        self.change(REMOVE, QUIET, |e| {
            e.str(path).byte(1);
        })
    }

    pub fn rename(&self, from: &[u8], to: &[u8], replace: Replace) -> io::Result<()> {
        self.change(RENAME, QUIET, |e| {
            e.str(from).str(to).byte(replace.byte());
        })
    }

    /// Make a link at `path` that says `target`.
    pub fn symlink(&self, path: &[u8], target: &[u8]) -> io::Result<()> {
        self.change(SYMLINK, QUIET, |e| {
            e.str(path).str(target);
        })
    }

    pub fn hard_link(&self, from: &[u8], to: &[u8]) -> io::Result<()> {
        self.change(HARDLINK, QUIET, |e| {
            e.str(from).str(to);
        })
    }

    /// The space on the filesystem holding `path`.
    pub fn statfs(&self, path: &[u8]) -> io::Result<Space> {
        let mut request = self.request(STATFS, |e| {
            e.str(path);
        })?;
        match request.next()? {
            Reply::Space(space) => Ok(space),
            _ => Err(unexpected()),
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn unexpected() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "unexpected reply from the server")
}

/// One request in flight: its replies, and a cancel if it is dropped early.
struct Request<'a> {
    client: &'a Client,
    id: u64,
    replies: mpsc::Receiver<Reply>,
    done: bool,
}

impl Request<'_> {
    /// The next reply; the server's error as an I/O error.
    fn next(&mut self) -> io::Result<Reply> {
        self.next_within(QUIET)
    }

    fn next_within(&mut self, quiet: Duration) -> io::Result<Reply> {
        let reply = match self.replies.recv_timeout(quiet) {
            Ok(reply) => reply,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(io::Error::new(io::ErrorKind::TimedOut, format!("{} stopped answering", self.client.label())))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.done = true;
                return Err(self.client.shared.gone());
            }
        };
        if reply.last() {
            self.done = true;
        }
        match reply {
            Reply::Error(failure, message) => Err(failure.into_error(&message)),
            reply => Ok(reply),
        }
    }
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        // Given up (a timeout, or a reply it couldn't use): stop the server's work on it. Its
        // remaining replies are dropped as they arrive.
        self.client.shared.pending.lock().unwrap().remove(&self.id);
        let mut e = Encoder::new();
        e.var(self.id);
        let mut writer = self.client.shared.writer.lock().unwrap();
        let _ = write_frame(&mut *writer, CANCEL, &e.into_bytes()).and_then(|()| writer.flush());
    }
}

/// Hand each reply to its request until the connection ends.
fn read_replies(mut input: impl Read, shared: &Shared) {
    let why = loop {
        let frame = match read_frame_with_limit(&mut input, MAX_REPLY) {
            Ok(Some(frame)) => frame,
            Ok(None) => break String::new(),
            Err(error) => break error.to_string(),
        };
        let mut d = Decoder::new(&frame.payload);
        let parsed = (|| -> Result<(u64, Reply), xs_wire::DecodeError> {
            let id = d.var()?;
            let reply = match frame.kind {
                ENTRY => Reply::Entry(Entry::get(&mut d)?),
                ENTRIES => {
                    let count = d.var()?;
                    let mut batch = Vec::with_capacity(count.min(4096) as usize);
                    for _ in 0..count {
                        batch.push(Entry::get(&mut d)?);
                    }
                    Reply::Entries(batch)
                }
                DATA => {
                    let at = d.var()?;
                    Reply::Data(at, d.rest().to_vec())
                }
                SPACE => Reply::Space(Space::get(&mut d)?),
                OPENED => Reply::Opened(d.var()?),
                COPIED => Reply::Copied(d.var()?),
                END => Reply::End,
                ERROR => {
                    let failure = Failure::from_code(d.var()?);
                    Reply::Error(failure, d.text()?)
                }
                kind => return Err(xs_wire::DecodeError::Invalid(format!("unknown reply type {kind:#x}"))),
            };
            Ok((id, reply))
        })();
        let (id, reply) = match parsed {
            Ok(parsed) => parsed,
            Err(error) => break format!("protocol error: {error}"),
        };
        let mut pending = shared.pending.lock().unwrap();
        let last = reply.last();
        if let Some(tell) = pending.get(&id) {
            let _ = tell.send(reply);
        }
        if last {
            pending.remove(&id);
        }
    };
    *shared.closed.lock().unwrap() = Some(why);
    // Waiting requests see their channel close.
    shared.pending.lock().unwrap().clear();
}

/// Why a session couldn't start, in the words a user needs.
fn explain(error: io::Error, status: Option<std::process::ExitStatus>, stderr: &[u8], label: &str) -> io::Error {
    let said = tail_text(stderr);
    if status.and_then(|s| s.code()) == Some(127) && said.is_empty() {
        return io::Error::new(io::ErrorKind::NotFound, format!("xs isn't installed on {label}"));
    }
    if said.contains("--browse") && (said.contains("unknown option") || said.contains("unrecognized")) {
        return io::Error::new(io::ErrorKind::Unsupported, format!("the xs on {label} is too old to browse; update it there"));
    }
    if said.is_empty() {
        error
    } else {
        io::Error::new(error.kind(), said)
    }
}

/// The bytes of a Unix path, for the requests above.
#[cfg(unix)]
pub fn bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_bytes()
}
