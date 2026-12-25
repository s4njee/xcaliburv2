//! Settings and state for the xxv desktop app.

pub mod diagnostics;
pub mod games;
mod json_process;
pub mod machines;
pub mod session;
pub mod settings;
pub mod sharing;
pub mod transfers;

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub use blackbird_tokens::{BackgroundTint, Choice};
use toml_edit::{DocumentMut, Value};

pub const APP_ID: &str = "dev.xxv.Xxv";

fn xv_command() -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        let bundled = std::env::current_exe()
            .ok()
            .map(|exe| exe.with_file_name("xv.exe"))
            .filter(|exe| exe.is_file());
        let mut command = std::process::Command::new(bundled.unwrap_or_else(|| "xv".into()));
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        command
    }
    #[cfg(not(windows))]
    std::process::Command::new("xv")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Appearance {
    pub theme: Choice,
    pub background: BackgroundTint,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: Choice::System,
            background: BackgroundTint::Red,
        }
    }
}

impl Appearance {
    pub fn config_path() -> Option<PathBuf> {
        x_config::config_home_in(&x_config::process_env)
            .map(|dir| dir.join(x_config::SUITE).join("xxv.toml"))
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let doc = read_config(path)?;
        let defaults = Self::default();
        Ok(Self {
            theme: doc
                .get("theme")
                .and_then(|item| item.as_str())
                .and_then(Choice::from_token)
                .unwrap_or(defaults.theme),
            background: doc
                .get("background")
                .and_then(|item| item.as_str())
                .and_then(BackgroundTint::from_token)
                .unwrap_or(defaults.background),
        })
    }

    /// Save just the keys selected by the caller, keeping comments and other settings.
    pub fn save(
        path: &Path,
        theme: Option<Choice>,
        background: Option<BackgroundTint>,
    ) -> io::Result<()> {
        edit_config(path, |doc| {
            for (key, token) in [
                ("theme", theme.map(Choice::token)),
                ("background", background.map(BackgroundTint::token)),
            ] {
                if let Some(token) = token {
                    let mut next = Value::from(token);
                    if let Some(old) = doc.get(key).and_then(|item| item.as_value()) {
                        *next.decor_mut() = old.decor().clone();
                    }
                    doc[key] = next.into();
                }
            }
        })
    }
}

fn edit_config(path: &Path, edit: impl FnOnce(&mut DocumentMut)) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    // Lock a separate file so replacing the config never changes the lock's inode.
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("toml.lock"))?;
    lock.lock()?;
    let mut doc = read_config(path)?;
    edit(&mut doc);
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(doc.to_string().as_bytes())?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    Ok(())
}

fn read_config(path: &Path) -> io::Result<DocumentMut> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .parse()
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_reads_defaults_and_preserves_other_settings() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("xxv.toml");
        assert_eq!(Appearance::load(&path).unwrap(), Appearance::default());
        fs::write(
            &path,
            "# Keep this\nother = true\ntheme = 'dark' # keep this, too\n",
        )
        .unwrap();
        Appearance::save(&path, Some(Choice::Blackbird), None).unwrap();
        Appearance::save(&path, None, Some(BackgroundTint::Neutral)).unwrap();
        assert_eq!(
            Appearance::load(&path).unwrap(),
            Appearance {
                theme: Choice::Blackbird,
                background: BackgroundTint::Neutral,
            }
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# Keep this\nother = true"));
        assert!(text.contains("\"blackbird\" # keep this, too"));
    }

    #[test]
    fn saving_leaves_malformed_config_intact() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("xxv.toml");
        fs::write(&path, "background = [").unwrap();
        assert!(Appearance::save(&path, None, Some(BackgroundTint::Red)).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "background = [");
    }
}
