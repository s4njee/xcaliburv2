//! `xv`: share this desktop (`xv server`) or view another one (`xv HOST`). See plan.md.

use std::process::ExitCode;

use anyhow::Result;
use clap::{CommandFactory, Parser};

use std::time::Duration;

use xv::cli::{Cli, Command, HostsAction, ServerAction, ServerArgs};
use xv::config::{Config, Paths};
use xv::exit::{self, Code, fail};
use xv::hosts::{Hosts, ago, short_fingerprint};
use xv::logging;
use xv::{list, serve, ssh, view};
use xv_ctl::{Reply, Request};

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            let _ = e.print();
            return if e.use_stderr() {
                ExitCode::from(Code::Usage.number())
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    logging::init(cli.verbose, cli.quiet);
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xv: {e:#}");
            ExitCode::from(exit::code_of(&e))
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    match &cli.command {
        Some(Command::Completions { shell }) => {
            clap_complete::generate(*shell, &mut Cli::command(), "xv", &mut std::io::stdout());
            return Ok(());
        }
        Some(Command::Man) => {
            clap_mangen::Man::new(Cli::command()).render(&mut std::io::stdout())?;
            return Ok(());
        }
        _ => {}
    }

    let paths = Paths::resolve(cli.config_dir)?;
    let config = Config::load(&paths.config_file())?;
    tracing::debug!(dir = %paths.root.display(), "config");

    match (cli.command, cli.host) {
        (Some(Command::Connect { host, view }), _) => view::run(
            &paths,
            &host,
            &view::Options::new(&view, config.viewer_for(&host), cli.quiet),
        ),
        (None, Some(host)) => view::run(
            &paths,
            &host,
            &view::Options::new(&cli.view, config.viewer_for(&host), cli.quiet),
        ),
        (
            Some(Command::Server(ServerArgs {
                action: Some(action),
                ..
            })),
            _,
        ) => server_command(&paths, action),
        (Some(Command::Server(args)), _) => serve::run(&paths, &config, &args, cli.quiet),
        (Some(Command::Ssh(args)), _) => {
            let opts =
                view::Options::new(&args.view, config.viewer_for(&args.destination), cli.quiet);
            ssh::run(&paths, &args, &opts)
        }
        (Some(Command::List { wait, json }), _) => {
            if !(0.1..=60.0).contains(&wait) {
                return Err(fail(Code::Usage, "--wait takes 0.1 to 60 seconds"));
            }
            let hosts = Hosts::load(&paths.viewer_dir());
            list::print(&list::browse(Duration::from_secs_f64(wait), &hosts), json);
            Ok(())
        }
        (Some(Command::Hosts { action, json }), _) => hosts_command(&paths, action, json),
        (
            Some(Command::Doctor {
                host,
                json,
                no_stream,
                fix,
            }),
            _,
        ) => xv::doctor::run(
            &paths,
            &xv::doctor::Options {
                host,
                json,
                no_stream,
                fix,
            },
        ),
        (Some(Command::Completions { .. } | Command::Man), _) => unreachable!("handled above"),
        (None, None) => {
            Cli::command().print_help()?;
            Err(fail(Code::Usage, "give a host to view, or a command"))
        }
    }
}

fn hosts_command(paths: &Paths, action: Option<HostsAction>, json: bool) -> Result<()> {
    let mut hosts = Hosts::load(&paths.viewer_dir());
    let routes = xv::route::Routes::load(&paths.viewer_dir());
    // "192.168.1.84 via enp4s0, 3 min ago": where the host last answered (BL-102).
    let seen = |fp: &str| {
        routes.last(fp).map(|s| {
            let addr = xv::addr::host_part(&s.addr).to_string();
            match &s.via {
                Some(via) => format!("{addr} via {via}, {}", ago(s.last_ok)),
                None => format!("{addr}, {}", ago(s.last_ok)),
            }
        })
    };
    match action {
        None => {
            let all = hosts.list();
            if json {
                for h in &all {
                    let mut value = serde_json::to_value(h)?;
                    if let Some(list) = routes.hosts.get(&h.fingerprint) {
                        value["routes"] = serde_json::to_value(list)?;
                    }
                    println!("{value}");
                }
            } else if all.is_empty() {
                eprintln!("No saved hosts. Connecting to one with `xv HOST` saves it.");
            } else {
                let width = all
                    .iter()
                    .map(|h| h.name.chars().count())
                    .max()
                    .unwrap_or(4)
                    .max(4);
                let addr_width = all
                    .iter()
                    .map(|h| h.address.len())
                    .max()
                    .unwrap_or(7)
                    .max(7);
                println!(
                    "{:width$}  {:addr_width$}  {:19}  {:12}  LAST SEEN",
                    "NAME", "ADDRESS", "FINGERPRINT", "LAST USED"
                );
                for h in &all {
                    println!(
                        "{:width$}  {:addr_width$}  {}  {:12}  {}",
                        h.name,
                        h.address,
                        short_fingerprint(&h.fingerprint),
                        ago(h.last_used),
                        seen(&h.fingerprint).unwrap_or_else(|| "-".into())
                    );
                }
            }
        }
        Some(HostsAction::Rename { old, new }) => hosts.rename(&old, &new)?,
        Some(HostsAction::SetAddress { name, address }) => hosts.set_address(&name, &address)?,
        Some(HostsAction::Forget { name }) => {
            let gone = hosts.remove(&name)?;
            eprintln!(
                "forgot \"{}\" ({}); connecting again will ask for a PIN",
                gone.name,
                short_fingerprint(&gone.fingerprint)
            );
        }
    }
    Ok(())
}

/// `xv server ACTION`: one request to the running server over its control channel (XV-302).
fn server_command(paths: &Paths, action: ServerAction) -> Result<()> {
    let (request, json) = match action {
        ServerAction::Pair { pin, guest } => (Request::Pair { pin, guest }, false),
        ServerAction::Refuse => (Request::Refuse, false),
        ServerAction::Status { json } => (Request::Status, json),
        ServerAction::Devices { json } => (Request::Devices, json),
        ServerAction::Allow {
            device,
            permissions,
        } => (
            Request::Grant {
                device,
                permissions,
                allow: true,
            },
            false,
        ),
        ServerAction::Deny {
            device,
            permissions,
        } => (
            Request::Grant {
                device,
                permissions,
                allow: false,
            },
            false,
        ),
        ServerAction::Revoke { device } => (Request::Revoke { device }, false),
        ServerAction::Kick => (Request::Kick, false),
        ServerAction::Stop => (Request::Stop, false),
    };
    let reply = xv_ctl::call(&paths.server_dir(), &request).map_err(|e| match e {
        xv_ctl::CallError::NotRunning => fail(
            Code::Usage,
            format!(
                "no xv server is running for this user (looked in {})",
                paths.server_dir().display()
            ),
        ),
        other => fail(Code::Usage, other.to_string()),
    })?;
    match reply {
        Reply::Ok { message } => println!("{message}"),
        Reply::Error { message } => return Err(fail(Code::Usage, message)),
        Reply::Status(s) if json => println!("{}", serde_json::to_string(&s)?),
        Reply::Status(s) => {
            println!("xv server \"{}\" (pid {}, xv {})", s.name, s.pid, s.version);
            println!(
                "  ports        UDP {} (control), {} (media)",
                s.port, s.media_port
            );
            println!(
                "  fingerprint  {}",
                s.fingerprint
                    .as_bytes()
                    .chunks(4)
                    .map(|c| String::from_utf8_lossy(c))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            println!("  devices      {} paired", s.devices);
            match (&s.viewer, &s.stream) {
                (Some(v), Some(st)) => println!("  viewer       \"{v}\", {st}"),
                _ => println!("  viewer       none"),
            }
            if let Some(p) = &s.pending {
                println!(
                    "  waiting      \"{}\" ({}) wants to pair, for {} s: `xv server pair PIN` or `xv server refuse`",
                    p.client_name,
                    short_fingerprint(&p.fingerprint),
                    p.waiting_secs
                );
            }
        }
        Reply::Devices { devices } if json => {
            for d in devices {
                println!("{}", serde_json::to_string(&d)?);
            }
        }
        Reply::Devices { devices } => {
            if devices.is_empty() {
                println!("No paired devices.");
            }
            let width = devices
                .iter()
                .map(|d| d.name.chars().count())
                .max()
                .unwrap_or(4)
                .max(4);
            if !devices.is_empty() {
                println!("{:8}  {:width$}  {:10}  MAY", "ID", "NAME", "PAIRED");
            }
            for d in devices {
                println!(
                    "{:8}  {:width$}  {:10}  {}",
                    d.id,
                    d.name,
                    serve::paired_age(d.paired_at),
                    d.permissions.join(", ")
                );
            }
        }
    }
    Ok(())
}
