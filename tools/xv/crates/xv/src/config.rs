//! Where xv keeps its files, and `config.toml` (XV-003).
//!
//! | OS | Directory |
//! |---|---|
//! | Linux | `$XDG_CONFIG_HOME/xv`, usually `~/.config/xv` |
//! | macOS | `~/Library/Application Support/xv` |
//! | Windows | `%APPDATA%\xv` |
//!
//! `--config-dir` or `XV_CONFIG_DIR` replaces it, which tests and the lab use to keep identities
//! apart. The directory and everything secret in it are private to the user: mode 0700/0600 on
//! Unix, the per-user profile's ACL on Windows.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::exit::{Code, fail};

/// The directories xv uses. Libraries are given these paths; they never look them up.
#[derive(Debug, Clone)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    pub fn resolve(override_dir: Option<PathBuf>) -> Result<Self> {
        let root = match override_dir {
            Some(dir) => dir,
            None => directories::BaseDirs::new()
                .context("cannot find this user's home directory")?
                .config_dir()
                .join("xv"),
        };
        Ok(Self { root })
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    /// The viewer's identity and the hosts it has pinned.
    pub fn viewer_dir(&self) -> PathBuf {
        self.root.join("viewer")
    }

    /// The server's identity and the devices it trusts.
    pub fn server_dir(&self) -> PathBuf {
        self.root.join("server")
    }

    /// Creates `dir` (and the root) private to this user, and returns it.
    pub fn ensure(&self, dir: &Path) -> io::Result<PathBuf> {
        create_private_dir(&self.root)?;
        create_private_dir(dir)?;
        Ok(dir.to_path_buf())
    }
}

/// Creates a directory and its parents; the directory itself is made owner-only.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Writes a file readable only by this user, replacing any old one atomically.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// `config.toml`. Every key is optional; a flag on the command line wins over the file.
#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub viewer: ViewerDefaults,
    pub server: ServerDefaults,
    /// Per saved host, by name: overrides `[viewer]` for that host (XV-204).
    pub hosts: BTreeMap<String, ViewerDefaults>,
    pub modes: ModeProfiles,
    pub(crate) shortcuts: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Work,
    Play,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Work => "work",
            Self::Play => "play",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Work => Self::Play,
            Self::Play => Self::Work,
        }
    }
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ModeProfiles {
    pub work: ViewerDefaults,
    pub play: ViewerDefaults,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum KeyMap {
    Preset(KeyMapPreset),
    Keys(BTreeMap<String, String>),
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum KeyMapPreset {
    MacToLinux,
}

impl KeyMap {
    pub(crate) fn compile(&self) -> Result<BTreeMap<u16, u16>> {
        use xv_keymap::evdev;
        match self {
            Self::Preset(KeyMapPreset::MacToLinux) => Ok(BTreeMap::from([
                (evdev::KEY_LEFTMETA, evdev::KEY_LEFTCTRL),
                (evdev::KEY_LEFTCTRL, evdev::KEY_LEFTMETA),
                (evdev::KEY_RIGHTMETA, evdev::KEY_RIGHTCTRL),
                (evdev::KEY_RIGHTCTRL, evdev::KEY_RIGHTMETA),
            ])),
            Self::Keys(keys) => {
                let code = |name: &str| {
                    xv_keymap::winit_table()
                        .iter()
                        .find_map(|(key, code)| (format!("{key:?}") == name).then_some(*code))
                        .ok_or_else(|| {
                            fail(
                                Code::Usage,
                                format!("unknown physical key {name:?} in the viewer keymap"),
                            )
                        })
                };
                keys.iter()
                    .map(|(from, to)| Ok((code(from)?, code(to)?)))
                    .collect()
            }
        }
    }
}

#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ViewerDefaults {
    /// The profile to start with. Not for [modes.work] or [modes.play].
    pub mode: Option<Mode>,
    /// App to start when selecting the host itself in the launcher.
    pub launch_app: Option<String>,
    /// A display number, or "all".
    pub display: Option<String>,
    pub codec: Option<String>,
    pub bit_depth: Option<u8>,
    /// For example "20M".
    pub bitrate: Option<String>,
    pub fps: Option<u32>,
    pub view_only: Option<bool>,
    pub audio: Option<bool>,
    /// Part of an output device's name; `--audio-device list` shows them.
    pub audio_device: Option<String>,
    pub fullscreen: Option<bool>,
    /// How the picture fits the window.
    pub scaling: Option<xv_viewer::render::Scaling>,
    /// Prefer immediate presentation when supported by the GPU and display.
    pub immediate: Option<bool>,
    /// Minimum adaptive audio buffer, in milliseconds.
    pub audio_buffer_ms: Option<u16>,
    pub gamepads: Option<bool>,
    /// Let the server hear this computer's microphone (BL-215).
    pub mic: Option<bool>,
    pub menu_buttons: Option<[String; 2]>,
    pub menu_hold_ms: Option<u16>,
    pub remote: Option<crate::remote::PeerConfig>,
    /// A preset name or an inline table of physical key names.
    pub keymap: Option<KeyMap>,
    pub clipboard: Option<bool>,
    pub clipboard_background: Option<bool>,
    /// Keep the last 30 seconds of a session, for Ctrl+Alt+Shift+I to save.
    pub instant_replay: Option<bool>,
    /// Where replays go. The default is "xv" in your videos folder.
    pub replay_folder: Option<std::path::PathBuf>,
    /// Commands to run when a session starts and ends (BL-305).
    pub hooks: Option<crate::hooks::Hooks>,
}

pub struct ViewerProfile {
    pub mode: Mode,
    pub settings: ViewerDefaults,
    pub sources: BTreeMap<&'static str, String>,
}

#[derive(Debug, Default, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ServerDefaults {
    pub port: Option<u16>,
    pub bind: Option<String>,
    pub name: Option<String>,
    pub view_only: Option<bool>,
    pub audio: Option<bool>,
    pub clipboard: Option<bool>,
    /// Omit to lock only after viewing from outside the host's LAN.
    pub lock_on_leave: Option<bool>,
    /// The folder devices with the files grant can list, take from and add to: Downloads unless set.
    pub files_folder: Option<PathBuf>,
    pub remote: Option<crate::remote::ServerConfig>,
    /// Commands to run when a viewer connects, takes control and leaves (BL-305).
    pub hooks: Option<crate::hooks::Hooks>,
    /// The VA-API device to encode on, default /dev/dri/renderD128.
    pub render_node: Option<String>,
    /// HDR10 mastering and content-light metadata for the captured content.
    pub hdr_metadata: Option<streetlight_proto::hdr::Metadata>,
}

impl Config {
    /// Reads `path`; a missing file is an empty config.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text)
                .map_err(|e| fail(Code::Usage, format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        let config: Self = toml::from_str(text)?;
        if config.modes.work.mode.is_some() || config.modes.play.mode.is_some() {
            return Err(serde::de::Error::custom(
                "mode goes in [viewer] or [hosts.NAME], not in [modes]",
            ));
        }
        xv_ctl::shortcuts::Shortcuts::parse(&config.shortcuts).map_err(serde::de::Error::custom)?;
        Ok(config)
    }

    pub(crate) fn session_shortcuts(&self) -> xv_ctl::shortcuts::Shortcuts {
        xv_ctl::shortcuts::Shortcuts::parse(&self.shortcuts).expect("shortcuts validated at load")
    }

    pub(crate) fn shortcut_overridden(&self, key: &str) -> bool {
        self.shortcuts.contains_key(key)
    }

    /// A host can override its chosen mode, which in turn overrides general viewer settings.
    pub fn viewer_profile(&self, host: &str, mode: Option<Mode>) -> ViewerProfile {
        let host_section = format!("[hosts.{host}]");
        let (mode, source) = [
            (mode, "command line"),
            (self.hosts.get(host).and_then(|h| h.mode), &host_section),
            (self.viewer.mode, "[viewer]"),
        ]
        .into_iter()
        .find_map(|(mode, source)| Some((mode?, source)))
        .unwrap_or((Mode::default(), "built-in default"));
        let mut sources = BTreeMap::from([("mode", source.to_string())]);
        let play = mode == Mode::Play;
        let named = match mode {
            Mode::Work => &self.modes.work,
            Mode::Play => &self.modes.play,
        };
        let mode_section = format!("[modes.{}]", mode.name());
        let fallback = format!("built-in {} profile", mode.name());
        let layers = [
            (self.hosts.get(host), host_section.as_str()),
            (Some(named), mode_section.as_str()),
            (Some(&self.viewer), "[viewer]"),
        ];
        macro_rules! resolve {
            ($key:ident, $default:expr) => {{
                let (value, source) = layers
                    .iter()
                    .find_map(|(layer, source)| {
                        layer
                            .and_then(|layer| layer.$key.as_ref().cloned())
                            .map(|value| (Some(value), *source))
                    })
                    .unwrap_or(($default, fallback.as_str()));
                sources.insert(stringify!($key), source.into());
                value
            }};
        }
        let settings = ViewerDefaults {
            mode: Some(mode),
            launch_app: resolve!(launch_app, None),
            scaling: resolve!(scaling, None),
            display: resolve!(display, None),
            codec: resolve!(codec, Some("auto".into())),
            bit_depth: resolve!(bit_depth, Some(8)),
            bitrate: resolve!(bitrate, Some("20M".into())),
            fps: resolve!(fps, (!play).then_some(60)),
            view_only: resolve!(view_only, Some(false)),
            audio: resolve!(audio, Some(true)),
            audio_device: resolve!(audio_device, None),
            fullscreen: resolve!(fullscreen, Some(false)),
            immediate: resolve!(immediate, Some(play)),
            audio_buffer_ms: resolve!(audio_buffer_ms, Some(if play { 10 } else { 20 })),
            gamepads: resolve!(gamepads, Some(play)),
            mic: resolve!(mic, Some(false)),
            menu_buttons: resolve!(menu_buttons, None),
            menu_hold_ms: resolve!(menu_hold_ms, None),
            remote: resolve!(remote, None),
            keymap: resolve!(keymap, None),
            clipboard: resolve!(clipboard, Some(true)),
            clipboard_background: resolve!(clipboard_background, Some(false)),
            instant_replay: resolve!(instant_replay, Some(false)),
            replay_folder: resolve!(replay_folder, None),
            hooks: resolve!(hooks, None),
        };
        ViewerProfile {
            mode,
            settings,
            sources,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_can_start_in_play_mode() {
        let config = Config::parse(
            "[viewer]\nscaling = \"fill\"\n[hosts.tower]\nmode = \"play\"\nscaling = \"actual\"",
        )
        .unwrap();
        let tower = config.viewer_profile("tower", None);
        assert_eq!(tower.mode, Mode::Play);
        assert_eq!(tower.sources["mode"], "[hosts.tower]");
        assert_eq!(
            tower.settings.scaling,
            Some(xv_viewer::render::Scaling::Actual)
        );
        assert_eq!(
            config.viewer_profile("tower", Some(Mode::Work)).mode,
            Mode::Work
        );
        assert_eq!(config.viewer_profile("desk", None).mode, Mode::Work);
        assert!(Config::parse("[modes.play]\nmode = \"work\"").is_err());
    }

    #[test]
    fn missing_file_is_empty_config() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            Config::load(&dir.path().join("config.toml")).unwrap(),
            Config::default()
        );
    }

    #[test]
    fn host_section_overrides_viewer() {
        let config = Config::parse(
            r#"
            [viewer]
            codec = "h264"
            fps = 60

            [server]
            port = 47820

            [hosts.desk]
            fps = 30
            display = "all"
            "#,
        )
        .unwrap();
        assert_eq!(config.server.port, Some(47820));
        let desk = config.viewer_profile("desk", None).settings;
        assert_eq!(
            (desk.codec.as_deref(), desk.fps, desk.display.as_deref()),
            (Some("h264"), Some(30), Some("all"))
        );
        assert_eq!(config.viewer_profile("other", None).settings.fps, Some(60));
    }

    #[test]
    fn each_mode_setting_reports_the_layer_that_supplied_it() {
        let config = Config::parse(
            r#"
            [viewer]
            bitrate = "12M"
            [modes.play]
            fps = 90
            audio_buffer_ms = 15
            [hosts.desk]
            fps = 75
            "#,
        )
        .unwrap();
        let play = config.viewer_profile("desk", Some(Mode::Play));
        assert_eq!(play.settings.fps, Some(75));
        assert_eq!(play.settings.immediate, Some(true));
        assert_eq!(play.settings.audio_buffer_ms, Some(15));
        assert_eq!(play.sources["fps"], "[hosts.desk]");
        assert_eq!(play.sources["audio_buffer_ms"], "[modes.play]");
        assert_eq!(play.sources["bitrate"], "[viewer]");
        assert_eq!(play.sources["immediate"], "built-in play profile");
        assert_eq!(play.sources["mode"], "command line");

        let work = config.viewer_profile("other", None);
        assert_eq!(work.mode, Mode::Work);
        assert_eq!(work.settings.fps, Some(60));
        assert_eq!(work.settings.immediate, Some(false));
        assert_eq!(work.settings.audio_buffer_ms, Some(20));
        assert_eq!(
            config
                .viewer_profile("other", Some(Mode::Play))
                .settings
                .fps,
            Some(90)
        );
        assert_eq!(
            Config::default()
                .viewer_profile("other", Some(Mode::Play))
                .settings
                .fps,
            None
        );
    }

    #[test]
    fn unknown_keys_are_errors_with_the_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[viewer]\nfsp = 60\n").unwrap();
        let err = Config::load(&path).unwrap_err();
        let text = format!("{err:#}");
        assert!(
            text.contains("config.toml") && text.contains("fsp"),
            "{text}"
        );
        assert_eq!(crate::exit::code_of(&err), 1);
    }

    #[test]
    fn write_private_replaces_and_is_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::resolve(Some(dir.path().join("xv"))).unwrap();
        let viewer = paths.ensure(&paths.viewer_dir()).unwrap();
        let file = viewer.join("secret");
        write_private(&file, b"one").unwrap();
        write_private(&file, b"two").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"two");
        assert_eq!(
            std::fs::read_dir(&viewer).unwrap().count(),
            1,
            "no temporary file left behind"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&file), 0o600);
            assert_eq!(mode(&viewer), 0o700);
            assert_eq!(mode(&paths.root), 0o700);
        }
    }
}
#[test]
fn host_keymap_overrides_mode_and_builtin_swaps_both_modifier_pairs() {
    use xv_keymap::evdev as key;
    let config = Config::parse(
        r#"
            [viewer]
            keymap = "mac-to-linux"

            [modes.play]
            keymap = {}

            [hosts.desk]
            keymap = { CapsLock = "Escape", ControlRight = "ControlLeft" }
        "#,
    )
    .unwrap();
    let home = config.viewer_profile("other", Some(Mode::Work));
    let map = home.settings.keymap.unwrap().compile().unwrap();
    assert_eq!(map[&key::KEY_LEFTMETA], key::KEY_LEFTCTRL);
    assert_eq!(map[&key::KEY_RIGHTCTRL], key::KEY_RIGHTMETA);
    let play = config.viewer_profile("other", Some(Mode::Play));
    assert!(play.settings.keymap.unwrap().compile().unwrap().is_empty());
    let desk = config.viewer_profile("desk", Some(Mode::Play));
    assert_eq!(desk.sources["keymap"], "[hosts.desk]");
    let map = desk.settings.keymap.unwrap().compile().unwrap();
    assert_eq!(map[&key::KEY_RIGHTCTRL], key::KEY_LEFTCTRL);
    assert!(map.values().any(|&code| code == key::KEY_ESC));
    assert!(
        KeyMap::Keys(BTreeMap::from([("Typo".into(), "Escape".into())]))
            .compile()
            .is_err()
    );
}
