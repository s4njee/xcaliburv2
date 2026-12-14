//! The daemon's part: find or start the session a client asks for, then carry bytes.

use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, copy_buf, split};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::time::timeout;
use x_link::Stream;

use super::holder::{self, Spec, Started};
use super::proto::{self, Action, Attach, Info, Open, Resume, Run, Tty};
use crate::settings::Shell;
use crate::status::Activity;

const DEADLINE: Duration = Duration::from_secs(15);
const PROBE: Duration = Duration::from_secs(2);
const COPY: usize = 64 << 10;

/// What the daemon knows about the client and its own configuration.
pub(crate) struct Host<'a> {
    pub directory: PathBuf,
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

pub(crate) async fn serve(mut stream: Stream, host: Host<'_>, activity: &Activity) -> Result<()> {
    stream.ready().await?;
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
    let (socket, mut session) = match found {
        Ok(Found::Session(socket, session)) => (socket, session),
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
    let (from_session, mut to_session) = session.split();
    let (from_client, mut to_client) = split(stream);
    let up = async {
        let mut reader = BufReader::with_capacity(COPY, from_client);
        copy_buf(&mut reader, &mut to_session).await?;
        to_session.shutdown().await
    };
    let down = async {
        let mut reader = BufReader::with_capacity(COPY, from_session);
        copy_buf(&mut reader, &mut to_client).await?;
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
    Session(PathBuf, UnixStream),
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
                    })
                };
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
        let Ok(mut session) = UnixStream::connect(&socket).await else {
            return Ok(None);
        };
        proto::write_json(&mut session, proto::ATTACH, &attach).await?;
        Ok(Some(Found::Session(socket, session)))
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
            let ask = async {
                let mut session = UnixStream::connect(&path).await?;
                proto::write(&mut session, proto::INFO, &[]).await?;
                let [info] = proto::expect(&mut session).await?.json::<[Info; 1]>()?;
                Ok::<_, anyhow::Error>(info)
            };
            if let Ok(Ok(info)) = timeout(PROBE, ask).await {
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
        let program = executable()?;
        // systemd stops everything in the service's control group with it. A scope of its own
        // keeps the session running when the daemon restarts.
        if std::env::var_os("INVOCATION_ID").is_some() {
            let mut command = Command::new("systemd-run");
            command
                .args(["--user", "--scope", "--quiet", "--collect"])
                .arg("--slice=xsh.slice")
                .arg(format!("--unit=xsh-session-{id}"))
                .arg("--description=xsh session")
                .arg("--")
                .arg(&program)
                .arg("__hold");
            match launch(command, &spec).await {
                Ok(started) => return Ok(started),
                Err(error) => {
                    eprintln!("xshd: no systemd scope for a session, starting it here: {error:#}");
                }
            }
        }
        let mut command = Command::new(&program);
        command.arg("__hold");
        launch(command, &spec).await
    }
}

async fn launch(mut command: Command, spec: &[u8]) -> Result<Started> {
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
    let mut input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    // Reap the holder whenever it ends, which may be much later.
    tokio::spawn(async move { child.wait().await });
    timeout(DEADLINE, async {
        input.write_all(spec).await?;
        drop(input);
        let mut line = String::new();
        BufReader::new(output).read_line(&mut line).await?;
        ensure!(!line.is_empty(), "the session holder did not start");
        Ok(serde_json::from_str(&line)?)
    })
    .await
    .context("the session holder did not answer")?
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
