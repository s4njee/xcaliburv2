//! How big everything is in the window (GUI-8). It is a choice of the user at
//! this computer and not of the backup service.

use blackbird::scale;
use gpui::App;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub(crate) const SIZES: [u32; 6] = [80, 90, 100, 115, 130, 150];

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Look {
    /// In percent.
    #[serde(default)]
    scale: Option<u32>,
}

fn file() -> Option<PathBuf> {
    let folder = x_config::Dirs::new()?.config();
    Some(folder.join("xxbackup").join("desktop.json"))
}

/// The size from the environment, for a test, or the one that was chosen.
pub(crate) fn load() {
    let chosen = || {
        let text = std::fs::read(file()?).ok()?;
        let look: Look = serde_json::from_slice(&text).ok()?;
        look.scale.map(|percent| percent as f32 / 100.)
    };
    let set = x_config::var_string("xxbackup", "scale", &[]);
    let set = set.and_then(|percent| scale::from_percent(&percent));
    if let Some(size) = set.or_else(chosen) {
        scale::set(size);
    }
}

pub(crate) fn percent() -> u32 {
    (scale::get() * 100.).round() as u32
}

/// Show everything in this size, and remember it.
pub(crate) fn choose(percent: u32, cx: &mut App) -> Result<(), String> {
    show(percent, cx);
    let file = file().ok_or("HOME is not set, so the size cannot be kept")?;
    save(&file, percent).map_err(|error| format!("{}: {error}", file.display()))
}

fn show(percent: u32, cx: &mut App) {
    if scale::set(percent as f32 / 100.) {
        blackbird::theme::apply(crate::theme::dark(), cx);
        cx.refresh_windows();
    }
}

fn save(file: &std::path::Path, percent: u32) -> std::io::Result<()> {
    let look = Look {
        scale: Some(percent),
    };
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let new = file.with_extension("json.new");
    std::fs::write(&new, serde_json::to_vec(&look)?)?;
    std::fs::rename(new, file)
}

fn autostart() -> Option<PathBuf> {
    let folder = x_config::config_home_in(&x_config::process_env)?;
    Some(folder.join("autostart/dev.xxbackup.Tray.desktop"))
}

/// Whether the tray icon comes with each login.
pub(crate) fn has_tray() -> bool {
    autostart().is_some_and(|file| file.exists())
}

/// Let the tray icon come with each login and now, or no more.
pub(crate) fn set_tray(on: bool) -> Result<(), String> {
    let file = autostart().ok_or("HOME is not set, so this cannot be kept")?;
    let program = crate::link::program("xxbackup-tray");
    let failed = |error| format!("{}: {error}", file.display());
    if !on {
        return std::fs::remove_file(&file).map_err(failed);
    }
    let mut child = std::process::Command::new(&program)
        .stdin(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("{}: {error}", program.display()))?;
    std::thread::spawn(move || child.wait());
    let write = || {
        std::fs::create_dir_all(file.parent().unwrap_or(&file))?;
        std::fs::write(&file, entry(&program.to_string_lossy()))
    };
    write().map_err(failed)
}

/// An entry for the start of the desktop.
fn entry(program: &str) -> String {
    // First as an argument in quotes, and then as text of the file.
    let mut exec = String::new();
    for c in program.chars() {
        match c {
            '\\' => exec.push_str(r"\\\\"),
            '"' | '`' | '$' => exec.extend(['\\', '\\', c]),
            '%' => exec.push_str("%%"),
            c if c.is_control() => {}
            c => exec.push(c),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=xxbackup tray icon\nExec=\"{exec}\"\n\
         Icon=dev.xxbackup.Xxbackup\nNoDisplay=true\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_quoted_for_the_desktop() {
        assert!(entry("/opt/x y/tray").contains("Exec=\"/opt/x y/tray\"\n"));
        assert!(entry("/a$b%").contains(r#"Exec="/a\\$b%%""#));
    }

    #[test]
    fn the_size_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("new/desktop.json");
        save(&file, 115).unwrap();
        save(&file, 130).unwrap();
        let look: Look = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(look.scale, Some(130));
    }
}
