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
use serde::Deserialize;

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
}

#[derive(Debug, Default, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ViewerDefaults {
    /// A display number, or "all".
    pub display: Option<String>,
    pub codec: Option<String>,
    /// For example "20M".
    pub bitrate: Option<String>,
    pub fps: Option<u32>,
    pub view_only: Option<bool>,
    pub audio: Option<bool>,
    /// Part of an output device's name; `--audio-device list` shows them.
    pub audio_device: Option<String>,
    pub fullscreen: Option<bool>,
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
    /// The VA-API device to encode on, default /dev/dri/renderD128.
    pub render_node: Option<String>,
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
        toml::from_str(text)
    }

    /// The viewer defaults for one host: its own section over `[viewer]`.
    pub fn viewer_for(&self, host: &str) -> ViewerDefaults {
        let base = self.viewer.clone();
        let Some(h) = self.hosts.get(host) else {
            return base;
        };
        ViewerDefaults {
            display: h.display.clone().or(base.display),
            codec: h.codec.clone().or(base.codec),
            bitrate: h.bitrate.clone().or(base.bitrate),
            fps: h.fps.or(base.fps),
            view_only: h.view_only.or(base.view_only),
            audio: h.audio.or(base.audio),
            audio_device: h.audio_device.clone().or(base.audio_device),
            fullscreen: h.fullscreen.or(base.fullscreen),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let desk = config.viewer_for("desk");
        assert_eq!(
            (desk.codec.as_deref(), desk.fps, desk.display.as_deref()),
            (Some("h264"), Some(30), Some("all"))
        );
        assert_eq!(config.viewer_for("other").fps, Some(60));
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
