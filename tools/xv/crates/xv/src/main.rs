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
use xv::{files, list, serve, ssh, view};
use xv_ctl::{Reply, Request};

fn main() -> ExitCode {
    if x_term::llm::asked() {
        let page = include_str!("../../../../../docs/llm/xv.md");
        return ExitCode::from(x_term::llm::print(page) as u8);
    }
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
    let use_pipe = match &cli.command {
        Some(Command::Connect { view, .. } | Command::Play { view, .. }) => view.session_pipe,
        Some(Command::Ssh(args)) => args.view.session_pipe,
        None if cli.host.is_some() => cli.view.session_pipe,
        _ => false,
    };
    if !use_pipe && cli.view.session_pipe {
        eprintln!(
            "xv: --session-pipe requires a windowed xv HOST, xv connect HOST, xv play HOST APP or xv ssh DEST"
        );
        return ExitCode::from(Code::Usage.number());
    }
    let pipe = use_pipe.then(xv::session_pipe::Pipe::start);
    if let Some(pipe) = &pipe {
        let outcome = pipe
            .stage(xv_ctl::viewer::Stage::Configuration)
            .and_then(|()| run(cli, Some(pipe)));
        return ExitCode::from(pipe.finish(&outcome));
    }
    logging::init(cli.verbose, cli.quiet);
    match run(cli, None) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xv: {e:#}");
            ExitCode::from(exit::code_of(&e))
        }
    }
}

fn run(cli: Cli, pipe: Option<&xv::session_pipe::Pipe>) -> Result<()> {
    match &cli.command {
        Some(Command::Completions { shell }) => {
            clap_complete::generate(*shell, &mut Cli::command(), "xv", &mut std::io::stdout());
            return Ok(());
        }
        Some(Command::Man) => {
            clap_mangen::Man::new(Cli::command()).render(&mut std::io::stdout())?;
            return Ok(());
        }
        Some(Command::Bench { scenario, seconds }) => {
            return xv::bench::run(*scenario, Duration::from_secs(*seconds));
        }
        #[cfg(all(target_os = "linux", feature = "linux-server"))]
        Some(Command::SteamRun { command }) => return xv_server::platform::steam_run(command),
        _ => {}
    }

    let paths = Paths::resolve(cli.config_dir)?;
    if let Some(Command::Config { action, host }) = &cli.command {
        return xv::settings::run(&paths, action, host.as_deref());
    }
    let config = Config::load(&paths.config_file())?;
    tracing::debug!(dir = %paths.root.display(), "config");

    match (cli.command, cli.host) {
        (Some(Command::Config { .. }), _) => unreachable!("config handled before loading"),
        (Some(Command::Connect { host, view }), _) => {
            let mut opts = view::Options::new(&view, &config, &host, cli.quiet);
            opts.pipe = pipe.cloned();
            view::run(&paths, &host, &opts)
        }
        (
            Some(Command::Send {
                host,
                paths: sources,
                json,
                control_stdin,
            }),
            _,
        ) => {
            let opts = view::Options::new(&Default::default(), &config, &host, cli.quiet);
            if json {
                view::send_files_json(&paths, &host, &opts, sources, control_stdin)
            } else {
                view::exchange_files(&paths, &host, &opts, view::FileExchange::Send(sources))
            }
        }
        (Some(Command::Recv { host, directory }), _) => {
            let directory = directory
                .or_else(|| {
                    directories::UserDirs::new()?
                        .download_dir()
                        .map(ToOwned::to_owned)
                })
                .ok_or_else(|| {
                    fail(
                        Code::Usage,
                        "no Downloads directory found; specify a directory",
                    )
                })?;
            view::exchange_files(
                &paths,
                &host,
                &view::Options::new(&Default::default(), &config, &host, cli.quiet),
                view::FileExchange::Receive(directory),
            )
        }
        (Some(Command::Shot { host, file, source }), _) => view::capture(
            &paths,
            &config,
            &host,
            source,
            view::Capture::Shot(file),
            cli.quiet,
        ),
        (
            Some(Command::Record {
                host,
                file,
                length,
                no_audio,
                source,
            }),
            _,
        ) => view::capture(
            &paths,
            &config,
            &host,
            source,
            view::Capture::Record {
                file,
                length,
                audio: !no_audio,
            },
            cli.quiet,
        ),
        (Some(Command::Cp { files: sources, to }), _) => {
            let (host, path) = files::remote(&to)?;
            let opts = view::Options::new(&Default::default(), &config, host, cli.quiet);
            files::copy(&paths, host, path, &opts, &sources)
        }
        (Some(Command::Ls { from, json }), _) => {
            let (host, path) = files::remote(&from)?;
            let opts = view::Options::new(&Default::default(), &config, host, cli.quiet);
            files::list(&paths, host, path, &opts, json)
        }
        (Some(Command::Get { from, directory }), _) => {
            let (host, path) = files::remote(&from)?;
            let opts = view::Options::new(&Default::default(), &config, host, cli.quiet);
            files::get(&paths, host, path, &opts, directory)
        }
        (Some(Command::Open { host, url }), _) => {
            let opts = view::Options::new(&Default::default(), &config, &host, cli.quiet);
            files::open(&paths, &host, &opts, &url)
        }
        (
            Some(Command::Apps {
                host,
                json,
                paired_only,
                artwork_dir,
            }),
            _,
        ) => view::list_apps(
            &paths,
            &host,
            &view::Options::new(&Default::default(), &config, &host, cli.quiet),
            json,
            paired_only,
            artwork_dir.as_deref(),
        ),
        (
            Some(Command::Play {
                host,
                app,
                mut view,
            }),
            _,
        ) => {
            view.mode.get_or_insert(xv::config::Mode::Play);
            let mut opts = view::Options::new(&view, &config, &host, cli.quiet);
            opts.app = Some(app);
            opts.pipe = pipe.cloned();
            view::run(&paths, &host, &opts)
        }
        (None, Some(host)) => {
            let mut opts = view::Options::new(&cli.view, &config, &host, cli.quiet);
            opts.pipe = pipe.cloned();
            view::run(&paths, &host, &opts)
        }
        (Some(Command::Server(args)), _) => server_command(&paths, &config, args, cli.quiet),
        (Some(Command::Ssh(args)), _) => {
            let mut opts = view::Options::new(&args.view, &config, &args.destination, cli.quiet);
            opts.pipe = pipe.cloned();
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
        (Some(Command::Hosts { action, json }), _) => hosts_command(&paths, &config, action, json),
        (Some(Command::Last { host, list, json }), _) => {
            xv::sessions::last(&paths, host.as_deref(), list, json)
        }
        (Some(Command::Note { text, json }), _) => {
            xv::sessions::note(&paths, &text.join(" "), json, cli.quiet)
        }
        (Some(Command::ControllerEvents { control_stdin }), _) => {
            xv::launcher::controller_events(&config, control_stdin)
        }
        (Some(Command::Wake { host }), _) => xv::wake::run(&paths, &config, &host, cli.quiet),
        (
            Some(Command::Kvm {
                host,
                right_of,
                no_clipboard,
            }),
            _,
        ) => xv::kvm::run(&paths, &config, &host, &right_of, !no_clipboard, cli.quiet),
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
                render_node: config.server.render_node.clone(),
            },
        ),
        (Some(Command::Completions { .. } | Command::Man | Command::Bench { .. }), _) => {
            unreachable!("handled above")
        }
        #[cfg(all(target_os = "linux", feature = "linux-server"))]
        (Some(Command::SteamRun { .. }), _) => unreachable!("handled above"),
        (None, None) => {
            if xv::launcher::available() {
                if let Some((target, app)) = xv::launcher::pick(&paths, &config)? {
                    let mut flags = cli.view;
                    if app.is_some() {
                        flags.mode.get_or_insert(xv::config::Mode::Play);
                    }
                    let mut opts = view::Options::new(&flags, &config, &target.label, cli.quiet);
                    opts.app = app;
                    return view::view(&paths, target, &opts, None);
                }
                return Ok(());
            }
            Cli::command().print_help()?;
            Err(fail(Code::Usage, "give a host to view, or a command"))
        }
    }
}

fn peer_identity_json(value: &mut serde_json::Value, pin: &str, key: Option<&str>) {
    value["fingerprint_short"] = short_fingerprint(pin).into();
    if let Some(key) = key {
        value["key"] = key.into();
        value["key_format"] = "spki-der-hex".into();
    }
}

fn hosts_command(
    paths: &Paths,
    config: &Config,
    action: Option<HostsAction>,
    json: bool,
) -> Result<()> {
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
                    value["can_wake"] = (!h.wake_targets.is_empty()).into();
                    if let Some((path, saved)) =
                        xv::thumbnails::saved(&paths.viewer_dir(), &h.fingerprint)
                    {
                        value["picture"] = serde_json::json!(path);
                        value["picture_saved_ms"] = serde_json::json!(saved);
                    }
                    peer_identity_json(&mut value, &h.fingerprint, h.key.as_deref());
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
        Some(HostsAction::Inspect {
            name,
            json: inspect_json,
        }) => {
            return xv::view::inspect(paths, config, &name, json || inspect_json);
        }
        Some(HostsAction::Show { name, mode }) => {
            let profile = config.viewer_profile(&name, mode);
            let values = xv::settings::viewer_values(&profile)?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "name": name, "settings": values, "sources": profile.sources })
                );
            } else {
                println!("{name}");
                for (key, source) in profile.sources {
                    let value = &values[key];
                    let value = value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned);
                    println!("  {key:15} {value}  ({source})");
                }
            }
        }
        Some(HostsAction::Rename { old, new }) => hosts.rename(&old, &new)?,
        Some(HostsAction::SetAddress { name, address }) => hosts.set_address(&name, &address)?,
        Some(HostsAction::Forget { name }) => {
            let gone = hosts.remove(&name)?;
            xv::thumbnails::forget(&paths.viewer_dir(), &gone.fingerprint)?;
            eprintln!(
                "forgot \"{}\" ({}); connecting again will ask for a PIN",
                gone.name,
                short_fingerprint(&gone.fingerprint)
            );
        }
    }
    Ok(())
}

/// Run a host or send a request to a running host over its local control channel.
fn server_command(paths: &Paths, config: &Config, mut args: ServerArgs, quiet: bool) -> Result<()> {
    let Some(action) = args.action.take() else {
        #[cfg(windows)]
        {
            if args.install_gamepad_driver {
                return install_gamepad_driver();
            }
            let elevated = xv_server::platform::is_elevated();
            let elevated = if args.elevated {
                elevated.map_err(|error| fail(Code::PermissionDenied, format!("{error:#}")))?
            } else {
                elevated.unwrap_or(false)
            };
            if args.elevated && !elevated {
                let status = xv_server::platform::relaunch_elevated(std::env::args_os().skip(1))
                    .map_err(|error| fail(Code::PermissionDenied, format!("{error:#}")))?;
                // This invocation did not start any server resources.
                std::process::exit(status as i32);
            }
            if elevated && (!args.fake_capture || args.elevated) {
                eprintln!(
                    "xv: running as administrator. Viewers with control permission can interact with elevated windows."
                );
            }
        }
        return serve::run(paths, config, &args, quiet);
    };
    let (request, json) = match action {
        ServerAction::Pair {
            pin,
            fingerprint,
            guest,
            ..
        } => {
            let request = if let Some(fingerprint) = fingerprint {
                use std::io::{BufRead, Read};
                let mut text = String::new();
                std::io::BufReader::new(std::io::stdin().lock().take(32)).read_line(&mut text)?;
                let pin = xv_ctl::viewer::Pin::try_from(text.trim().to_owned())
                    .map_err(|message| fail(Code::Usage, message))?;
                Request::PairPending {
                    pin,
                    fingerprint,
                    guest,
                }
            } else {
                Request::Pair {
                    pin: pin.expect("clap requires a PIN"),
                    guest,
                }
            };
            (request, false)
        }
        ServerAction::Refuse { fingerprint } => (
            fingerprint.map_or(Request::Refuse, |fingerprint| Request::RefusePending {
                fingerprint,
            }),
            false,
        ),
        ServerAction::Invite { cancel: true, .. } => (Request::CancelInvite, false),
        ServerAction::Invite { length, .. } => (
            Request::Invite {
                seconds: length.as_secs(),
            },
            false,
        ),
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
        ServerAction::Log { device, json, path } => {
            if path {
                println!("{}", xv::audit::file(&paths.server_dir()).display());
                return Ok(());
            }
            return xv::audit::show(paths, device.as_deref(), json);
        }
        ServerAction::Start { fake_capture, port } => {
            return xv::sharing::start(paths, fake_capture, port);
        }
        ServerAction::Events { json } => return xv::sharing::events(paths, json),
        ServerAction::Agent { action } => return xv::agent::run(paths, action),
        ServerAction::Pause { length } => (
            Request::Pause {
                seconds: length.as_secs(),
            },
            false,
        ),
        ServerAction::Resume => (Request::Resume, false),
        ServerAction::Revoke { device } => (Request::Revoke { device }, false),
        ServerAction::Files { action } => {
            use xv::cli::FilesAction;
            let request = match action {
                FilesAction::Status { json: true } => Request::FilesStatusJson,
                FilesAction::Status { json: false } => Request::FilesStatus,
                FilesAction::Cancel { id, outgoing } => Request::FilesCancel {
                    id,
                    incoming: !outgoing,
                },
                FilesAction::Offer { path } => Request::FilesOffer {
                    path: std::path::absolute(path)?,
                },
                FilesAction::Approve {
                    id,
                    directory,
                    rename,
                } => Request::FilesApprove {
                    id,
                    directory: std::path::absolute(directory)?,
                    rename,
                },
            };
            (request, false)
        }
        ServerAction::Kick => (Request::Kick, false),
        ServerAction::Stop => (Request::Stop, false),
        #[cfg(windows)]
        ServerAction::Firewall {
            action: xv::cli::FirewallAction::Add,
        } => {
            let (control, media) = serve::server_ports(args.port, config.server.port)?;
            xv_server::platform::allow_private_networks(control, media)?;
            if !quiet {
                println!(
                    "Windows Firewall allows xv on private networks over UDP {control} and {media}."
                );
            }
            return Ok(());
        }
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
        Reply::KeepAlive => return Err(fail(Code::Usage, "unexpected reply from xv server")),
        Reply::Ok { message } => println!("{message}"),
        Reply::Error { message } => return Err(fail(Code::Usage, message)),
        Reply::Files { transfers } => println!("{}", serde_json::to_string(&transfers)?),
        Reply::Status(s) if json => {
            let mut value = serde_json::to_value(&s)?;
            let key = serve::server_public_key(paths, &s.fingerprint);
            peer_identity_json(&mut value, &s.fingerprint, key.as_deref());
            if let Some(pending) = &s.pending {
                value["pending"]["fingerprint_short"] =
                    short_fingerprint(&pending.fingerprint).into();
            }
            println!("{value}");
        }
        Reply::Status(s) => {
            println!("xv server \"{}\" (pid {}, xv {})", s.name, s.pid, s.version);
            println!(
                "  ports        UDP {} (control), {} (media)",
                s.port, s.media_port
            );
            println!("  fingerprint  {}", short_fingerprint(&s.fingerprint));
            println!("  devices      {} paired", s.devices);
            if let Some(encoder) = &s.encoder {
                println!("  encoder      {encoder}");
            }
            if let Some(window) = &s.last_blocked_input_window {
                println!("  input        Windows last blocked remote input to {window:?}");
            }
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
                let mut value = serde_json::to_value(&d)?;
                peer_identity_json(&mut value, &d.fingerprint, d.key.as_deref());
                println!("{value}");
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
                println!(
                    "{:13}  {:width$}  {:10}  MAY",
                    "FINGERPRINT", "NAME", "PAIRED"
                );
            }
            for d in devices {
                println!(
                    "{:13}  {:width$}  {:10}  {}",
                    short_fingerprint(&d.fingerprint),
                    d.name,
                    serve::paired_age(d.paired_at),
                    d.permissions.join(", ")
                );
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn install_gamepad_driver() -> Result<()> {
    use std::io::{self, IsTerminal};

    if xv_server::platform::gamepad_driver().is_ok() {
        eprintln!("ViGEmBus is already available.");
        return Ok(());
    }
    let input = io::stdin();
    if !input.is_terminal() {
        return Err(fail(
            Code::Usage,
            "run xv server --install-gamepad-driver in an interactive Windows terminal to confirm installation",
        ));
    }
    if !confirm_gamepad_install(input.lock(), io::stderr().lock())? {
        eprintln!("Installation cancelled.");
        return Ok(());
    }
    if xv_server::platform::install_gamepad_driver()? {
        eprintln!("Restart Windows to finish installing ViGEmBus, then run xv doctor.");
    } else {
        eprintln!("ViGEmBus is ready. Start or restart xv server to use it.");
    }
    Ok(())
}

#[cfg(windows)]
fn confirm_gamepad_install(
    mut input: impl std::io::BufRead,
    mut output: impl std::io::Write,
) -> std::io::Result<bool> {
    writeln!(
        output,
        "This installs the signed, retired ViGEmBus 1.22.0 driver from Nefarius for virtual Xbox 360 controllers. Windows may ask for administrator access."
    )?;
    write!(output, "Install ViGEmBus? [y/N] ")?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

#[cfg(all(test, windows))]
#[test]
fn gamepad_installer_requires_an_affirmative_answer() {
    for (input, expected) in [
        ("", false),
        ("\n", false),
        ("n\n", false),
        ("y maybe\n", false),
        (" YES\r\n", true),
    ] {
        let mut output = Vec::new();
        assert_eq!(
            confirm_gamepad_install(input.as_bytes(), &mut output).unwrap(),
            expected
        );
        let prompt = String::from_utf8(output).unwrap();
        assert!(prompt.contains("administrator access") && prompt.ends_with("[y/N] "));
    }
}
