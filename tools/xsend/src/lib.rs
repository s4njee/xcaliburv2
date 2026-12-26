// A reader that stops early, as in `| head`, causes no panic.
#[macro_use(println)]
extern crate x_term;

use std::ffi::OsString;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use clap::{Parser, ValueHint, error::ErrorKind};
use iroh::{Endpoint, SecretKey};
use tokio::time::{Instant, timeout};

mod clipboard;
mod route;
mod session;
mod transfer;
mod trust;

use route::Code;
use session::{Access, Destination, Outcome, Payload};
use trust::{Side, Trust};

const ALPN: &[u8] = b"xcalibur/xsend/1";
const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("XSEND_GIT"),
    ", protocol 1)"
);

#[derive(clap::Args)]
struct Network {
    /// Use only direct addresses on the local network
    #[arg(long)]
    lan_only: bool,

    /// xv configuration directory for existing identities and pairings
    #[arg(long, env = "XV_CONFIG_DIR", value_hint = ValueHint::DirPath)]
    xv_config_dir: Option<PathBuf>,
}

#[derive(Parser)]
#[command(
    name = "xsend",
    version = VERSION,
    about = "Send a file, directory, or clipboard to another machine",
    override_usage = "xsend [-r] FILE HOST\n       xsend [-r] --code CODE FILE\n       xsend --clip HOST\n       xsend --pair HOST"
)]
struct SendArgs {
    #[command(flatten)]
    network: Network,

    /// Send a directory and its contents
    #[arg(short, long, conflicts_with_all = ["clip", "pair"])]
    recursive: bool,

    /// Send the local Wayland clipboard (text or image)
    #[arg(long, conflicts_with_all = ["code", "pair"])]
    clip: bool,

    /// Send to the one-time code printed by xrecv
    #[arg(long, value_name = "CODE", conflicts_with = "pair")]
    code: Option<String>,

    /// Pair with a receiver running xrecv --pair (reads its PIN from stdin)
    #[arg(long, value_name = "HOST", conflicts_with = "items")]
    pair: Option<String>,

    /// Name shown to the receiver when pairing
    #[arg(long, requires = "pair")]
    name: Option<String>,

    /// File and host (or only the file with --code, or host with --clip)
    #[arg(value_name = "FILE_OR_HOST", num_args = 0..=2, value_hint = ValueHint::AnyPath)]
    items: Vec<OsString>,

    /// Print how to use xsend and xrecv, written for a language model
    #[arg(long, exclusive = true)]
    help_llm: bool,
}

#[derive(Parser)]
#[command(
    name = "xrecv",
    version = VERSION,
    about = "Receive files or clipboard contents from another machine",
    after_help = "With no mode option, print a one-time code and wait for one guest transfer."
)]
struct RecvArgs {
    #[command(flatten)]
    network: Network,

    /// Listen for files and clipboard transfers from paired senders
    #[arg(long, conflicts_with = "pair")]
    listen: bool,

    /// Show a four-digit PIN and allow one pairing attempt
    #[arg(long)]
    pair: bool,

    /// Receiver name advertised on the LAN (defaults to the hostname)
    #[arg(long)]
    name: Option<String>,

    /// Save files here (defaults to ~/Downloads/xsend)
    #[arg(short, long, env = "XCAL_XRECV_OUTPUT", value_hint = ValueHint::DirPath)]
    output: Option<PathBuf>,

    /// Bind an IPv4 address and UDP port (defaults to an available port)
    #[arg(long)]
    bind: Option<SocketAddr>,

    /// Skip the local network announcement
    #[arg(long)]
    no_mdns: bool,

    /// Accept files only in paired listener mode
    #[arg(long, requires = "listen")]
    no_clipboard: bool,

    /// Emit receiver events as JSON, including the full receiver public key
    #[arg(long)]
    json: bool,

    /// Print how to use xsend and xrecv, written for a language model
    #[arg(long, exclusive = true)]
    help_llm: bool,
}

#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// Prints the page for language models, which covers both programs.
fn page() -> u8 {
    x_term::llm::print(include_str!("../../../docs/llm/xsend.md")) as u8
}

/// Entry point used by the standalone binaries and the multicall dispatcher.
pub fn main(tool: &str, args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let result = match tool {
        "xsend" => SendArgs::try_parse_from(args)
            .and_then(|args| {
                if args.help_llm
                    || args.pair.is_some()
                    || args.items.len()
                        == if args.code.is_some() || args.clip {
                            1
                        } else {
                            2
                        }
                {
                    Ok(args)
                } else {
                    Err(clap::Error::raw(
                        ErrorKind::WrongNumberOfValues,
                        "supply FILE HOST, --code CODE FILE, --clip HOST, or --pair HOST",
                    ))
                }
            })
            .map(|args| {
                if args.help_llm {
                    return Ok(page());
                }
                run_send(args)
            }),
        "xrecv" => RecvArgs::try_parse_from(args).map(|args| {
            if args.help_llm {
                return Ok(page());
            }
            run_runtime(receive(args))
        }),
        _ => unreachable!("unknown inbox command"),
    };
    match result {
        Err(error) => {
            let _ = error.print();
            ExitCode::from(error.exit_code() as u8)
        }
        Ok(Ok(code)) => ExitCode::from(code),
        Ok(Err(error)) => {
            eprintln!("{tool}: {error:#}");
            ExitCode::from(if error.downcast_ref::<Refused>().is_some() {
                3
            } else {
                1
            })
        }
    }
}

fn run_runtime(run: impl std::future::Future<Output = Result<u8>>) -> Result<u8> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run)
}

async fn endpoint(
    key: SecretKey,
    receiver: bool,
    network: &Network,
    bind: Option<SocketAddr>,
) -> Result<Endpoint> {
    let alpns = if receiver {
        vec![ALPN.to_vec()]
    } else {
        Vec::new()
    };
    let mut builder = xs_helper::endpoint_builder(key, alpns, network.lan_only);
    if let Some(bind) = bind {
        ensure!(bind.is_ipv4(), "--bind requires an IPv4 socket address");
        builder = builder.clear_ip_transports().bind_addr(bind)?;
    }
    Ok(builder.bind().await?)
}

fn run_send(args: SendArgs) -> Result<u8> {
    // Read before installing the async interrupt handler. An interrupted terminal read
    // must never keep a Tokio blocking worker alive while the process shuts down.
    let mut pin = String::new();
    if let Some(host) = &args.pair {
        eprint!("Enter the PIN shown by xrecv on {host}: ");
        io::stderr().flush()?;
        io::stdin().read_line(&mut pin)?;
        let pin = pin.trim();
        ensure!(
            pin.len() == 4 && pin.bytes().all(|byte| byte.is_ascii_digit()),
            "enter a four-digit PIN"
        );
    }
    run_runtime(send(args, pin.trim()))
}

async fn send(mut args: SendArgs, pin: &str) -> Result<u8> {
    let trust = Trust::new(args.network.xv_config_dir.clone())?;
    let endpoint = endpoint(trust.key(Side::Sender)?, false, &args.network, None).await?;
    let result = tokio::select! {
        result = send_request(&mut args, &trust, &endpoint, pin) => result.map(|()| 0),
        signal = tokio::signal::ctrl_c() => { signal?; Ok(20) },
    };
    endpoint.close().await;
    result
}

async fn send_request(
    args: &mut SendArgs,
    trust: &Trust,
    endpoint: &Endpoint,
    pin: &str,
) -> Result<()> {
    if let Some(host) = &args.pair {
        let name = route::name(args.name.take())?;
        let route = route::resolve(host, trust, true, args.network.lan_only).await?;
        let connection = timeout(session::STEP, endpoint.connect(route.address, ALPN)).await??;
        session::pair(&connection, endpoint.id(), name, host, pin, trust).await?;
        println!("Paired with {host}");
        return Ok(());
    }
    let (address, destination) = if let Some(code) = &args.code {
        let code = Code::decode(code)?;
        (
            code.address,
            Destination::Guest {
                secret: code.secret,
            },
        )
    } else {
        let name = args
            .items
            .pop()
            .unwrap()
            .into_string()
            .ok()
            .context("host name must be UTF-8")?;
        let route = route::resolve(&name, trust, false, args.network.lan_only).await?;
        (route.address.clone(), Destination::Named { name, route })
    };
    let payload = if args.clip {
        let (mime, bytes) = tokio::task::spawn_blocking(clipboard::read).await??;
        Payload::Clipboard { mime, bytes }
    } else {
        let path = PathBuf::from(args.items.pop().unwrap());
        let recursive = args.recursive;
        let (source, offer) =
            tokio::task::spawn_blocking(move || transfer::prepare(path, recursive)).await??;
        Payload::File { source, offer }
    };
    let connection = timeout(session::STEP, endpoint.connect(address, ALPN))
        .await
        .context("connecting to receiver")??;
    session::send(&connection, destination, payload, trust).await?;
    if args.clip {
        println!("Clipboard sent");
    } else {
        println!("Transfer complete");
    }
    Ok(())
}

async fn receive(args: RecvArgs) -> Result<u8> {
    let name = route::name(args.name)?;
    let trust = Trust::new(args.network.xv_config_dir.clone())?;
    let output = match args.output {
        Some(path) => path,
        None => directories::BaseDirs::new()
            .context("cannot find home directory; use --output")?
            .home_dir()
            .join("Downloads/xsend"),
    };
    let key = if args.listen || args.pair {
        trust.key(Side::Receiver)?
    } else {
        SecretKey::generate()
    };
    let endpoint = endpoint(key, true, &args.network, args.bind).await?;
    let _advertisement = if args.no_mdns || !(args.listen || args.pair) {
        None
    } else {
        match route::Advertisement::start(&endpoint, &name) {
            Ok(advertisement) => Some(advertisement),
            Err(error) => {
                eprintln!("xrecv: mDNS announcement failed: {error:#}");
                None
            }
        }
    };
    let bound = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .context("receiver has no IPv4 socket")?;
    let identity = endpoint.id();
    let fingerprint =
        x_term::fmt::peer_fingerprint(blake3::hash(identity.as_bytes()).to_hex().as_str())
            .expect("a BLAKE3 digest is 64 hex digits");
    if args.json {
        println!(
            "{}",
            serde_json::json!({
                "type": "listening", "name": name, "key": identity,
                "fingerprint": fingerprint, "address": bound,
            })
        );
    } else {
        println!("Listening as {name} ({fingerprint}) on {bound}");
    }
    let mut access = if args.listen {
        Access::Paired {
            clipboard: !args.no_clipboard,
        }
    } else if args.pair {
        let pin = streetlight_proto::pair::random_pin();
        if args.json {
            println!("{}", serde_json::json!({"type": "pin", "pin": pin}));
        } else {
            println!("PIN: {pin}");
        }
        Access::Pair {
            pin,
            attempted: false,
        }
    } else {
        if !args.network.lan_only {
            let _ = timeout(Duration::from_secs(4), endpoint.online()).await;
        }
        let code = Code::new(&endpoint)?;
        let encoded = code.encode()?;
        if args.json {
            println!("{}", serde_json::json!({"type": "code", "code": encoded}));
        } else {
            println!("Code: {encoded}");
        }
        Access::Guest {
            secret: code.secret,
            claim: None,
        }
    };
    io::stdout().flush()?;
    let result = tokio::select! {
        result = listen(&endpoint, &trust, &mut access, output, args.json) => result.map(|()| 0),
        signal = tokio::signal::ctrl_c() => { signal?; Ok(20) },
    };
    endpoint.close().await;
    result
}

async fn listen(
    endpoint: &Endpoint,
    trust: &Trust,
    access: &mut Access,
    output: PathBuf,
    json: bool,
) -> Result<()> {
    let lifespan = match access {
        Access::Pair { .. } => Some(Duration::from_secs(60)),
        Access::Guest { .. } => Some(Duration::from_secs(600)),
        Access::Paired { .. } => None,
    };
    let deadline = lifespan.map(|duration| Instant::now() + duration);
    loop {
        let incoming = if let Some(deadline) = deadline {
            tokio::time::timeout_at(deadline, endpoint.accept())
                .await
                .context("PIN or receive code expired")?
        } else {
            endpoint.accept().await
        }
        .context("receiver stopped listening")?;
        let result = match timeout(session::STEP, incoming).await {
            Ok(Ok(connection)) => {
                session::receive(&connection, endpoint.id(), access, output.clone(), trust).await
            }
            Ok(Err(error)) => Err(error.into()),
            Err(error) => Err(error.into()),
        };
        match result {
            Ok(Outcome::Paired) => {
                if json {
                    println!("{}", serde_json::json!({"type": "paired"}));
                } else {
                    println!("Sender paired");
                }
                return Ok(());
            }
            Ok(Outcome::File(path)) => {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({"type": "file", "path": path.to_string_lossy()})
                    );
                } else {
                    println!("Received {}", path.display());
                }
                io::stdout().flush()?;
                if matches!(access, Access::Guest { .. }) {
                    return Ok(());
                }
            }
            Ok(Outcome::Clipboard) => {
                if json {
                    println!("{}", serde_json::json!({"type": "clipboard"}));
                } else {
                    println!("Clipboard received");
                }
                io::stdout().flush()?;
            }
            Err(error)
                if matches!(
                    access,
                    Access::Pair {
                        attempted: true,
                        ..
                    }
                ) =>
            {
                return Err(error);
            }
            Err(error) => eprintln!("xrecv: {error:#}"),
        }
    }
}

#[cfg(test)]
mod docs_tests {
    use clap::CommandFactory;

    #[test]
    fn man_pages_and_completions() {
        for command in [super::SendArgs::command(), super::RecvArgs::command()] {
            x_docs::check(command, include_str!("../man.roff"));
        }
    }
}
