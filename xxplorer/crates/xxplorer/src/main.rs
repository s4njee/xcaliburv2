//! xxplorer: a file manager for Linux and macOS.
//!
//! ```text
//! xxplorer [--select] [--new-tab|--new-window] [--claim-file-manager1] [--service] [PATH|file:// URI|smb://…|nfs://…]...
//! ```
//! - folders open; files (or anything with `--select`) open their parent with the item selected
//! - `smb://`, `cifs://`, `nfs://`, `sftp://` and (on Linux) `xs://` addresses run Connect to
//!   Server (share backlog N10; the `.desktop` file is the handler for all but `xs://`)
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
    #[cfg(target_os = "linux")]
    claim_fm1: bool,
    service: bool,
}

/// Kept whole in the binary, where another computer's `xxplorer --copied` script looks for it
/// before running this (LAB-12): code may build a short string from instructions instead.
#[used]
static COPIED_MARKER: &[u8] = xx_core::copied::MARKER.as_bytes();

fn parse_args() -> Args {
    let mut a = Args {
        paths: Vec::new(),
        servers: Vec::new(),
        select: false,
        target: OpenTarget::Current,
        #[cfg(target_os = "linux")]
        claim_fm1: std::env::var_os("XXPLORER_FILEMANAGER1").is_some_and(|v| v == "1"),
        service: false,
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("Usage: xxplorer [--select] [--new-tab|--new-window] [PATH|URL]...");
                std::process::exit(0);
            }
            Some("-V" | "--version") => {
                println!("xxplorer {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            Some("--select") => a.select = true,
            Some("--new-window") => a.target = OpenTarget::Window,
            Some("--new-tab") => a.target = OpenTarget::Tab,
            #[cfg(target_os = "linux")]
            Some("--claim-file-manager1") => a.claim_fm1 = true,
            #[cfg(target_os = "linux")]
            Some("--service") => a.service = true,
            Some(s) if dbus::is_server_address(s) => a.servers.push(s.to_owned()),
            Some(s) if s.starts_with("file:") => {
                if let Ok(p) = url::Url::parse(s)
                    .and_then(|u| u.to_file_path().map_err(|_| url::ParseError::EmptyHost))
                {
                    a.paths.push(p);
                }
            }
            #[cfg(target_os = "macos")]
            Some(s) if s.starts_with("-psn_") => {}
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

/// Warnings (or what `XXPLORER_LOG` asks for) go to stderr and the log file, and a panic leaves a
/// crash report beside it.
fn start_logging() {
    use tracing_subscriber::Layer;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let folder = xx_core::logs::folder();
    let file = xx_core::logs::LogFile::new(folder.clone());
    let level = tracing_subscriber::EnvFilter::try_from_env("XXPLORER_LOG")
        .unwrap_or_else(|_| "warn".into());
    let stderr = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
    let file = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(move || file.clone());
    tracing_subscriber::registry()
        .with(stderr.and_then(file).with_filter(level))
        .init();
    xx_core::logs::report_panics(
        folder,
        format!("xxplorer {} ({})", xx_ui::VERSION, xx_ui::COMMIT),
    );
}

fn main() {
    start_logging();
    // Another computer asking, over ssh, what is copied here (LAB-12): say it and end.
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--copied")) {
        match xx_sys::copied::here() {
            Ok(copied) => println!("{}", copied.to_json()),
            Err(error) => {
                eprintln!("xxplorer: {error:#}");
                std::process::exit(1);
            }
        }
        return;
    }
    // At login, from the LaunchAgent or the autostart entry: connect the chosen servers and
    // end, with no window (MAC-N7, N15).
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(xx_sys::login_servers::ARGUMENT))
    {
        xx_sys::login_servers::run_at_login(&xx_core::paths::config_home().join("xxplorer"));
        return;
    }
    xx_core::cloud::may_download();
    #[cfg(debug_assertions)]
    xx_core::cloud::pretend_from_env();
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
    #[cfg(target_os = "linux")]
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
    #[cfg(target_os = "linux")]
    let _bus = match dbus::serve(tx, snapshot.clone(), args.claim_fm1) {
        Ok(c) => Some(c),
        Err(e) => {
            tracing::warn!("D-Bus service unavailable (single instance and FileManager1 off): {e}");
            None
        }
    };

    let app = gpui_platform::application().with_assets(Assets);
    #[cfg(target_os = "macos")]
    {
        if !xx_sys::link_dnd::install() {
            tracing::warn!("links can't be dropped: GPUI's window classes are not as expected");
        }
        app.on_open_urls(move |urls| {
            let mut paths = Vec::new();
            for url in urls {
                if dbus::is_server_address(&url) {
                    let _ = tx.try_send(Request::Connect {
                        address: url,
                        activation_token: None,
                    });
                } else if let Ok(path) = url::Url::parse(&url)
                    .and_then(|url| url.to_file_path().map_err(|()| url::ParseError::EmptyHost))
                {
                    paths.push(path);
                }
            }
            if !paths.is_empty() {
                let _ = tx.try_send(Request::Open {
                    paths,
                    select: false,
                    target: OpenTarget::Current,
                    activation_token: None,
                });
            }
        });
        app.on_reopen(|cx| {
            if cx.windows().is_empty() {
                xx_ui::handle_request(
                    Request::Open {
                        paths: Vec::new(),
                        select: false,
                        target: OpenTarget::Window,
                        activation_token: None,
                    },
                    cx,
                );
            }
            cx.activate(true);
        });
    }

    // The first-run card (UI-40) greets a plain launch: nothing named to open.
    let plain = args.paths.is_empty() && args.servers.is_empty() && !args.service;
    app.run(move |cx: &mut App| {
        // Before `init`: the conversion queue opens the session database from there.
        xx_ui::welcome::check(plain, cx);
        xx_ui::init(cx);
        xx_ui::init_session(cx);
        #[cfg(target_os = "macos")]
        xx_ui::menubar::init(cx);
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
            if cfg!(target_os = "linux") && cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Output};

    fn alone(state: &std::path::Path, level: Option<&str>) -> Output {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "tests::logs_and_panics", "--ignored"])
            .arg("--nocapture")
            .env("XDG_STATE_HOME", state)
            .env_remove("XXPLORER_LOG");
        if let Some(level) = level {
            command.env("XXPLORER_LOG", level);
        }
        command.output().unwrap()
    }

    /// Run by the test below in a process of its own: logging is set up once for all threads.
    #[test]
    #[ignore = "run by warnings_and_panics_are_kept"]
    fn logs_and_panics() {
        super::start_logging();
        tracing::warn!("a warning");
        tracing::info!("a remark");
        panic!("a fault");
    }

    /// GPUI's window classes are private, so a GPUI update could rename them.
    #[cfg(target_os = "macos")]
    #[test]
    fn links_can_be_dropped_on_gpuis_windows() {
        // Named, so that they are linked in.
        std::hint::black_box(gpui_platform::headless as fn() -> gpui::Application);
        assert!(xx_sys::link_dnd::install());
    }

    #[test]
    fn warnings_and_panics_are_kept() {
        for level in [None, Some("info")] {
            let state = std::env::temp_dir().join(format!(
                "xxplorer-logs-{}-{}",
                std::process::id(),
                level.unwrap_or("default")
            ));
            let output = alone(&state, level);
            assert!(!output.status.success());
            let folder = state.join("xxplorer/logs");
            let log = std::fs::read_to_string(folder.join("xxplorer.log")).unwrap();
            assert!(log.contains("WARN") && log.contains("a warning"), "{log}");
            assert_eq!(log.contains("a remark"), level.is_some(), "{log}");
            assert!(!log.contains('\u{1b}'), "no colours in the file: {log}");
            let shown = String::from_utf8_lossy(&output.stderr);
            assert!(shown.contains("a warning"), "{shown}");
            let report = std::fs::read_dir(&folder)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path.extension().is_some_and(|kind| kind == "txt"))
                .unwrap();
            let report = std::fs::read_to_string(report).unwrap();
            let about = format!("xxplorer {} ({})", xx_ui::VERSION, xx_ui::COMMIT);
            assert!(report.starts_with(&about), "{report}");
            assert!(report.contains("a fault"), "{report}");
            std::fs::remove_dir_all(&state).unwrap();
        }
    }
}
