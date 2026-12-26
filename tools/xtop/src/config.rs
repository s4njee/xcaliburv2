use crate::{app::Sort, theme::ThemeCatalog};
use serde::{Deserialize, Serialize};
use std::{env, path::PathBuf, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMode {
    Rgb,
    Indexed,
    Mono,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutPreset {
    #[default]
    Auto,
    Compact,
    Processes,
}
impl LayoutPreset {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Compact => "compact",
            Self::Processes => "processes",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Compact,
            Self::Compact => Self::Processes,
            Self::Processes => Self::Auto,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GraphSymbol {
    #[default]
    Braille,
    Block,
    Tty,
}
impl GraphSymbol {
    pub fn next(self) -> Self {
        match self {
            Self::Braille => Self::Block,
            Self::Block => Self::Tty,
            Self::Tty => Self::Braille,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Braille => "braille",
            Self::Block => "block",
            Self::Tty => "tty",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FilterMode {
    #[default]
    Literal,
    Fuzzy,
    Regex,
}
impl FilterMode {
    pub fn next(self) -> Self {
        match self {
            Self::Literal => Self::Fuzzy,
            Self::Fuzzy => Self::Regex,
            Self::Regex => Self::Literal,
        }
    }
}
/// What the top of the network graphs stands for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub enum NetworkScale {
    /// Each direction by its own last minute.
    #[default]
    #[serde(rename = "own")]
    Own,
    /// Both directions by the larger one, so they can be compared.
    #[serde(rename = "shared")]
    Shared,
    #[serde(rename = "100M")]
    Mbit100,
    #[serde(rename = "1G")]
    Gbit1,
    #[serde(rename = "10G")]
    Gbit10,
}
impl NetworkScale {
    const ALL: [Self; 5] = [
        Self::Own,
        Self::Shared,
        Self::Mbit100,
        Self::Gbit1,
        Self::Gbit10,
    ];
    pub fn next(self, backwards: bool) -> Self {
        let at = Self::ALL.iter().position(|s| *s == self).unwrap_or(0);
        Self::ALL[(at + if backwards { Self::ALL.len() - 1 } else { 1 }) % Self::ALL.len()]
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::Shared => "shared",
            Self::Mbit100 => "100 Mbit/s",
            Self::Gbit1 => "1 Gbit/s",
            Self::Gbit10 => "10 Gbit/s",
        }
    }
    /// The scales of the two directions, in bytes a second.
    pub fn apply(self, receive: u64, send: u64) -> (u64, u64) {
        let same = match self {
            Self::Own => return (receive, send),
            Self::Shared => receive.max(send),
            Self::Mbit100 => 12_500_000,
            Self::Gbit1 => 125_000_000,
            Self::Gbit10 => 1_250_000_000,
        };
        (same, same)
    }
}

/// Which drives and file systems to list. A pattern that begins with `/` is about file systems and
/// any other about drives and pools; `*` stands for anything.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Listed {
    /// If there are any for that kind, only what fits one of them.
    pub show: Vec<String>,
    pub hide: Vec<String>,
}
impl Listed {
    /// Whether something with these names is listed.
    fn has(&self, names: &[&str], path: bool) -> bool {
        let fits = |patterns: &[String]| {
            let mut kind = patterns
                .iter()
                .filter(|p| p.starts_with('/') == path)
                .peekable();
            kind.peek()?;
            Some(kind.any(|pattern| names.iter().any(|name| matches(pattern, name))))
        };
        fits(&self.show).unwrap_or(true) && !fits(&self.hide).unwrap_or(false)
    }

    pub fn apply(&self, snapshot: &mut crate::model::Snapshot) {
        if self.show.is_empty() && self.hide.is_empty() {
            return;
        }
        snapshot.mounts.retain(|m| self.has(&[&m.name], true));
        snapshot.disks.retain(|d| self.has(&[&d.label], false));
        snapshot.drives.retain(|drive| {
            let mut names = vec![drive.name.as_str(), &drive.id];
            names.extend(drive.pool.as_deref());
            self.has(&names, false)
        });
    }
}

fn matches(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<_> = parts.collect();
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for part in parts {
        let Some(at) = rest.find(part) else {
            return false;
        };
        rest = &rest[at + part.len()..];
    }
    rest.ends_with(last)
}

/// What the next start opens with again.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Workspace {
    pub sort: Sort,
    pub ascending: bool,
    pub tree: bool,
    /// Shown whenever it is there; otherwise the busiest one.
    pub interface: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ViewOptions {
    pub boxes: [bool; 5],
    pub cores: bool,
    pub all_gpus: bool,
    pub total_cpu: bool,
    pub tree_context: bool,
    pub sparklines: bool,
    /// Sort by the CPU use of the last ten seconds, so that rows jump less.
    pub average_cpu: bool,
    pub network_scale: NetworkScale,
    pub filter: FilterMode,
    pub graphs: [GraphSymbol; 5],
}
impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            boxes: [true; 5],
            cores: false,
            all_gpus: false,
            total_cpu: false,
            tree_context: true,
            sparklines: false,
            average_cpu: false,
            network_scale: NetworkScale::Own,
            filter: FilterMode::Literal,
            graphs: [GraphSymbol::Braille; 5],
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NamedLayout {
    pub layout: LayoutPreset,
    pub boxes: [bool; 5],
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Columns {
    pub pid: bool,
    pub owner: bool,
    pub io: bool,
    pub threads: bool,
    pub memory_percent: bool,
    pub state: bool,
    pub elapsed: bool,
    pub command: bool,
    pub gpu: bool,
}
impl Default for Columns {
    fn default() -> Self {
        Self {
            pid: true,
            owner: true,
            io: false,
            threads: true,
            memory_percent: false,
            state: false,
            elapsed: false,
            command: false,
            gpu: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub color: ColorMode,
    pub ascii: bool,
    pub mouse: bool,
    pub interval: Duration,
    pub interface: Option<String>,
    pub fixture: bool,
    /// Show in the footer what each part of a sample costs.
    pub debug: bool,
    pub themes: ThemeCatalog,
    pub layout: LayoutPreset,
    pub columns: Columns,
    pub view: ViewOptions,
    pub presets: std::collections::BTreeMap<String, NamedLayout>,
    pub workspace: Workspace,
    pub drives: Listed,
    /// The process filter to start with.
    pub filter: String,
    pub btop_theme: Option<PathBuf>,
    pub preferences_path: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        let term = env::var("TERM").unwrap_or_default();
        let color = if env::var_os("NO_COLOR").is_some() || term == "dumb" {
            ColorMode::Mono
        } else if env::var("COLORTERM").is_ok_and(|v| v == "truecolor" || v == "24bit") {
            ColorMode::Rgb
        } else {
            ColorMode::Indexed
        };
        Self {
            color,
            ascii: term == "dumb",
            mouse: true,
            interval: Duration::from_secs(1),
            interface: None,
            fixture: false,
            debug: false,
            themes: ThemeCatalog::default(),
            layout: LayoutPreset::Auto,
            columns: Columns::default(),
            view: ViewOptions::default(),
            presets: std::collections::BTreeMap::new(),
            workspace: Workspace::default(),
            drives: Listed::default(),
            filter: String::new(),
            btop_theme: None,
            preferences_path: default_theme_config().map(|path| preferences_path(&path)),
        }
    }
}

pub enum Command {
    Run(Config),
    Remote(Config, Remote),
    Sample(Config, SampleKind),
    Diagnose(Config),
    /// One reading as JSON.
    Json(Config),
    Help,
    /// The page for language models, docs/llm/xtop.md.
    HelpLlm,
    Version,
    Themes(ThemeCatalog),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Remote {
    Host(String),
    /// An x-hosts selector: `all`, names, `@group`.
    Select(String),
}

/// What `--sample` writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleKind {
    /// Everything xtop shows, with the processes.
    Full,
    /// The machine's totals.
    Host,
}

impl SampleKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Host => "host",
        }
    }
}

impl Config {
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
        let mut config = Self::default();
        let mut config_path = None;
        let mut theme_name = None;
        let mut interval_override = None;
        let mut layout_override = None;
        let mut list_themes = false;
        let mut diagnose = false;
        let mut json = false;
        let mut preferences = true;
        let mut btop_theme = None;
        let mut remote = None;
        let mut sample = None;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "-h" | "--help" => return Ok(Command::Help),
                "-V" | "--version" => return Ok(Command::Version),
                "--help-llm" => return Ok(Command::HelpLlm),
                "--ascii" => config.ascii = true,
                "--no-mouse" => config.mouse = false,
                "--fixture" => config.fixture = true,
                "--debug" => config.debug = true,
                "--diagnose" => diagnose = true,
                "--json" => json = true,
                "--no-preferences" => preferences = false,
                "--filter" => {
                    let filter = args.next().ok_or("--filter requires a text")?;
                    if filter.len() > 256 || filter.chars().any(char::is_control) {
                        return Err("invalid filter".into());
                    }
                    config.filter = filter;
                }
                "--host" | "--hosts" => {
                    let value = args
                        .next()
                        .ok_or_else(|| format!("{arg} requires a value"))?;
                    if remote.is_some() {
                        return Err("choose one of --host or --hosts".into());
                    }
                    if value.is_empty() || value.chars().any(char::is_control) {
                        return Err("invalid host name".into());
                    }
                    remote = Some(if arg == "--hosts" {
                        Remote::Select(value)
                    } else {
                        // ssh would read it as an option.
                        if value.starts_with('-') {
                            return Err("invalid host name".into());
                        }
                        Remote::Host(value)
                    });
                }
                "--sample" => {
                    sample = Some(match args.next().as_deref() {
                        Some("full") => SampleKind::Full,
                        Some("host") => SampleKind::Host,
                        _ => return Err("--sample requires full or host".into()),
                    });
                }
                "--list-themes" => list_themes = true,
                "--config" => {
                    config_path = Some(PathBuf::from(
                        args.next().ok_or("--config requires a YAML path")?,
                    ))
                }
                "--btop-theme" => {
                    btop_theme = Some(PathBuf::from(
                        args.next().ok_or("--btop-theme requires a path")?,
                    ))
                }
                "--theme" => theme_name = Some(args.next().ok_or("--theme requires a theme name")?),
                "--layout" => {
                    layout_override =
                        Some(args.next().ok_or(
                            "--layout requires auto, compact, processes, or a saved layout",
                        )?)
                }
                _ if arg.starts_with("--layout=") => layout_override = Some(arg[9..].to_owned()),
                _ if arg.starts_with("--config=") => config_path = Some(PathBuf::from(&arg[9..])),
                _ if arg.starts_with("--theme=") => theme_name = Some(arg[8..].to_owned()),
                "--interval" => {
                    interval_override = Some(parse_interval(
                        &args
                            .next()
                            .ok_or("--interval requires 0.5, 1, 2, or 5 seconds")?,
                    )?);
                }
                "--interface" => {
                    let name = args
                        .next()
                        .ok_or("--interface requires a network interface name")?;
                    if name.is_empty() || name.chars().any(char::is_control) {
                        return Err("invalid network interface name".into());
                    }
                    config.interface = Some(name);
                }
                _ if arg.starts_with("--interval=") => {
                    interval_override = Some(parse_interval(&arg[11..])?)
                }
                "--color" => {
                    let value = args
                        .next()
                        .ok_or("--color requires auto, rgb, indexed, or never")?;
                    config.color = parse_color(&value)?;
                }
                _ if arg.starts_with("--color=") => config.color = parse_color(&arg[8..])?,
                _ => return Err(format!("unknown option: {arg}\nUse --help for usage.")),
            }
        }
        let explicit = config_path.is_some();
        if let Some(path) = config_path.or_else(default_theme_config) {
            config.preferences_path = Some(preferences_path(&path));
            match std::fs::metadata(&path) {
                Ok(_) => config.apply_file(&path)?,
                Err(error) if !explicit && error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("{}: {error}", path.display())),
            }
            let saved = config.preferences_path.clone().unwrap();
            match std::fs::metadata(&saved) {
                Ok(_) if !preferences => {}
                Ok(_) => config.apply_file(&saved).map_err(|error| {
                    format!("{error}\nxtop --no-preferences starts without these saved settings.")
                })?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("{}: {error}", saved.display())),
            }
        }
        if let Some(path) = btop_theme {
            config.import_btop(path)?;
        }
        if let Some(name) = theme_name {
            config.themes.select(&name)?;
        }
        if let Some(interval) = interval_override {
            config.interval = interval;
        }
        if let Some(layout) = layout_override {
            config.select_layout(&layout)?;
        }
        if list_themes {
            return Ok(Command::Themes(config.themes));
        }
        if diagnose {
            if remote.is_some() || config.fixture {
                return Err("--diagnose reads this machine; run it on the other one".into());
            }
            return Ok(Command::Diagnose(config));
        }
        if json {
            if remote.is_some() {
                return Err("--json reads this machine; run it on the other one".into());
            }
            return Ok(Command::Json(config));
        }
        if let Some(kind) = sample {
            return Ok(Command::Sample(config, kind));
        }
        if let Some(remote) = remote {
            if config.fixture {
                return Err("--fixture requires the local monitor".into());
            }
            return Ok(Command::Remote(config, remote));
        }
        Ok(Command::Run(config))
    }

    fn select_layout(&mut self, name: &str) -> Result<(), String> {
        if let Ok(layout) = parse_layout(name) {
            self.layout = layout;
            return Ok(());
        }
        let Some(saved) = self.presets.get(name) else {
            let saved: Vec<_> = self.presets.keys().map(String::as_str).collect();
            return Err(format!(
                "no layout is called {name:?}: choose auto, compact, processes{}{}",
                if saved.is_empty() {
                    ""
                } else {
                    ", or a saved one: "
                },
                saved.join(", ")
            ));
        };
        self.layout = saved.layout;
        self.view.boxes = saved.boxes;
        Ok(())
    }

    fn apply_file(&mut self, path: &std::path::Path) -> Result<(), String> {
        let shown = path.display().to_string();
        self.read_file(path).map_err(|error| {
            if error.contains(&shown) {
                error
            } else {
                format!("{shown}: {error}")
            }
        })
    }

    fn read_file(&mut self, path: &std::path::Path) -> Result<(), String> {
        let yaml = crate::theme::read_yaml(path)?;
        let values: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(&yaml).map_err(|e| e.to_string())?;
        if let Some(theme) = values.get("btop_theme").and_then(|v| v.as_str()) {
            let theme = PathBuf::from(theme);
            let theme = if theme.is_absolute() {
                theme
            } else {
                path.parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join(theme)
            };
            self.import_btop(theme)?;
        }
        type FileOverrides = (
            ThemeCatalog,
            Option<Duration>,
            Option<LayoutPreset>,
            Option<Columns>,
        );
        let apply = || -> Result<FileOverrides, String> {
            let themes = self.themes.clone().with_yaml(&yaml)?;
            let values: serde_yaml_ng::Value =
                serde_yaml_ng::from_str(&yaml).map_err(|e| e.to_string())?;
            let interval = values
                .get("interval")
                .and_then(|v| v.as_f64())
                .map(|v| parse_interval(&v.to_string()))
                .transpose()?;
            let layout = values
                .get("layout")
                .filter(|v| !v.is_null())
                .map(|v| serde_yaml_ng::from_value(v.clone()).map_err(|e| e.to_string()))
                .transpose()?;
            let columns = values
                .get("columns")
                .filter(|v| !v.is_null())
                .map(|v| serde_yaml_ng::from_value(v.clone()).map_err(|e| e.to_string()))
                .transpose()?;
            Ok((themes, interval, layout, columns))
        };
        let (themes, interval, layout, columns) = apply()?;
        let values: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(&yaml).map_err(|e| e.to_string())?;
        if let Some(value) = values.get("view") {
            self.view = serde_yaml_ng::from_value(value.clone()).map_err(|e| e.to_string())?;
        }
        if let Some(value) = values.get("workspace") {
            self.workspace = serde_yaml_ng::from_value(value.clone()).map_err(|e| e.to_string())?;
        }
        if let Some(value) = values.get("drives") {
            self.drives = serde_yaml_ng::from_value(value.clone()).map_err(|e| e.to_string())?;
        }
        if let Some(value) = values.get("presets") {
            self.presets = serde_yaml_ng::from_value(value.clone()).map_err(|e| e.to_string())?;
        }
        self.themes = themes;
        if let Some(value) = interval {
            self.interval = value;
        }
        if let Some(value) = layout {
            self.layout = value;
        }
        if let Some(value) = columns {
            self.columns = value;
        }
        Ok(())
    }

    fn import_btop(&mut self, path: PathBuf) -> Result<(), String> {
        let text = crate::theme::read_yaml(&path)?;
        self.themes = self.themes.clone().with_btop(&text)?;
        self.btop_theme = Some(std::fs::canonicalize(&path).map_err(|e| e.to_string())?);
        Ok(())
    }

    pub fn cycle_interval(&mut self, backwards: bool) {
        let intervals = [
            Duration::from_millis(500),
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(5),
        ];
        let index = intervals
            .iter()
            .position(|value| *value == self.interval)
            .unwrap_or(1);
        self.interval = intervals[(index + if backwards { 3 } else { 1 }) % 4];
    }

    pub fn save_preferences(&self) -> Result<String, String> {
        #[derive(Serialize)]
        struct Preferences<'a> {
            theme: &'a str,
            interval: f64,
            layout: LayoutPreset,
            columns: &'a Columns,
            view: &'a ViewOptions,
            presets: &'a std::collections::BTreeMap<String, NamedLayout>,
            workspace: &'a Workspace,
            btop_theme: &'a Option<PathBuf>,
        }
        let path = self
            .preferences_path
            .as_ref()
            .ok_or("No config directory; use --config PATH")?;
        let content = serde_yaml_ng::to_string(&Preferences {
            theme: self.themes.name(),
            interval: self.interval.as_secs_f64(),
            layout: self.layout,
            columns: &self.columns,
            view: &self.view,
            presets: &self.presets,
            workspace: &self.workspace,
            btop_theme: &self.btop_theme,
        })
        .map_err(|e| e.to_string())?;
        let parent = path.parent().ok_or("Invalid preferences path")?;
        let temp = path.with_file_name(format!(
            ".{}.{}.tmp",
            path.file_name().unwrap().to_string_lossy(),
            std::process::id()
        ));
        let save = || -> std::io::Result<()> {
            use std::io::Write;
            std::fs::create_dir_all(if parent.as_os_str().is_empty() {
                std::path::Path::new(".")
            } else {
                parent
            })?;
            let mut options = std::fs::OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temp)?;
            let result = (|| {
                file.write_all(content.as_bytes())?;
                file.sync_all()?;
                std::fs::rename(&temp, path)
            })();
            if result.is_err() {
                let _ = std::fs::remove_file(&temp);
            }
            result
        };
        save().map_err(|e| format!("Could not save {}: {e}", path.display()))?;
        Ok(format!("Saved preferences to {}", path.display()))
    }
}

fn preferences_path(path: &std::path::Path) -> PathBuf {
    if path.file_name().is_some_and(|name| name == "config.yaml") {
        path.with_file_name("preferences.yaml")
    } else {
        path.with_extension("preferences.yaml")
    }
}

fn parse_layout(value: &str) -> Result<LayoutPreset, String> {
    match value {
        "auto" => Ok(LayoutPreset::Auto),
        "compact" => Ok(LayoutPreset::Compact),
        "processes" => Ok(LayoutPreset::Processes),
        _ => Err("invalid layout: choose auto, compact, or processes".into()),
    }
}

/// The suite's `~/.config/xcalibur/xtop.yaml` (plan.md §5.4), with its saved preferences in
/// `xtop.preferences.yaml` beside it. While neither exists and xtop's earlier folder has a
/// `config.yaml` or saved `preferences.yaml`, that folder is used instead; nothing is moved.
fn default_theme_config() -> Option<PathBuf> {
    default_theme_config_in(&x_config::Dirs::new()?)
}

fn default_theme_config_in(dirs: &x_config::Dirs) -> Option<PathBuf> {
    let new = dirs.config().join("xtop.yaml");
    let old = dirs.config_home.join("xtop/config.yaml");
    let new_in_use = new.exists() || preferences_path(&new).exists();
    let old_in_use = old.exists() || preferences_path(&old).exists();
    Some(if old_in_use && !new_in_use { old } else { new })
}

pub(crate) fn parse_interval(value: &str) -> Result<Duration, String> {
    match value {
        "0.5" => Ok(Duration::from_millis(500)),
        "1" => Ok(Duration::from_secs(1)),
        "2" => Ok(Duration::from_secs(2)),
        "5" => Ok(Duration::from_secs(5)),
        _ => Err("invalid interval: choose 0.5, 1, 2, or 5 seconds".into()),
    }
}

fn parse_color(value: &str) -> Result<ColorMode, String> {
    match value {
        "auto" => Ok(Config::default().color),
        "rgb" => Ok(ColorMode::Rgb),
        "indexed" => Ok(ColorMode::Indexed),
        "never" => Ok(ColorMode::Mono),
        _ => Err(format!(
            "invalid color mode: {value}; choose auto, rgb, indexed, or never"
        )),
    }
}

pub const HELP: &str = "xtop — compact terminal resource monitor\n\nUsage: xtop [OPTIONS]\n\n  --interval SEC Sampling interval: 0.5, 1, 2, or 5 (default: 1)\n  --interface IF Network interface (default: automatic selection)\n  --host HOST    Watch another machine, over ssh or xsh\n  --hosts WHICH  Show a panel for each machine: all, or names and @groups\n                 from hosts.toml, as in apollo,@gpu\n  --sample WHAT  Write samples for another xtop to stdout until stdin ends:\n                 full, or host for the machine's totals\n  --fixture      Display deterministic sample data instead of live metrics\n  --json         Print one reading as JSON, then exit; --filter chooses processes\n  --diagnose     Say what xtop can read here and what that costs, then exit\n  --debug        Show in the footer what each part of a sample costs\n  --btop-theme PATH  Import a btop .theme file\n  --theme NAME   Initial theme (default: xtop, or YAML preference)\n  --config PATH  Settings/theme YAML (default: ~/.config/xcalibur/xtop.yaml, or\n                 ~/.config/xtop/config.yaml while only that exists)\n  --list-themes  List bundled and configured themes\n  --layout NAME  auto, compact, processes, or a saved layout (default: auto)\n  --filter TEXT  Start with this process filter, as after /\n  --no-preferences  Leave out what was saved from within xtop\n  --color MODE   auto, rgb, indexed, or never (default: auto)\n  --ascii        Use ASCII borders, meters, and graphs\n  --no-mouse     Keep the terminal's normal mouse behavior\n  -h, --help     Show this help\n  --help-llm     Print how to use xtop, written for a language model\n  -V, --version  Show version\n\nUse t / T to cycle themes, q or Ctrl+C to quit, ? for keys,\narrows/j/k to select, and Enter for detail.\n";

#[cfg(test)]
mod default_path_tests {
    /// xtop's options, as [`HELP`] lists them, for the man page and completions (plan.md
    /// CONTRACT-2); the test checks that [`Config::parse`] knows each one.
    const OPTIONS: &[x_docs::Opt] = &[
        x_docs::Opt::value(
            None,
            "interval",
            "SEC",
            "Sampling interval: 0.5, 1, 2, or 5 (default: 1)",
        ),
        x_docs::Opt::value(
            None,
            "interface",
            "IF",
            "Network interface (default: automatic selection)",
        ),
        x_docs::Opt::value(
            None,
            "host",
            "HOST",
            "Watch another machine, over ssh or xsh",
        ),
        x_docs::Opt::value(
            None,
            "hosts",
            "WHICH",
            "Show a panel for each machine: all, or names and @groups from hosts.toml, as in apollo,@gpu",
        ),
        x_docs::Opt::value(
            None,
            "sample",
            "WHAT",
            "Write samples for another xtop to stdout until stdin ends: full, or host for the machine's totals",
        ),
        x_docs::Opt::flag(
            None,
            "fixture",
            "Display deterministic sample data instead of live metrics",
        ),
        x_docs::Opt::flag(
            None,
            "json",
            "Print one reading as JSON, then exit; --filter chooses processes",
        ),
        x_docs::Opt::flag(
            None,
            "diagnose",
            "Say what xtop can read here and what that costs, then exit",
        ),
        x_docs::Opt::flag(
            None,
            "debug",
            "Show in the footer what each part of a sample costs",
        ),
        x_docs::Opt::value(None, "btop-theme", "PATH", "Import a btop .theme file"),
        x_docs::Opt::value(
            None,
            "theme",
            "NAME",
            "Initial theme (default: xtop, or YAML preference)",
        ),
        x_docs::Opt::value(
            None,
            "config",
            "PATH",
            "Settings/theme YAML (default: ~/.config/xcalibur/xtop.yaml, or ~/.config/xtop/config.yaml while only that exists)",
        ),
        x_docs::Opt::flag(None, "list-themes", "List bundled and configured themes"),
        x_docs::Opt::value(
            None,
            "layout",
            "NAME",
            "auto, compact, processes, or a saved layout (default: auto)",
        ),
        x_docs::Opt::value(
            None,
            "filter",
            "TEXT",
            "Start with this process filter, as after /",
        ),
        x_docs::Opt::flag(
            None,
            "no-preferences",
            "Leave out what was saved from within xtop",
        ),
        x_docs::Opt::value(
            None,
            "color",
            "MODE",
            "auto, rgb, indexed, or never (default: auto)",
        ),
        x_docs::Opt::flag(None, "ascii", "Use ASCII borders, meters, and graphs"),
        x_docs::Opt::flag(
            None,
            "no-mouse",
            "Keep the terminal's normal mouse behavior",
        ),
        x_docs::Opt::flag(Some('h'), "help", "Show this help"),
        x_docs::Opt::flag(
            None,
            "help-llm",
            "Print how to use xtop, written for a language model",
        ),
        x_docs::Opt::flag(Some('V'), "version", "Show version"),
    ];

    #[test]
    fn man_page_and_completions_follow_the_options() {
        for opt in OPTIONS {
            let sample = match opt.long {
                Some("interval") => "1",
                Some("layout" | "color") => "auto",
                Some("hosts") => "all",
                Some("sample") => "host",
                _ => "x",
            };
            // `--option VALUE`, as the man page shows it; some also take `--option=VALUE`.
            let long = format!("--{}", opt.long.unwrap());
            let spelling: Vec<String> = match opt.value {
                Some(_) => vec![long, sample.into()],
                None => vec![long],
            };
            if let Err(error) = Config::parse(spelling.clone()) {
                assert!(
                    !error.starts_with("unknown option"),
                    "{spelling:?}: {error}"
                );
            }
            assert!(
                HELP.contains(&spelling[0]),
                "{:?} is not in --help",
                opt.long
            );
        }
        let cmd = x_docs::command(
            "xtop",
            "compact terminal resource monitor",
            "xtop [OPTIONS]",
            OPTIONS,
            None,
        );
        x_docs::check(cmd, include_str!("../man/xtop.roff"));
    }

    use super::*;

    #[test]
    fn the_config_moves_to_the_suite_folder_without_losing_saved_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().as_os_str().to_owned();
        let dirs = x_config::Dirs::with_env(&|k| (k == "HOME").then(|| home.clone())).unwrap();
        let new = dir.path().join(".config/xcalibur/xtop.yaml");
        let old = dir.path().join(".config/xtop/config.yaml");
        assert_eq!(default_theme_config_in(&dirs), Some(new.clone()));
        assert_eq!(
            preferences_path(&new),
            dir.path().join(".config/xcalibur/xtop.preferences.yaml")
        );
        // Only saved preferences in the old folder: still read from there.
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(preferences_path(&old), "theme: xtop\n").unwrap();
        assert_eq!(default_theme_config_in(&dirs), Some(old));
        // Once the suite's folder has a file, it wins.
        std::fs::create_dir_all(new.parent().unwrap()).unwrap();
        std::fs::write(&new, "").unwrap();
        assert_eq!(default_theme_config_in(&dirs), Some(new));
    }

    #[test]
    fn lists_leave_out_what_does_not_fit() {
        for (pattern, name, fits) in [
            ("sd*", "sda", true),
            ("sda", "sdab", false),
            ("/snap/*", "/snap/core/1", true),
            ("/snap/*", "/", false),
            ("*book*2", "macbook-2", true),
            ("*book*2", "macbook-3", false),
            ("a*a", "a", false),
        ] {
            assert_eq!(matches(pattern, name), fits, "{pattern} {name}");
        }
        let mut snapshot = crate::model::Snapshot::fixture();
        let lists = |show: &[&str], hide: &[&str]| Listed {
            show: show.iter().map(|s| s.to_string()).collect(),
            hide: hide.iter().map(|s| s.to_string()).collect(),
        };
        lists(&["/"], &["sd*"]).apply(&mut snapshot);
        assert_eq!(snapshot.mounts.len(), 1);
        assert_eq!(snapshot.drives.len(), 1);
        lists(&["tank"], &["/"]).apply(&mut snapshot);
        assert_eq!(snapshot.mounts.len() + snapshot.drives.len(), 0);
    }

    #[test]
    fn a_layout_can_be_a_saved_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x.yaml");
        std::fs::write(
            &file,
            "presets: {Small: {layout: compact, boxes: [true, false, true, false, false]}}\n",
        )
        .unwrap();
        let parse = |more: &[&str]| {
            let file = file.to_str().unwrap();
            let args = ["--config", file].into_iter().chain(more.iter().copied());
            match Config::parse(args.map(String::from)) {
                Ok(Command::Run(config)) => Ok(config),
                Ok(_) => panic!("not the monitor"),
                Err(error) => Err(error),
            }
        };
        let config = parse(&["--layout", "Small", "--filter", "cargo"]).unwrap();
        assert_eq!(config.layout, LayoutPreset::Compact);
        assert!(!config.view.boxes[1]);
        assert_eq!(config.filter, "cargo");
        let error = parse(&["--layout=Gone"]).unwrap_err();
        assert!(error.contains("Gone") && error.contains("Small"), "{error}");
        // Saved settings that cannot be read say where they are, and can be left out.
        let saved = dir.path().join("x.preferences.yaml");
        for broken in [
            "interval: 3",
            "view: {boxes: 1}",
            "workspace: [",
            "nonsense: 1",
        ] {
            std::fs::write(&saved, broken).unwrap();
            let error = parse(&[]).unwrap_err();
            assert!(error.contains(saved.to_str().unwrap()), "{broken}: {error}");
            assert!(error.contains("--no-preferences"), "{error}");
            assert!(parse(&["--no-preferences"]).is_ok(), "{broken}");
        }
    }
}
