//! Defaults from the configuration file, `XC_*` variables and the variables
//! other tools already read (CFG-1, CFG-2).
//!
//! Each setting comes from the first of: a command-line flag, its `XC_*`
//! variable, the configuration file, another tool's variable (such as
//! `ZSTD_CLEVEL`), and xc's built-in default. `xc config` shows the result
//! and where each value came from.

use crate::diagnostics::Diagnostic;
use crate::progress::Mode;
use crate::theme::ColorChoice;
use clap::ValueEnum;
use serde::Serialize;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use xc_core::archive::Format as ArchiveFormat;
use xc_core::capabilities::{Build, Preset};
use xc_core::codec::Filter;
use xc_core::{Error, ErrorKind};

/// How a setting's value is checked.
#[derive(Clone, Copy)]
enum Check {
    /// One of these words.
    Choice(&'static [&'static str]),
    Bool,
    /// A compression level for this archive format.
    Level(ArchiveFormat),
    /// A thread count; 0 or "auto" means one per processor.
    Threads,
    /// A size such as 512M, or "auto".
    Size,
    /// An archive format name, as `--format` takes it.
    Format,
    /// A codec name, as `xc compress --format` takes it.
    Codec,
    /// Names of keys and recipients, or public keys, separated by commas.
    Names,
    /// Any text.
    Text,
    /// A limit against archive bombs: a whole number, 0 for none.
    Limit,
    /// The size limit against archive bombs: a size, "free" for the destination's free space, or
    /// 0 for none.
    LimitSize,
}

struct Key {
    name: &'static str,
    env: &'static str,
    /// The flag that overrides it, for people.
    flag: &'static str,
    /// The built-in default, for people.
    default: &'static str,
    check: Check,
    about: &'static str,
}

const ON_CONFLICT: &[&str] = &["ask", "overwrite", "skip", "keep-newer", "rename", "backup"];

const fn level(
    name: &'static str,
    env: &'static str,
    format: ArchiveFormat,
    default: &'static str,
) -> Key {
    Key {
        name,
        env,
        flag: "--level",
        default,
        check: Check::Level(format),
        about: "compression level",
    }
}

const KEYS: &[Key] = &[
    Key {
        name: "color",
        env: "XC_COLOR",
        flag: "--color",
        default: "auto",
        check: Check::Choice(&["auto", "always", "never"]),
        about: "colour on the terminal",
    },
    Key {
        name: "progress",
        env: "XC_PROGRESS",
        flag: "--progress",
        default: "auto",
        check: Check::Choice(&["auto", "always", "plain", "never", "json"]),
        about: "progress on stderr",
    },
    Key {
        name: "pager",
        env: "XC_PAGER",
        flag: "--no-pager",
        default: "bat, then less -FRX",
        check: Check::Text,
        about: "program that pages long output; empty for none",
    },
    Key {
        name: "threads",
        env: "XC_THREADS",
        flag: "--threads",
        default: "auto",
        check: Check::Threads,
        about: "compression threads at most",
    },
    Key {
        name: "memory-limit",
        env: "XC_MEMORY_LIMIT",
        flag: "--memory-limit",
        default: "auto",
        check: Check::Size,
        about: "memory for compression, across threads",
    },
    Key {
        name: "create.format",
        env: "XC_CREATE_FORMAT",
        flag: "--format",
        default: "from the archive name",
        check: Check::Format,
        about: "format when the archive name has no known suffix",
    },
    Key {
        name: "create.verify",
        env: "XC_CREATE_VERIFY",
        flag: "--verify, --no-verify",
        default: "false",
        check: Check::Bool,
        about: "read back every member before publishing",
    },
    Key {
        name: "create.manifest",
        env: "XC_CREATE_MANIFEST",
        flag: "--manifest, --no-manifest",
        default: "false",
        check: Check::Bool,
        about: "write an archive and member manifest for named output",
    },
    Key {
        name: "compress.format",
        env: "XC_COMPRESS_FORMAT",
        flag: "--format",
        default: "zstd",
        check: Check::Codec,
        about: "codec when the output name has no known suffix",
    },
    Key {
        name: "encrypt.recipients",
        env: "XC_ENCRYPT_RECIPIENTS",
        flag: "-r, -R",
        default: "none, so a passphrase",
        check: Check::Names,
        about: "list of keys to encrypt a .age archive to",
    },
    Key {
        name: "encrypt.require-pq",
        env: "XC_ENCRYPT_REQUIRE_PQ",
        flag: "none",
        default: "false",
        check: Check::Bool,
        about: "refuse X25519 recipients, which a quantum computer could break",
    },
    Key {
        name: "encrypt.pad",
        env: "XC_ENCRYPT_PAD",
        flag: "--pad, --no-pad",
        default: "true",
        check: Check::Bool,
        about: "pad .age archives to one of a few sizes",
    },
    Key {
        name: "encrypt.zip-note",
        env: "XC_ENCRYPT_ZIP_NOTE",
        flag: "--quiet",
        default: "true",
        check: Check::Bool,
        about: "say that an encrypted ZIP leaves names, sizes and dates readable",
    },
    Key {
        name: "extract.on-conflict",
        env: "XC_EXTRACT_ON_CONFLICT",
        flag: "--on-conflict",
        default: "ask",
        check: Check::Choice(ON_CONFLICT),
        about: "what to do when a file already exists",
    },
    Key {
        name: "extract.max-ratio",
        env: "XC_EXTRACT_MAX_RATIO",
        flag: "--max-ratio",
        default: "1000",
        check: Check::Limit,
        about: "most times the archive's size the files may be, past 1 GiB; 0 for no limit",
    },
    Key {
        name: "extract.max-entries",
        env: "XC_EXTRACT_MAX_ENTRIES",
        flag: "--max-entries",
        default: "1000000",
        check: Check::Limit,
        about: "most members to extract; 0 for no limit",
    },
    Key {
        name: "extract.max-depth",
        env: "XC_EXTRACT_MAX_DEPTH",
        flag: "--max-depth",
        default: "256",
        check: Check::Limit,
        about: "most levels deep a member may be; 0 for no limit",
    },
    Key {
        name: "extract.max-size",
        env: "XC_EXTRACT_MAX_SIZE",
        flag: "--max-size",
        default: "free",
        check: Check::LimitSize,
        about: "most the files may hold, or free for the destination's free space; 0 for no limit",
    },
    level(
        "level.gzip",
        "XC_LEVEL_GZIP",
        ArchiveFormat::Tar(Filter::Gzip),
        "6",
    ),
    level(
        "level.bzip2",
        "XC_LEVEL_BZIP2",
        ArchiveFormat::Tar(Filter::Bzip2),
        "6",
    ),
    level(
        "level.bzip3",
        "XC_LEVEL_BZIP3",
        ArchiveFormat::Tar(Filter::Bzip3),
        "16",
    ),
    level(
        "level.xz",
        "XC_LEVEL_XZ",
        ArchiveFormat::Tar(Filter::Xz),
        "6",
    ),
    level(
        "level.zstd",
        "XC_LEVEL_ZSTD",
        ArchiveFormat::Tar(Filter::Zstd),
        "3",
    ),
    level("level.zip", "XC_LEVEL_ZIP", ArchiveFormat::Zip, "6"),
    level("level.7z", "XC_LEVEL_7Z", ArchiveFormat::SevenZip, "6"),
    level("level.rar", "XC_LEVEL_RAR", ArchiveFormat::Rar, "3"),
];

/// Other names a key is written under in the file.
const ALIASES: &[(&str, &str)] = &[
    ("colour", "color"),
    ("memory_limit", "memory-limit"),
    ("encrypt.require_pq", "encrypt.require-pq"),
    ("encrypt.zip_note", "encrypt.zip-note"),
    ("extract.on_conflict", "extract.on-conflict"),
    ("level.gz", "level.gzip"),
    ("level.bz2", "level.bzip2"),
    ("level.bz3", "level.bzip3"),
    ("level.zst", "level.zstd"),
];

fn key(name: &str) -> Option<usize> {
    let name = ALIASES
        .iter()
        .find(|(alias, _)| *alias == name)
        .map_or(name, |(_, key)| key);
    KEYS.iter().position(|key| key.name == name)
}

/// Where a value came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Default,
    /// Another tool's variable, such as `ZSTD_CLEVEL`.
    Tool(&'static str),
    File {
        path: PathBuf,
        line: usize,
    },
    Env(String),
    Flag(&'static str),
}

impl std::fmt::Display for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Default => f.write_str("default"),
            Self::Tool(name) | Self::Flag(name) => f.write_str(name),
            Self::Env(name) => f.write_str(name),
            Self::File { path, line } => write!(f, "{}:{line}", tilde(path)),
        }
    }
}

/// Whether the configuration file was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileState {
    Read,
    Missing,
    /// `--no-config` or `XC_NO_CONFIG`.
    Ignored,
}

#[derive(Clone)]
struct Value {
    text: String,
    origin: Origin,
}

pub struct Settings {
    pub path: Option<PathBuf>,
    pub file: FileState,
    values: Vec<Option<Value>>,
    pub warnings: Vec<String>,
    /// The option that chose the levels, such as `--fast`.
    preset: Option<&'static str>,
}

static SETTINGS: OnceLock<Settings> = OnceLock::new();

/// The settings [`install`] installed, or none at all.
pub fn get() -> &'static Settings {
    SETTINGS.get_or_init(Settings::empty)
}

/// Make `settings` the ones [`get`] returns.
pub fn install(settings: Settings) {
    let _ = SETTINGS.set(settings);
}

/// Where the configuration file lives: `XCAL_XC_CONFIG` or `XC_CONFIG`, else the suite's
/// `~/.config/xcalibur/xc.toml` (plan.md §5.4), under `$XDG_CONFIG_HOME` when that is set. Until
/// that file exists, an earlier `~/.config/xc/config.toml` is read instead; nothing is moved.
pub fn path(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some((_, path)) = var(env, "XC_CONFIG") {
        return Some(PathBuf::from(path));
    }
    let home = x_config::config_home_in(&|name| env(name).map(Into::into))?;
    Some(x_config::prefer_existing(&[
        home.join(x_config::SUITE).join("xc.toml"),
        home.join("xc").join("config.toml"),
    ]))
}

/// The variable for xc's setting `name` (`XC_LEVEL_XZ`): the suite's `XCAL_XC_LEVEL_XZ` (plan.md
/// §5.4), else `name` itself. Returns the name it was read from, and the value.
fn var(env: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<(String, String)> {
    let suite = format!("XCAL_{name}");
    [suite.as_str(), name]
        .into_iter()
        .find_map(|n| env(n).map(|value| (n.to_owned(), value)))
}

fn tilde(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty())
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

fn env_flag(value: Option<String>) -> bool {
    value.is_some_and(|s| s != "0" && !s.eq_ignore_ascii_case("false"))
}

impl Settings {
    /// No file, no variables: xc's defaults.
    pub fn empty() -> Self {
        Self {
            path: None,
            file: FileState::Ignored,
            values: vec![None; KEYS.len()],
            warnings: Vec::new(),
            preset: None,
        }
    }

    /// Read the process's environment and configuration file.
    pub fn load(no_config: bool) -> Result<Self, Diagnostic> {
        let env = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        Self::load_with(no_config, &env)
    }

    /// [`load`](Self::load) with `env` for the environment.
    pub fn load_with(
        no_config: bool,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, Diagnostic> {
        let mut settings = Self::empty();
        settings.read_tools(env);
        settings.path = path(env);
        settings.file = if no_config || env_flag(var(env, "XC_NO_CONFIG").map(|v| v.1)) {
            FileState::Ignored
        } else {
            match &settings.path {
                None => FileState::Missing,
                Some(path) => match std::fs::read_to_string(path) {
                    Ok(text) => {
                        let path = path.clone();
                        settings.read_file(&path, &text)?;
                        FileState::Read
                    }
                    Err(error)
                        if error.kind() == std::io::ErrorKind::NotFound
                            && var(env, "XC_CONFIG").is_none() =>
                    {
                        FileState::Missing
                    }
                    Err(error) => {
                        return Err(Diagnostic::with_hint(
                            Error::new(
                                ErrorKind::InvalidRequest,
                                format!(
                                    "cannot read the configuration file {}: {error}",
                                    tilde(path)
                                ),
                            ),
                            "Fix the path in XC_CONFIG, or run with --no-config.",
                        ));
                    }
                },
            }
        };
        for (index, key) in KEYS.iter().enumerate() {
            if let Some((name, text)) = var(env, key.env) {
                let text = check(key, &text).map_err(|reason| {
                    invalid(
                        format!("{name} is not a valid {}: {reason}", key.about),
                        None,
                    )
                })?;
                settings.values[index] = Some(Value {
                    text,
                    origin: Origin::Env(name),
                });
            }
        }
        Ok(settings)
    }

    /// Variables that other tools read, which xc reads too, below the file.
    fn read_tools(&mut self, env: &dyn Fn(&str) -> Option<String>) {
        let mut tool = |name: &'static str, key_name: &str, text: Option<String>| {
            let index = key(key_name).expect("known key");
            match text.map(|text| check(&KEYS[index], &text)) {
                Some(Ok(text)) => {
                    self.values[index] = Some(Value {
                        text,
                        origin: Origin::Tool(name),
                    });
                }
                Some(Err(reason)) => self.warnings.push(format!("ignoring {name}: {reason}")),
                None => {}
            }
        };
        tool("ZSTD_CLEVEL", "level.zstd", env("ZSTD_CLEVEL"));
        tool("ZSTD_NBTHREADS", "threads", env("ZSTD_NBTHREADS"));
        // xz reads XZ_DEFAULTS, then XZ_OPT, so XZ_OPT wins.
        for name in ["XZ_DEFAULTS", "XZ_OPT"] {
            if let Some(level) = env(name).and_then(|value| xz_level(&value)) {
                tool(name, "level.xz", Some(level.to_string()));
            }
        }
        tool("PAGER", "pager", env("PAGER"));
    }

    fn read_file(&mut self, path: &Path, text: &str) -> Result<(), Diagnostic> {
        let table = toml::de::DeTable::parse(text).map_err(|error| {
            let line = error.span().map_or(1, |span| line_of(text, span.start));
            invalid(
                format!(
                    "{}:{line}: {}",
                    tilde(path),
                    error.message().trim_end_matches('\n')
                ),
                Some(path),
            )
        })?;
        let mut flat = Vec::new();
        flatten("", table.get_ref(), &mut flat);
        for (name, at, value) in flat {
            let line = line_of(text, at);
            let place = format!("{}:{line}", tilde(path));
            let Some(index) = key(&name) else {
                let known = KEYS.iter().map(|key| key.name);
                let near = known
                    .map(|known| (strsim::jaro_winkler(known, &name), known))
                    .filter(|(score, _)| *score > 0.8)
                    .max_by(|a, b| a.0.total_cmp(&b.0));
                self.warnings.push(match near {
                    Some((_, known)) => {
                        format!("{place}: unknown setting {name}; did you mean {known}?")
                    }
                    None => format!("{place}: unknown setting {name}; see xc config --example"),
                });
                continue;
            };
            let key = &KEYS[index];
            let value =
                value.map_err(|reason| invalid(format!("{place}: {name} {reason}"), Some(path)))?;
            let value = check(key, &value).map_err(|reason| {
                invalid(
                    format!("{place}: {name} is not a valid {}: {reason}", key.about),
                    Some(path),
                )
            })?;
            self.values[index] = Some(Value {
                text: value,
                origin: Origin::File {
                    path: path.to_owned(),
                    line,
                },
            });
        }
        Ok(())
    }

    /// Record that a flag set `name`, for `xc config`.
    pub fn set_flag(&mut self, name: &str, flag: &'static str, text: String) {
        let index = key(name).expect("known key");
        self.values[index] = Some(Value {
            text,
            origin: Origin::Flag(flag),
        });
    }

    /// Use the preset's level for every format.
    pub fn set_preset(&mut self, preset: Preset, flag: &'static str) {
        self.preset = Some(flag);
        for key in KEYS {
            if let Check::Level(format) = key.check
                && let Some(level) = preset.level(format)
            {
                self.set_flag(key.name, flag, level.to_string());
            }
        }
    }

    fn text(&self, name: &str) -> Option<&str> {
        self.values[key(name).expect("known key")]
            .as_ref()
            .map(|value| value.text.as_str())
    }

    pub fn color(&self) -> Option<ColorChoice> {
        self.text("color")
            .and_then(|text| ColorChoice::from_str(text, true).ok())
    }

    pub fn progress(&self) -> Option<Mode> {
        self.text("progress")
            .and_then(|text| Mode::from_str(text, true).ok())
    }

    /// The pager command; `Some("")` turns paging off.
    pub fn pager(&self) -> Option<&str> {
        self.text("pager")
    }

    pub fn threads(&self) -> Option<usize> {
        self.text("threads")
            .and_then(|text| text.parse().ok())
            .filter(|&n| n > 0)
    }

    pub fn memory_limit(&self) -> Option<u64> {
        self.text("memory-limit")
            .and_then(xc_core::resources::parse_size)
    }

    pub fn create_format(&self) -> Option<ArchiveFormat> {
        self.text("create.format")
            .and_then(|text| crate::Format::from_str(text, true).ok())
            .map(ArchiveFormat::from)
    }

    pub fn create_verify(&self) -> bool {
        self.text("create.verify") == Some("true")
    }

    pub fn create_manifest(&self) -> bool {
        self.text("create.manifest") == Some("true")
    }

    /// The default recipients of a `.age` archive.
    pub fn encrypt_recipients(&self) -> impl Iterator<Item = &str> {
        self.text("encrypt.recipients")
            .unwrap_or_default()
            .split(',')
            .filter(|name| !name.is_empty())
    }

    pub fn encrypt_require_pq(&self) -> bool {
        self.text("encrypt.require-pq") == Some("true")
    }

    pub fn encrypt_pad(&self) -> bool {
        self.text("encrypt.pad") != Some("false")
    }

    pub fn encrypt_zip_note(&self) -> bool {
        self.text("encrypt.zip-note") != Some("false")
    }

    pub fn compress_format(&self) -> Option<Filter> {
        self.text("compress.format")
            .and_then(|text| crate::RawFormat::from_str(text, true).ok())
            .map(Filter::from)
    }

    /// The conflict policy word: ask, overwrite, skip, keep-newer, rename
    /// or backup.
    pub fn on_conflict(&self) -> Option<&str> {
        self.text("extract.on-conflict")
    }

    /// A limit against archive bombs, `extract.max-ratio`, `-entries` or `-depth`: Some(0) turns
    /// it off.
    pub fn extract_limit(&self, name: &str) -> Option<u64> {
        self.text(name).and_then(|text| text.parse().ok())
    }

    /// `extract.max-size`: None for the destination's free space, Some(0) for no limit.
    pub fn extract_max_size(&self) -> Option<u64> {
        self.text("extract.max-size")
            .filter(|text| *text != "free")
            .and_then(xc_core::resources::parse_size)
    }

    /// The configured level for `format`, if any.
    pub fn level(&self, format: ArchiveFormat) -> Option<u32> {
        let index = KEYS
            .iter()
            .position(|key| matches!(key.check, Check::Level(of) if of == format))?;
        self.values[index]
            .as_ref()
            .and_then(|value| value.text.parse().ok())
    }

    /// [`Settings::level`] for an archive to be created. A preset needs a format that compresses.
    pub fn archive_level(&self, format: ArchiveFormat) -> xc_core::Result<Option<u32>> {
        let level = self.level(format);
        match self.preset {
            Some(flag) if level.is_none() => Err(xc_core::Error::invalid_request(format!(
                "{flag} needs a format that compresses, and {} doesn't; use .tar.zst, for example",
                format.name()
            ))),
            _ => Ok(level),
        }
    }

    /// The configured level for a raw `filter` stream.
    pub fn stream_level(&self, filter: Filter) -> Option<u32> {
        self.level(ArchiveFormat::Tar(filter))
    }

    /// Every setting, its value and where it came from.
    pub fn rows(&self) -> Vec<Row> {
        KEYS.iter()
            .zip(&self.values)
            .map(|(key, value)| Row {
                name: key.name,
                value: value.as_ref().map(|value| value.text.clone()),
                default: key.default,
                origin: value.as_ref().map_or(Origin::Default, |v| v.origin.clone()),
                env: key.env,
                flag: key.flag,
                about: key.about,
            })
            .collect()
    }
}

pub struct Row {
    pub name: &'static str,
    pub value: Option<String>,
    pub default: &'static str,
    pub origin: Origin,
    pub env: &'static str,
    pub flag: &'static str,
    pub about: &'static str,
}

fn invalid(message: String, file: Option<&Path>) -> Diagnostic {
    let hint = match file {
        Some(path) => format!(
            "Fix {}, or run with --no-config. xc config --example shows every setting.",
            tilde(path)
        ),
        None => "Unset the variable or give it a valid value. See xc config --example.".to_owned(),
    };
    Diagnostic::with_hint(Error::new(ErrorKind::InvalidRequest, message), hint)
}

fn line_of(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count() + 1
}

/// Settings as dotted names, with the byte offset of each key and its
/// value as text.
fn flatten(
    prefix: &str,
    table: &toml::de::DeTable<'_>,
    out: &mut Vec<(String, usize, Result<String, &'static str>)>,
) {
    use toml::de::DeValue;
    for (name, value) in table {
        let full = if prefix.is_empty() {
            name.get_ref().to_string()
        } else {
            format!("{prefix}.{}", name.get_ref())
        };
        let at = name.span().start;
        let text = match value.get_ref() {
            DeValue::Table(inner) if key(&full).is_none() => {
                flatten(&full, inner, out);
                continue;
            }
            DeValue::String(text) => Ok(text.to_string()),
            DeValue::Integer(number) => i64::from_str_radix(number.as_str(), number.radix())
                .map(|n| n.to_string())
                .map_err(|_| "is too large"),
            DeValue::Boolean(flag) => Ok(flag.to_string()),
            DeValue::Float(number) => Ok(number.as_str().to_owned()),
            DeValue::Array(items)
                if key(&full).is_some_and(|key| matches!(KEYS[key].check, Check::Names)) =>
            {
                items
                    .iter()
                    .map(|item| match item.get_ref() {
                        // A comma would make one name two.
                        DeValue::String(text) if !text.contains(',') => Ok(text.to_string()),
                        _ => Err("must be a list of names"),
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map(|names| names.join(","))
            }
            _ => Err("must be a string, number or boolean"),
        };
        out.push((full, at, text));
    }
}

/// The preset in an `XZ_OPT`-style value such as "-9e -T0": the last of
/// `-0` to `-9`, alone or with `e`.
fn xz_level(value: &str) -> Option<u32> {
    value
        .split_whitespace()
        .filter_map(|word| {
            let digits = word.strip_prefix('-')?.trim_end_matches('e');
            (digits.len() == 1).then(|| digits.parse().ok()).flatten()
        })
        .next_back()
}

/// `text` in its canonical form, or why it is not valid for `key`.
fn check(key: &Key, text: &str) -> Result<String, String> {
    let text = text.trim();
    match key.check {
        Check::Choice(words) => words
            .iter()
            .find(|word| word.eq_ignore_ascii_case(text))
            .map(|word| (*word).to_owned())
            .ok_or_else(|| format!("use one of {}", words.join(", "))),
        Check::Bool => match text.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Ok("true".into()),
            "false" | "no" | "off" | "0" => Ok("false".into()),
            _ => Err("use true or false".into()),
        },
        Check::Level(format) => {
            let levels = format
                .support_with(&Build::compiled())
                .levels
                .expect("formats with level keys take levels");
            text.parse::<u32>()
                .ok()
                .filter(|&level| levels.contains(level))
                .map(|level| level.to_string())
                .ok_or_else(|| format!("use a number from {} to {}", levels.min, levels.max))
        }
        Check::Threads => {
            if text.eq_ignore_ascii_case("auto") || text == "0" {
                return Ok("auto".into());
            }
            text.parse::<usize>()
                .ok()
                .filter(|&n| (1..=1024).contains(&n))
                .map(|n| n.to_string())
                .ok_or_else(|| "use a number from 1 to 1024, or auto".into())
        }
        Check::Names => {
            let names: Vec<&str> = text.split(',').map(str::trim).collect();
            if !text.is_empty() && names.iter().any(|name| name.is_empty()) {
                return Err("use names separated by commas".into());
            }
            Ok(names.join(","))
        }
        Check::Limit => text
            .parse::<u64>()
            .map(|n| n.to_string())
            .map_err(|_| "use a whole number, or 0 for no limit".into()),
        Check::LimitSize => {
            if text.eq_ignore_ascii_case("free") {
                return Ok("free".into());
            }
            match xc_core::resources::parse_size(text) {
                Some(bytes) => Ok(bytes.to_string()),
                None => Err("use a size such as 500G, free, or 0 for no limit".into()),
            }
        }
        Check::Size => {
            if text.eq_ignore_ascii_case("auto") {
                return Ok("auto".into());
            }
            match xc_core::resources::parse_size(text) {
                Some(bytes) if bytes >= 16 << 20 => Ok(xc_core::resources::binary_size(bytes)),
                Some(_) => Err("use at least 16M".into()),
                None => Err("use a size such as 512M or 2G, or auto".into()),
            }
        }
        Check::Format => crate::Format::from_str(text, true)
            .map(|format| {
                format
                    .to_possible_value()
                    .expect("formats have names")
                    .get_name()
                    .to_owned()
            })
            .map_err(|_| format!("use one of {}", names::<crate::Format>())),
        Check::Codec => crate::RawFormat::from_str(text, true)
            .map(|format| Filter::from(format).name().to_owned())
            .map_err(|_| format!("use one of {}", names::<crate::RawFormat>())),
        Check::Text => Ok(text.to_owned()),
    }
}

fn names<T: ValueEnum>() -> String {
    T::value_variants()
        .iter()
        .filter_map(|value| value.to_possible_value())
        .filter(|value| !value.is_hide_set())
        .map(|value| value.get_name().to_owned())
        .collect::<Vec<_>>()
        .join(", ")
}

/// A configuration file that sets nothing, with every setting explained.
pub fn example() -> String {
    let mut out = String::from(
        "# xc configuration: ~/.config/xc/config.toml\n\
         # Each setting is overridden by its XC_* variable, and both by flags.\n\
         # Remove the # in front of a line to use it.\n",
    );
    let mut section = "";
    for key in KEYS {
        let (table, name) = key.name.split_once('.').unwrap_or(("", key.name));
        if table != section {
            let _ = write!(out, "\n[{table}]\n");
            section = table;
        } else if table.is_empty() {
            out.push('\n');
        }
        let value = match key.check {
            Check::Bool | Check::Level(_) | Check::Limit => key.default.to_owned(),
            Check::LimitSize => format!("\"{}\"", key.default),
            Check::Threads | Check::Size => format!("\"{}\"", key.default),
            Check::Format => "\"tar.zst\"".to_owned(),
            Check::Codec => "\"zst\"".to_owned(),
            Check::Text => "\"less -R\"".to_owned(),
            Check::Names => "[\"laptop\", \"backup-offline\"]".to_owned(),
            Check::Choice(_) => format!("\"{}\"", key.default),
        };
        let choices = match key.check {
            Check::Choice(words) => format!(" ({})", words.join(", ")),
            _ => String::new(),
        };
        if table == "level" {
            let _ = writeln!(out, "# {name} = {value}    # {}", key.env);
        } else {
            let _ = writeln!(
                out,
                "# {}{choices}. Default: {}. {}, {}.\n# {name} = {value}",
                capitalize(key.about),
                key.default,
                key.env,
                key.flag
            );
        }
    }
    out
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn load(vars: &[(&str, &str)], file: Option<&str>) -> Result<Settings, String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        if let Some(text) = file {
            std::fs::write(&path, text).unwrap();
        }
        let mut vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        vars.insert("XDG_CONFIG_HOME".into(), "/nonexistent".into());
        if file.is_some() {
            vars.insert("XC_CONFIG".into(), path.display().to_string());
        }
        Settings::load_with(false, &|name| vars.get(name).cloned())
            .map_err(|error| error.error.to_string())
    }

    #[test]
    fn the_file_sets_defaults_and_variables_override_it() {
        let file = "progress = \"never\"\n[level]\nzst = 19\nxz = 9\n";
        let settings = load(&[("XC_LEVEL_XZ", "2")], Some(file)).unwrap();
        assert_eq!(settings.level(ArchiveFormat::Tar(Filter::Zstd)), Some(19));
        assert_eq!(settings.level(ArchiveFormat::Tar(Filter::Xz)), Some(2));
        assert!(matches!(settings.progress(), Some(Mode::Never)));
        let rows = settings.rows();
        let row = |name| rows.iter().find(|row| row.name == name).unwrap();
        assert!(matches!(
            row("level.zstd").origin,
            Origin::File { line: 3, .. }
        ));
        assert_eq!(row("level.xz").origin, Origin::Env("XC_LEVEL_XZ".into()));
        assert_eq!(row("color").origin, Origin::Default);
        // The suite's name for it wins, and is the one named.
        let settings = load(&[("XC_LEVEL_XZ", "2"), ("XCAL_XC_LEVEL_XZ", "3")], None).unwrap();
        assert_eq!(settings.level(ArchiveFormat::Tar(Filter::Xz)), Some(3));
        let rows = settings.rows();
        let xz = rows.iter().find(|row| row.name == "level.xz").unwrap();
        assert_eq!(xz.origin, Origin::Env("XCAL_XC_LEVEL_XZ".into()));
    }

    #[test]
    fn other_tools_variables_sit_below_the_file() {
        let vars = [
            ("ZSTD_CLEVEL", "7"),
            ("XZ_DEFAULTS", "-3"),
            ("XZ_OPT", "-9e -T0"),
        ];
        let settings = load(&vars, None).unwrap();
        assert_eq!(settings.level(ArchiveFormat::Tar(Filter::Zstd)), Some(7));
        assert_eq!(settings.level(ArchiveFormat::Tar(Filter::Xz)), Some(9));
        let settings = load(&vars, Some("[level]\nzstd = 12\n")).unwrap();
        assert_eq!(settings.level(ArchiveFormat::Tar(Filter::Zstd)), Some(12));
    }

    #[test]
    fn unknown_keys_warn_and_bad_values_fail() {
        let settings = load(&[], Some("colour = \"never\"\n[levle]\nzst = 3\n")).unwrap();
        assert_eq!(settings.warnings.len(), 1, "{:?}", settings.warnings);
        assert!(
            settings.warnings[0].contains("did you mean level.zst"),
            "{:?}",
            settings.warnings
        );
        assert!(matches!(settings.color(), Some(ColorChoice::Never)));

        let error = load(&[], Some("[level]\nzstd = 30\n")).err().unwrap();
        assert!(
            error.contains(":2: level.zstd is not a valid compression level"),
            "{error}"
        );
        assert!(error.contains("0 to 22"), "{error}");
        let error = load(&[("XC_PROGRESS", "loud")], None).err().unwrap();
        assert!(error.contains("XC_PROGRESS"), "{error}");
        let error = load(&[], Some("color = [1]\n")).err().unwrap();
        assert!(error.contains("must be a string"), "{error}");
        let error = load(&[], Some("color = \n")).err().unwrap();
        assert!(error.contains(":1:"), "{error}");
    }

    #[test]
    fn a_bad_tool_variable_only_warns() {
        let settings = load(&[("ZSTD_CLEVEL", "fast")], None).unwrap();
        assert_eq!(settings.level(ArchiveFormat::Tar(Filter::Zstd)), None);
        assert!(settings.warnings[0].contains("ZSTD_CLEVEL"));
    }

    #[test]
    fn values_take_a_canonical_form() {
        let file = "threads = 0\nmemory-limit = \"1536m\"\n[create]\nformat = \"TZST\"\nverify = \"yes\"\n[compress]\nformat = \"xz\"\n";
        let settings = load(&[], Some(file)).unwrap();
        assert_eq!(settings.threads(), None);
        assert_eq!(settings.memory_limit(), Some(1536 << 20));
        assert_eq!(
            settings.create_format(),
            Some(ArchiveFormat::Tar(Filter::Zstd))
        );
        assert!(settings.create_verify());
        assert_eq!(settings.compress_format(), Some(Filter::Xz));
        let rows = settings.rows();
        let memory = rows.iter().find(|row| row.name == "memory-limit").unwrap();
        assert_eq!(memory.value.as_deref(), Some("1.5 GiB"));
    }

    #[test]
    fn the_example_parses_and_sets_nothing() {
        let settings = load(&[], Some(&example())).unwrap();
        assert!(settings.warnings.is_empty(), "{:?}", settings.warnings);
        assert!(settings.rows().iter().all(|row| row.value.is_none()));
        let uncommented: String = example()
            .lines()
            .map(|line| {
                line.strip_prefix("# ")
                    .filter(|l| l.contains(" = "))
                    .map_or(line, |l| l.split("    #").next().unwrap())
            })
            .map(|line| format!("{line}\n"))
            .collect();
        let settings = load(&[], Some(&uncommented)).unwrap();
        assert!(settings.warnings.is_empty(), "{:?}", settings.warnings);
        assert!(
            settings.rows().iter().all(|row| row.value.is_some()),
            "{uncommented}"
        );
    }

    #[test]
    fn the_file_is_found_the_xdg_way() {
        let vars: HashMap<&str, &str> = [("HOME", "/home/a")].into();
        let env = |name: &str| vars.get(name).map(|v| (*v).to_owned());
        assert_eq!(path(&env), Some("/home/a/.config/xcalibur/xc.toml".into()));
        let vars: HashMap<&str, &str> = [("HOME", "/home/a"), ("XDG_CONFIG_HOME", "/cfg")].into();
        let env = |name: &str| vars.get(name).map(|v| (*v).to_owned());
        assert_eq!(path(&env), Some("/cfg/xcalibur/xc.toml".into()));
        let vars: HashMap<&str, &str> = [("HOME", "/home/a"), ("XDG_CONFIG_HOME", "rel")].into();
        let env = |name: &str| vars.get(name).map(|v| (*v).to_owned());
        assert_eq!(path(&env), Some("/home/a/.config/xcalibur/xc.toml".into()));
        // An earlier file is read until the suite's exists.
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().to_str().unwrap().to_owned();
        let env = |name: &str| (name == "XDG_CONFIG_HOME").then(|| cfg.clone());
        std::fs::create_dir_all(dir.path().join("xc")).unwrap();
        std::fs::write(dir.path().join("xc/config.toml"), "").unwrap();
        assert_eq!(path(&env), Some(dir.path().join("xc/config.toml")));
        std::fs::create_dir_all(dir.path().join("xcalibur")).unwrap();
        std::fs::write(dir.path().join("xcalibur/xc.toml"), "").unwrap();
        assert_eq!(path(&env), Some(dir.path().join("xcalibur/xc.toml")));
        let env = |name: &str| (name == "XCAL_XC_CONFIG").then(|| "/x.toml".to_owned());
        assert_eq!(path(&env), Some("/x.toml".into()));
    }

    #[test]
    fn level_defaults_match_the_engine() {
        for key in KEYS {
            if let Check::Level(format) = key.check {
                let levels = format.support_with(&Build::compiled()).levels.unwrap();
                assert_eq!(key.default, levels.default.to_string(), "{}", key.name);
            }
        }
    }

    #[test]
    fn xz_presets_are_read_from_options() {
        assert_eq!(xz_level("-9"), Some(9));
        assert_eq!(xz_level("-6e --threads=0"), Some(6));
        assert_eq!(xz_level("-T0 -3 -7"), Some(7));
        assert_eq!(xz_level("--memlimit=1G"), None);
        assert_eq!(xz_level("-10"), None);
    }
}
