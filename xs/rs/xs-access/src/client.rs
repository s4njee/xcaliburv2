//! The player's side.
//!
//! Dropping any of these futures stops its request on the server too.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{ConnectOptions, Connection, QuicTransportConfig, RecvStream, VarInt};
use iroh::{Endpoint, EndpointAddr};
use tokio::sync::Mutex;
use tokio::time::Instant;
use xs_wire::Decoder;

use crate::{
    read_frame, Changes, Code, Cursor, Entry, Error, Invitation, Request, Result, Root, ALPN, CHANGES, DATA, END, ENTRIES, ERROR,
    MAX_ANSWER, MAX_READ, NOT_ALLOWED, OPENED, ROOT, UNREADABLE,
};

/// What `xs-helper listen` answers to. Offered last, only to tell such a server from none at all:
/// one that knows none of a client's protocols refuses the handshake, and that does not always
/// reach the client, which then waits for its timeout.
const HELPER_ALPNS: [&[u8]; 3] = [b"xs-helper/5/aes", b"xs-helper/5", b"xs-helper/4"];

/// How long a request goes on trying while the server cannot be reached.
const PATIENCE: Duration = Duration::from_secs(60);
/// The first wait before trying again, doubled each time up to the last.
const WAITS: (Duration, Duration) = (Duration::from_millis(100), Duration::from_secs(4));

/// A server, and the connection to it, which is made again when it is lost.
///
/// Requests that fail go on trying for a minute; those that are refused return at once.
#[derive(Clone, Debug)]
pub struct Client {
    link: Arc<Link>,
    patience: Duration,
}

#[derive(Debug)]
struct Link {
    endpoint: Endpoint,
    server: EndpointAddr,
    now: Mutex<Option<Connection>>,
}

fn lost(error: impl std::fmt::Display) -> Error {
    Error::new(Code::Lost, format!("the connection to the server is gone: {error}"))
}

fn unexpected(kind: u8) -> Error {
    Error::new(Code::BadRequest, format!("the server's answer is not understood (frame {kind:#x})"))
}

/// The answer to one request, as it arrives.
#[derive(Debug)]
struct Answer {
    from: RecvStream,
    connection: Connection,
}

impl Answer {
    /// The next frame, or none after the last.
    async fn next(&mut self) -> Result<Option<(u8, Vec<u8>)>> {
        match read_frame(&mut self.from, MAX_ANSWER).await {
            Ok(Some((END, _))) => Ok(None),
            Ok(Some((ERROR, payload))) => Err(Error::get(&payload)?),
            Ok(Some(frame)) => Ok(Some(frame)),
            Ok(None) => Err(lost("an answer broke off")),
            Err(error) => Err(refused(&self.connection).unwrap_or_else(|| lost(error))),
        }
    }

    /// The payload of the only frame, which is of `kind`.
    async fn one(mut self, kind: u8) -> Result<Vec<u8>> {
        let (found, payload) = self.next().await?.ok_or_else(|| unexpected(END))?;
        if found != kind {
            return Err(unexpected(found));
        }
        self.end().await?;
        Ok(payload)
    }

    async fn end(mut self) -> Result<()> {
        self.next().await?.map_or(Ok(()), |(kind, _)| Err(unexpected(kind)))
    }
}

/// Whether the server closed the connection because it does not know this device.
fn refused(connection: &Connection) -> Option<Error> {
    use iroh::endpoint::ConnectionError::ApplicationClosed;
    match connection.close_reason() {
        Some(ApplicationClosed(close)) if close.error_code == NOT_ALLOWED.into() => {
            Some(Error::new(Code::Denied, "the server does not know this device: add its ID to the server's [clients]"))
        }
        _ => None,
    }
}

/// QUIC's settings: windows that let one 4K film through a slow Wi-Fi's round trips, and a lost
/// connection found within 15 seconds, but not for a Wi-Fi that is gone for five.
fn transport() -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .stream_receive_window(VarInt::from_u32(4 << 20))
        .receive_window(VarInt::from_u32(32 << 20))
        .keep_alive_interval(Duration::from_secs(4))
        .max_idle_timeout(Some(VarInt::from_u32(15_000).into()))
        .build()
}

async fn dial(endpoint: &Endpoint, server: &EndpointAddr) -> Result<Connection> {
    let failed = |error: &dyn std::fmt::Display| Error::new(Code::Lost, format!("cannot connect to the server: {error}"));
    let names = HELPER_ALPNS.iter().map(|name| name.to_vec()).collect();
    let options = ConnectOptions::new().with_additional_alpns(names).with_transport_config(transport());
    let connecting = endpoint.connect_with_opts(server.clone(), ALPN, options).await.map_err(|error| failed(&error))?;
    let connection = connecting.await.map_err(|error| failed(&error))?;
    if connection.alpn() != ALPN {
        connection.close(0u32.into(), b"looking for xs-access");
        return Err(Error::new(
            Code::BadRequest,
            "the server offers no folders: xs-helper serve is not what runs there, or is too old",
        ));
    }
    Ok(connection)
}

impl Link {
    async fn connection(&self) -> Result<Connection> {
        let mut now = self.now.lock().await;
        if let Some(connection) = now.as_ref().filter(|connection| connection.close_reason().is_none()) {
            return Ok(connection.clone());
        }
        let connection = dial(&self.endpoint, &self.server).await?;
        *now = Some(connection.clone());
        Ok(connection)
    }
}

async fn ask(connection: &Connection, request: Request) -> Result<Answer> {
    let gone = |error: &dyn std::fmt::Display| refused(connection).unwrap_or_else(|| lost(error));
    let (mut to, from) = connection.open_bi().await.map_err(|error| gone(&error))?;
    to.write_all(&request.frame().to_bytes()).await.map_err(|error| gone(&error))?;
    let _ = to.finish();
    Ok(Answer { from, connection: connection.clone() })
}

/// Doing something again until it works, is refused, or patience ends.
struct Tries {
    end: Instant,
    wait: Duration,
    last: Error,
    /// When a watch last lost its answer.
    last_loss: Option<Instant>,
}

impl Tries {
    /// Try `once`. The result, or none if it is worth another try, after a wait.
    async fn result<T>(&mut self, once: impl Future<Output = Result<T>>) -> Option<Result<T>> {
        match tokio::time::timeout_at(self.end, once).await {
            Ok(Err(error)) if !error.is_refusal() => self.last = error,
            Ok(done) => return Some(done),
            Err(_) => return Some(Err(self.last.clone())),
        }
        if Instant::now() + self.wait >= self.end {
            return Some(Err(self.last.clone()));
        }
        tokio::time::sleep(self.wait).await;
        self.wait = (self.wait * 2).min(WAITS.1);
        None
    }
}

impl Client {
    /// Connect to a server. This tries once: whether it can be reached at all is soon known.
    pub async fn connect(endpoint: &Endpoint, server: impl Into<EndpointAddr>) -> Result<Client> {
        let link = Link { endpoint: endpoint.clone(), server: server.into(), now: Mutex::default() };
        link.connection().await?;
        Ok(Client { link: Arc::new(link), patience: PATIENCE })
    }

    /// Have `server`, whose owner shows `invitation`, know this device from now on, as `name`, and
    /// connect to it.
    pub async fn pair(
        endpoint: &Endpoint,
        server: impl Into<EndpointAddr>,
        invitation: &Invitation,
        name: &str,
    ) -> Result<Client> {
        let server = server.into();
        let used = |error: Error| match error.code {
            // The server expects no device at all now.
            Code::Denied => Error::new(Code::Denied, "the code was used or is too old: have a new one shown"),
            _ => error,
        };
        let connection = dial(endpoint, &server).await?;
        let request = Request::Pair { code: invitation.code.clone(), name: name.into() };
        let paired = async { ask(&connection, request).await?.end().await }.await;
        connection.close(0u32.into(), b"");
        paired.map_err(used)?;
        Client::connect(endpoint, server).await
    }

    /// Go on trying for `patience` instead of a minute.
    pub fn with_patience(self, patience: Duration) -> Client {
        Client { patience, ..self }
    }

    fn tries(&self) -> Tries {
        let last = Error::new(Code::Lost, "the server does not answer");
        Tries { end: Instant::now() + self.patience, wait: WAITS.0, last, last_loss: None }
    }

    /// What the server offers this device.
    pub async fn roots(&self) -> Result<Vec<Root>> {
        let mut tries = self.tries();
        loop {
            let once = async {
                let connection = self.link.connection().await?;
                let mut answer = ask(&connection, Request::Roots).await?;
                let mut roots = Vec::new();
                while let Some((kind, payload)) = answer.next().await? {
                    // A kind of frame that a later server adds is passed over.
                    if kind == ROOT {
                        let mut d = Decoder::new(&payload);
                        roots.push(Root { name: d.text()?, kind: d.text()?, watched: d.byte()? != 0 });
                    }
                }
                Ok(roots)
            };
            if let Some(done) = tries.result(once).await {
                return done;
            }
        }
    }

    pub async fn stat(&self, root: &str, path: impl AsRef<[u8]>) -> Result<Entry> {
        let request = Request::Stat { root: root.into(), path: path.as_ref().into() };
        let mut tries = self.tries();
        loop {
            let once = async {
                let connection = self.link.connection().await?;
                let payload = ask(&connection, request.clone()).await?.one(ENTRIES).await?;
                Ok(Entry::get(&mut Decoder::new(&payload))?)
            };
            if let Some(done) = tries.result(once).await {
                return done;
            }
        }
    }

    /// What is in a folder; with `recursive`, in every folder below it too. A listing that breaks
    /// off half way is an error: what came may have changed by the time of another.
    pub async fn list(&self, root: &str, path: impl AsRef<[u8]>, recursive: bool) -> Result<Listing> {
        let request = Request::List { root: root.into(), path: path.as_ref().into(), recursive };
        let mut tries = self.tries();
        loop {
            let once = async { ask(&self.link.connection().await?, request.clone()).await };
            if let Some(answer) = tries.result(once).await {
                return Ok(Listing { answer: answer?, unreadable: Vec::new() });
            }
        }
    }

    /// Follow what changes in a root, from `cursor`, or from now on. With no cursor, or one that
    /// the server cannot go on from, the first answer is to list everything.
    pub fn watch(&self, root: &str, cursor: Option<Cursor>) -> Watch {
        Watch { client: self.clone(), root: root.into(), cursor, answer: None }
    }

    pub async fn open(&self, root: &str, path: impl AsRef<[u8]>) -> Result<File> {
        let request = Request::Open { root: root.into(), path: path.as_ref().into() };
        let mut tries = self.tries();
        loop {
            let once = async { opened(&self.link.connection().await?, &request).await };
            if let Some(done) = tries.result(once).await {
                let (open, entry) = done?;
                return Ok(File { client: self.clone(), request, entry, open: Mutex::new(open) });
            }
        }
    }
}

/// Changes in a root, as they happen.
#[derive(Debug)]
pub struct Watch {
    client: Client,
    root: String,
    cursor: Option<Cursor>,
    answer: Option<Answer>,
}

impl Watch {
    /// The next changes, however long that takes. After a lost connection it goes on where it was.
    /// Dropping the future loses nothing.
    pub async fn next(&mut self) -> Result<Changes> {
        let mut tries = self.client.tries();
        loop {
            // Taken while it is waited for: half a frame may have been read when this is dropped.
            let once = match self.answer.take() {
                Some(answer) => Ok(answer),
                None => {
                    let request = Request::Watch { root: self.root.clone(), cursor: self.cursor };
                    let once = async { ask(&self.client.link.connection().await?, request).await };
                    match tries.result(once).await {
                        Some(done) => done,
                        None => continue,
                    }
                }
            };
            let mut answer = once?;
            let error = match answer.next().await {
                Ok(Some((CHANGES, payload))) => {
                    let changes = Changes::get(&payload)?;
                    self.cursor = Some(changes.cursor);
                    self.answer = Some(answer);
                    return Ok(changes);
                }
                // A kind of frame that a later server adds is passed over.
                Ok(Some(_)) => {
                    self.answer = Some(answer);
                    continue;
                }
                Ok(None) => Error::new(Code::Lost, "the server stopped watching"),
                Err(error) if error.is_refusal() => return Err(error),
                Err(error) => error,
            };
            // It may have waited for hours: patience starts with the loss.
            if !matches!(tries.last_loss, Some(at) if at.elapsed() < self.client.patience) {
                tries = self.client.tries();
            }
            tries.last_loss = Some(Instant::now());
            if let Some(gave_up) = tries.result(async { Err::<(), _>(error) }).await {
                gave_up?;
            }
        }
    }
}

/// A file's handle, and the connection that knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Open {
    connection: usize,
    handle: u64,
}

async fn opened(connection: &Connection, request: &Request) -> Result<(Open, Entry)> {
    let payload = ask(connection, request.clone()).await?.one(OPENED).await?;
    let mut d = Decoder::new(&payload);
    Ok((Open { connection: connection.stable_id(), handle: d.var()? }, Entry::get(&mut d)?))
}

/// A listing, as it arrives.
pub struct Listing {
    answer: Answer,
    /// The folders whose content is missing, and why. Complete once [`Listing::next`] gave none.
    pub unreadable: Vec<(Vec<u8>, Error)>,
}

impl Listing {
    /// Some more entries, or none after the last.
    pub async fn next(&mut self) -> Result<Option<Vec<Entry>>> {
        while let Some((kind, payload)) = self.answer.next().await? {
            let mut d = Decoder::new(&payload);
            match kind {
                ENTRIES => {
                    let mut entries = Vec::new();
                    while !d.is_empty() {
                        entries.push(Entry::get(&mut d)?);
                    }
                    return Ok(Some(entries));
                }
                UNREADABLE => self.unreadable.push((d.str()?.to_vec(), Error::get(d.rest())?)),
                _ => {}
            }
        }
        Ok(None)
    }

    pub async fn all(&mut self) -> Result<Vec<Entry>> {
        let mut all = Vec::new();
        while let Some(entries) = self.next().await? {
            all.extend(entries);
        }
        Ok(all)
    }
}

/// An open file. It stays the same file if another takes its name, for as long as the connection
/// lasts. After that it is opened again, and if it is another one then, reading is refused.
#[derive(Debug)]
pub struct File {
    client: Client,
    request: Request,
    entry: Entry,
    open: Mutex<Open>,
}

impl File {
    pub fn entry(&self) -> &Entry {
        &self.entry
    }

    /// The handle on `connection`, which is not `stale`: opened again if need be.
    async fn handle(&self, connection: &Connection, stale: Option<Open>) -> Result<Open> {
        // Held meanwhile, so that several reads open it only once.
        let mut open = self.open.lock().await;
        if open.connection != connection.stable_id() || stale == Some(*open) {
            let (again, entry) = opened(connection, &self.request).await?;
            if (entry.identity, entry.size) != (self.entry.identity, self.entry.size) {
                let _ = ask(connection, Request::Close { handle: again.handle }).await;
                return Err(Error::new(Code::Changed, "the file has changed since it was opened"));
            }
            *open = again;
        }
        Ok(*open)
    }

    /// `length` bytes from `offset`, at most [`MAX_READ`]; fewer only at the file's end.
    pub async fn read_at(&self, offset: u64, length: u64) -> Result<Vec<u8>> {
        let length = length.min(MAX_READ);
        let mut tries = self.client.tries();
        loop {
            let once = async {
                let connection = self.client.link.connection().await?;
                let open = self.handle(&connection, None).await?;
                match read(&connection, open.handle, offset, length).await {
                    // The server closes the files not read for longest.
                    Err(error) if error.code == Code::NoHandle => {
                        let open = self.handle(&connection, Some(open)).await?;
                        read(&connection, open.handle, offset, length).await
                    }
                    done => done,
                }
            };
            if let Some(done) = tries.result(once).await {
                return done;
            }
        }
    }

    /// Close it on the server, which otherwise does so when the connection ends.
    pub async fn close(self) -> Result<()> {
        let open = *self.open.lock().await;
        let connection = self.client.link.now.lock().await.clone();
        match connection.filter(|connection| connection.stable_id() == open.connection && connection.close_reason().is_none()) {
            Some(connection) => ask(&connection, Request::Close { handle: open.handle }).await?.end().await,
            None => Ok(()),
        }
    }
}

async fn read(connection: &Connection, handle: u64, offset: u64, length: u64) -> Result<Vec<u8>> {
    let mut answer = ask(connection, Request::Read { handle, offset, length }).await?;
    let mut data = Vec::with_capacity(length as usize);
    while let Some((kind, payload)) = answer.next().await? {
        if kind != DATA || data.len() + payload.len() > length as usize {
            return Err(unexpected(kind));
        }
        data.extend_from_slice(&payload);
    }
    Ok(data)
}
