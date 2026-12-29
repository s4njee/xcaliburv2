//! xximg — Disk Imager (plan-imager.md §9): xxplorer's Flash view as an app of its own, with its
//! own app id (`dev.xxplorer.DiskImager`) and single instance.
//!
//!   xximg [IMAGE]                   Open a window, with IMAGE chosen. A second launch opens its
//!                                   window in the running instance.
//!   xximg --list-targets [IMAGE]    Print every disk, and why it is or isn't offered. Only reads.
//!
//! There is no way to write without the window: writing always goes through its confirmation.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use xx_ui::assets::Assets;
use xx_ui::imager::standalone;

const USAGE: &str = "usage: xximg [IMAGE]\n       xximg --list-targets [IMAGE]";

#[derive(Debug, Default, PartialEq)]
struct Args {
    list: bool,
    image: Option<PathBuf>,
}

/// `None` when they make no sense.
fn parse(args: impl Iterator<Item = std::ffi::OsString>) -> Option<Args> {
    let mut parsed = Args::default();
    let mut options = true;
    for arg in args {
        match arg.to_str() {
            Some("--") if options => options = false,
            Some("--list-targets") if options && !parsed.list => parsed.list = true,
            _ if options && arg.as_encoded_bytes().starts_with(b"-") => return None,
            _ if parsed.image.is_some() || arg.is_empty() => return None,
            _ => parsed.image = Some(standalone::image_path(Path::new(&arg))),
        }
    }
    Some(parsed)
}

fn main() -> ExitCode {
    // Started by this program itself, as an administrator, to open a drive for it (WIN-I00).
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() == Some(xx_sys::imager::windows::HOLD.as_ref()) {
        let pipe = std::env::args().nth(2).unwrap_or_default();
        let answered = xx_sys::imager::windows::answer(&pipe);
        return ExitCode::from(u8::from(answered.is_err()));
    }
    // Standard output is for --list-targets.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("XXPLORER_LOG")
                .unwrap_or_else(|_| "warn".into()),
        )
        .init();
    if std::env::args_os()
        .skip(1)
        .any(|arg| arg == "-h" || arg == "--help")
    {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let Some(args) = parse(std::env::args_os().skip(1)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if args.list {
        return match list(args.image.as_deref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("xximg: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if !xx_sys::imager::available() {
        eprintln!(
            "xximg: writing images is off on {} until it has been tried on a real desktop.\n\
             XXPLORER_IMAGER=1 turns it on. `xximg --list-targets` works without it.",
            if cfg!(windows) { "Windows" } else { "Linux" }
        );
        return ExitCode::FAILURE;
    }
    window(args.image)
}

fn list(image: Option<&Path>) -> Result<(), String> {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    for line in xx_sys::imager::list_targets(image)? {
        // A closed pipe is no error.
        if writeln!(out, "{line}").is_err() {
            break;
        }
    }
    Ok(())
}

/// Run the app with one window, or give the image to the running instance.
fn window(image: Option<PathBuf>) -> ExitCode {
    let (tx, rx) = async_channel::unbounded::<Option<PathBuf>>();
    let snapshot: xx_sys::dbus::LocationsSnapshot = Arc::default();
    #[cfg(target_os = "linux")]
    let _bus = if std::env::var_os("XXIMG_MULTI_INSTANCE").is_none() {
        // The connection serves requests for the life of the process.
        match xx_sys::dbus::disk_imager_instance(image.as_deref(), tx, snapshot.clone()) {
            Ok(None) => return ExitCode::SUCCESS,
            Ok(connection) => connection,
            Err(e) => {
                eprintln!("xximg: no single instance ({e:#})");
                None
            }
        }
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    let _tx = tx;
    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx: &mut gpui::App| {
            xx_ui::init_companion(cx);
            #[cfg(all(target_os = "macos", feature = "test-socket"))]
            let behind = xx_ui::test_socket::wanted()
                .map(|path| xx_ui::test_socket::serve(path, snapshot.clone(), cx))
                .is_some();
            #[cfg(not(all(target_os = "macos", feature = "test-socket")))]
            let behind = false;
            xx_ui::diskusage::standalone::serve_locations(snapshot, cx);
            if let Err(e) = standalone::open_window(image, cx) {
                eprintln!("xximg: could not open a window: {e:#}");
                cx.quit();
                return;
            }
            cx.spawn(async move |cx| {
                while let Ok(image) = rx.recv().await {
                    cx.update(|cx| {
                        if let Err(e) = standalone::open_window(image, cx) {
                            tracing::warn!("opening a Disk Imager window: {e:#}");
                        }
                    });
                }
            })
            .detach();
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            if !behind {
                cx.activate(true);
            }
        });
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments() {
        let parse = |args: &[&str]| parse(args.iter().map(Into::into));
        assert_eq!(parse(&[]), Some(Args::default()));
        let image = |list| {
            Some(Args {
                list,
                image: Some(std::path::absolute("/tmp/a.iso").unwrap()),
            })
        };
        assert_eq!(parse(&["/tmp/a.iso"]), image(false));
        assert_eq!(parse(&["--list-targets", "/tmp/a.iso"]), image(true));
        let dashed = parse(&["--", "-a.iso"]).unwrap().image.unwrap();
        assert!(dashed.is_absolute() && dashed.ends_with("-a.iso"));
        // Nothing that looks like a way to write without asking.
        for wrong in [&["--write"][..], &["a.iso", "/dev/disk4"], &["-y"], &[""]] {
            assert_eq!(parse(wrong), None, "{wrong:?}");
        }
    }
}
