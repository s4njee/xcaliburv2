//! Bridge an authenticated xsh stream to a command chosen by the daemon owner.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::process::Stdio;

use anyhow::{Context, Result, ensure};
use tokio::io::{AsyncWriteExt, copy, split};
use tokio::net::unix::pipe;
use tokio::process::Command;
use tokio::signal::unix::{SignalKind, signal};
use x_link::{Arguments, Request, ServiceRefusal, Stream};

use crate::client_peer::{ClientPeer, Dialed};
use crate::settings::{Paths, Role, StdioService};
use crate::status::{self, Activity};

const VERSION: u16 = 1;

pub(crate) async fn serve(
    mut stream: Stream,
    mut request: Request,
    service: StdioService,
    peer: &str,
    role: Role,
    activity: &Activity,
) -> Result<()> {
    if role != Role::Owner {
        return stream
            .refuse("stdio service requires the owner role".into())
            .await;
    }
    if request.version != VERSION {
        return stream
            .refuse(format!("{} supports version {VERSION}", request.service))
            .await;
    }
    let argv = std::mem::take(&mut request.args.argv);
    if request.args != Arguments::default() || !service.permits(&argv) {
        return stream
            .refuse("arguments are not declared for this stdio service".into())
            .await;
    }
    let mut command = Command::new(&service.exec[0]);
    command
        .args(&service.exec[1..])
        .args(argv.iter().map(|arg| OsStr::from_bytes(arg)))
        .env_clear()
        .env("XSH_PEER", peer)
        .env("XSH_PEER_ROLE", role.name())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    for key in ["HOME", "PATH"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            stream
                .refuse("could not start stdio service".into())
                .await?;
            return Err(error).with_context(|| format!("start {} stdio service", request.service));
        }
    };
    let _active = status::Service::start(&activity.services, &request.service);
    stream.ready().await?;
    let mut input = child.stdin.take().expect("piped stdin");
    let mut output = child.stdout.take().expect("piped stdout");
    let result = {
        let (mut incoming, mut outgoing) = split(activity.traffic.network(&mut stream));
        let up = async move {
            copy(&mut incoming, &mut input).await?;
            Ok::<(), io::Error>(())
        };
        let down = async {
            copy(&mut output, &mut outgoing).await?;
            let status = child.wait().await?;
            ensure!(
                status.success(),
                "{} stdio service exited with {status}",
                request.service
            );
            outgoing.shutdown().await?;
            Ok(())
        };
        tokio::pin!(down, up);
        tokio::select! {
            result = &mut down => result,
            result = &mut up => {
                match result {
                    Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(error.into()),
                    _ => down.await,
                }
            }
        }
    };
    if result.is_err() {
        stream.reset();
    }
    result
}

pub(crate) async fn connect(
    paths: &Paths,
    host: &str,
    service: &str,
    argv: Vec<OsString>,
    lan_only: bool,
    auto: bool,
) -> Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;
    let Some(target) = ClientPeer::find(paths, host, lan_only)? else {
        ensure!(auto, "{host:?} is not paired");
        return Ok(());
    };
    let Dialed {
        link, connection, ..
    } = match target.dial(false, auto).await {
        Ok(dialed) => dialed,
        Err(_) if auto => return Ok(()),
        Err(error) => return Err(error),
    };
    let transfer = async {
        let request = Request {
            service: service.to_owned(),
            version: VERSION,
            args: Arguments {
                argv: argv.into_iter().map(OsStringExt::into_vec).collect(),
                ..Default::default()
            },
        };
        let stream = match connection.open(&request).await {
            Ok(stream) => stream,
            Err(error)
                if auto
                    && error
                        .downcast_ref::<ServiceRefusal>()
                        .is_some_and(|refusal| refusal.0 == "unknown service") =>
            {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let mut input = pipe::Receiver::from_owned_fd(io::stdin().as_fd().try_clone_to_owned()?)?;
        let mut output = pipe::Sender::from_owned_fd(io::stdout().as_fd().try_clone_to_owned()?)?;
        // Local handshake: only an accepted daemon service releases the tool's protocol.
        output.write_all(b"\0").await?;
        let (mut incoming, mut outgoing) = split(stream);
        let up = async {
            copy(&mut input, &mut outgoing).await?;
            outgoing.shutdown().await
        };
        let down = async {
            copy(&mut incoming, &mut output).await?;
            output.flush().await
        };
        tokio::pin!(down, up);
        tokio::select! {
            result = &mut down => result?,
            result = &mut up => {
                result?;
                down.await?;
            }
        }
        Ok(())
    };
    let result = tokio::select! {
        result = transfer => result,
        _ = terminate.recv() => Ok(()),
        error = connection.watch_active() => Err(error.into()),
    };
    connection.close(0, b"stdio finished");
    link.close().await;
    result
}
