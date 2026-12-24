//! `xc doctor`: what this build can do on this computer (backlog PKG-5).

use crate::config::{self, FileState};
use crate::stdout;
use crate::theme::{Depth, Role};
use serde::Serialize;
use std::collections::BTreeSet;
use std::io::{IsTerminal, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use xc_core::Result;
use xc_core::capabilities::{self, Build, HelperState};

/// What `--json` prints. It has no paths, which can hold people's names.
#[derive(Serialize)]
struct Report {
    version: &'static str,
    commit: Option<&'static str>,
    system: String,
    features: Vec<Feature>,
    terminal: Terminal,
    configuration: Configuration,
    temporary: Temporary,
}

#[derive(Serialize)]
struct Feature {
    name: &'static str,
    /// What it is for.
    about: &'static str,
    on: bool,
    /// Its version, or why it is off.
    detail: String,
    /// Where its program is.
    #[serde(skip)]
    path: Option<PathBuf>,
}

#[derive(Serialize)]
struct Terminal {
    /// Whether standard output is one.
    interactive: bool,
    columns: Option<u16>,
    rows: Option<u16>,
    colors: &'static str,
    /// The variable that sets the locale, with its value.
    locale: Option<String>,
    unicode: bool,
}

#[derive(Serialize)]
struct Configuration {
    state: FileState,
    warnings: usize,
    #[serde(skip)]
    path: Option<PathBuf>,
}

#[derive(Serialize)]
struct Temporary {
    /// Whether `TMPDIR` chose it.
    chosen: bool,
    writable: bool,
    free: Option<u64>,
    #[serde(skip)]
    path: PathBuf,
}

/// The programs on `PATH` whose names start with `prefix`.
fn programs(prefix: &str) -> BTreeSet<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .filter(|entry| runs(&entry.path()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with(prefix))
        .collect()
}

fn find(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| runs(path))
}

fn runs(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
}

fn features() -> Vec<Feature> {
    let build = Build::current();
    let without = |feature: &str| format!("this xc was built without the feature {feature}");
    let mut features = Vec::new();
    let mut add = |name, about, on, detail: String, path| {
        features.push(Feature {
            name,
            about,
            on,
            detail,
            path,
        });
    };
    let libarchive = capabilities::libarchive_version();
    add(
        "libarchive",
        "ZIP, 7z, RAR and the formats that xc only reads",
        libarchive.is_some(),
        (libarchive.clone()).unwrap_or_else(|| without("libarchive")),
        None,
    );
    let (on, detail, path) = match build.rar {
        _ if !build.rar_create => (false, without("rar-create"), None),
        HelperState::Found(helper) => {
            let version = helper.version.unwrap_or_else(|| "unknown".into());
            (true, format!("RARLAB rar {version}"), helper.path)
        }
        _ => (false, "there is no RARLAB rar on PATH".into(), None),
    };
    add("rar", "creating RAR archives", on, detail, path);
    add(
        "bzip3",
        "tar.bz3 archives and .bz3 files, an experiment",
        build.bzip3,
        if build.bzip3 {
            "built in".into()
        } else {
            without("experimental-bzip3")
        },
        None,
    );
    for (name, about, library) in [
        ("lz4", "reading tar.lz4 archives", Some("liblz4/")),
        ("lzop", "reading tar.lzo archives", Some("liblzo2/")),
        ("lrzip", "reading tar.lrz archives", None),
        ("grzip", "reading tar.grz archives", None),
    ] {
        let inside = (libarchive.as_deref())
            .zip(library)
            .is_some_and(|(version, library)| version.contains(library));
        let path = find(name);
        let (on, detail) = match (&libarchive, inside, &path) {
            (None, ..) => (false, without("libarchive")),
            (_, true, _) => (true, "inside libarchive".into()),
            (_, _, Some(_)) => (true, format!("the program {name}")),
            _ => (false, format!("there is no {name} on PATH")),
        };
        add(name, about, on, detail, path.filter(|_| on && !inside));
    }
    let plugins = programs("age-plugin-");
    let names: Vec<_> = plugins
        .iter()
        .map(|name| crate::listing::safe(name))
        .collect();
    add(
        "hardware keys",
        "keys on a YubiKey, a TPM or another device",
        !names.is_empty(),
        if names.is_empty() {
            "there is no age-plugin-… program on PATH".into()
        } else {
            names.join(", ")
        },
        None,
    );
    let sandbox = xc_core::sandbox::available();
    add(
        "sandbox",
        "keeping extraction away from other files",
        sandbox,
        match (sandbox, cfg!(target_os = "macos")) {
            (true, true) => "the macOS sandbox",
            (true, false) => "Landlock and seccomp",
            (false, true) => "xc runs inside another sandbox",
            (false, false) => "the kernel has no Landlock that fits",
        }
        .into(),
        None,
    );
    add(
        "tape",
        "tape drives, with xct",
        cfg!(feature = "tape"),
        if cfg!(feature = "tape") {
            "built in".into()
        } else {
            without("tape")
        },
        None,
    );
    features
}

fn report() -> Report {
    let tty = std::io::stdout().is_terminal();
    let theme = crate::theme::detect(tty);
    let size = crossterm::terminal::size().ok().filter(|_| tty);
    let settings = config::get();
    let path = std::env::temp_dir();
    Report {
        version: env!("CARGO_PKG_VERSION"),
        // What GitHub's builds know.
        commit: option_env!("GITHUB_SHA"),
        system: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        features: features(),
        terminal: Terminal {
            interactive: tty,
            columns: size.map(|(columns, _)| columns),
            rows: size.map(|(_, rows)| rows),
            colors: match theme.depth {
                Depth::None => "none",
                Depth::Basic => "16",
                Depth::Ansi256 => "256",
                Depth::TrueColor => "true color",
            },
            locale: ["LC_ALL", "LC_CTYPE", "LANG"].into_iter().find_map(|name| {
                let value = std::env::var(name).ok().filter(|value| !value.is_empty())?;
                Some(format!("{name}={value}"))
            }),
            unicode: x_term::theme::utf8_locale(&x_term::color::ProcessEnv),
        },
        configuration: Configuration {
            state: settings.file,
            warnings: settings.warnings.len(),
            path: settings.path.clone(),
        },
        temporary: Temporary {
            chosen: std::env::var_os("TMPDIR").is_some(),
            writable: tempfile::tempfile_in(&path).is_ok(),
            free: rustix::fs::statvfs(&path)
                .ok()
                .map(|stat| stat.f_bavail.saturating_mul(stat.f_frsize)),
            path,
        },
    }
}

pub fn run(json: bool) -> Result<()> {
    let report = report();
    let mut out = stdout::stdout();
    if json {
        serde_json::to_writer_pretty(&mut out, &crate::report::versioned(&report))
            .map_err(std::io::Error::from)?;
        writeln!(out)?;
        return Ok(out.flush()?);
    }
    let theme = crate::theme::detect(std::io::stdout().is_terminal());
    let shown = |path: &Path| crate::listing::safe(&path.to_string_lossy());
    let title = theme.bold(Role::Strong, &format!("xc {}", report.version));
    let commit = report.commit.map(|commit| format!(", commit {commit}"));
    writeln!(
        out,
        "{title} on {}{}",
        report.system,
        commit.unwrap_or_default()
    )?;
    writeln!(out)?;
    let width = |text: fn(&Feature) -> &str| {
        let widths = report.features.iter().map(|feature| text(feature).len());
        widths.max().unwrap_or(0)
    };
    let (names, abouts) = (
        width(|feature| feature.name),
        width(|feature| feature.about),
    );
    for feature in &report.features {
        let (state, role) = if feature.on {
            ("on ", Role::Strong)
        } else {
            ("off", Role::Muted)
        };
        let path = feature.path.as_deref();
        writeln!(
            out,
            "{:<names$}  {}  {}  {}{}",
            feature.name,
            theme.paint(role, state),
            theme.paint(Role::Muted, &format!("{:<abouts$}", feature.about)),
            crate::listing::safe(&feature.detail),
            path.map(|path| format!(" ({})", shown(path)))
                .unwrap_or_default(),
        )?;
    }
    writeln!(out)?;
    let terminal = &report.terminal;
    let size = terminal.columns.zip(terminal.rows);
    let rows = [
        (
            "Terminal",
            match size {
                Some((columns, rows)) => format!("{columns} columns, {rows} rows"),
                None if terminal.interactive => "of unknown size".into(),
                None => "none: the output goes to a file or program".into(),
            },
        ),
        ("Colors", terminal.colors.to_owned()),
        (
            "Characters",
            format!(
                "{} ({})",
                if terminal.unicode { "Unicode" } else { "ASCII" },
                (terminal.locale.as_deref())
                    .map_or("no locale is set".into(), crate::listing::safe)
            ),
        ),
        (
            "Configuration",
            match (&report.configuration.path, report.configuration.state) {
                (_, FileState::Ignored) => "ignored".into(),
                (Some(path), FileState::Read) => shown(path),
                (Some(path), FileState::Missing) => format!("no file at {}", shown(path)),
                (None, _) => "none: HOME is not set".into(),
            },
        ),
        (
            "Temporary files",
            format!(
                "{}, {}{}",
                shown(&report.temporary.path),
                match report.temporary.free {
                    Some(free) => format!("{} free", x_term::fmt::size(free)),
                    None => "free space unknown".into(),
                },
                if report.temporary.writable {
                    ""
                } else {
                    ", but xc cannot write there"
                }
            ),
        ),
    ];
    for (label, value) in rows {
        let label = theme.paint(Role::Muted, &format!("{:<16}", format!("{label}:")));
        writeln!(out, "{label} {value}")?;
    }
    if report.configuration.warnings > 0 {
        writeln!(
            out,
            "The configuration has mistakes, which xc config shows."
        )?;
    }
    Ok(out.flush()?)
}
