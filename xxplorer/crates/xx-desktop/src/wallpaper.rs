//! Set as Wallpaper (V16): Plasma's own `plasma-apply-wallpaperimage`, offered on Plasma only and
//! only when no installed service menu already offers it.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::servicemenus::ServiceMenu;

/// Plasma's command that sets the image wallpaper of every screen.
pub const TOOL: &str = "plasma-apply-wallpaperimage";

/// Types Plasma's image wallpaper shows (through Qt's image plugins and KImageFormats).
const IMAGES: &[&str] = &[
    "image/jpeg",
    "image/png",
    "image/webp",
    "image/gif",
    "image/bmp",
    "image/tiff",
    "image/svg+xml",
    "image/avif",
    "image/heif",
    "image/jxl",
];

/// The tool, when the desktop is Plasma and the tool is installed.
pub fn plasma_tool() -> Option<PathBuf> {
    let desktops = crate::xdg::current_desktops();
    if !desktops.iter().any(|desktop| desktop == "kde") {
        return None;
    }
    find(TOOL, std::env::var_os("PATH")?)
}

fn find(program: &str, path: std::ffi::OsString) -> Option<PathBuf> {
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// The image can be a wallpaper.
pub fn shows(mime: &str) -> bool {
    IMAGES.contains(&mime)
}

/// Whether a service menu already sets the wallpaper: it runs Plasma's tool, or an action is
/// named for it, as third-party ones are ("Set as Wallpaper").
pub fn offered_by(menu: &ServiceMenu) -> bool {
    menu.actions.iter().any(|action| {
        action
            .exec
            .as_deref()
            .is_some_and(|exec| exec.contains(TOOL))
            || action.name.to_lowercase().contains("wallpaper")
    })
}

/// Sets `image` as every screen's wallpaper. The error is what the tool said.
pub fn set(tool: &Path, image: &Path) -> Result<(), String> {
    let output = Command::new(tool)
        .arg(image)
        .output()
        .map_err(|error| format!("couldn't run {TOOL}: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let said = said.trim();
    Err(if said.is_empty() {
        format!("{TOOL} failed ({})", output.status)
    } else {
        said.lines().last().unwrap_or(said).to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_tool_is_found_on_the_path_and_its_complaint_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(find(TOOL, dir.path().into()), None);
        let tool = dir.path().join(TOOL);
        std::fs::write(
            &tool,
            "#!/bin/sh\n[ -f \"$1\" ] && echo \"$1\" > \"$(dirname \"$0\")/set\" && exit 0\necho 'not an image' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find(TOOL, dir.path().into()), Some(tool.clone()));
        let image = dir.path().join("sky.jpg");
        std::fs::write(&image, b"jpeg").unwrap();
        assert_eq!(set(&tool, &image), Ok(()));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("set"))
                .unwrap()
                .trim(),
            image.to_str().unwrap()
        );
        assert_eq!(
            set(&tool, &dir.path().join("gone.jpg")),
            Err("not an image".into())
        );
    }

    #[test]
    fn photos_and_drawings_can_be_wallpapers_and_documents_cannot() {
        assert!(shows("image/jpeg") && shows("image/svg+xml"));
        assert!(!shows("application/pdf") && !shows("image/x-canon-cr2"));
    }
}
