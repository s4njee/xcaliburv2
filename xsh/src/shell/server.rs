//! The daemon's part: find or start the session a client asks for, then carry bytes.

use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, split};
use tokio::net::UnixStream;
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;
use tokio::time::timeout;

use super::handover;
use super::holder::{self, Spec, Started};
use super::proto::{self, Action, Attach, Info, Open, Resume, Run, Tty};
use crate::bulk::{self, Carrier};
use crate::settings::Shell;
use crate::status::Activity;

const DEADLINE: Duration = Duration::from_secs(15);
const PROBE: Duration = Duration::from_secs(2);
const COPY: usize = 256 << 10;

/// A holder that waits for the next session, because starting one in a scope takes longer than
/// many commands do. There is none until a first session was started, nor after a quiet time.
#[derive(Default)]
pub(crate) struct Spare {
    /// It may still be starting, which is sooner done than starting another.
    holder: Mutex<Option<(u64, oneshot::Receiver<Holder>)>>,
    next: AtomicU64,
}

const SPARE_TIME: Duration = Duration::from_secs(600);

/// Sessions being started, by the id that their client chose. A client's local daemon sends the
/// start with its request for a stream, and again on a new connection if the first stays silent.
/// Both copies may then arrive at once, and the second must find the session of the first.
static STARTING: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>> = Mutex::new(BTreeMap::new());

/// The only start of one id, while it lasts.
struct Starting {
    id: String,
    turn: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Starting {
    async fn begin(id: &str) -> Self {
        let lock = STARTING
            .lock()
            .unwrap()
            .entry(id.to_owned())
            .or_default()
            .clone();
        Self {
            id: id.to_owned(),
            turn: Some(lock.lock_owned().await),
        }
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        let mut starting = STARTING.lock().unwrap();
        drop(self.turn.take());
        // Nobody else waits for it if only the map holds it.
        if starting
            .get(&self.id)
            .is_some_and(|lock| Arc::strong_count(lock) == 1)
        {
            starting.remove(&self.id);
        }
    }
}

impl Spare {
    async fn take(&self) -> Option<Holder> {
        let (_, holder) = self.holder.lock().unwrap().take()?;
        holder.await.ok()
    }

    /// Start the next one in the background, if none is there.
    fn prepare(self: &Arc<Self>) {
        let mut current = self.holder.lock().unwrap();
        if current.is_some() {
            return;
        }
        let number = self.next.fetch_add(1, Relaxed);
        let (ready, holder) = oneshot::channel();
        *current = Some((number, holder));
        let spare = self.clone();
        tokio::spawn(async move {
            // If it fails, the next session starts its own, and reports what is wrong.
            if let Ok(holder) = Holder::waiting(number).await {
                let _ = ready.send(holder);
                tokio::time::sleep(SPARE_TIME).await;
            } else {
                drop(ready);
            }
            let mut current = spare.holder.lock().unwrap();
            if current.as_ref().is_some_and(|(known, _)| *known == number) {
                *current = None;
            }
        });
    }
}

/// What the daemon knows about the client and its own configuration.
pub(crate) struct Host<'a> {
    pub directory: PathBuf,
    pub spare: Arc<Spare>,
    pub audit: PathBuf,
    pub shell: Shell,
    pub peer: String,
    pub fingerprint: String,
    /// Whether the peer still has its grant.
    pub allowed: &'a (dyn Fn() -> bool + Send + Sync),
}

pub(crate) fn directory(control: &Path) -> PathBuf {
    control.with_extension("sessions")
}

/// Serve one client on a stream that was accepted already.
pub(crate) async fn serve(stream: Carrier, host: Host<'_>, activity: &Activity) -> Result<()> {
    let mut stream = activity.traffic.network(stream);
    let first = timeout(DEADLINE, proto::expect(&mut stream)).await??;
    ensure!(first.kind == proto::OPEN, "unexpected first shell frame");
    let found = match first.json::<Open>() {
        Ok(open) => {
            if open.tty.is_some() {
                stream.get_ref().prioritize(proto::TTY_PRIORITY);
            }
            host.open(open).await
        }
        Err(error) => Err(error),
    };
    let (socket, mut session, attach) = match found {
        Ok(Found::Session(socket, session, attach)) => (socket, session, attach),
        Ok(Found::List(sessions)) => {
            proto::write_json(&mut stream, proto::SESSIONS, &sessions).await?;
            stream.shutdown().await?;
            return Ok(());
        }
        Err(error) => {
            let message = format!("{error:#}");
            proto::write(&mut stream, proto::ERROR, &[message.as_bytes()]).await?;
            stream.shutdown().await?;
            return Ok(());
        }
    };
    let _revoke = Revoke {
        host: &host,
        socket: &socket,
    };
    let stream = if stream.get_ref().is_lane() && takes_lanes(&socket).await {
        let Carrier::Lane(lane) = stream.into_inner() else {
            unreachable!("it is a lane")
        };
        handover::give(&mut session, &attach, *lane).await?;
        return count(&mut session, activity).await;
    } else {
        stream
    };
    proto::write_json(&mut session, proto::ATTACH, &attach).await?;
    bulk::widen(&session);
    let (from_session, mut to_session) = session.split();
    let (from_client, mut to_client) = split(stream);
    let up = async {
        let mut reader = BufReader::with_capacity(COPY, from_client);
        bulk::copy(&mut reader, &mut to_session).await?;
        to_session.shutdown().await
    };
    let down = async {
        let mut reader = BufReader::with_capacity(COPY, from_session);
        bulk::copy(&mut reader, &mut to_client).await?;
        Ok::<_, io::Error>(())
    };
    // Either end is the end: the client sends until it leaves, and the holder until it is done.
    let result = tokio::select! {
        result = down => result,
        result = up => result,
    };
    let _ = to_client.shutdown().await;
    match result {
        // The client or the holder left without a word, which both are free to do.
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::NotConnected
            ) =>
        {
            Ok(())
        }
        result => Ok(result?),
    }
}

/// Whether the session's holder is new enough to serve a client's lane itself.
async fn takes_lanes(socket: &Path) -> bool {
    timeout(PROBE, info(socket))
        .await
        .is_ok_and(|info| info.is_ok_and(|info| info.lanes))
}

async fn info(socket: &Path) -> Result<Info> {
    let mut session = UnixStream::connect(socket).await?;
    proto::write(&mut session, proto::INFO, &[]).await?;
    let [info] = proto::expect(&mut session).await?.json::<[Info; 1]>()?;
    Ok(info)
}

/// Count what the holder carries, until it is done.
async fn count(session: &mut UnixStream, activity: &Activity) -> Result<()> {
    // An error is the end as well: the holder left.
    while let Ok(Some(frame)) = proto::read(session).await {
        if frame.kind == proto::TRAFFIC {
            let [received, sent] = frame.json()?;
            activity.traffic.add(received, sent);
        }
    }
    Ok(())
}

/// Ends the session when its stream goes away because the peer may no longer use it. This is a
/// drop guard because revoking a peer drops every task that serves it.
struct Revoke<'a> {
    host: &'a Host<'a>,
    socket: &'a Path,
}

impl Drop for Revoke<'_> {
    fn drop(&mut self) {
        if (self.host.allowed)() {
            return;
        }
        let peer = self.host.peer.as_bytes();
        let mut frame = vec![proto::REVOKE];
        frame.extend_from_slice(&(peer.len() as u32).to_be_bytes());
        frame.extend_from_slice(peer);
        if let Ok(mut session) = std::os::unix::net::UnixStream::connect(self.socket) {
            let _ = session.write_all(&frame);
        }
    }
}

enum Found {
    /// Not attached yet.
    Session(PathBuf, UnixStream, Attach),
    List(Vec<Info>),
}

impl Host<'_> {
    async fn open(&self, open: Open) -> Result<Found> {
        let user = holder::user_name()?;
        if let Some(wanted) = &open.user {
            ensure!(
                *wanted == user,
                "this xshd runs as {user:?} and cannot log in as {wanted:?}"
            );
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)?;
        let metadata = std::fs::symlink_metadata(&self.directory)?;
        // SAFETY: geteuid has no arguments or side effects.
        let uid = unsafe { libc::geteuid() };
        ensure!(
            metadata.is_dir() && metadata.uid() == uid && metadata.mode() & 0o077 == 0,
            "{:?} must be a private folder of this user",
            self.directory
        );
        let size = open.tty.as_ref().map(|tty| tty.size);
        let attach = |view, resume| Attach {
            peer: self.peer.clone(),
            view,
            resume,
            size,
        };
        match open.action {
            Action::List => {
                let mut sessions = self.sessions().await;
                sessions.retain(|session| session.tty);
                sessions.sort_by_key(|session| session.started);
                Ok(Found::List(sessions))
            }
            Action::Attach { name, view, resume } => {
                let name = match name {
                    Some(name) => name,
                    None => {
                        self.sessions()
                            .await
                            .into_iter()
                            .filter(|session| session.tty)
                            .max_by_key(|session| session.attached.unwrap_or(session.started))
                            .context("no session is running")?
                            .name
                    }
                };
                let gone = if resume.is_some() {
                    "the session ended while the connection was down".to_owned()
                } else {
                    format!("no session is named {name:?}")
                };
                self.connect(&name, attach(view, resume))
                    .await?
                    .context(gone)
            }
            Action::Start { id, name, run } => {
                ensure!(
                    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
                    "invalid session id"
                );
                let first = || {
                    Some(Resume {
                        id: id.clone(),
                        output: [0; 2],
                        acked: None,
                    })
                };
                let _starting = Starting::begin(&id).await;
                // The client repeats its request if it never learned the outcome.
                if let Some(mine) = self.sessions().await.into_iter().find(|s| s.id == id)
                    && let Some(found) = self.connect(&mine.name, attach(false, first())).await?
                {
                    return Ok(found);
                }
                for _ in 0..3 {
                    if let Some(name) = &name
                        && let Some(found) = self.connect(name, attach(false, None)).await?
                    {
                        return Ok(found);
                    }
                    let started = self
                        .start(&id, name.as_deref(), &run, &open.env, &open.tty)
                        .await?;
                    match started {
                        Started::Ready(name) => {
                            return self
                                .connect(&name, attach(false, first()))
                                .await?
                                .context("the session ended at once");
                        }
                        Started::Failed(error) => bail!(error),
                        Started::Busy => tokio::time::sleep(Duration::from_millis(50)).await,
                    }
                }
                bail!("could not start the session");
            }
        }
    }

    async fn connect(&self, name: &str, attach: Attach) -> Result<Option<Found>> {
        ensure!(proto::valid_name(name), "invalid session name {name:?}");
        let socket = holder::socket(&self.directory, name);
        let Ok(session) = UnixStream::connect(&socket).await else {
            return Ok(None);
        };
        Ok(Some(Found::Session(socket, session, attach)))
    }

    async fn sessions(&self) -> Vec<Info> {
        let Ok(entries) = std::fs::read_dir(&self.directory) else {
            return Vec::new();
        };
        let mut sessions = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|extension| extension != "sock") {
                continue;
            }
            if let Ok(Ok(info)) = timeout(PROBE, info(&path)).await {
                sessions.push(info);
            }
        }
        sessions
    }

    async fn start(
        &self,
        id: &str,
        name: Option<&str>,
        run: &Run,
        env: &std::collections::BTreeMap<String, String>,
        tty: &Option<Tty>,
    ) -> Result<Started> {
        let spec = serde_json::to_vec(&Spec {
            id: id.to_owned(),
            name: name.map(str::to_owned),
            directory: self.directory.clone(),
            audit: self.audit.clone(),
            run: run.clone(),
            env: env
                .iter()
                .filter(|(name, value)| proto::env_allowed(name) && !value.contains('\0'))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            tty: tty.clone(),
            keep_secs: self.shell.keep.as_secs(),
            buffer: self.shell.buffer,
            peer: self.peer.clone(),
            fingerprint: self.fingerprint.clone(),
        })?;
        let spare = self.spare.take().await;
        // The next one is started whatever becomes of this session.
        let _next = Prepare(&self.spare);
        if let Some(mut holder) = spare
            // It starts nothing before it has all of its input, so another may take its place.
            && holder.give(&spec).await.is_ok()
        {
            return holder.answer().await;
        }
        // systemd stops everything in the service's control group with it. A scope of its own
        // keeps the session running when the daemon restarts.
        if std::env::var_os("INVOCATION_ID").is_some() {
            match Holder::in_scope(id, false)?.begin(&spec).await {
                Ok(started) => return Ok(started),
                Err(error) => {
                    eprintln!("xshd: no systemd scope for a session, starting it here: {error:#}");
                }
            }
        }
        Holder::here(false)?.begin(&spec).await
    }
}

struct Prepare<'a>(&'a Arc<Spare>);

impl Drop for Prepare<'_> {
    fn drop(&mut self) {
        self.0.prepare();
    }
}

/// A process that will own one session.
struct Holder {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Holder {
    fn in_scope(id: &str, spare: bool) -> Result<Self> {
        let mut command = Command::new("systemd-run");
        command
            .args(["--user", "--scope", "--quiet", "--collect"])
            .arg("--slice=xsh.slice")
            // A share of its own, as an ssh login has. Without a setting, systemd leaves the slice's
            // sessions in one group, and a busy session takes from the others thread by thread.
            .arg("--property=CPUWeight=100")
            .arg(format!("--unit=xsh-session-{id}"))
            .arg("--description=xsh session")
            .arg("--")
            .arg(executable()?);
        Self::launch(command, spare)
    }

    async fn waiting(number: u64) -> Result<Self> {
        let mut holder = if std::env::var_os("INVOCATION_ID").is_some() {
            Self::in_scope(&format!("spare-{}-{number}", std::process::id()), true)?
        } else {
            Self::here(true)?
        };
        let said = Self::line(&mut holder.output).await?;
        ensure!(said.trim() == holder::WAITING, "unexpected answer");
        Ok(holder)
    }

    fn here(spare: bool) -> Result<Self> {
        Self::launch(Command::new(executable()?), spare)
    }

    fn launch(mut command: Command, spare: bool) -> Result<Self> {
        command.arg("__hold");
        if spare {
            command.arg("--spare");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if crate::audit::journal() {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .spawn()
            .context("start the session holder")?;
        let input = child.stdin.take().expect("piped stdin");
        let output = child.stdout.take().expect("piped stdout");
        // Reap the holder whenever it ends, which may be much later.
        tokio::spawn(async move { child.wait().await });
        Ok(Self {
            input,
            output: BufReader::new(output),
        })
    }

    async fn line(output: &mut BufReader<ChildStdout>) -> Result<String> {
        let mut line = String::new();
        timeout(DEADLINE, output.read_line(&mut line))
            .await
            .context("the session holder did not answer")??;
        ensure!(!line.is_empty(), "the session holder did not start");
        Ok(line)
    }

    async fn give(&mut self, spec: &[u8]) -> Result<()> {
        timeout(DEADLINE, self.input.write_all(spec)).await??;
        Ok(())
    }

    async fn answer(mut self) -> Result<Started> {
        drop(self.input);
        Ok(serde_json::from_str(&Self::line(&mut self.output).await?)?)
    }

    async fn begin(mut self, spec: &[u8]) -> Result<Started> {
        self.give(spec).await?;
        self.answer().await
    }
}

/// This program, or its replacement if it was upgraded while running.
fn executable() -> Result<PathBuf> {
    let path = std::env::current_exe()?;
    if path.exists() {
        return Ok(path);
    }
    let replaced = path
        .to_str()
        .and_then(|path| path.strip_suffix(" (deleted)"))
        .map(PathBuf::from)
        .filter(|path| path.is_file());
    #[cfg(target_os = "linux")]
    let replaced = replaced.or_else(|| Some(PathBuf::from("/proc/self/exe")));
    replaced.context("the xshd executable is gone")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn one_start_of_an_id_runs_at_a_time() {
        let first = Starting::begin("a1").await;
        let other = Starting::begin("b2").await;
        let waiting = tokio::spawn(async {
            let _second = Starting::begin("a1").await;
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished(), "the second start of an id waits");
        drop(other);
        drop(first);
        timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap();
        assert!(STARTING.lock().unwrap().is_empty());
    }
}
