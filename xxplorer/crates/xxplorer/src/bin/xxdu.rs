//! xxdu — Disk Usage (plan-ncdu.md §9.2): xxplorer's disk usage view as an app of its own,
//! with its own app id (`dev.xxplorer.DiskUsage`), taskbar entry and single instance.
//!
//!   xxdu [--apparent] [-x | --no-one-file-system] [--exclude GLOB]... [PATH]
//!       Open a window scanning PATH (default: home). A second launch opens its window in the
//!       running instance.
//!   xxdu --import FILE.json
//!       Open a window on an ncdu export (`ncdu -o`), without scanning.
//!   xxdu --export FILE.json [options] [PATH]
//!       Scan PATH headless and write ncdu's JSON format (no window).
//!   xxdu --summary FILE.json
//!       Print an export's totals and largest folders.
//!   xxdu --compare A.json B.json
//!       Compare two exports of the same folder (exit 1 if they differ).

// Opened from the Start menu, it brings no console along.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use xx_du::{ROOT, ScanOptions, SizeMode, Tree};
use xx_sys::dbus::DiskUsageScan;
use xx_ui::assets::Assets;
use xx_ui::diskusage::Overrides;
use xx_ui::diskusage::standalone::{self, Source};

const USAGE: &str = "usage: xxdu [--apparent] [-x|--no-one-file-system] [--exclude GLOB]... [PATH]\n       \
    xxdu --import FILE.json\n       \
    xxdu --export FILE.json [options] [PATH]\n       \
    xxdu --summary FILE.json\n       xxdu --compare A.json B.json";

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

fn human(b: u64) -> String {
    xx_core::format_size(b)
}

fn summary(t: &Tree, mode: SizeMode) {
    println!(
        "{}: {} in {} items{}",
        t.info.root.display(),
        human(t.size(ROOT, mode)),
        t.items(ROOT),
        if t.info.errors > 0 {
            format!(", {} errors", t.info.errors)
        } else {
            String::new()
        }
    );
    for c in t.sorted_children(ROOT, mode).into_iter().take(10) {
        println!(
            "  {:>10}  {}",
            human(t.size(c, mode)),
            String::from_utf8_lossy(t.name(c))
        );
    }
}

fn load(path: &Path) -> Result<Tree, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    xx_du::ncdu::import(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

enum ExportAction {
    Write(PathBuf),
    Open(PathBuf),
    Summarize(PathBuf),
    Compare(PathBuf, PathBuf),
}

/// The folder an argument names. Names Windows reads as devices, streams or other items are
/// refused.
#[cfg(windows)]
fn folder(argument: std::ffi::OsString) -> Result<PathBuf, ExitCode> {
    xx_sys::windows_cli::resolve_open_argument(&argument)
        .map(xx_core::windows_path::ordinary)
        .map_err(|why| {
            eprintln!("xxdu: {}: {why}", argument.to_string_lossy());
            ExitCode::from(2)
        })
}

#[cfg(unix)]
fn folder(argument: std::ffi::OsString) -> Result<PathBuf, ExitCode> {
    Ok(argument.into())
}

fn main() -> ExitCode {
    #[cfg(windows)]
    xx_winapi::console::attach_to_parent();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("XXPLORER_LOG")
                .unwrap_or_else(|_| "warn".into()),
        )
        .init();
    let mut action = None;
    let mut overrides = Overrides::default();
    let mut root = None;
    let mut it = std::env::args_os().skip(1);
    while let Some(a) = it.next() {
        match a.to_str() {
            Some(flag @ ("--export" | "--import" | "--summary" | "--compare")) => {
                if action.is_some() {
                    return usage();
                }
                let Some(path) = it.next().map(PathBuf::from) else {
                    return usage();
                };
                action = Some(match flag {
                    "--export" => ExportAction::Write(path),
                    "--import" => ExportAction::Open(path),
                    "--summary" => ExportAction::Summarize(path),
                    _ => {
                        let Some(other) = it.next().map(PathBuf::from) else {
                            return usage();
                        };
                        ExportAction::Compare(path, other)
                    }
                });
            }
            Some("--apparent") => overrides.apparent = true,
            Some("-x" | "--one-file-system") => overrides.one_filesystem = Some(true),
            Some("--no-one-file-system") => overrides.one_filesystem = Some(false),
            Some("--exclude") => {
                let Some(glob) = it.next().and_then(|arg| arg.into_string().ok()) else {
                    return usage();
                };
                overrides.exclude.push(glob);
            }
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            Some("--") => {
                if root.is_none() {
                    root = it.next();
                }
                if it.next().is_some() {
                    return usage();
                }
                break;
            }
            _ if root.is_some() || a.as_encoded_bytes().starts_with(b"-") => return usage(),
            _ => root = Some(a),
        }
    }
    let mode = if overrides.apparent {
        SizeMode::Apparent
    } else {
        SizeMode::Allocated
    };
    if let Some(ExportAction::Compare(left, right)) = action {
        let (a, b) = match (load(&left), load(&right)) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(e), _) | (_, Err(e)) => {
                eprintln!("xxdu: {e}");
                return ExitCode::FAILURE;
            }
        };
        let diffs = xx_du::ncdu::compare(&a, &b, 50);
        summary(&a, mode);
        summary(&b, mode);
        if diffs.is_empty() {
            println!("same: every folder, size and flag matches");
            return ExitCode::SUCCESS;
        }
        for d in &diffs {
            println!("differs: {d}");
        }
        return ExitCode::FAILURE;
    }
    if let Some(ExportAction::Summarize(path)) = action {
        return match load(&path) {
            Ok(t) => {
                summary(&t, mode);
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("xxdu: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if let Some(ExportAction::Open(path)) = action {
        return match load(&path) {
            Ok(tree) => window(Source::Import(Box::new(tree)), overrides),
            Err(e) => {
                eprintln!("xxdu: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let root = match root.map(folder).transpose() {
        Ok(root) => root,
        Err(code) => return code,
    };
    let Some(ExportAction::Write(out)) = action else {
        let root = root.unwrap_or_else(xx_core::paths::home);
        let root = xx_core::paths::canonicalize(&root).unwrap_or(root);
        return window(Source::Scan(root), overrides);
    };
    let root = root.unwrap_or_else(xx_core::paths::home);
    let opts = ScanOptions {
        one_filesystem: overrides.one_filesystem.unwrap_or(true),
        exclude: overrides.exclude,
        ..ScanOptions::default()
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let mut last = std::time::Instant::now();
    let tree = xx_du::scan_path(&root, &opts, &cancel, |_, p| {
        if last.elapsed().as_secs() >= 2 && !p.done {
            last = std::time::Instant::now();
            eprintln!("xxdu: {} items, {} so far…", p.items, human(p.allocated));
        }
    });
    let file = match std::fs::File::create(&out) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("xxdu: {}: {e}", out.display());
            return ExitCode::FAILURE;
        }
    };
    let mut w = std::io::BufWriter::new(file);
    if let Err(e) = xx_du::ncdu::export(&tree, &mut w).and_then(|()| w.flush()) {
        eprintln!("xxdu: {}: {e}", out.display());
        return ExitCode::FAILURE;
    }
    eprintln!(
        "xxdu: scanned in {:.2} s{}",
        tree.info.duration.as_secs_f64(),
        if tree.info.errors > 0 {
            format!(", {} unreadable", tree.info.errors)
        } else {
            String::new()
        }
    );
    summary(&tree, mode);
    ExitCode::SUCCESS
}

/// Run the app with one window on `source`, or give a scan request to the running instance.
fn window(source: Source, overrides: Overrides) -> ExitCode {
    // It shares xxplorer's settings and Undo (WIN-C03).
    #[cfg(windows)]
    if let Err(refusal) = xx_core::data_format::check(&xx_core::data_format::Folders {
        roaming: xx_core::paths::config_home().join("xxplorer"),
        local: xx_core::paths::state_home().join("xxplorer"),
    }) {
        xx_winapi::message::error("Disk Usage can't start", &refusal.to_string());
        return ExitCode::FAILURE;
    }
    let (tx, rx) = async_channel::unbounded::<DiskUsageScan>();
    let snapshot: xx_sys::dbus::LocationsSnapshot = Arc::new(std::sync::Mutex::new(Vec::new()));
    #[cfg(target_os = "linux")]
    let mut bus = None;
    #[cfg(target_os = "linux")]
    if let Source::Scan(path) = &source
        && std::env::var_os("XXDU_MULTI_INSTANCE").is_none()
    {
        match xx_sys::dbus::disk_usage_instance(path, &overrides, tx, snapshot.clone()) {
            Ok(None) => return ExitCode::SUCCESS,
            Ok(Some(conn)) => bus = Some(conn),
            Err(e) => eprintln!("xxdu: no single instance ({e:#})"),
        }
    }
    // The connection serves requests for the life of the process.
    #[cfg(target_os = "linux")]
    let _bus = bus;
    #[cfg(windows)]
    let mut pipe = None;
    #[cfg(windows)]
    if let Source::Scan(path) = &source
        && std::env::var_os("XXDU_MULTI_INSTANCE").is_none()
    {
        match xx_sys::windows_app::Instance::xxdu()
            .and_then(|xxdu| xxdu.launch_disk_usage(path, &overrides, tx, snapshot.clone()))
        {
            Ok(None) => return ExitCode::SUCCESS,
            Ok(running) => pipe = running,
            Err(e) => eprintln!("xxdu: no single instance ({e})"),
        }
    }
    #[cfg(windows)]
    let _pipe = pipe;
    #[cfg(target_os = "macos")]
    let _tx = tx;
    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx: &mut gpui::App| {
            // The installer's shortcut carries it too: one button on the taskbar (WIN-K01).
            #[cfg(windows)]
            cx.set_app_identity(standalone::APP_ID, "Disk Usage");
            xx_ui::init_companion(cx);
            standalone::serve_locations(snapshot, cx);
            if let Err(e) = standalone::open_window(source, overrides, cx) {
                eprintln!("xxdu: could not open a window: {e:#}");
                cx.quit();
                return;
            }
            cx.spawn(async move |cx| {
                while let Ok(request) = rx.recv().await {
                    cx.update(|cx| {
                        if let Err(e) = standalone::open_window(
                            Source::Scan(request.path),
                            request.overrides,
                            cx,
                        ) {
                            tracing::warn!("opening a Disk Usage window: {e:#}");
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
            cx.activate(true);
        });
    ExitCode::SUCCESS
}
