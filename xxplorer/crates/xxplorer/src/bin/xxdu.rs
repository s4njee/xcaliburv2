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

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use xx_du::{ROOT, ScanOptions, SizeMode, Tree};
use xx_ui::assets::Assets;
use xx_ui::diskusage::Overrides;
use xx_ui::diskusage::standalone::{self, Source};

fn usage() -> ExitCode {
    eprintln!(
        "usage: xxdu [--apparent] [-x|--no-one-file-system] [--exclude GLOB]... [PATH]\n       \
         xxdu --import FILE.json\n       \
         xxdu --export FILE.json [-x|--no-one-file-system] [--exclude GLOB]... [PATH]\n       \
         xxdu --summary FILE.json\n       xxdu --compare A.json B.json"
    );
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

fn load(path: &str) -> Result<Tree, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    xx_du::ncdu::import(&bytes).map_err(|e| format!("{path}: {e}"))
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("XXPLORER_LOG")
                .unwrap_or_else(|_| "warn".into()),
        )
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut export = None;
    let mut import = None;
    let mut print = None;
    let mut overrides = Overrides::default();
    let mut compare = Vec::new();
    let mut opts = ScanOptions::default();
    let mut mode = SizeMode::Allocated;
    let mut root = None;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--export" => export = it.next(),
            "--import" => import = it.next(),
            "--summary" => print = it.next(),
            "--compare" => compare = it.by_ref().take(2).collect(),
            "--apparent" => {
                mode = SizeMode::Apparent;
                overrides.apparent = true;
            }
            "-x" | "--one-file-system" => {
                opts.one_filesystem = true;
                overrides.one_filesystem = Some(true);
            }
            "--no-one-file-system" => {
                opts.one_filesystem = false;
                overrides.one_filesystem = Some(false);
            }
            "--exclude" => {
                let glob = it.next();
                opts.exclude.extend(glob.clone());
                overrides.exclude.extend(glob);
            }
            "-h" | "--help" => return usage(),
            _ if a.starts_with('-') => return usage(),
            _ => root = Some(PathBuf::from(a)),
        }
    }
    if compare.len() == 2 {
        let (a, b) = match (load(&compare[0]), load(&compare[1])) {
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
    if let Some(path) = print {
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
    if let Some(path) = import {
        return match load(&path) {
            Ok(tree) => window(Source::Import(Box::new(tree)), overrides, None),
            Err(e) => {
                eprintln!("xxdu: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let Some(out) = export else {
        let root = root.unwrap_or_else(home_dir);
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        return window(Source::Scan(root.clone()), overrides, Some(root));
    };
    let root = root.unwrap_or_else(home_dir);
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
            eprintln!("xxdu: {out}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut w = std::io::BufWriter::new(file);
    if let Err(e) = xx_du::ncdu::export(&tree, &mut w).and_then(|()| w.flush()) {
        eprintln!("xxdu: {out}: {e}");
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

/// Run the app with one window on `source`. With `single` (a path to scan), a running
/// instance gets the path instead and this launch exits (`dev.xxplorer.DiskUsage`).
fn window(source: Source, overrides: Overrides, single: Option<PathBuf>) -> ExitCode {
    let (tx, rx) = async_channel::unbounded::<PathBuf>();
    let snapshot: xx_sys::dbus::LocationsSnapshot = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut bus = None;
    if let Some(path) = &single
        && std::env::var_os("XXDU_MULTI_INSTANCE").is_none()
    {
        match xx_sys::dbus::disk_usage_instance(path, tx.clone(), snapshot.clone()) {
            Ok(None) => return ExitCode::SUCCESS,
            Ok(Some(conn)) => bus = Some(conn),
            Err(e) => eprintln!("xxdu: no single instance ({e:#})"),
        }
    }
    // The connection serves requests for the life of the process.
    let _bus = bus;
    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx: &mut gpui::App| {
            xx_ui::init(cx);
            standalone::serve_locations(snapshot, cx);
            if let Err(e) = standalone::open_window(source, overrides, cx) {
                eprintln!("xxdu: could not open a window: {e:#}");
                cx.quit();
                return;
            }
            cx.spawn(async move |cx| {
                while let Ok(path) = rx.recv().await {
                    cx.update(|cx| {
                        if let Err(e) =
                            standalone::open_window(Source::Scan(path), Overrides::default(), cx)
                        {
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

fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}
