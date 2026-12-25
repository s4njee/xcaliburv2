//! `xdis.toml` (queues, profiles, tools) and recipes (plan.md §4.7). A title's settings are the
//! defaults, then its profile, then the recipe's own tables, merged field by field.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::settings::Settings;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{origin}: {message}")]
    Invalid { origin: String, message: String },
    #[error("read {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

fn invalid(origin: &str, message: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        origin: origin.to_string(),
        message: message.into(),
    }
}

/// Where the tools come from. Each is a path or a command name; unset ones are looked for in the
/// runtime bundle (`runtime`/bin), then on `PATH`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tools {
    pub runtime: Option<String>,
    pub ffmpeg: Option<String>,
    pub ffprobe: Option<String>,
    pub vspipe: Option<String>,
    /// A Python with NumPy, OpenCV and Pillow, for reading picture subtitles.
    pub ocr_python: Option<String>,
    pub tessdata: Option<String>,
}

impl Tools {
    /// `over`'s settings where it has them, else these.
    pub fn overlaid(&self, over: &Tools) -> Tools {
        let pick = |a: &Option<String>, b: &Option<String>| b.clone().or_else(|| a.clone());
        Tools {
            runtime: pick(&self.runtime, &over.runtime),
            ffmpeg: pick(&self.ffmpeg, &over.ffmpeg),
            ffprobe: pick(&self.ffprobe, &over.ffprobe),
            vspipe: pick(&self.vspipe, &over.vspipe),
            ocr_python: pick(&self.ocr_python, &over.ocr_python),
            tessdata: pick(&self.tessdata, &over.tessdata),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QueuePolicy {
    pub priority: i32,
    pub weight: u32,
    /// How many of the queue's jobs encode at once: xq's slots for its group.
    pub open: u16,
    pub prepare_ahead: u16,
    /// Hosts the queue may use. `None`: all of them.
    pub hosts: Option<Vec<String>>,
    pub profile: Option<String>,
}

impl Default for QueuePolicy {
    fn default() -> Self {
        QueuePolicy {
            priority: 0,
            weight: 1,
            open: 1,
            prepare_ahead: 1,
            hosts: None,
            profile: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fleet {
    /// Scratch on the coordinator, including the relay and publish paths.
    pub coordinator_scratch: Option<PathBuf>,
    /// Name of an xdis host that collects encode artifacts and runs the mux.
    pub mux_host: Option<String>,
    /// The folder for copies of the ledger, such as one on another disk.
    pub backup: Option<PathBuf>,
    /// The most that all machines together may draw.
    pub max_watts: Option<u32>,
}

/// A folder whose new files are queued by `xdis2 watch`: a recipe, or a folder and where its files
/// are published.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Watch {
    pub recipe: Option<String>,
    pub folder: Option<String>,
    pub output: Option<String>,
    pub name: Option<String>,
    pub profile: Option<String>,
    #[serde(default = "default_queue")]
    pub queue: String,
}

fn default_queue() -> String {
    "default".into()
}

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub fleet: Fleet,
    pub queues: BTreeMap<String, QueuePolicy>,
    /// Profiles, each checked when the file is read.
    pub profiles: BTreeMap<String, toml::Table>,
    pub tools: Tools,
    pub sensors: Vec<Sensor>,
    pub watch: Vec<Watch>,
}

/// A command that reports one sensor reading on a named worker.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sensor {
    pub host: String,
    pub command: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    #[serde(default)]
    fleet: Fleet,
    #[serde(default)]
    queue: BTreeMap<String, QueuePolicy>,
    #[serde(default)]
    profile: BTreeMap<String, toml::Table>,
    #[serde(default)]
    tools: Tools,
    #[serde(default)]
    sensor: Vec<Sensor>,
    #[serde(default)]
    watch: Vec<Watch>,
}

/// The keys a profile, or a recipe's settings, may have.
const SETTING_KEYS: &[&str] = &["video", "audio", "subtitles", "track_names", "output_name"];

impl Config {
    pub fn parse(text: &str, origin: &str) -> Result<Config, ConfigError> {
        let file: ConfigFile = toml::from_str(text).map_err(|e| invalid(origin, e.to_string()))?;
        if let Some(host) = &file.fleet.mux_host {
            check_name("mux host", host).map_err(|m| invalid(origin, m))?;
        }
        for (name, table) in &file.profile {
            check_name("profile", name).map_err(|m| invalid(origin, m))?;
            settings_from(&[table]).map_err(|m| invalid(origin, format!("profile {name}: {m}")))?;
        }
        for (name, q) in &file.queue {
            check_name("queue", name).map_err(|m| invalid(origin, m))?;
            if q.weight == 0 || q.open == 0 {
                return Err(invalid(
                    origin,
                    format!("queue {name}: weight and open must be at least 1"),
                ));
            }
            if let Some(p) = &q.profile
                && !file.profile.contains_key(p)
            {
                return Err(invalid(
                    origin,
                    format!("queue {name}: no profile named {p}"),
                ));
            }
        }
        for sensor in &file.sensor {
            check_name("sensor host", &sensor.host).map_err(|m| invalid(origin, m))?;
            if sensor.command.first().is_none_or(String::is_empty)
                || sensor.command.iter().any(|word| word.contains('\0'))
            {
                return Err(invalid(
                    origin,
                    format!(
                        "sensor on {}: command must name a program followed by its arguments",
                        sensor.host
                    ),
                ));
            }
        }
        for (n, watch) in file.watch.iter().enumerate() {
            let whole = match (&watch.recipe, &watch.folder) {
                (Some(_), None) => watch.output.is_none(),
                (None, Some(_)) => watch.output.is_some(),
                _ => false,
            };
            if !whole {
                let text = format!("watch {}: give a recipe, or a folder and an output", n + 1);
                return Err(invalid(origin, text));
            }
            check_name("queue", &watch.queue).map_err(|m| invalid(origin, m))?;
            if let Some(p) = &watch.profile
                && !file.profile.contains_key(p)
            {
                let text = format!("watch {}: no profile named {p}", n + 1);
                return Err(invalid(origin, text));
            }
        }
        Ok(Config {
            fleet: file.fleet,
            queues: file.queue,
            profiles: file.profile,
            tools: file.tools,
            sensors: file.sensor,
            watch: file.watch,
        })
    }

    /// The file at `path`, or the defaults when there is none.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Config::parse(&text, &path.display().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(source) => Err(ConfigError::Io {
                path: path.into(),
                source,
            }),
        }
    }

    /// A queue's policy: its `[queue.NAME]` table, or the defaults.
    pub fn queue(&self, name: &str) -> QueuePolicy {
        self.queues.get(name).cloned().unwrap_or_default()
    }

    /// Settings from a profile (or none) with `over` on top.
    pub fn settings(
        &self,
        profile: Option<&str>,
        over: Option<&toml::Table>,
    ) -> Result<Settings, String> {
        let mut layers = Vec::new();
        if let Some(name) = profile {
            layers.push(self.profiles.get(name).ok_or_else(|| {
                let known: Vec<_> = self.profiles.keys().map(String::as_str).collect();
                format!(
                    "no profile named {name} (profiles: {})",
                    if known.is_empty() {
                        "none".into()
                    } else {
                        known.join(", ")
                    }
                )
            })?);
        }
        if let Some(t) = over {
            layers.push(t);
        }
        settings_from(&layers)
    }
}

/// Queue and profile names: letters, digits, `-` and `_`, starting with a letter or digit.
pub fn check_name(kind: &str, name: &str) -> Result<(), String> {
    let ok = name
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphanumeric())
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{kind} name {name:?}: use letters, digits, - and _"
        ))
    }
}

/// Merge setting tables, later ones winning field by field inside `video`, `audio` and
/// `subtitles`, and check the result.
fn settings_from(layers: &[&toml::Table]) -> Result<Settings, String> {
    let mut merged = toml::Table::new();
    for layer in layers {
        for (key, value) in layer.iter() {
            if !SETTING_KEYS.contains(&key.as_str()) {
                return Err(format!(
                    "unknown setting {key:?}; the settings are {}",
                    SETTING_KEYS.join(", ")
                ));
            }
            match (merged.get_mut(key), value) {
                (Some(toml::Value::Table(base)), toml::Value::Table(more)) => {
                    for (k, v) in more {
                        base.insert(k.clone(), v.clone());
                    }
                }
                _ => {
                    merged.insert(key.clone(), value.clone());
                }
            }
        }
    }
    let settings: Settings = toml::Value::Table(merged)
        .try_into()
        .map_err(|e: toml::de::Error| e.to_string())?;
    settings.validate()?;
    Ok(settings)
}

/// A recipe file: one title. Legacy recipes load too, less `[[workers]]` and `[mux]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Recipe {
    pub name: String,
    /// Files and folders, resolved against the recipe's folder.
    pub input: Vec<PathBuf>,
    pub output: PathBuf,
    pub profile: Option<String>,
    /// The recipe's own `video`, `audio`, `subtitles` and `output_name`.
    pub overrides: toml::Table,
    pub output_names: BTreeMap<String, String>,
    /// Names in the place of the files' own, for `output_name` (G22.4).
    pub names: BTreeMap<String, String>,
    pub tools: Tools,
    /// Notes for the user about legacy keys that were read and ignored.
    pub notes: Vec<String>,
}

impl Recipe {
    pub fn parse(text: &str, origin: &str, base: &Path) -> Result<Recipe, ConfigError> {
        let mut table: toml::Table =
            toml::from_str(text).map_err(|e| invalid(origin, e.to_string()))?;
        let mut notes = Vec::new();
        for key in ["workers", "mux"] {
            if table.contains_key(key) {
                return Err(invalid(
                    origin,
                    format!(
                        "[{key}] belongs to the fleet now, not to a recipe: set hosts, slots and scratch in hosts.toml and xdis.toml (plan.md §4.7), and remove it here"
                    ),
                ));
            }
        }
        if table.remove("index").is_some() {
            notes.push(
                "[index] is ignored: one host builds each index and the others copy it".into(),
            );
        }
        if table.remove("buffer_episodes").is_some() {
            notes.push(
                "buffer_episodes is ignored: lookahead is the queue's `open` and `prepare_ahead`"
                    .into(),
            );
        }
        let take_string =
            |table: &mut toml::Table, key: &str| -> Result<Option<String>, ConfigError> {
                match table.remove(key) {
                    None => Ok(None),
                    Some(toml::Value::String(s)) => Ok(Some(s)),
                    Some(_) => Err(invalid(origin, format!("{key} must be a string"))),
                }
            };
        let name = take_string(&mut table, "name")?
            .ok_or_else(|| invalid(origin, "a recipe needs a name"))?;
        if name.trim().is_empty() || name.chars().any(char::is_control) {
            return Err(invalid(origin, "name must be one nonempty line"));
        }
        let output = take_string(&mut table, "output")?
            .ok_or_else(|| invalid(origin, "a recipe needs an output folder"))?;
        let profile = take_string(&mut table, "profile")?;
        let input = match table.remove("input") {
            Some(toml::Value::Array(items)) if !items.is_empty() => items
                .into_iter()
                .map(|v| match v {
                    toml::Value::String(s) => Ok(base.join(s)),
                    _ => Err(invalid(origin, "input must be a list of paths")),
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(toml::Value::String(s)) => vec![base.join(s)],
            _ => {
                return Err(invalid(
                    origin,
                    "a recipe needs input: a list of files and folders",
                ));
            }
        };
        let output_names: BTreeMap<String, String> = match table.remove("output_names") {
            None => BTreeMap::new(),
            Some(v) => v
                .try_into()
                .map_err(|e: toml::de::Error| invalid(origin, format!("output_names: {e}")))?,
        };
        let names: BTreeMap<String, String> = match table.remove("names") {
            None => BTreeMap::new(),
            Some(v) => v
                .try_into()
                .map_err(|e: toml::de::Error| invalid(origin, format!("names: {e}")))?,
        };
        let tools: Tools = match table.remove("tools") {
            None => Tools::default(),
            Some(v) => {
                let mut t = match v {
                    toml::Value::Table(t) => t,
                    _ => return Err(invalid(origin, "[tools] must be a table")),
                };
                // Legacy's per-recipe tool names that the runtime bundle now covers.
                for legacy in ["python", "remote_ffmpeg", "remote_ffprobe", "qtgmc_runtime"] {
                    if let Some(v) = t.remove(legacy) {
                        if legacy == "qtgmc_runtime" && !t.contains_key("runtime") {
                            t.insert("runtime".into(), v);
                        }
                        notes.push(format!("tools.{legacy} is read as the runtime bundle"));
                    }
                }
                toml::Value::Table(t)
                    .try_into()
                    .map_err(|e: toml::de::Error| invalid(origin, format!("[tools]: {e}")))?
            }
        };
        let mut overrides = toml::Table::new();
        for key in SETTING_KEYS {
            if let Some(v) = table.remove(*key) {
                overrides.insert((*key).to_string(), v);
            }
        }
        if let Some(key) = table.keys().next() {
            return Err(invalid(origin, format!("unknown key {key:?}")));
        }
        settings_from(&[&overrides]).map_err(|m| invalid(origin, m))?;
        for (source, target) in &output_names {
            crate::naming::check_output_name(target)
                .map_err(|m| invalid(origin, format!("output_names[{source:?}]: {m}")))?;
        }
        for (source, name) in &names {
            crate::naming::check_output_name(&format!("{name}.mkv"))
                .map_err(|m| invalid(origin, format!("names[{source:?}]: {m}")))?;
        }
        Ok(Recipe {
            name,
            input,
            output: base.join(output),
            profile,
            overrides,
            output_names,
            names,
            tools,
            notes,
        })
    }

    pub fn load(path: &Path) -> Result<Recipe, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.into(),
            source,
        })?;
        // The coordinator runs elsewhere, so nothing in a title may stay relative to this folder.
        let full = std::path::absolute(path).map_err(|source| ConfigError::Io {
            path: path.into(),
            source,
        })?;
        let base = full.parent().unwrap_or(Path::new("/"));
        Recipe::parse(&text, &path.display().to_string(), base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{AudioMode, Deinterlace, SubtitleMode};

    const CONFIG: &str = r#"
[queue.docs]
weight = 3
open = 2
profile = "documentary"

[profile.documentary]
video = { deinterlace = "qtgmc", crf = 23 }
audio = { mode = "opus", tracks = [0] }
subtitles = { mode = "tesseract" }
output_name = "{title}.S{season:02}E{episode:02}.{episode_name}.{height}p.BluRay.AV1.Opus.{channels}-XDiS.mkv"
"#;

    #[test]
    fn a_recipe_overrides_its_profile_field_by_field() {
        let config = Config::parse(CONFIG, "xdis.toml").unwrap();
        let recipe = Recipe::parse(
            "name = \"X\"\ninput = [\"in\"]\noutput = \"out\"\nprofile = \"documentary\"\nvideo = { crf = 20 }\n",
            "x.toml",
            Path::new("/r"),
        )
        .unwrap();
        let s = config
            .settings(recipe.profile.as_deref(), Some(&recipe.overrides))
            .unwrap();
        assert_eq!(s.video.crf, 20);
        assert_eq!(s.video.deinterlace, Deinterlace::Qtgmc);
        assert_eq!(s.audio.tracks, Some(vec![0]));
        assert_eq!(s.subtitles.mode, SubtitleMode::Tesseract);
        assert_eq!(recipe.input, vec![PathBuf::from("/r/in")]);
        assert_eq!(recipe.output, PathBuf::from("/r/out"));
        assert_eq!(config.queue("docs").weight, 3);
        assert_eq!(config.queue("other"), QueuePolicy::default());
    }

    #[test]
    fn legacy_recipes_load_less_their_fleet() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../xdis/examples/video");
        let mut text = std::fs::read_to_string(base.join("world-at-war.toml")).unwrap();
        let err = Recipe::parse(&text, "w.toml", &base)
            .unwrap_err()
            .to_string();
        assert!(err.contains("[workers] belongs to the fleet"), "{err}");
        text.truncate(text.find("[[workers]]").unwrap());
        let r = Recipe::parse(&text, "w.toml", &base).unwrap();
        assert_eq!(r.name, "The World at War");
        assert_eq!(r.tools.runtime.as_deref(), Some("~/.local/share/xdis-war"));
        let s = Config::default()
            .settings(None, Some(&r.overrides))
            .unwrap();
        assert_eq!(s.audio.mode, AudioMode::Copy);
        assert_eq!(s.audio.tracks, Some(vec![0, 1]));

        let text = std::fs::read_to_string(base.join("vietnam-war.toml")).unwrap();
        let text = &text[..text.find("[[workers]]").unwrap()];
        let r = Recipe::parse(text, "v.toml", &base).unwrap();
        assert!(r.notes.iter().any(|n| n.contains("buffer_episodes")));
    }

    #[test]
    fn errors_name_what_is_wrong() {
        let e = Config::parse("[profile.p]\nvideo = { crf = 99 }\n", "c")
            .unwrap_err()
            .to_string();
        assert!(e.contains("profile p") && e.contains("crf"), "{e}");
        let e = Config::parse("[profile.p]\nvidoe = {}\n", "c")
            .unwrap_err()
            .to_string();
        assert!(e.contains("vidoe"), "{e}");
        let e = Config::parse("[queue.q]\nprofile = \"none\"\n", "c")
            .unwrap_err()
            .to_string();
        assert!(e.contains("no profile"), "{e}");
        let e = Config::default()
            .settings(Some("missing"), None)
            .unwrap_err();
        assert!(e.contains("no profile named missing"), "{e}");
        let e = Recipe::parse(
            "name=\"a\"\ninput=[\"i\"]\noutput=\"o\"\nextra=1\n",
            "r",
            Path::new("/"),
        )
        .unwrap_err();
        assert!(e.to_string().contains("extra"));
    }
}
