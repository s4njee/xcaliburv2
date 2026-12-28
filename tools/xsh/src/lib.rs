// A reader that stops early, as in `| head`, causes no panic.
#[macro_use(print, println)]
extern crate x_term;

mod audit;
mod bulk;
mod client_peer;
mod control;
mod daemon;
mod diagnostics;
mod flow;
mod forward;
mod identity;
mod lanes;
mod pair;
mod peers;
mod relay;
mod rest;
#[cfg(target_os = "linux")]
mod service;
mod settings;
mod shared;
mod shell;
mod stats;
mod status;
mod stdio;
mod xq_proxy;

use std::ffi::OsString;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{CommandFactory, Parser, Subcommand};
use futures_lite::StreamExt;
use tokio::io::AsyncWriteExt;
use tokio::net::unix::pipe;
use x_link::{EndpointId, Request, ServiceRefusal, fingerprint};

use crate::client_peer::{ClientPeer, Dialed};
use crate::settings::{Paths, Role, Settings};

const CLIENT_HELP: &str = "\
On another machine, as with ssh:
  xsh [OPTIONS] [USER@]HOST            Open a login shell
  xsh [OPTIONS] [USER@]HOST COMMAND    Run a command
  xsh HOST --session NAME              Create a named session, or attach to it
  xsh HOST --attach [NAME]             Attach to a session that is still running
  xsh HOST --sessions                  List sessions

`xsh -- HOST` reaches a host that has the name of a command above.";

#[derive(Parser)]
#[command(
    version,
    about = "Connect to an xcalibur peer",
    after_help = CLIENT_HELP
)]
struct Client {
    /// Use direct addresses and LAN discovery only.
    #[arg(long, global = true)]
    lan_only: bool,
    /// Print how to use xsh, written for a language model.
    // `client_main` answers this one before the command line is read.
    #[arg(long, exclusive = true)]
    help_llm: bool,
    #[command(subcommand)]
    command: ClientCommand,
}

#[derive(Subcommand)]
enum ClientCommand {
    /// Install and start the systemd user service.
    #[cfg(target_os = "linux")]
    Install {
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove the installed systemd user service.
    #[cfg(target_os = "linux")]
    Uninstall,
    /// Reload the local daemon's configuration.
    Reload,
    /// Show the local daemon's connections, services, and traffic.
    Status {
        /// Print the snapshot as JSON.
        #[arg(long)]
        json: bool,
        /// Refresh the snapshot once a second.
        #[arg(long)]
        watch: bool,
    },
    /// List paired peers and their reachability.
    Peers {
        /// Probe the paired peers in parallel.
        #[arg(long)]
        probe: bool,
        /// Print the peer list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Probe fleet health over paired xsh connections.
    Fleet {
        /// Print fleet health as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stream a paired host's statistics as newline-delimited JSON.
    Stats {
        peer: String,
        /// Read this many samples, then close the stream.
        #[arg(long)]
        count: Option<std::num::NonZeroU64>,
    },
    /// Pin each selected fleet host on every other selected host.
    Pair {
        /// Use existing SSH trust and select hosts from hosts.toml.
        #[arg(long, required = true, value_name = "SELECTOR")]
        ssh: String,
    },
    /// Copy files with xs over xsh, as in `xsh cp -v src/ HOST:dst/`.
    #[command(disable_help_flag = true)]
    Cp {
        /// xs options, sources and a target. At least one of the last two is HOST:PATH.
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            required = true,
            value_name = "ARG"
        )]
        args: Vec<OsString>,
    },
    /// Show who used the local daemon: logins, commands, transfers and refusals.
    Log {
        /// Only this peer.
        #[arg(long)]
        peer: Option<String>,
        /// Only the last while, such as 30m, 12h or 7d.
        #[arg(long, value_parser = audit::duration, value_name = "TIME")]
        since: Option<std::time::Duration>,
        /// Print the records as JSON, one per line.
        #[arg(long)]
        json: bool,
    },
    /// Print host names for shell completion.
    #[command(name = "__hosts", hide = true)]
    Hosts,
    /// Run a hybrid TLS relay and QUIC address discovery service.
    Relay {
        #[arg(long, default_value = "0.0.0.0:443")]
        listen: SocketAddr,
        #[arg(long)]
        cert: PathBuf,
        #[arg(long)]
        key: PathBuf,
    },
    /// Measure setup time and round-trip time to a paired peer.
    Ping { peer: String },
    /// Test direct QUIC, hole punching, relay, and an authenticated TCP lane.
    Trace { peer: String },
    /// Join a registered daemon stdio service from a suite tool.
    #[command(name = "__stdio", hide = true)]
    Stdio {
        #[arg(long)]
        auto: bool,
        host: String,
        service: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Join the xs service using a private pipe from xs.
    #[command(name = "__xs_connect", hide = true)]
    XsConnect {
        #[arg(long)]
        auto: bool,
        #[arg(long)]
        verbose: bool,
        #[arg(long)]
        json: bool,
        host: String,
    },
}

#[derive(Parser)]
#[command(version, about = "Serve authenticated xcalibur peers")]
struct Daemon {
    #[command(subcommand)]
    command: DaemonCommand,
}

#[derive(Subcommand)]
enum DaemonCommand {
    /// Serve peers in the foreground.
    Serve,
    /// Display this account's public identity, creating it on first use.
    Identity {
        #[arg(long)]
        json: bool,
    },
    /// Own one login session, described on standard input.
    #[command(name = "__hold", hide = true)]
    Hold {
        /// Say so when ready for the description, which may come much later.
        #[arg(long)]
        spare: bool,
    },
    /// Inspect or edit the trust store.
    #[command(subcommand)]
    Peers(PeerCommand),
}

#[derive(Subcommand)]
enum PeerCommand {
    /// Pin a peer's public identity.
    Add {
        name: String,
        key: EndpointId,
        #[arg(long, value_enum, default_value = "owner")]
        role: Role,
        #[arg(long = "address")]
        addresses: Vec<SocketAddr>,
    },
    /// List paired peers and their roles.
    List {
        /// Include the complete pinned public keys in JSON.
        #[arg(long)]
        json: bool,
    },
    /// Revoke a peer's key.
    Remove { name: String },
    /// Allow a peer something that its role does not, such as to log in.
    Grant {
        name: String,
        #[arg(required = true, value_parser = settings::GRANTS)]
        grants: Vec<String>,
    },
    /// Take grants back. Sessions and forwards that need one end at once.
    Revoke {
        name: String,
        #[arg(required = true, value_parser = settings::GRANTS)]
        grants: Vec<String>,
    },
}

pub fn client_main() -> ExitCode {
    if x_term::llm::asked() {
        let page = include_str!("../../../docs/llm/xsh.md");
        return ExitCode::from(x_term::llm::print(page) as u8);
    }
    let mut words = std::env::args_os().skip(1).peekable();
    let commands = Client::command();
    let known = |word: &str| {
        word == "help"
            || commands
                .get_subcommands()
                .any(|command| command.get_name() == word)
    };
    if let Some(first) = words.peek()
        && shell::args::is_remote(first, known)
        // Management commands also take this option before their name.
        && !(first == "--lan-only"
            && std::env::args_os()
                .nth(2)
                .and_then(|word| word.into_string().ok())
                .is_some_and(|word| known(&word)))
    {
        // A thread may still be blocked in a read of standard input. Do not wait for it.
        std::process::exit(shell::client::main(words.collect()));
    }
    let client = Client::parse();
    let json = matches!(&client.command, ClientCommand::XsConnect { json: true, .. });
    let result = (|| match client.command {
        #[cfg(target_os = "linux")]
        ClientCommand::Install { dry_run } => service::install(&Paths::new()?, dry_run),
        #[cfg(target_os = "linux")]
        ClientCommand::Uninstall => service::uninstall(),
        ClientCommand::Reload => {
            let paths = Paths::new()?;
            runtime()?.block_on(control::reload(&paths.control, &paths.config))
        }
        ClientCommand::Status { json, watch } => {
            runtime()?.block_on(status::show(&Paths::new()?, json, watch))
        }
        ClientCommand::Peers { probe, json } => {
            runtime()?.block_on(peers::show(&Paths::new()?, client.lan_only, probe, json))
        }
        ClientCommand::Fleet { json } => {
            runtime()?.block_on(peers::fleet(&Paths::new()?, client.lan_only, json))
        }
        ClientCommand::Stats { peer, count } => {
            runtime()?.block_on(stats::show(&Paths::new()?, &peer, client.lan_only, count))
        }
        ClientCommand::Cp { args } => copy(args),
        ClientCommand::Log { peer, since, json } => {
            audit::show(&Paths::new()?, peer.as_deref(), since, json)
        }
        ClientCommand::Hosts => {
            let names: std::collections::BTreeSet<String> = Settings::load(&Paths::new()?.config)?
                .peers
                .into_keys()
                .chain(
                    x_hosts::Hosts::load()?
                        .unwrap_or_default()
                        .iter()
                        .map(|host| host.name.clone()),
                )
                .collect();
            for name in names {
                println!("{name}");
            }
            Ok(())
        }
        ClientCommand::Pair { ssh } => pair::fleet(&Paths::new()?, &ssh),
        ClientCommand::Relay { listen, cert, key } => {
            runtime()?.block_on(relay::serve(listen, &cert, &key))
        }
        ClientCommand::Ping { peer } => {
            runtime()?.block_on(diagnostics::ping(&Paths::new()?, &peer, client.lan_only))
        }
        ClientCommand::Trace { peer } => {
            runtime()?.block_on(diagnostics::trace(&Paths::new()?, &peer, client.lan_only))
        }
        ClientCommand::Stdio {
            auto,
            host,
            service,
            args,
        } => runtime()?.block_on(stdio::connect(
            &Paths::new()?,
            &host,
            &service,
            args,
            client.lan_only,
            auto,
        )),
        ClientCommand::XsConnect {
            auto,
            host,
            verbose,
            json,
        } => runtime()?.block_on(connect_xs(
            &Paths::new()?,
            &host,
            verbose,
            json,
            auto,
            client.lan_only,
        )),
    })();
    exit("xsh", result, json)
}

pub fn daemon_main() -> ExitCode {
    let daemon = Daemon::parse();
    let result = (|| {
        if let DaemonCommand::Hold { spare } = daemon.command {
            return shell::holder::main(spare);
        }
        let paths = Paths::new()?;
        match daemon.command {
            DaemonCommand::Hold { .. } => unreachable!("handled above"),
            DaemonCommand::Serve => {
                #[cfg(target_os = "linux")]
                let listeners = service::inherited_listeners()?;
                #[cfg(not(target_os = "linux"))]
                let listeners = None;
                xs_engine::prepare_server();
                rest::share_one_arena();
                runtime()?.block_on(daemon::serve(&paths, listeners))
            }
            DaemonCommand::Identity { json } => {
                let (_, public) = identity::load(&paths)?;
                if let Some(adopted) = &public.adopted {
                    eprintln!("xshd: adopted the {adopted} identity");
                }
                if json {
                    let mut output = io::stdout().lock();
                    serde_json::to_writer(&mut output, &public)?;
                    writeln!(output)?;
                } else {
                    println!("{}", public.fingerprint);
                }
                Ok(())
            }
            DaemonCommand::Peers(PeerCommand::Add {
                name,
                key,
                role,
                addresses,
            }) => {
                let added = settings::add_peer(&paths.config, &name, key, role, &addresses)?;
                println!("{}", if added { "added" } else { "already paired" });
                Ok(())
            }
            DaemonCommand::Peers(PeerCommand::List { json }) => {
                let peers = Settings::load(&paths.config)?.peers;
                if json {
                    let rows: Vec<_> = peers
                        .iter()
                        .map(|(name, peer)| {
                            serde_json::json!({
                                "name": name,
                                "key": peer.key,
                                "fingerprint": fingerprint(peer.key),
                                "role": peer.role,
                                "grants": peer.grants,
                            })
                        })
                        .collect();
                    let mut output = io::stdout().lock();
                    serde_json::to_writer(&mut output, &rows)?;
                    writeln!(output)?;
                } else {
                    for (name, peer) in peers {
                        println!(
                            "{name}\t{}\t{}\t{}",
                            fingerprint(peer.key),
                            peer.role.name(),
                            peer.grants.join(",")
                        );
                    }
                }
                Ok(())
            }
            DaemonCommand::Peers(PeerCommand::Remove { name }) => {
                let removed = settings::remove_peer(&paths.config, &name)?;
                println!("{}", if removed { "removed" } else { "not paired" });
                Ok(())
            }
            DaemonCommand::Peers(PeerCommand::Grant { name, grants }) => {
                for grant in grants {
                    let changed = settings::set_grant(&paths.config, &name, &grant, true)?;
                    println!(
                        "{grant}: {}",
                        if changed {
                            "granted"
                        } else {
                            "already granted"
                        }
                    );
                }
                Ok(())
            }
            DaemonCommand::Peers(PeerCommand::Revoke { name, grants }) => {
                for grant in grants {
                    let changed = settings::set_grant(&paths.config, &name, &grant, false)?;
                    println!(
                        "{grant}: {}",
                        if changed { "revoked" } else { "not granted" }
                    );
                }
                Ok(())
            }
        }
    })();
    exit("xshd", result, false)
}

/// `xs -a` with every HOST:PATH on the xs service, whatever hosts.toml prefers.
fn copy(args: Vec<OsString>) -> Result<()> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::process::CommandExt;
    let mut options = true;
    let args = args.into_iter().map(|arg| {
        let bytes = arg.as_bytes();
        options &= bytes != b"--";
        let colon = bytes.iter().position(|&byte| byte == b':');
        let remote = colon.is_some_and(|colon| colon > 0 && !bytes[..colon].contains(&b'/'));
        if !remote || (options && bytes.starts_with(b"-")) || bytes.starts_with(b"xsh:") {
            return arg;
        }
        let (host, path) = bytes.split_at(colon.unwrap_or_default());
        // After a host, xs takes /PATH from the home folder and :/PATH from the root.
        let path = path[1..].strip_prefix(b"~/").unwrap_or(&path[1..]);
        let separator: &[u8] = if path.starts_with(b"/") { b":" } else { b"/" };
        OsString::from_vec([b"xsh:", host, separator, path].concat())
    });
    let args: Vec<_> = args.collect();
    // `xs` beside this program, or `xs-rs` as it was called before MONO-7, else `xs` on the PATH.
    let here = std::env::current_exe()?;
    let program = ["xs", "xs-rs"]
        .map(|name| here.with_file_name(name))
        .into_iter()
        .find(|beside| beside.is_file())
        .unwrap_or_else(|| "xs".into());
    let mut command = std::process::Command::new(&program);
    if let (None, Ok(this)) = (std::env::var_os("XS_XSH_BIN"), std::env::current_exe()) {
        command.env("XS_XSH_BIN", this);
    }
    let error = command.arg("-a").args(args).exec();
    Err(error).with_context(|| format!("run {}", program.display()))
}

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
}

fn exit(name: &str, result: Result<()>, json: bool) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error)
            if name == "xsh"
                && (error.is::<tokio::time::error::Elapsed>()
                    || error
                        .downcast_ref::<io::Error>()
                        .is_some_and(|error| error.kind() == io::ErrorKind::TimedOut)) =>
        {
            if !json {
                eprintln!("{name}: {error:#}");
            }
            ExitCode::from(30)
        }
        Err(error) => {
            eprintln!("{name}: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn connect_xs(
    paths: &Paths,
    host: &str,
    verbose: bool,
    json: bool,
    auto: bool,
    lan_only: bool,
) -> Result<()> {
    let dial = async {
        let target = ClientPeer::load(paths, host, lan_only)?;
        let dialed = target.dial(false, auto).await?;
        Ok((target, dialed))
    };
    let (
        target,
        Dialed {
            link,
            connection,
            preferred,
        },
    ) = match dial.await {
        Ok(peer) => peer,
        Err(_) if auto => return Ok(()),
        Err(error) => return Err(error),
    };
    let input = pipe::Receiver::from_owned_fd(io::stdin().as_fd().try_clone_to_owned()?)?;
    let mut output = pipe::Sender::from_owned_fd(io::stdout().as_fd().try_clone_to_owned()?)?;
    let mut pipes = lanes::ClientPipes::inherited()?;
    let requested = pipes.count();
    if auto {
        // There are no xs-wire bytes yet. Let xs commit to this authenticated
        // connection before either side starts the transfer.
        output.write_all(b"\0").await?;
    }
    if let Some(adopted) = &target.public.adopted
        && !json
    {
        eprintln!("xsh: adopted the {adopted} identity");
    }
    let active = connection.watch_active();
    tokio::pin!(active);
    let setup = async {
        let pushing = match std::env::var("XS_XSH_ADAPTIVE").as_deref() {
            Ok("push") => Some(true),
            Ok("pull") => Some(false),
            _ => None,
        };
        if let Some(pushing) = pushing.filter(|_| requested > 1) {
            let request = lanes::adaptive::request(requested, pushing);
            match connection.open(&request).await {
                Ok(mut stream) => {
                    let started = lanes::adaptive::start_client(
                        &mut stream,
                        pipes,
                        &connection,
                        &target,
                        &preferred,
                        pushing,
                        !json,
                    )
                    .await?;
                    return Ok((
                        stream,
                        started.bridges,
                        Some(started.mode),
                        Some(started.active),
                    ));
                }
                Err(error)
                    if error
                        .downcast_ref::<ServiceRefusal>()
                        .is_some_and(|refusal| refusal.0 == "unknown service") =>
                {
                    pipes.limit_to(1);
                    if !json && verbose {
                        eprintln!("xsh: peer does not support adaptive lanes, using one data lane");
                    }
                }
                Err(error) => return Err(error),
            }
        }
        if requested > 0 && (pushing.is_none() || requested == 1) {
            let direction = match std::env::var("XS_XSH_DIRECTION").as_deref() {
                Ok("push") => Some(true),
                Ok("pull") => Some(false),
                _ => None,
            };
            if let Some(pushing) = direction {
                let request = lanes::recovery::request(requested, pushing);
                match connection.open(&request).await {
                    Ok(mut stream) => {
                        let (bridges, mode) = lanes::recovery::start_client(
                            &mut stream,
                            pipes,
                            &connection,
                            &target,
                            &preferred,
                            pushing,
                            !json,
                        )
                        .await?;
                        return Ok((stream, bridges, Some(mode), None));
                    }
                    Err(error)
                        if error
                            .downcast_ref::<ServiceRefusal>()
                            .is_some_and(|refusal| refusal.0 == "unknown service") => {}
                    Err(error) => return Err(error),
                }
            }
        }
        let mut stream = connection
            .open(&Request::xs_with_lanes(
                pipes.count(),
                xs_wire::hardware::has_aes(),
            ))
            .await?;
        let (bridges, lane_mode) = pipes
            .start(
                &mut stream,
                &connection,
                &target.key,
                &preferred,
                &target.peer.addresses,
                !json,
            )
            .await?;
        Ok::<_, anyhow::Error>((stream, bridges, lane_mode, None))
    };
    let (mut stream, bridges, lane_mode, lane_updates) = tokio::select! {
        biased;
        error = &mut active => return Err(error).with_context(|| format!("xs stream with {host:?}")),
        result = setup => result?,
    };
    let mut path_events = connection.path_events();
    let info = connection.info();
    let pin = fingerprint(info.peer);
    let (transport, cipher) = match lane_mode {
        Some(x_link::LaneMode::Tcp) => (
            "tcp",
            stream
                .lane_offer()
                .context("missing TCP lane offer")?
                .cipher
                .name(),
        ),
        Some(x_link::LaneMode::Quic) => ("quic", "-"),
        None => ("control", "-"),
    };
    let count = lane_updates
        .as_ref()
        .map_or(bridges.len(), |lanes| usize::from(*lanes.borrow()));
    let full_key = std::env::var("XS_XSH_REPORT_VERSION").as_deref() == Ok("2");
    let path_updates = std::env::var("XS_XSH_PATH_UPDATES").as_deref() == Ok("1");
    let report = |info: &x_link::ConnectionInfo, count: usize| {
        let rtt = info
            .rtt
            .map_or_else(|| "-".to_string(), |rtt| rtt.as_micros().to_string());
        let path = if !path_updates && info.path == "punched" {
            "direct"
        } else {
            info.path
        };
        let fields = format!(
            "{} {host} {pin} {path} {rtt} {transport} {count} {requested} {cipher}",
            info.key_exchange,
        );
        if full_key {
            let adaptive = if lane_updates.is_some() {
                " adaptive"
            } else {
                ""
            };
            report_transport(&format!("v2 {fields} {}{adaptive}", info.peer));
        } else {
            report_transport(&format!("v1 {fields}"));
        }
    };
    report(&info, count);
    if verbose {
        eprintln!(
            "xsh: {host} {} {}, RTT {:?}, {}, {}",
            pin, info.path, info.rtt, info.key_exchange, info.cipher
        );
        match lane_mode {
            Some(x_link::LaneMode::Tcp) => {
                eprintln!("xsh: {count} TCP data lanes (TLS 1.3, {cipher}, kTLS off)");
            }
            Some(x_link::LaneMode::Quic) => eprintln!("xsh: {} QUIC data lanes", bridges.len()),
            None => {}
        }
    }
    let (mut recv, mut send) = tokio::io::split(&mut stream);
    let down = async {
        let mut output = output;
        tokio::io::copy(&mut recv, &mut output).await?;
        output.flush().await
    };
    let up = async {
        let mut input = input;
        tokio::io::copy(&mut input, &mut send).await?;
        send.shutdown().await
    };
    tokio::pin!(down, up);
    let copy = async {
        tokio::select! {
            result = &mut down => result,
            result = &mut up => {
                result?;
                down.await
            }
        }
    };
    let watch_path = async {
        let mut last = info.path;
        while path_events.next().await.is_some() {
            let current = connection.info();
            if current.path != "unknown" && current.path != last {
                last = current.path;
                if path_updates {
                    let lanes = lane_updates
                        .as_ref()
                        .map_or(count, |lanes| usize::from(*lanes.borrow()));
                    report(&current, lanes);
                }
                if verbose {
                    eprintln!(
                        "xsh: {host} {pin} switched to {last}, RTT {:?}",
                        current.rtt
                    );
                }
            }
        }
        std::future::pending::<io::Result<()>>().await
    };
    let watch_lanes = async {
        if let Some(mut lanes) = lane_updates.clone() {
            while lanes.changed().await.is_ok() {
                let count = *lanes.borrow_and_update();
                report(&connection.info(), usize::from(count));
                if verbose {
                    eprintln!("xsh: {count} active TCP data lanes");
                }
            }
        }
        std::future::pending::<io::Result<()>>().await
    };
    let result = tokio::select! {
        biased;
        error = &mut active => Err(error),
        result = watch_path, if path_updates || verbose => result,
        result = watch_lanes, if lane_updates.is_some() => result,
        result = copy => result,
    };
    drop(bridges);
    if !matches!(&result, Err(error) if error.kind() == io::ErrorKind::TimedOut) {
        link.close().await;
    }
    match result {
        Ok(()) => Ok(()),
        // xs drops its input when the DONE frame settles the result.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(error) => Err(error).with_context(|| format!("xs stream with {host:?}")),
    }
}

fn report_transport(bytes: &str) {
    let Some(fd) = std::env::var("XS_HELPER_TRANSPORT_FD")
        .ok()
        .and_then(|value| value.parse::<libc::c_int>().ok())
        .filter(|&fd| fd > 2)
    else {
        return;
    };
    // SAFETY: send borrows the buffer for this call. xs owns and supplies the connected socket.
    unsafe {
        libc::send(
            fd,
            bytes.as_ptr().cast(),
            bytes.len(),
            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
        )
    };
}
