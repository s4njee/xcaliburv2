use std::future::Future;
use std::io;
use std::net::{TcpListener, UdpSocket};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use notify::{RecursiveMode, Watcher};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout};
use x_link::{
    Arguments, Connection, EndpointId, LaneListener, Link, MAX_LANES, PROBE_SERVICE, PROBE_VERSION,
    Stream, XS_VERSION, fingerprint,
};

use crate::audit::Log;
use crate::bulk::{self, Carrier};
use crate::control::{Command, Control};
use crate::flow::Flows;
use crate::forward;
use crate::identity;
use crate::lanes::{self, Bridges, DataLane, EnginePipe, QuicOffers, adaptive, recovery};
use crate::peers::{self, INFO_SERVICE, INFO_V1, INFO_VERSION, Recorder};
use crate::rest;
use crate::settings::{Paths, Peer, Role, Settings};
use crate::shared::Pool;
use crate::shell;
use crate::stats;
use crate::status::{self, Traffic};
use crate::stdio;
use crate::xq_proxy;

trait Service: Sync {
    fn name(&self) -> &'static str;
    fn version(&self) -> u16;
    fn authorize(&self, peer: &Peer, args: &Arguments) -> Result<()>;
    fn serve(
        &self,
        stream: Stream,
        peer: &Peer,
        args: Arguments,
        data: Vec<DataLane>,
        traffic: Arc<Traffic>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send>>;
}

struct Xs;

impl Service for Xs {
    fn name(&self) -> &'static str {
        "xs"
    }

    fn version(&self) -> u16 {
        XS_VERSION
    }

    fn authorize(&self, peer: &Peer, args: &Arguments) -> Result<()> {
        ensure!(
            peer.role == Role::Owner,
            "the xs service requires the owner role"
        );
        ensure!(usize::from(args.lanes) <= MAX_LANES, "too many TCP lanes");
        ensure!(
            args.lane.is_none(),
            "unexpected QUIC lane request on xs control stream"
        );
        Ok(())
    }

    fn serve(
        &self,
        stream: Stream,
        _: &Peer,
        _: Arguments,
        data: Vec<DataLane>,
        traffic: Arc<Traffic>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> {
        Box::pin(async move {
            let (lanes, pipes) = lanes::engine_pipes(data, &traffic)?;
            serve_xs(stream, lanes, pipes, None, &traffic).await
        })
    }
}

async fn serve_xs(
    mut stream: Stream,
    lanes: Bridges,
    pipes: Vec<EnginePipe>,
    limit: Option<xs_engine::DataLaneLimit>,
    traffic: &Arc<Traffic>,
) -> Result<()> {
    let (bridge, engine) = UnixStream::pair()?;
    let mut bridge = traffic.engine(bridge);
    let engine = engine.into_std()?;
    engine.set_nonblocking(false)?;
    let worker = tokio::task::spawn_blocking(move || match limit {
        Some(limit) => xs_engine::serve_stream_with_lane_limit(engine, pipes, limit, |_| {}),
        None => xs_engine::serve_stream_with_lanes(engine, pipes, |_| {}),
    });
    let result = tokio::io::copy_bidirectional(&mut stream, &mut bridge).await;
    drop(bridge);
    drop(lanes);
    let status = worker.await.context("xs server task failed")?;
    // The client may hang up as soon as it has the last answer. The engine knows whether the
    // transfer was complete by then.
    if !matches!(status, Ok(0)) {
        result.context("xs stream interrupted")?;
    }
    let code = status.context("xs server failed")?;
    stream.confirmed().await;
    ensure!(code == 0, "xs server exited with status {code}");
    Ok(())
}

struct Probe;

impl Service for Probe {
    fn name(&self) -> &'static str {
        PROBE_SERVICE
    }

    fn version(&self) -> u16 {
        PROBE_VERSION
    }

    fn authorize(&self, peer: &Peer, args: &Arguments) -> Result<()> {
        ensure!(
            args.lanes <= 1 && args.lane.is_none(),
            "invalid diagnostic request"
        );
        ensure!(
            args.lanes == 0 || peer.role == Role::Owner,
            "the TCP lane requires the owner role"
        );
        Ok(())
    }

    fn serve(
        &self,
        stream: Stream,
        _: &Peer,
        _: Arguments,
        mut data: Vec<DataLane>,
        traffic: Arc<Traffic>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> {
        Box::pin(async move {
            let mut probe = traffic.network(data.pop().unwrap_or_else(|| Box::new(stream)));
            tokio::time::timeout(crate::diagnostics::EXCHANGE_TIMEOUT, async {
                let token = probe.read_u8().await?;
                probe.write_u8(token).await?;
                probe.shutdown().await
            })
            .await
            .context("diagnostic exchange timed out")??;
            Ok(())
        })
    }
}

struct Info(u16);

impl Service for Info {
    fn name(&self) -> &'static str {
        INFO_SERVICE
    }

    fn version(&self) -> u16 {
        self.0
    }

    fn authorize(&self, _: &Peer, args: &Arguments) -> Result<()> {
        ensure!(
            *args == Arguments::default(),
            "invalid peer information request"
        );
        Ok(())
    }

    fn serve(
        &self,
        stream: Stream,
        _: &Peer,
        _: Arguments,
        _: Vec<DataLane>,
        traffic: Arc<Traffic>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> {
        let version = self.0;
        Box::pin(async move {
            let uptime = traffic.uptime_secs();
            peers::write_info(&mut traffic.network(stream), version, uptime).await
        })
    }
}

static SERVICES: &[&dyn Service] = &[&Xs, &Probe, &Info(INFO_VERSION), &Info(INFO_V1)];

impl Service for stats::Sampler {
    fn name(&self) -> &'static str {
        stats::SERVICE
    }

    fn version(&self) -> u16 {
        stats::VERSION
    }

    fn authorize(&self, peer: &Peer, args: &Arguments) -> Result<()> {
        ensure!(
            peer.role == Role::Owner || peer.grants.iter().any(|grant| grant == "stats"),
            "stats requires the stats grant for guest peers"
        );
        ensure!(*args == Arguments::default(), "invalid stats request");
        ensure!(
            cfg!(target_os = "linux"),
            "host telemetry requires a Linux daemon"
        );
        Ok(())
    }

    fn serve(
        &self,
        stream: Stream,
        _: &Peer,
        _: Arguments,
        _: Vec<DataLane>,
        traffic: Arc<Traffic>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> {
        Box::pin(stats::send_samples(
            traffic.network(stream),
            self.subscribe(),
        ))
    }
}

pub(crate) struct Policy {
    pub settings: RwLock<Settings>,
    pub changes: watch::Sender<()>,
    /// Where the holders of login sessions listen.
    sessions: PathBuf,
    spare: Arc<shell::server::Spare>,
    audit: Log,
}

/// The audit record of one stream, written when the stream ends for whatever reason.
struct Trail<'a> {
    policy: &'a Policy,
    key: EndpointId,
    started: std::time::Instant,
    traffic: Arc<Traffic>,
    note: Mutex<Note>,
}

#[derive(Default)]
struct Note {
    service: Option<String>,
    detail: Option<String>,
    result: Option<(&'static str, Option<String>)>,
    /// It belongs to something that has a record of its own.
    part: bool,
}

impl Trail<'_> {
    async fn refuse(&self, stream: Stream, reason: String) -> Result<()> {
        self.note.lock().unwrap().result = Some(("refused", Some(reason.clone())));
        stream.refuse(reason).await
    }

    fn detail(&self, text: String) {
        self.note.lock().unwrap().detail = Some(text);
    }

    fn end(&self, result: &Result<()>) {
        self.note
            .lock()
            .unwrap()
            .result
            .get_or_insert_with(|| match result {
                Ok(()) => ("end", None),
                Err(error) => ("failed", Some(format!("{error:#}"))),
            });
    }
}

impl Drop for Trail<'_> {
    fn drop(&mut self) {
        let note = std::mem::take(&mut *self.note.lock().unwrap_or_else(|e| e.into_inner()));
        let (event, reason) = note.result.unwrap_or(("lost", None));
        let service = note.service.as_deref().unwrap_or("-");
        // A lane is part of its transfer. A session's holder records the session itself, however
        // many connections carried it.
        let part = note.part || service == shell::proto::SERVICE;
        if service == "xs.lane" || (part && event != "refused") {
            return;
        }
        let peer = {
            let settings = self
                .policy
                .settings
                .read()
                .unwrap_or_else(|e| e.into_inner());
            settings
                .peers
                .iter()
                .find(|(_, peer)| peer.key == self.key)
                .map(|(name, _)| name.clone())
        };
        let (received, sent) = self.traffic.bytes();
        let mut record = serde_json::json!({
            "peer": peer,
            "fingerprint": fingerprint(self.key),
            "service": service,
            "in": received,
            "out": sent,
            "seconds": self.started.elapsed().as_secs(),
        });
        if let Some(detail) = note.detail {
            record["detail"] = detail.into();
        }
        if let Some(reason) = reason {
            record["reason"] = reason.into();
        }
        self.policy.audit.append(event, &record);
    }
}

pub(crate) async fn serve(
    paths: &Paths,
    listeners: Option<(UdpSocket, TcpListener)>,
) -> Result<()> {
    let started = std::time::Instant::now();
    let (key, public) = identity::load(paths)?;
    if let Some(adopted) = public.adopted {
        eprintln!("xshd: adopted the {adopted} identity");
    }
    let (changed, mut edits) = tokio::sync::watch::channel(());
    let config = paths.config.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_ok_and(|event| !event.kind.is_access() && event.paths.contains(&config)) {
            changed.send_replace(());
        }
    })?;
    watcher.watch(&paths.base, RecursiveMode::NonRecursive)?;
    let settings = Settings::load(&paths.config)?;
    let net = settings.net.link(paths, true);
    let (udp, tcp) = listeners.unzip();
    if let (Some(udp), Some(tcp)) = (&udp, &tcp) {
        let expected = net.listen.context("missing daemon listen address")?;
        ensure!(
            udp.local_addr()? == expected && tcp.local_addr()? == expected,
            "activation sockets do not match {expected}; run xsh install to update xsh.socket"
        );
    }
    let (policy_changed, _) = watch::channel(());
    let policy = Arc::new(Policy {
        settings: RwLock::new(settings),
        changes: policy_changed,
        sessions: shell::server::directory(&paths.control),
        spare: Arc::default(),
        audit: Log::new(paths),
    });
    let trust = policy.clone();
    let bind = Link::bind_with_policy(
        key.clone(),
        move |id| trust.settings.read().unwrap().peer(id).is_some(),
        net,
    );
    let link = match udp {
        Some(socket) => netwatch::UdpSocket::use_bound_socket(socket, bind).await?,
        None => bind.await?,
    };
    let tcp_address = *link
        .sockets()
        .first()
        .context("xshd has no bound UDP address")?;
    let lane_policy = policy.clone();
    // Each lane also needs an offer, which a service makes after it has authorized the peer.
    let authorize_lane = move |id| {
        let settings = lane_policy.settings.read().unwrap();
        settings.peer(id).is_some_and(|peer| {
            let granted = |name| peer.grants.iter().any(|grant| grant == name);
            peer.role == Role::Owner || granted("login") || granted("forward")
        })
    };
    let aes = xs_wire::hardware::has_aes();
    let listener = Arc::new(match tcp {
        Some(tcp) => LaneListener::from_listener(
            tokio::net::TcpListener::from_std(tcp)?,
            &key,
            aes,
            authorize_lane,
        )?,
        None => LaneListener::bind(tcp_address, &key, aes, authorize_lane).await?,
    });
    let status = Arc::new(status::State::new(
        public.fingerprint.clone(),
        listener.local_addr()?.port(),
        started,
    ));
    let recorder = Arc::new(Recorder::new(paths));
    let history = tokio::spawn({
        let recorder = recorder.clone();
        async move { recorder.run().await }
    });
    let sampler = Arc::new(stats::Sampler::new());
    let sampling = tokio::spawn({
        let sampler = sampler.clone();
        async move { sampler.run().await }
    });
    let resting = tokio::spawn(rest::watch(|| {}));
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut reload = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
    let control = match Control::bind(&paths.control) {
        Ok(control) => Some(control),
        Err(error) => {
            eprintln!("xshd: local control disabled: {error:#}");
            None
        }
    };
    let (request_sender, mut requests) = mpsc::channel(1);
    let pool = Arc::new(Pool::new(paths, policy.clone(), status.clone()));
    let controls = async {
        match &control {
            Some(control) => {
                control
                    .serve(&paths.config, request_sender, pool.clone())
                    .await
            }
            None => std::future::pending().await,
        }
    };
    tokio::pin!(controls);
    let mut tcp = tokio::spawn(listener.clone().serve());
    #[cfg(target_os = "linux")]
    let watchdog = {
        crate::service::ready()?;
        crate::service::watchdog()
    };
    #[cfg(not(target_os = "linux"))]
    let watchdog = std::future::pending::<Result<()>>();
    tokio::pin!(watchdog);
    eprintln!(
        "xshd: {} listening on UDP {:?}, TCP {}",
        public.fingerprint,
        link.sockets(),
        listener.local_addr()?,
    );
    loop {
        let incoming = tokio::select! {
            result = tokio::signal::ctrl_c() => {
                result?;
                break;
            }
            _ = terminate.recv() => break,
            result = &mut watchdog => {
                result?;
                break;
            }
            result = &mut tcp => {
                result.context("TCP lane listener stopped")??;
                break;
            }
            result = &mut controls => {
                result.context("local control socket stopped")?;
                break;
            }
            Some(request) = requests.recv() => {
                let result = match request.command {
                    Command::Reload => reload_policy(paths, &policy, true)
                        .map(|message| message.as_bytes().to_vec()),
                    Command::Status => {
                        let policy = policy.settings.read().unwrap();
                        let snapshot = status.snapshot(|id| policy.peers.iter()
                            .find(|(_, peer)| peer.key == id).map(|(name, _)| name.clone()));
                        serde_json::to_vec(&snapshot).context("encode xsh status")
                    }
                    Command::Peers => serde_json::to_vec(&status.live_peers()).context("encode live peers"),
                };
                let _ = request.reply.send(result);
                continue;
            }
            _ = reload.recv() => {
                let _ = reload_policy(paths, &policy, true);
                continue;
            }
            result = edits.changed() => {
                result.context("configuration watcher stopped")?;
                let _ = reload_policy(paths, &policy, false);
                continue;
            }
            incoming = link.accept() => incoming,
        };
        let Some(incoming) = incoming else { break };
        let policy = policy.clone();
        let listener = listener.clone();
        let status = status.clone();
        let recorder = recorder.clone();
        let sampler = sampler.clone();
        tokio::spawn(async move {
            match incoming.await {
                Ok(connection) => {
                    serve_peer(connection, policy, listener, status, recorder, sampler).await
                }
                Err(error) => eprintln!("xshd: {error}"),
            }
        });
    }
    tcp.abort();
    tokio::join!(link.close(), pool.close());
    history.abort();
    sampling.abort();
    resting.abort();
    recorder.flush().await;
    Ok(())
}

fn reload_policy(paths: &Paths, policy: &Policy, check_hosts: bool) -> Result<&'static str> {
    let result = (|| {
        let settings = Settings::load(&paths.config)?;
        // The daemon serves inbound requests. Outgoing clients read hosts.toml
        // themselves. A broken host catalog must not prevent watched revocations.
        if check_hosts
            && let Some(path) = &paths.hosts
            && path
                .try_exists()
                .with_context(|| format!("read {path:?}"))?
        {
            ensure!(
                std::fs::metadata(path)?.is_file(),
                "{path:?} must be a regular file"
            );
            x_hosts::Hosts::load_from(path)?;
        }
        let mut current = policy.settings.write().unwrap();
        let restart = !current.net.same_endpoint(&settings.net);
        current.net.idle_timeout_secs = settings.net.idle_timeout_secs;
        current.peers = settings.peers;
        current.services = settings.services;
        current.xq = settings.xq;
        current.shell = settings.shell;
        drop(current);
        policy.changes.send_replace(());
        Ok(if restart {
            "Reloaded peer policy, services and idle timeout. Listener and discovery changes require a restart."
        } else {
            "Reloaded xsh configuration."
        })
    })();
    match &result {
        Ok(message) => eprintln!("xshd: {message}"),
        Err(error) => eprintln!("xshd: cannot reload peer configuration: {error:#}"),
    }
    result
}

pub(crate) fn idle_timeout(policy: &Policy) -> Duration {
    Duration::from_secs(
        policy
            .settings
            .read()
            .unwrap()
            .net
            .idle_timeout_secs
            .get()
            .into(),
    )
}

/// How long services may take to end after their connection did.
const LAST_WORDS: Duration = Duration::from_secs(5);

async fn serve_peer(
    connection: Connection,
    policy: Arc<Policy>,
    listener: Arc<LaneListener>,
    status: Arc<status::State>,
    recorder: Arc<Recorder>,
    sampler: Arc<stats::Sampler>,
) {
    let connection = Arc::new(connection);
    let quic = QuicOffers::default();
    let flows = Flows::default();
    let key = connection.peer();
    let mut changes = policy.changes.subscribe();
    let Some(role) = policy
        .settings
        .read()
        .unwrap()
        .peer(key)
        .map(|peer| peer.role)
    else {
        connection.close(1, b"peer is not paired");
        return;
    };
    let info = connection.info();
    recorder.note(key, info.path);
    let tracked = status.connect(connection.clone());
    eprintln!(
        "xshd: {} {} RTT {:?} {} {}",
        fingerprint(key),
        info.path,
        info.rtt,
        info.key_exchange,
        info.cipher
    );
    // Dropping these service tasks also drops their TCP lane bridges and the
    // socket driving xs-engine's worker. Closing just QUIC would leave lane I/O running.
    let mut services = JoinSet::new();
    let mut idle_since = Instant::now();
    let idle = sleep(idle_timeout(&policy));
    let active = connection.watch_active();
    tokio::pin!(idle, active);
    loop {
        let has_services = !services.is_empty();
        let stream = tokio::select! {
            biased;
            changed = changes.changed() => {
                if changed.is_err() || policy.settings.read().unwrap().peer(key).map(|peer| peer.role) != Some(role) {
                    connection.close(1, b"peer authorization changed");
                    eprintln!("xshd: {} active connection revoked", fingerprint(key));
                    return;
                }
                if !has_services {
                    idle.as_mut().reset(idle_since + idle_timeout(&policy));
                }
                continue;
            }
            _ = services.join_next(), if has_services => {
                if services.is_empty() {
                    active.set(connection.watch_active());
                    idle_since = Instant::now();
                    idle.as_mut().reset(idle_since + idle_timeout(&policy));
                }
                continue;
            }
            error = &mut active, if has_services => {
                if error.kind() == io::ErrorKind::TimedOut {
                    eprintln!("xshd: {}: {error}", fingerprint(key));
                }
                break;
            }
            _ = &mut idle, if !has_services => {
                connection.close(0, b"connection idle");
                break;
            }
            stream = connection.accept() => match stream {
                Ok(stream) => stream,
                Err(_) => break,
            },
        };
        tracked.seen();
        recorder.note(key, connection.info().path);
        let policy = policy.clone();
        let listener = listener.clone();
        let connection = connection.clone();
        let quic = quic.clone();
        let flows = flows.clone();
        let activity = tracked.activity();
        let sampler = sampler.clone();
        services.spawn(async move {
            let trail = Trail {
                policy: &policy,
                key,
                started: std::time::Instant::now(),
                traffic: activity.traffic.clone(),
                note: Mutex::default(),
            };
            let result = dispatch(
                stream,
                &policy,
                &connection,
                &listener,
                &quic,
                &flows,
                &activity,
                &sampler,
                &trail,
            )
            .await;
            trail.end(&result);
            if let Err(error) = result {
                eprintln!("xshd: {}: {error:#}", fingerprint(key));
            }
        });
    }
    // A client hangs up as soon as it has its answer, so a service may still be about to record
    // that it succeeded. Their streams are gone, so they end by themselves.
    let _ = timeout(LAST_WORDS, async {
        while services.join_next().await.is_some() {}
    })
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn dispatch(
    mut stream: Stream,
    policy: &Policy,
    connection: &Connection,
    listener: &LaneListener,
    quic: &QuicOffers,
    flows: &Flows,
    activity: &status::Activity,
    sampler: &stats::Sampler,
    trail: &Trail<'_>,
) -> Result<()> {
    let key = connection.peer();
    if policy.settings.read().unwrap().peer(key).is_none() {
        return trail.refuse(stream, "peer is not paired".into()).await;
    }
    let request = match stream.request().await {
        Ok(request) => request,
        Err(_) => return trail.refuse(stream, "invalid service header".into()).await,
    };
    trail.note.lock().unwrap().service = Some(request.service.clone());
    for (service, version, grant) in [
        (shell::proto::SERVICE, shell::proto::VERSION, "login"),
        (forward::SERVICE, forward::VERSION, "forward"),
    ] {
        if request.service != service {
            continue;
        }
        let plain = service == forward::SERVICE && request.version == forward::PLAIN;
        if request.version != version && !plain {
            return trail
                .refuse(stream, format!("{service} supports version {version}"))
                .await;
        }
        let name = {
            let settings = policy.settings.read().unwrap();
            granted(&settings, key, grant)
        };
        let name = match name {
            Ok(name) => name,
            Err(error) => return trail.refuse(stream, error.to_string()).await,
        };
        let allowed = || granted(&policy.settings.read().unwrap(), key, grant).is_ok();
        let mut changes = policy.changes.subscribe();
        let revoked = async { while allowed() && changes.changed().await.is_ok() {} };
        let _active = status::Service::start(&activity.services, service);
        let serve = async {
            if service == forward::SERVICE {
                trail.note.lock().unwrap().part = request
                    .args
                    .argv
                    .first()
                    .is_some_and(|word| word == b"move");
                let note = |text| trail.detail(text);
                return forward::serve(
                    stream, &request, connection, listener, flows, activity, note,
                )
                .await;
            }
            let mut stream = stream;
            let lane = Arguments {
                lanes: 1,
                fast_aes: request.args.fast_aes,
                ..Default::default()
            };
            let mut control = None;
            let carrier = if request.args == Arguments::default() {
                stream.ready().await?;
                Carrier::Quic(stream)
            } else if request.args == lane {
                match bulk::accept(&mut stream, lane.fast_aes, connection, listener).await? {
                    Some(carrier) => {
                        control = Some(stream);
                        carrier
                    }
                    None => return Ok(()),
                }
            } else {
                return trail.refuse(stream, "invalid shell request".into()).await;
            };
            let host = shell::server::Host {
                directory: policy.sessions.clone(),
                spare: policy.spare.clone(),
                audit: policy.audit.path().to_owned(),
                shell: policy.settings.read().unwrap().shell,
                peer: name,
                fingerprint: fingerprint(key),
                allowed: &allowed,
            };
            let ended = async {
                match &mut control {
                    Some(control) => bulk::ended(control).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                result = shell::server::serve(carrier, host, activity) => result,
                () = ended => Ok(()),
            }
        };
        return tokio::select! {
            biased;
            () = revoked => Ok(()),
            result = serve => result,
        };
    }
    if request.service == "xq" {
        let mut changes = policy.changes.subscribe();
        if request.version != xq_proxy::VERSION || request.args != Arguments::default() {
            return trail
                .refuse(
                    stream,
                    format!(
                        "xq requires version {} and no service arguments",
                        xq_proxy::VERSION
                    ),
                )
                .await;
        }
        let socket = {
            let settings = policy.settings.read().unwrap();
            xq_socket(&settings, key).map(std::path::Path::to_owned)
        };
        let socket = match socket {
            Ok(socket) => socket,
            Err(error) => return trail.refuse(stream, error.to_string()).await,
        };
        let revoked = async {
            while changes.changed().await.is_ok() {
                let settings = policy.settings.read().unwrap();
                if !xq_socket(&settings, key).is_ok_and(|current| current == socket) {
                    break;
                }
            }
        };
        return tokio::select! {
            biased;
            () = revoked => Ok(()),
            result = xq_proxy::serve(stream, &socket, activity) => result,
        };
    }
    if request.service == "xs.lane" {
        let owner = policy
            .settings
            .read()
            .unwrap()
            .peer(key)
            .is_some_and(|peer| peer.role == Role::Owner);
        if let Some(lane) = request.args.lane
            && owner
            && request.version == XS_VERSION
            && request.args.lanes == 0
            && request.args.argv.is_empty()
        {
            return quic.admit(stream, lane).await;
        }
        return trail
            .refuse(stream, "invalid QUIC lane request".into())
            .await;
    }
    let pushing = adaptive::direction(&request.service);
    let recovering = recovery::direction(&request.service);
    let name = if pushing.is_some() || recovering.is_some() {
        "xs"
    } else {
        request.service.as_str()
    };
    let mut versions = SERVICES
        .iter()
        .copied()
        .chain([sampler as &dyn Service])
        .filter(|s| s.name() == name);
    let Some(latest) = versions.next() else {
        let configured = {
            let settings = policy.settings.read().unwrap();
            settings.services.get(name).and_then(|service| {
                settings.peers.iter().find_map(|(name, peer)| {
                    (peer.key == key).then(|| (service.clone(), name.clone(), peer.role))
                })
            })
        };
        return match configured {
            Some((service, peer, role)) => {
                stdio::serve(stream, request, service, &peer, role, activity).await
            }
            None => trail.refuse(stream, "unknown service".into()).await,
        };
    };
    if !request.args.argv.is_empty() {
        return trail
            .refuse(
                stream,
                "unexpected stdio arguments for built-in service".into(),
            )
            .await;
    }
    let service = std::iter::once(latest)
        .chain(versions)
        .find(|service| service.version() == request.version);
    let Some(service) = service else {
        return trail
            .refuse(
                stream,
                format!("{} supports version {}", latest.name(), latest.version()),
            )
            .await;
    };
    let task = policy
        .settings
        .read()
        .unwrap()
        .peer(key)
        .context("peer is not paired")
        .and_then(|peer| {
            service.authorize(peer, &request.args)?;
            Ok(peer.clone())
        });
    let peer = match task {
        Ok(peer) => peer,
        Err(error) => return trail.refuse(stream, error.to_string()).await,
    };
    if pushing.is_some() && request.args.lanes < 2 {
        return trail
            .refuse(stream, "adaptive xs needs at least two lane slots".into())
            .await;
    }
    if recovering.is_some() && request.args.lanes == 0 {
        return trail
            .refuse(stream, "lane replay needs a data lane".into())
            .await;
    }
    let _service = status::Service::start(&activity.services, service.name());
    let traffic = &activity.traffic;
    match (pushing, recovering) {
        (Some(direction), _) => {
            let lanes = adaptive::accept_server(
                &mut stream,
                connection,
                listener,
                quic,
                &request.args,
                direction,
                traffic,
            )
            .await?;
            serve_xs(stream, lanes.bridges, lanes.pipes, lanes.limit, traffic).await
        }
        (None, Some(pushing)) => {
            let (bridges, pipes) = recovery::accept_server(
                &mut stream,
                connection,
                listener,
                quic,
                &request.args,
                !pushing,
                traffic,
            )
            .await?;
            serve_xs(stream, bridges, pipes, None, traffic).await
        }
        (None, None) => {
            let data = lanes::accept(
                &mut stream,
                connection,
                listener,
                quic,
                request.args.lanes,
                request.args.fast_aes,
            )
            .await?;
            service
                .serve(stream, &peer, request.args, data, traffic.clone())
                .await
        }
    }
}

/// The peer's name, if it has a grant. Grants are for people, and no role implies one.
fn granted(settings: &Settings, key: EndpointId, grant: &str) -> Result<String> {
    let (name, peer) = settings
        .peers
        .iter()
        .find(|(_, peer)| peer.key == key)
        .context("peer is not paired")?;
    ensure!(
        peer.grants.iter().any(|current| current == grant),
        "{name:?} does not have the {grant} grant (run there: xshd peers grant {name} {grant})"
    );
    Ok(name.clone())
}

fn xq_socket(settings: &Settings, key: EndpointId) -> Result<&std::path::Path> {
    let peer = settings.peer(key).context("peer is not paired")?;
    ensure!(
        peer.role == Role::Owner && peer.grants.iter().any(|grant| grant == "login"),
        "xq requires the owner role and login grant"
    );
    Ok(&settings
        .xq
        .as_ref()
        .context("xq service is not configured")?
        .socket)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use x_link::{EndpointAddr, LinkOptions, Request, SecretKey};

    use super::*;

    #[tokio::test]
    async fn idle_timeout_starts_after_the_last_open_service() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths {
            base: root.path().to_path_buf(),
            state_base: root.path().join("state"),
            config: root.path().join("xsh.toml"),
            control: root.path().join("xsh.sock"),
            hosts: Some(root.path().join("hosts.toml")),
        };
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = udp.local_addr().unwrap();
        let tcp = TcpListener::bind(addr).unwrap();
        udp.set_nonblocking(true).unwrap();
        tcp.set_nonblocking(true).unwrap();
        std::fs::write(&paths.config, format!(
            "[net]\nbind = \"127.0.0.1\"\nport = {}\nlan_only = true\nmdns = false\nidle_timeout_secs = 60\n",
            addr.port()
        )).unwrap();
        let client = SecretKey::generate();
        crate::settings::add_peer(&paths.config, "client", client.public(), Role::Owner, &[])
            .unwrap();
        let (_, server) = identity::load(&paths).unwrap();
        let config = paths.config.clone();
        let control = paths.control.clone();
        let daemon = tokio::spawn(async move { serve(&paths, Some((udp, tcp))).await.unwrap() });
        let link = Link::bind(
            client,
            HashSet::from([server.key]),
            LinkOptions {
                listen: None,
                lan_only: true,
                mdns: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let connection = link
            .dial(EndpointAddr::from(server.key).with_ip_addr(addr))
            .await
            .unwrap();
        let stream = connection.open(&Request::xs()).await.unwrap();
        let mut probe = connection
            .open(&Request::probe(false, false))
            .await
            .unwrap();
        let snapshot = crate::control::query(&control, &config, Command::Status)
            .await
            .unwrap();
        let snapshot: serde_json::Value = serde_json::from_slice(&snapshot).unwrap();
        let peers = snapshot["peers"].as_array().unwrap();
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0]["streams"], 2);
        assert_eq!(
            snapshot["services"],
            serde_json::json!({"xs": 1, "xsh.probe": 1})
        );
        probe.write_u8(42).await.unwrap();
        assert_eq!(probe.read_u8().await.unwrap(), 42);
        drop(probe);
        let text = std::fs::read_to_string(&config).unwrap();
        let edited = config.with_extension("edit");
        std::fs::write(
            &edited,
            text.replace("idle_timeout_secs = 60", "idle_timeout_secs = 1"),
        )
        .unwrap();
        std::fs::rename(edited, &config).unwrap();
        crate::control::reload(&control, &config).await.unwrap();
        // Give Iroh's keepalives multiple chances to renew the active watchdog.
        assert!(
            tokio::time::timeout(Duration::from_secs(15), connection.watch_active())
                .await
                .is_err()
        );
        drop(stream);
        let closed = tokio::time::timeout(Duration::from_secs(5), connection.watch_active())
            .await
            .unwrap();
        assert!(closed.to_string().contains("connection idle"), "{closed}");
        daemon.abort();
    }
}
