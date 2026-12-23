//! The player's side.
//!
//! Dropping any of these futures stops its request on the server too.

use iroh::endpoint::{ConnectOptions, Connection, RecvStream};
use iroh::{Endpoint, EndpointAddr};
use xs_wire::Decoder;

use crate::{read_frame, Code, Entry, Error, Request, Result, Root, ALPN, DATA, END, ENTRIES, ERROR, MAX_ANSWER, MAX_READ, NOT_ALLOWED, OPENED, ROOT, UNREADABLE};

/// What `xs-helper listen` answers to. Offered last, only to tell such a server from none at all:
/// one that knows none of a client's protocols refuses the handshake, and that does not always
/// reach the client, which then waits for its timeout.
const HELPER_ALPNS: [&[u8]; 3] = [b"xs-helper/5/aes", b"xs-helper/5", b"xs-helper/4"];

/// A connection to a server.
#[derive(Clone, Debug)]
pub struct Client {
    connection: Connection,
}

fn lost(error: impl std::fmt::Display) -> Error {
    Error::new(Code::Lost, format!("the connection to the server is gone: {error}"))
}

fn unexpected(kind: u8) -> Error {
    Error::new(Code::Failed, format!("the server's answer is not understood (frame {kind:#x})"))
}

/// The answer to one request, as it arrives.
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

impl Client {
    pub async fn connect(endpoint: &Endpoint, server: impl Into<EndpointAddr>) -> Result<Client> {
        let failed = |error: &dyn std::fmt::Display| Error::new(Code::Lost, format!("cannot connect to the server: {error}"));
        let names = HELPER_ALPNS.iter().map(|name| name.to_vec()).collect();
        let options = ConnectOptions::new().with_additional_alpns(names);
        let connecting = endpoint.connect_with_opts(server, ALPN, options).await.map_err(|error| failed(&error))?;
        let connection = connecting.await.map_err(|error| failed(&error))?;
        if connection.alpn() != ALPN {
            connection.close(0u32.into(), b"looking for xs-access");
            return Err(Error::new(Code::BadRequest, "the server offers no folders: xs-helper serve is not what runs there, or is too old"));
        }
        Ok(Client { connection })
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    async fn ask(&self, request: Request) -> Result<Answer> {
        let gone = |error: &dyn std::fmt::Display| refused(&self.connection).unwrap_or_else(|| lost(error));
        let (mut to, from) = self.connection.open_bi().await.map_err(|error| gone(&error))?;
        to.write_all(&request.frame().to_bytes()).await.map_err(|error| gone(&error))?;
        let _ = to.finish();
        Ok(Answer { from, connection: self.connection.clone() })
    }

    /// What the server offers this device.
    pub async fn roots(&self) -> Result<Vec<Root>> {
        let mut answer = self.ask(Request::Roots).await?;
        let mut roots = Vec::new();
        while let Some((kind, payload)) = answer.next().await? {
            // A kind of frame that a later server adds is passed over.
            if kind == ROOT {
                let mut d = Decoder::new(&payload);
                roots.push(Root { name: d.text()?, kind: d.text()? });
            }
        }
        Ok(roots)
    }

    pub async fn stat(&self, root: &str, path: impl AsRef<[u8]>) -> Result<Entry> {
        let request = Request::Stat { root: root.into(), path: path.as_ref().into() };
        let payload = self.ask(request).await?.one(ENTRIES).await?;
        Ok(Entry::get(&mut Decoder::new(&payload))?)
    }

    /// What is in a folder; with `recursive`, in every folder below it too.
    pub async fn list(&self, root: &str, path: impl AsRef<[u8]>, recursive: bool) -> Result<Listing> {
        let request = Request::List { root: root.into(), path: path.as_ref().into(), recursive };
        Ok(Listing { answer: self.ask(request).await?, unreadable: Vec::new() })
    }

    pub async fn open(&self, root: &str, path: impl AsRef<[u8]>) -> Result<File> {
        let request = Request::Open { root: root.into(), path: path.as_ref().into() };
        let payload = self.ask(request).await?.one(OPENED).await?;
        let mut d = Decoder::new(&payload);
        Ok(File { client: self.clone(), handle: d.var()?, entry: Entry::get(&mut d)? })
    }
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

/// An open file. It stays the same file if another takes its name.
#[derive(Debug)]
pub struct File {
    client: Client,
    handle: u64,
    entry: Entry,
}

impl File {
    pub fn entry(&self) -> &Entry {
        &self.entry
    }

    /// `length` bytes from `offset`, at most [`MAX_READ`]; fewer only at the file's end.
    pub async fn read_at(&self, offset: u64, length: u64) -> Result<Vec<u8>> {
        let length = length.min(MAX_READ);
        let mut answer = self.client.ask(Request::Read { handle: self.handle, offset, length }).await?;
        let mut data = Vec::with_capacity(length as usize);
        while let Some((kind, payload)) = answer.next().await? {
            if kind != DATA || data.len() + payload.len() > length as usize {
                return Err(unexpected(kind));
            }
            data.extend_from_slice(&payload);
        }
        Ok(data)
    }

    pub async fn close(self) -> Result<()> {
        self.client.ask(Request::Close { handle: self.handle }).await?.end().await
    }
}
