//! xxplorer: a file manager for Linux, macOS and Windows.
//!
//! ```text
//! xxplorer [--select] [--new-tab|--new-window] [--claim-file-manager1] [--service] [PATH|file:// URI|smb://…|nfs://…]...
//! xxplorer --download URL... [--to DIR]
//! ```
//! - folders open; files (or anything with `--select`) open their parent with the item selected
//! - `smb://`, `cifs://`, `nfs://`, `sftp://` and (on Linux) `xs://` addresses run Connect to
//!   Server (share backlog N10; the `.desktop` file is the handler for all but `xs://`)
//! - a second launch forwards to the running instance over D-Bus (a pipe on Windows) and
//!   exits
//! - `--download` adds web links to the download list (DL-04.3), into `--to` or the usual folder
//! - `--claim-file-manager1` (or `XXPLORER_FILEMANAGER1=1`) takes `org.freedesktop.FileManager1`
//! - `--service` starts without a window (D-Bus activation)

// Opened from Explorer, it brings no console along.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui::App;
use xx_sys::dbus::{self, OpenTarget, Request};
use xx_ui::assets::Assets;

#[cfg(all(windows, feature = "test-socket"))]
mod windows_frames;

/// The links of `--download`, and its `--to`.
type DownloadArgs = (Vec<String>, Option<PathBuf>);

struct Args {
    paths: Vec<PathBuf>,
    servers: Vec<String>,
    select: bool,
    target: OpenTarget,
    download: Option<DownloadArgs>,
    #[cfg(target_os = "linux")]
    claim_fm1: bool,
    service: bool,
}

/// Kept whole in the binary, where another computer's `xxplorer --copied` script looks for it
/// before running this (LAB-12): code may build a short string from instructions instead.
#[cfg(unix)]
#[used]
static COPIED_MARKER: &[u8] = xx_core::copied::MARKER.as_bytes();

/// The links and folder of `--download URL... [--to DIR]` (DL-04.3), or `None` without it.
fn download_args(given: &[OsString], cwd: &Path) -> Result<Option<DownloadArgs>, String> {
    if !given.iter().any(|arg| arg == "--download") {
        return Ok(None);
    }
    let (mut links, mut folder) = (Vec::new(), None);
    let mut rest = given.iter();
    while let Some(arg) = rest.next() {
        match arg.to_str() {
            Some("--download") => {}
            Some("--to") => {
                let to = cwd.join(rest.next().ok_or("--to needs a folder")?);
                let to = xx_core::paths::canonicalize(&to)
                    .ok()
                    .filter(|to| to.is_dir())
                    .ok_or_else(|| format!("{} is not a folder", to.display()))?;
                folder = Some(to);
            }
            Some(link) if xx_ui::is_download_link(link) => links.push(link.to_owned()),
            // Not repeated: a link that is refused can hold a password.
            Some(link) if link.contains("://") => {
                return Err(
                    "--download takes http and https links, with no user name or password in them"
                        .into(),
                );
            }
            _ => return Err(format!("{} is not a web link", arg.to_string_lossy())),
        }
    }
    if links.is_empty() {
        return Err("--download needs at least one link".into());
    }
    Ok(Some((links, folder)))
}

fn parse_args() -> Args {
    let mut a = Args {
        paths: Vec::new(),
        servers: Vec::new(),
        select: false,
        target: OpenTarget::Current,
        download: None,
        #[cfg(target_os = "linux")]
        claim_fm1: std::env::var_os("XXPLORER_FILEMANAGER1").is_some_and(|v| v == "1"),
        service: false,
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
    let given: Vec<OsString> = std::env::args_os().skip(1).collect();
    match download_args(&given, &cwd) {
        Ok(download) => a.download = download,
        Err(why) => {
            eprintln!("xxplorer: {why}");
            std::process::exit(2);
        }
    }
    if a.download.is_some() {
        return a;
    }
    for arg in given {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("Usage: xxplorer [--select] [--new-tab|--new-window] [PATH|URL]...");
                println!("       xxplorer --download URL... [--to DIR]");
                println!("       xxplorer --help-llm");
                std::process::exit(0);
            }
            Some(x_term::llm::OPTION) => {
                std::process::exit(x_term::llm::print(include_str!(
                    "../../../../docs/llm/xxplorer.md"
                )));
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
            #[cfg(unix)]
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
            // Names Windows reads as devices, streams or other items are refused.
            #[cfg(windows)]
            _ => match xx_sys::windows_cli::resolve_open_argument(&arg) {
                Ok(path) => a.paths.push(xx_core::windows_path::ordinary(path)),
                Err(why) => {
                    eprintln!("xxplorer: {why}");
                    std::process::exit(2);
                }
            },
            #[cfg(unix)]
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
    #[cfg(windows)]
    if let Err(error) = xx_core::logs::dump_faults(&folder) {
        tracing::warn!("crash dumps are off: {error}");
    }
    xx_core::logs::report_panics(
        folder,
        format!("xxplorer {} ({})", xx_ui::VERSION, xx_ui::COMMIT),
    );
}

/// Upgrade the app's files to this version's format, or say why it can't go on with them.
#[cfg(windows)]
fn ready_files() -> Result<(), xx_core::data_format::Refusal> {
    let folders = xx_core::data_format::Folders {
        roaming: xx_core::paths::config_home().join("xxplorer"),
        local: xx_core::paths::state_home().join("xxplorer"),
    };
    if let Some(error) = xx_core::data_format::prepare(&folders, xx_ui::VERSION)? {
        tracing::warn!("the version of the saved files: {error}");
    }
    Ok(())
}

fn main() {
    #[cfg(windows)]
    xx_winapi::console::attach_to_parent();
    // The installer too, for a person who asks for it (WIN-K03). Before there is a log, which is
    // one of the files.
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() == Some(xx_ui::own_files::ARGUMENT.as_ref()) {
        if std::env::args_os().len() != 2 {
            eprintln!("xxplorer: {} goes alone", xx_ui::own_files::ARGUMENT);
            std::process::exit(2);
        }
        match xx_ui::own_files::remove() {
            Ok(None) => {}
            Ok(Some(jobs)) => println!(
                "Kept {}: a copy there isn't finished, and can be resumed.",
                jobs.display()
            ),
            Err(problem) => {
                eprintln!("xxplorer: {problem}");
                std::process::exit(1);
            }
        }
        return;
    }
    start_logging();
    // Another computer asking, over ssh, what is copied here (LAB-12): say it and end.
    #[cfg(unix)]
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
    #[cfg(unix)]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(xx_sys::login_servers::ARGUMENT))
    {
        xx_sys::login_servers::run_at_login(&xx_core::paths::config_home().join("xxplorer"));
        return;
    }
    // The installer, before it removes the program (WIN-S09).
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--release-folders")) {
        let done = std::env::current_exe()
            .and_then(|program| xx_sys::folder_opener::Folders::new(&program).release());
        std::process::exit(i32::from(done.is_err()));
    }
    xx_core::cloud::may_download();
    #[cfg(debug_assertions)]
    xx_core::cloud::pretend_from_env();
    let args = parse_args();
    let token = std::env::var("XDG_ACTIVATION_TOKEN").ok();
    let request = match args.download.clone() {
        Some((links, folder)) => Request::Download {
            links,
            folder,
            activation_token: token.clone(),
        },
        None => Request::Open {
            paths: args.paths.clone(),
            select: args.select,
            target: args.target,
            activation_token: token.clone(),
        },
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

    // The first one here serves the later ones, for as long as it runs.
    #[cfg(windows)]
    let _pipe = if std::env::var_os("XXPLORER_MULTI_INSTANCE").is_none() {
        let requests: Vec<&Request> = (open_paths.then_some(&request).into_iter())
            .chain(&connects)
            .collect();
        match xx_sys::windows_app::Instance::xxplorer()
            .and_then(|instance| instance.launch(&requests, tx, snapshot.clone()))
        {
            Ok(Some(running)) => Some(running),
            Ok(None) => return,
            // Never a second one beside it: they would write the same files.
            Err(e) => {
                tracing::error!("asking the running instance: {e}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };

    // Alone now, and nothing has read the app's files yet (WIN-C03).
    #[cfg(windows)]
    if let Err(refusal) = ready_files() {
        // A later start gets this message too, not silence.
        drop(_pipe);
        tracing::error!("{refusal}");
        xx_winapi::message::error("xxplorer can't start", &refusal.to_string());
        std::process::exit(1);
    }

    // The Mac's end-to-end checks (MAC-T3).
    #[cfg(all(target_os = "macos", feature = "test-socket"))]
    let test_socket = xx_ui::test_socket::wanted();
    #[cfg(not(all(target_os = "macos", feature = "test-socket")))]
    let test_socket: Option<PathBuf> = None;
    #[cfg(all(target_os = "macos", feature = "test-socket"))]
    if test_socket.is_some() {
        xx_sys::test_input::private_clipboard();
    }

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
    let plain = args.paths.is_empty()
        && args.servers.is_empty()
        && args.download.is_none()
        && !args.service;
    app.run(move |cx: &mut App| {
        // Before `init`: the conversion queue opens the session database from there.
        xx_ui::welcome::check(plain, cx);
        if cfg!(all(windows, feature = "test-socket"))
            && (std::env::var_os("XXPLORER_WINDOWS_TEST_FRAMES").is_some()
                || (std::env::var_os("XXPLORER_WINDOWS_TEST_PIPE").is_some()
                    && std::env::var_os("XXPLORER_WINDOWS_TEST_EPHEMERAL").is_some()))
        {
            // The test has its own pipe and leaves the signed-in user's session alone.
            xx_ui::init_companion(cx);
        } else {
            xx_ui::init(cx);
        }
        xx_ui::init_session(cx);
        #[cfg(target_os = "macos")]
        xx_ui::menubar::init(cx);
        // A check runs behind whatever the person at this computer is doing.
        let behind = test_socket.is_some();
        #[cfg(all(target_os = "macos", feature = "test-socket"))]
        if let Some(path) = test_socket {
            xx_ui::test_socket::serve(path, snapshot.clone(), cx);
        }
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
            if cfg!(not(target_os = "macos")) && cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        if !behind {
            cx.activate(true);
        }
        #[cfg(all(windows, feature = "test-socket"))]
        if let Err(error) = windows_frames::start(cx) {
            tracing::warn!("Windows frame probe: {error}");
        }
    });
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::process::{Command, Output};

    #[test]
    fn the_man_page_has_every_option() {
        let page = include_str!("../../../docs/man/xxplorer.1").replace('\\', "");
        let source = include_str!("main.rs").split("mod tests").next().unwrap();
        let options: std::collections::BTreeSet<&str> = source
            .split("Some(")
            .filter_map(|rest| rest.split_once(')'))
            .flat_map(|(pattern, _)| pattern.split('"'))
            .filter(|word| word.starts_with("--") && word.len() > 2)
            .collect();
        assert!(options.len() > 7, "{options:?}");
        for option in options {
            assert!(page.contains(option), "{option} isn't in the man page");
        }
    }

    #[test]
    fn download_arguments_name_links_and_a_folder() {
        let dir = std::env::temp_dir();
        let read = |args: &[&str]| {
            let args: Vec<_> = args.iter().map(Into::into).collect();
            super::download_args(&args, &dir)
        };
        let folder = xx_core::paths::canonicalize(&dir).unwrap();
        let link = "https://example.org/a.iso";
        assert_eq!(read(&["--select", "x"]), Ok(None));
        assert_eq!(
            read(&["--download", link, "--to", "."]),
            Ok(Some((vec![link.into()], Some(folder))))
        );
        assert_eq!(
            read(&["--download", link]),
            Ok(Some((vec![link.into()], None)))
        );
        for bad in [
            &["--download"][..],
            &["--download", "a.iso"],
            &["--download", link, "--to"],
            &["--download", link, "--to", "xxplorer-no-such-folder"],
        ] {
            assert!(read(bad).is_err(), "{bad:?}");
        }
        let refused = read(&["--download", "https://me:secret@example.org/a"]).unwrap_err();
        assert!(!refused.contains("secret"));
    }

    #[cfg(unix)]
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

    // Windows has no variable that moves the log folder.
    #[cfg(unix)]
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
