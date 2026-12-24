//! The computer with the library.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointId};
use tokio::sync::Semaphore;
use xs_wire::Encoder;

use crate::list::Part;
use crate::watch::Watched;
use crate::{
    beneath, list, read_frame, Code, Error, Request, Result, CHANGES, CHUNK, DATA, END, ENTRIES, ERROR, MAX_READ, MAX_REQUEST,
    NOT_ALLOWED, OPENED, ROOT, UNREADABLE,
};

/// Requests that one connection may have at work. More wait their turn.
const AT_ONCE: usize = 64;
/// Files that one connection may have open. The one not read for longest goes first.
const HANDLES: usize = 64;
/// How long a stream may take to say what it wants.
const TO_ASK: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Shared {
    path: PathBuf,
    #[serde(default)]
    kind: String,
    /// Tell clients what changes in it.
    #[serde(default)]
    watch: bool,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Known {
    /// For the owner: which device this is.
    #[serde(default)]
    pub(crate) name: String,
    pub(crate) roots: Vec<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    #[serde(default)]
    state: Option<PathBuf>,
    #[serde(default)]
    roots: BTreeMap<String, Shared>,
    #[serde(default)]
    clients: BTreeMap<String, Known>,
}

/// What is offered, and to whom:
///
/// ```toml
/// [roots]
/// movies = { path = "/mnt/raid6/movies", kind = "movies", watch = true }
///
/// [clients]
/// "THE DEVICE'S ID" = { name = "tablet", roots = ["movies"] }
/// ```
///
/// Devices that pair are added in `paired.toml` beside this file (see [`crate::pairing`]).
///
/// `state = "/a/folder"` above them says where to keep the records of watched folders, instead of
/// `~/.local/state/xs/serve`.
#[derive(Debug)]
pub struct Config {
    state: Option<PathBuf>,
    /// The devices that paired. Only a config from a file has such a file beside it.
    pub(crate) paired: Option<PathBuf>,
    pub(crate) roots: BTreeMap<String, Shared>,
    pub(crate) clients: HashMap<EndpointId, Known>,
}

impl Config {
    pub fn parse(text: &str) -> std::result::Result<Config, String> {
        let written: Written = toml::from_str(text).map_err(|error| error.to_string())?;
        for (name, root) in &written.roots {
            if name.is_empty() || name.contains('/') {
                return Err(format!("roots: {name:?} cannot be a name"));
            }
            if !root.path.is_absolute() {
                return Err(format!("roots: the path of {name} must start with /"));
            }
        }
        let mut clients = HashMap::new();
        for (id, client) in written.clients {
            if let Some(root) = client.roots.iter().find(|root| !written.roots.contains_key(*root)) {
                return Err(format!("clients: {} gets {root}, which is not in [roots]", client.name));
            }
            clients.insert(id.parse().map_err(|_| format!("clients: {id:?} is not a device's ID"))?, client);
        }
        Ok(Config { state: written.state, paired: None, roots: written.roots, clients })
    }

    pub fn read(path: &Path) -> std::result::Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let config = Config::parse(&text).map_err(|why| format!("{}: {why}", path.display()))?;
        Ok(Config { paired: Some(path.with_file_name("paired.toml")), ..config })
    }

    /// Where the server keeps what it notes for itself.
    pub(crate) fn state_folder(&self) -> Option<PathBuf> {
        let set = |name| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
        let usual = || Some(set("XDG_STATE_HOME").or_else(|| Some(set("HOME")?.join(".local/state")))?.join("xs/serve"));
        self.state.clone().or_else(usual)
    }

    /// The names of the roots, and of the clients.
    pub fn offers(&self) -> (Vec<&str>, Vec<&str>) {
        (self.roots.keys().map(String::as_str).collect(), self.clients.values().map(|client| client.name.as_str()).collect())
    }
}

/// Start watching the roots that ask for it. One that cannot be watched is offered all the same.
fn watch_roots(config: &Config, say: &(impl Fn(String) + Clone + Send + 'static)) -> HashMap<String, Watched> {
    let state = config.state_folder();
    let start = |(name, root): (&String, &Shared)| {
        let saved = state.as_ref().ok_or("HOME is not set")?.join(format!("{name}.watch"));
        Watched::start(&root.path, saved, say.clone())
    };
    let mut watched = HashMap::new();
    for root in config.roots.iter().filter(|(_, root)| root.watch) {
        match start(root) {
            Ok(started) => drop(watched.insert(root.0.clone(), started)),
            Err(why) => say(format!("cannot watch {}: {why}", root.0)),
        }
    }
    watched
}

/// Answer the clients that dial `endpoint` with [`crate::ALPN`], until it is closed.
pub async fn serve(endpoint: &Endpoint, config: Arc<Config>, say: impl Fn(String) + Clone + Send + 'static) {
    let (for_watch, say_too) = (config.clone(), say.clone());
    let watched = Arc::new(blocking(move || watch_roots(&for_watch, &say_too)).await.unwrap_or_default());
    while let Some(incoming) = endpoint.accept().await {
        let (config, watched, say) = (config.clone(), watched.clone(), say.clone());
        tokio::spawn(async move {
            // One that does not finish its handshake is nobody yet.
            let Ok(connection) = incoming.await else { return };
            let id = connection.remote_id();
            let known = blocking({
                let config = config.clone();
                move || (config.device(&id), config.expects_a_device())
            });
            let Ok((known, expected)) = known.await else { return };
            let known = known.unwrap_or_else(|why| {
                say(why);
                None
            });
            let Some(client) = known else {
                match expected.then_some(pair_with(&config, &connection, id)) {
                    Some(pairing) => match pairing.await {
                        Ok(name) => say(format!("{name} paired ({id})")),
                        Err(why) => say(format!("refused {id}: {why}")),
                    },
                    None => say(format!("refused {id}: not in [clients], and no code for it was asked for")),
                }
                return connection.close(NOT_ALLOWED.into(), b"this device is not on the server's list");
            };
            let name = client.name;
            say(format!("{name} connected ({})", id.fmt_short()));
            let session = Arc::new(Session { config: config.clone(), watched, roots: client.roots, open: Mutex::default() });
            session.run(&connection).await;
            say(format!("{name} is gone ({})", id.fmt_short()));
        });
    }
}

/// Take the one request that a device may make before it is known: its name, or why it stays out.
async fn pair_with(config: &Arc<Config>, connection: &Connection, id: EndpointId) -> std::result::Result<String, String> {
    let asked = async {
        let (to, mut from) = connection.accept_bi().await.ok()?;
        let (kind, payload) = read_frame(&mut from, MAX_REQUEST).await.ok()??;
        Some((to, Request::read(kind, &payload)))
    };
    let Ok(Some((mut to, Ok(Request::Pair { code, name })))) = tokio::time::timeout(TO_ASK, asked).await else {
        return Err("not in [clients], and it sent no code".into());
    };
    let config = config.clone();
    let paired = blocking(move || config.pair(id, &code, &name)).await.and_then(|paired| paired);
    let _ = match &paired {
        Ok(_) => send(&mut to, END, &[]).await,
        Err(error) => send(&mut to, ERROR, &error.put()).await,
    };
    let _ = to.finish();
    // Closing would discard an answer that is still on its way.
    let _ = tokio::time::timeout(TO_ASK, connection.closed()).await;
    paired.map_err(|error| error.text)
}

struct Open {
    file: Arc<File>,
    used: u64,
}

/// A connection's open files, by handle.
#[derive(Default)]
struct Handles {
    open: HashMap<u64, Open>,
    /// Counts openings and reads: the next handle, and what was used last.
    clock: u64,
}

impl Handles {
    fn add(&mut self, file: File) -> u64 {
        if self.open.len() >= HANDLES {
            let oldest = self.open.iter().min_by_key(|(_, open)| open.used).map(|(handle, _)| *handle);
            oldest.and_then(|handle| self.open.remove(&handle));
        }
        self.clock += 1;
        self.open.insert(self.clock, Open { file: Arc::new(file), used: self.clock });
        self.clock
    }

    fn get(&mut self, handle: u64) -> Result<Arc<File>> {
        self.clock += 1;
        let open = self.open.get_mut(&handle).ok_or_else(|| Error::new(Code::NoHandle, "the file is no longer open"))?;
        open.used = self.clock;
        Ok(open.file.clone())
    }
}

struct Session {
    config: Arc<Config>,
    watched: Arc<HashMap<String, Watched>>,
    /// What this device gets.
    roots: Vec<String>,
    open: Mutex<Handles>,
}

/// Work that waits for a disk, off the threads that carry the network.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|_| Error::new(Code::Failed, "the server failed at it"))
}

/// Why an answer ended early: a request that could not be done, or a client that no longer listens.
enum Ended {
    Error(Error),
    Gone,
}

impl From<Error> for Ended {
    fn from(error: Error) -> Ended {
        Ended::Error(error)
    }
}

async fn send(to: &mut SendStream, kind: u8, payload: &[u8]) -> std::result::Result<(), Ended> {
    let header = [&(payload.len() as u32).to_le_bytes()[..], &[kind]].concat();
    to.write_all(&header).await.map_err(|_| Ended::Gone)?;
    to.write_all(payload).await.map_err(|_| Ended::Gone)
}

impl Session {
    async fn run(self: Arc<Self>, connection: &Connection) {
        let room = Arc::new(Semaphore::new(AT_ONCE));
        loop {
            let place = room.clone().acquire_owned().await.expect("never closed");
            let Ok((mut to, mut from)) = connection.accept_bi().await else { return };
            let session = self.clone();
            tokio::spawn(async move {
                let _place = place;
                let ended = match session.answer(&mut to, &mut from).await {
                    Ok(()) => send(&mut to, END, &[]).await,
                    Err(Ended::Error(error)) => send(&mut to, ERROR, &error.put()).await,
                    Err(Ended::Gone) => return,
                };
                if ended.is_ok() {
                    let _ = to.finish();
                }
            });
        }
    }

    /// The folder of root `name`, if this client gets it.
    fn root(&self, name: &str) -> Result<PathBuf> {
        let theirs = self.roots.iter().any(|root| root == name);
        let root = self.config.roots.get(name).filter(|_| theirs);
        root.map(|root| root.path.clone()).ok_or_else(|| Error::new(Code::NoRoot, format!("the server does not offer {name}")))
    }

    async fn answer(&self, to: &mut SendStream, from: &mut RecvStream) -> std::result::Result<(), Ended> {
        let asked = match tokio::time::timeout(TO_ASK, read_frame(from, MAX_REQUEST)).await {
            Ok(Ok(Some((kind, payload)))) => Request::read(kind, &payload)?,
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::InvalidData => {
                return Err(Error::new(Code::BadRequest, error.to_string()).into())
            }
            _ => return Err(Ended::Gone),
        };
        match asked {
            Request::Roots => {
                // One that paired may name a root that is no longer offered.
                for (name, root) in self.roots.iter().filter_map(|name| Some((name, self.config.roots.get(name)?))) {
                    let mut e = Encoder::new();
                    e.str(name).str(&root.kind).byte(self.watched.contains_key(name).into());
                    send(to, ROOT, &e.into_bytes()).await?;
                }
            }
            Request::Stat { root, path } => {
                let root = self.root(&root)?;
                let entry = blocking(move || beneath::find(&root, &path)?.entry()).await??;
                let mut e = Encoder::new();
                entry.put(&mut e);
                send(to, ENTRIES, &e.into_bytes()).await?;
            }
            Request::List { root, path, recursive } => {
                let root = self.root(&root)?;
                let (sender, mut parts) = tokio::sync::mpsc::channel(16);
                let walk = tokio::task::spawn_blocking(move || list::list(&root, &path, recursive, sender));
                while let Some(part) = parts.recv().await {
                    let mut e = Encoder::new();
                    let kind = match part {
                        Part::Entries(entries) => {
                            entries.iter().for_each(|entry| entry.put(&mut e));
                            ENTRIES
                        }
                        Part::Unreadable(path, why) => {
                            e.str(path).raw(&why.put());
                            UNREADABLE
                        }
                    };
                    // Returning drops `parts`, at which the walk stops.
                    send(to, kind, &e.into_bytes()).await?;
                }
                walk.await.map_err(|_| Error::new(Code::Failed, "the server failed at it"))??;
            }
            Request::Open { root, path } => {
                let root = self.root(&root)?;
                let (file, entry) = blocking(move || beneath::find(&root, &path)?.file()).await??;
                let mut e = Encoder::new();
                e.var(self.open.lock().unwrap().add(file));
                entry.put(&mut e);
                send(to, OPENED, &e.into_bytes()).await?;
            }
            Request::Read { handle, offset, length } => {
                if length > MAX_READ || offset.checked_add(length).is_none_or(|end| end > i64::MAX as u64) {
                    return Err(Error::new(Code::BadRequest, format!("a read of {length} bytes at {offset}")).into());
                }
                let file = self.open.lock().unwrap().get(handle)?;
                let mut done = 0;
                while done < length {
                    let (file, want) = (file.clone(), CHUNK.min((length - done) as usize));
                    let data =
                        blocking(move || read_at(&file, offset + done, want)).await?.map_err(|why| beneath::error(&why))?;
                    if !data.is_empty() {
                        send(to, DATA, &data).await?;
                    }
                    done += data.len() as u64;
                    if data.len() < want {
                        break;
                    }
                }
            }
            Request::Close { handle } => {
                self.open.lock().unwrap().open.remove(&handle);
            }
            Request::Pair { .. } => return Err(Error::new(Code::BadRequest, "the server already knows this device").into()),
            Request::Watch { root, mut cursor } => {
                self.root(&root)?;
                let watched = self
                    .watched
                    .get(&root)
                    .ok_or_else(|| Error::new(Code::NotWatched, format!("the server does not watch {root}")))?;
                loop {
                    let changes = tokio::select! {
                        changes = watched.next(cursor) => changes,
                        // The client stopped listening, or is gone.
                        _ = to.stopped() => return Err(Ended::Gone),
                    };
                    let Some(changes) = changes else { break };
                    cursor = Some(changes.cursor);
                    send(to, CHANGES, &changes.put()).await?;
                }
            }
        }
        Ok(())
    }
}

/// Up to `want` bytes of `file` from `offset`: fewer only at its end.
fn read_at(file: &File, offset: u64, want: usize) -> std::io::Result<Vec<u8>> {
    let mut data = vec![0; want];
    let mut filled = 0;
    while filled < want {
        match file.read_at(&mut data[filled..], offset + filled as u64) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    data.truncate(filled);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_that_says_too_little_is_refused() {
        let id = "ae58ff8833241ac82d6ff7611046ed67b5072d142c588d0063e942d9a75502b6";
        let good = format!(
            "[roots]\ntv = {{ path = \"/tv\", kind = \"shows\" }}\n[clients]\n{id} = {{ name = \"tablet\", roots = [\"tv\"] }}"
        );
        assert_eq!(Config::parse(&good).unwrap().offers(), (vec!["tv"], vec!["tablet"]));
        for (from, to) in
            [("\"/tv\"", "\"tv\""), ("[\"tv\"]", "[\"films\"]"), (id, "tablet"), ("kind", "knd"), ("tv = ", "\"a/b\" = ")]
        {
            assert!(Config::parse(&good.replace(from, to)).is_err(), "{to}");
        }
    }

    #[test]
    fn the_file_not_read_for_longest_is_closed() {
        let mut handles = Handles::default();
        let file = || File::open("/dev/null").unwrap();
        let (first, second) = (handles.add(file()), handles.add(file()));
        for _ in 2..HANDLES {
            handles.add(file());
        }
        handles.get(first).unwrap();
        handles.add(file());
        assert_eq!(handles.open.len(), HANDLES);
        assert!(handles.get(first).is_ok() && handles.get(second).unwrap_err().code == Code::NoHandle);
    }
}
