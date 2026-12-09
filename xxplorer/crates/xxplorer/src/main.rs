//! xxplorer: a Finder-style file manager for Linux (plan.md).
//!
//! ```text
//! xxplorer [--select] [--new-tab|--new-window] [--claim-file-manager1] [--service] [PATH|file:// URI|smb://…|nfs://…]...
//! ```
//! - folders open; files (or anything with `--select`) open their parent with the item selected
//! - `smb://`, `cifs://`, `nfs://` and `sftp://` addresses run Connect to Server (share backlog
//!   N10; the `.desktop` file is their scheme handler)
//! - a second launch forwards to the running instance over D-Bus and exits
//! - `--claim-file-manager1` (or `XXPLORER_FILEMANAGER1=1`) takes `org.freedesktop.FileManager1`
//! - `--service` starts without a window (D-Bus activation)

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gpui::App;
use xx_sys::dbus::{self, OpenTarget, Request};
use xx_ui::assets::Assets;

struct Args {
    paths: Vec<PathBuf>,
    servers: Vec<String>,
    select: bool,
    target: OpenTarget,
    claim_fm1: bool,
    service: bool,
}

fn parse_args() -> Args {
    let mut a = Args {
        paths: Vec::new(),
        servers: Vec::new(),
        select: false,
        target: OpenTarget::Current,
        claim_fm1: std::env::var_os("XXPLORER_FILEMANAGER1").is_some_and(|v| v == "1"),
        service: false,
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("--select") => a.select = true,
            Some("--new-window") => a.target = OpenTarget::Window,
            Some("--new-tab") => a.target = OpenTarget::Tab,
            Some("--claim-file-manager1") => a.claim_fm1 = true,
            Some("--service") => a.service = true,
            Some(s) if dbus::is_server_address(s) => a.servers.push(s.to_owned()),
            Some(s) if s.starts_with("file:") => {
                if let Ok(p) = url::Url::parse(s)
                    .and_then(|u| u.to_file_path().map_err(|_| url::ParseError::EmptyHost))
                {
                    a.paths.push(p);
                }
            }
            Some(s) if s.starts_with("--") => eprintln!("xxplorer: ignoring unknown option {s}"),
            _ => {
                let p = PathBuf::from(&arg);
                let p = if p.is_absolute() { p } else { cwd.join(p) };
                a.paths.push(std::fs::canonicalize(&p).unwrap_or(p));
            }
        }
    }
    a
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("XXPLORER_LOG")
                .unwrap_or_else(|_| "warn".into()),
        )
        .init();
    let args = parse_args();
    let token = std::env::var("XDG_ACTIVATION_TOKEN").ok();
    let request = Request::Open {
        paths: args.paths.clone(),
        select: args.select,
        target: args.target,
        activation_token: token.clone(),
    };
    // Addresses alone open nothing else: the connection opens the share.
    let open_paths = !args.paths.is_empty() || args.servers.is_empty();
    let connects: Vec<Request> = args
        .servers
        .iter()
        .map(|address| Request::Connect {
            address: address.clone(),
            activation_token: token.clone(),
        })
        .collect();

    // Single instance: hand the request to a running xxplorer (plan §6.1). `--service` (D-Bus
    // activation) has nothing to open; with `--claim-file-manager1` it asks for the name.
    if std::env::var_os("XXPLORER_MULTI_INSTANCE").is_none() {
        match dbus::Remote::find() {
            Ok(Some(remote)) => {
                if args.claim_fm1
                    && let Err(e) = remote.claim_file_manager1()
                {
                    tracing::warn!("asking the running instance to claim FileManager1: {e}");
                }
                if !args.service {
                    let requests = open_paths.then_some(&request).into_iter().chain(&connects);
                    for request in requests {
                        if let Err(e) = remote.open(request) {
                            eprintln!("xxplorer: forwarding to the running instance failed: {e}");
                            std::process::exit(1);
                        }
                    }
                }
                return;
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("looking for a running instance: {e}"),
        }
    }

    let (tx, rx) = async_channel::unbounded::<Request>();
    let snapshot: dbus::LocationsSnapshot = Arc::new(Mutex::new(Vec::new()));
    let bus = match dbus::serve(tx, snapshot.clone(), args.claim_fm1) {
        Ok(c) => Some(c),
        Err(e) => {
            tracing::warn!("D-Bus service unavailable (single instance and FileManager1 off): {e}");
            None
        }
    };

    // The connection serves requests for the life of the process.
    let _bus: &'static Option<zbus::blocking::Connection> = Box::leak(Box::new(bus));

    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            xx_ui::init(cx);
            xx_ui::init_session(cx);
            xx_ui::serve_requests(rx, snapshot, cx);
            if !args.service {
                if open_paths {
                    xx_ui::handle_request(request, cx);
                }
                for connect in connects {
                    xx_ui::handle_request(connect, cx);
                }
                if cx.windows().is_empty() {
                    eprintln!("xxplorer: could not open a window");
                    cx.quit();
                    return;
                }
            }
            cx.on_window_closed(|cx, id| {
                xx_ui::workspace_closed(id, cx);
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
}
