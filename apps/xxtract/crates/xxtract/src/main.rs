// Bootstrap modeled on xxplorer crates/xxplorer/src/main.rs @ c53afb29f2a7d11389812b5275e2858875dc9576.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::{ffi::OsString, path::PathBuf, process::ExitCode};
use tracing_subscriber::EnvFilter;
use xt_ui::DesktopAction;

#[cfg(target_os = "linux")]
mod instance;
#[cfg(windows)]
#[path = "instance_windows.rs"]
mod instance;
#[cfg(target_os = "macos")]
mod mac;

#[cfg(any(target_os = "linux", windows))]
struct Open {
    paths: Vec<PathBuf>,
    activation: Option<String>,
}

const HELP: &str = "Usage: xxtract [ARCHIVE ...]\n       xxtract --extract-here FILE ... | --extract-to-folder FILE ... | --extract-to FILE ...\n       xxtract --compress PATH ... | --test FILE ...";

enum Launch {
    Archives(Vec<PathBuf>),
    Gallery,
    Desktop(DesktopAction, Vec<PathBuf>),
    MimeTypes,
    #[cfg(windows)]
    ExplorerTypes,
    Help,
}

fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Launch, &'static str> {
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Ok(Launch::Archives(Vec::new()));
    };
    let mode = match first.to_str() {
        Some("--help" | "-h") => return Ok(Launch::Help),
        Some("--archive-mime-types") if args.next().is_none() => return Ok(Launch::MimeTypes),
        Some("--archive-mime-types") => return Err("--archive-mime-types takes no paths"),
        #[cfg(windows)]
        Some("--explorer-types") if args.next().is_none() => return Ok(Launch::ExplorerTypes),
        #[cfg(windows)]
        Some("--explorer-types") => return Err("--explorer-types takes no paths"),
        Some("--gallery") if args.next().is_none() => return Ok(Launch::Gallery),
        Some("--gallery") => return Err("--gallery takes no paths"),
        Some("--extract-here") => DesktopAction::ExtractHere,
        Some("--extract-to-folder") => DesktopAction::ExtractToFolder,
        Some("--extract-to") => DesktopAction::ExtractTo,
        Some("--compress") => DesktopAction::Compress,
        Some("--test") => DesktopAction::Test,
        Some("--") => return Ok(Launch::Archives(args.map(PathBuf::from).collect())),
        _ if first.as_encoded_bytes().starts_with(b"-") => {
            return Err("Unknown option (use -- before a path beginning with '-')");
        }
        _ => {
            return Ok(Launch::Archives(
                std::iter::once(first)
                    .chain(args)
                    .map(PathBuf::from)
                    .collect(),
            ));
        }
    };
    let mut args = args.peekable();
    if args.peek().is_some_and(|arg| arg == "--") {
        args.next();
    }
    let paths: Vec<_> = args.map(PathBuf::from).collect();
    if paths.is_empty() {
        return Err("This command requires at least one path");
    }
    Ok(Launch::Desktop(mode, paths))
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(windows)]
    let is_explorer = args.first().is_some_and(|arg| arg == "--explorer");
    #[cfg(windows)]
    if !is_explorer {
        xx_winapi::console::attach_to_parent();
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    #[cfg(windows)]
    let launch = if is_explorer {
        match instance::explorer_launch(&args[1..], std::io::stdin().lock()) {
            Ok(launch) => Ok(launch),
            Err(error) => {
                start_error(&format!("Could not read the Explorer selection: {error}"));
                return ExitCode::FAILURE;
            }
        }
    } else {
        parse(args)
    };
    #[cfg(not(windows))]
    let launch = parse(args);
    let launch = match launch {
        Ok(Launch::Help) => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Ok(Launch::MimeTypes) => {
            match xt_core::caps::Caps::load(None) {
                Ok(caps) => println!("{};", caps.archive_mime_types().join(";")),
                Err(error) => {
                    eprintln!("{error}");
                    return ExitCode::FAILURE;
                }
            }
            return ExitCode::SUCCESS;
        }
        #[cfg(windows)]
        Ok(Launch::ExplorerTypes) => {
            println!("{}", xt_core::caps::archive_extensions().join(";"));
            return ExitCode::SUCCESS;
        }
        Ok(launch) => launch,
        Err(error) => {
            eprintln!("{error}\n{HELP}");
            return ExitCode::from(2);
        }
    };
    #[cfg(target_os = "macos")]
    mac::run(launch);
    #[cfg(any(target_os = "linux", windows))]
    return run(launch);
    #[cfg(target_os = "macos")]
    ExitCode::SUCCESS
}

#[cfg(any(target_os = "linux", windows))]
fn start_error(error: &str) {
    eprintln!("{error}");
    #[cfg(windows)]
    xx_winapi::message::error("xxtract can't start", error);
}

#[cfg(any(target_os = "linux", windows))]
fn run(launch: Launch) -> ExitCode {
    #[cfg(windows)]
    let launch = match instance::resolve_launch(launch) {
        Ok(launch) => launch,
        Err(error) => {
            start_error(&format!("Could not open the requested paths: {error}"));
            return ExitCode::FAILURE;
        }
    };
    let handoffs = if let Launch::Archives(paths) = &launch {
        match instance::claim_or_forward(paths) {
            Ok(instance::LaunchRoute::Forwarded) => return ExitCode::SUCCESS,
            Ok(instance::LaunchRoute::Primary(connection, requests)) => {
                Some((connection, requests))
            }
            #[cfg(target_os = "linux")]
            Ok(instance::LaunchRoute::NoSessionBus) => None,
            Err(error) => {
                start_error(&format!("Could not start or contact xxtract: {error}"));
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };
    let status = std::rc::Rc::new(std::cell::Cell::new(ExitCode::SUCCESS));
    let exit = status.clone();
    gpui_platform::application()
        .with_assets(xt_ui::assets::Assets)
        .run(move |cx| {
            xt_ui::init(cx);
            let window = match launch {
                Launch::Gallery => xt_ui::open_window(true, Vec::new(), cx),
                Launch::Archives(paths) => xt_ui::open_window(false, paths, cx),
                Launch::Desktop(mode, paths) => xt_ui::open_desktop_window(mode, paths, cx),
                Launch::Help | Launch::MimeTypes => unreachable!(),
                #[cfg(windows)]
                Launch::ExplorerTypes => unreachable!(),
            };
            let window = match window {
                Ok(window) => window,
                Err(error) => {
                    exit.set(ExitCode::FAILURE);
                    start_error(&format!("Could not open xxtract: {error}"));
                    cx.quit();
                    return;
                }
            };
            if let Some((connection, requests)) = handoffs {
                cx.spawn(async move |cx| {
                    let _keep_service_alive = connection;
                    while let Ok(request) = requests.recv().await {
                        if window
                            .update(cx, |root, window, cx| {
                                root.handoff(
                                    request.paths,
                                    request.activation.as_deref(),
                                    window,
                                    cx,
                                );
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
    status.get()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(unix)]
    fn cli_paths_keep_non_utf8_bytes() {
        use std::os::unix::ffi::OsStringExt;

        let bytes = b"-a\xff.zip";
        let Launch::Archives(paths) =
            parse([OsString::from("--"), OsString::from_vec(bytes.to_vec())]).unwrap()
        else {
            panic!("expected archives");
        };
        assert_eq!(paths[0].as_os_str().as_encoded_bytes(), bytes);
    }

    #[test]
    #[cfg(windows)]
    fn cli_paths_keep_unpaired_surrogates() {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};

        let units = [45, 97, 0xd800, 46, 122, 105, 112];
        let Launch::Archives(paths) = parse(["--".into(), OsString::from_wide(&units)]).unwrap()
        else {
            panic!("expected archives");
        };
        assert!(paths[0].as_os_str().encode_wide().eq(units));
    }

    #[test]
    fn desktop_flows_require_paths() {
        assert!(parse([OsString::from("--extract-here")]).is_err());
        assert!(matches!(
            parse(["--compress".into(), "entry".into()]),
            Ok(Launch::Desktop(DesktopAction::Compress, _))
        ));
    }
}
