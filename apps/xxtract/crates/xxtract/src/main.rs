// Bootstrap modeled on xxplorer crates/xxplorer/src/main.rs @ c53afb29f2a7d11389812b5275e2858875dc9576.

use std::{ffi::OsString, path::PathBuf, process::ExitCode};
use tracing_subscriber::EnvFilter;
use xt_ui::DesktopAction;

#[cfg(not(target_os = "macos"))]
mod instance;
#[cfg(target_os = "macos")]
mod mac;

const HELP: &str = "Usage: xxtract [ARCHIVE ...]\n       xxtract --extract-here FILE ... | --extract-to FILE ... | --compress PATH ...";

enum Launch {
    Archives(Vec<PathBuf>),
    Gallery,
    Desktop(DesktopAction, Vec<PathBuf>),
    MimeTypes,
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
        Some("--gallery") if args.next().is_none() => return Ok(Launch::Gallery),
        Some("--gallery") => return Err("--gallery takes no paths"),
        Some("--extract-here") => DesktopAction::ExtractHere,
        Some("--extract-to") => DesktopAction::ExtractTo,
        Some("--compress") => DesktopAction::Compress,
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
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    let launch = match parse(std::env::args_os().skip(1)) {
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
        Ok(launch) => launch,
        Err(error) => {
            eprintln!("{error}\n{HELP}");
            return ExitCode::from(2);
        }
    };
    #[cfg(target_os = "macos")]
    mac::run(launch);
    #[cfg(not(target_os = "macos"))]
    return run(launch);
    #[cfg(target_os = "macos")]
    ExitCode::SUCCESS
}

#[cfg(not(target_os = "macos"))]
fn run(launch: Launch) -> ExitCode {
    let handoffs = if let Launch::Archives(paths) = &launch {
        match instance::claim_or_forward(paths) {
            Ok(instance::LaunchRoute::Forwarded) => return ExitCode::SUCCESS,
            Ok(instance::LaunchRoute::Primary(connection, requests)) => {
                Some((connection, requests))
            }
            Ok(instance::LaunchRoute::NoSessionBus) => None,
            Err(error) => {
                eprintln!("Could not start or contact xxtract: {error}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };
    gpui_platform::application()
        .with_assets(xt_ui::assets::Assets)
        .run(move |cx| {
            xt_ui::init(cx);
            let window = match launch {
                Launch::Gallery => xt_ui::open_window(true, Vec::new(), cx),
                Launch::Archives(paths) => xt_ui::open_window(false, paths, cx),
                Launch::Desktop(mode, paths) => xt_ui::open_desktop_window(mode, paths, cx),
                Launch::Help | Launch::MimeTypes => unreachable!(),
            };
            let window = match window {
                Ok(window) => window,
                Err(error) => {
                    tracing::error!(%error, "could not open xxtract");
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
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn cli_paths_keep_non_utf8_bytes() {
        let bytes = b"-a\xff.zip";
        let Launch::Archives(paths) =
            parse([OsString::from("--"), OsString::from_vec(bytes.to_vec())]).unwrap()
        else {
            panic!("expected archives");
        };
        assert_eq!(paths[0].as_os_str().as_encoded_bytes(), bytes);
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
