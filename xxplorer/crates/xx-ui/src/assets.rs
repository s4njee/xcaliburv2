//! Bundled assets: the design's line icons (path data copied from `design/*.dc.html`), the owner's
//! badges (blue `cloud*` and `lock-badge`, and the `metal/` set in a shade for dark and one for
//! light backgrounds; drawn in their own colours by `widgets::badge_icon`)
//! and the Flat paper, Soft 3D, Sonoma and Graphite kind icon sets (`assets/kind-icons`, embedded by `build.rs`;
//! plan §6.2).

use std::borrow::Cow;

use gpui::{App, AssetSource, Result, SharedString};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        &[$((concat!("icons/", $name, ".svg"),
             include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/", $name, ".svg")) as &[u8])),*]
    };
}

const FILES: &[(&str, &[u8])] = icons!(
    "airdrop",
    "share",
    "archive",
    "arrow-up",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "chevron-up",
    "check",
    "circle-check",
    "clock",
    "star",
    "star-filled",
    "close",
    "cloud",
    "cloud-alert",
    "cloud-download",
    "cloud-line",
    "cloud-off",
    "cloud-upload",
    "cloud-waiting",
    "columns",
    "copy",
    "download",
    "drive",
    "eject",
    "file",
    "file-code",
    "file-text",
    "folder",
    "folder-filled",
    "folder-tree",
    "folder-line",
    "folder-line-thin",
    "folder-plus",
    "gallery-view",
    "globe",
    "grid",
    "grip",
    "home",
    "image",
    "keyboard",
    "link",
    "list",
    "lock",
    "laptop",
    "lock-badge",
    "maximize",
    "metal/cloud-dark",
    "metal/cloud-light",
    "metal/cloud-alert-dark",
    "metal/cloud-alert-light",
    "metal/cloud-download-dark",
    "metal/cloud-download-light",
    "metal/cloud-off-dark",
    "metal/cloud-off-light",
    "metal/cloud-upload-dark",
    "metal/cloud-upload-light",
    "metal/cloud-waiting-dark",
    "metal/cloud-waiting-light",
    "metal/lock-badge-dark",
    "metal/lock-badge-light",
    "minimize",
    "monitor",
    "music",
    "palette",
    "pause",
    "play",
    "retry",
    "exclamation",
    "pencil",
    "question",
    "file-audio",
    "more",
    "minus",
    "plus",
    "pointer",
    "printer",
    "usb-stick",
    "sd-card",
    "disc",
    "disk-image",
    "history",
    "scissors",
    "search",
    "send",
    "server",
    "sidebar",
    "split-close",
    "split-open",
    "sliders",
    "tag",
    "terminal",
    "treemap",
    "trash",
    "users",
    "video",
);

include!(concat!(env!("OUT_DIR"), "/kind_icons.rs"));

/// The app's own icon, for the About dialog (B20).
const APP_ICON: &[u8] =
    include_bytes!("../../../assets/icons/hicolor/256x256/apps/dev.xxplorer.Xxplorer.png");

/// Pixel sizes each kind icon set ships in.
pub const KIND_SIZES: [u32; 4] = [32, 64, 128, 256];

/// The asset path of kind icon `name` in `set` for drawing at `size` logical px: the smallest
/// shipped size at least twice as big (sharp on a 2× display), else the largest.
pub fn kind_icon(set: &str, name: &str, size: f32) -> SharedString {
    let want = (size * 2.).ceil() as u32;
    let px = KIND_SIZES
        .into_iter()
        .find(|s| *s >= want)
        .unwrap_or(KIND_SIZES[KIND_SIZES.len() - 1]);
    format!("kind-icons/{set}/{px}/{name}.png").into()
}

/// The fonts, bundled by the Blackbird kit: Geist, and IBM Plex Sans in Blackbird.
pub use blackbird::fonts::{MONO, PLEX_SANS, SANS};

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == "app-icon.png" {
            return Ok(Some(Cow::Borrowed(APP_ICON)));
        }
        if path.starts_with("kind-icons/") {
            return Ok(KIND_ICONS
                .binary_search_by(|(p, _)| (*p).cmp(path))
                .ok()
                .map(|i| Cow::Borrowed(KIND_ICONS[i].1)));
        }
        Ok(FILES
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(FILES
            .iter()
            .chain(KIND_ICONS)
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

pub fn load_fonts(cx: &mut App) {
    if let Err(e) = blackbird::fonts::load(cx) {
        eprintln!("xxplorer: loading bundled fonts failed: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An icon that isn't in [`FILES`] draws nothing, without an error.
    #[test]
    fn every_icon_in_the_folder_is_bundled() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons");
        for entry in std::fs::read_dir(folder).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            if name.ends_with(".svg") {
                let path = format!("icons/{name}");
                assert!(FILES.iter().any(|(file, _)| *file == path), "{path}");
            }
        }
    }

    #[test]
    fn every_icon_is_valid_svg_markup() {
        for (path, bytes) in FILES {
            let text = std::str::from_utf8(bytes).expect("utf-8");
            assert!(text.starts_with("<svg"), "{path}");
            assert!(text.trim_end().ends_with("</svg>"), "{path}");
        }
    }

    #[test]
    fn every_kind_icon_ships_in_every_set_and_all_sizes() {
        let sets: Vec<&str> = xx_core::IconStyle::ALL
            .into_iter()
            .filter_map(xx_core::IconStyle::bundled_set)
            .collect();
        assert_eq!(sets, ["flat", "soft3d", "sonoma", "graphite"]);
        for set in &sets {
            for size in KIND_SIZES {
                for name in xx_desktop::kind_icons::NAMES {
                    let path = format!("kind-icons/{set}/{size}/{name}.png");
                    let bytes = Assets
                        .load(&path)
                        .unwrap()
                        .unwrap_or_else(|| panic!("{path}"));
                    assert!(bytes.starts_with(b"\x89PNG"), "{path}");
                }
            }
        }
        let shipped = KIND_SIZES.len() * sets.len() * xx_desktop::kind_icons::NAMES.len();
        assert_eq!(
            KIND_ICONS.len(),
            shipped,
            "icons in assets/kind-icons but not in NAMES"
        );
    }

    #[test]
    fn kind_icon_picks_a_size_for_hidpi() {
        assert_eq!(
            kind_icon("flat", "folder", 16.),
            "kind-icons/flat/32/folder.png"
        );
        assert_eq!(
            kind_icon("flat", "folder", 20.),
            "kind-icons/flat/64/folder.png"
        );
        assert_eq!(
            kind_icon("soft3d", "unknown", 112.),
            "kind-icons/soft3d/256/unknown.png"
        );
        assert_eq!(
            kind_icon("soft3d", "unknown", 256.),
            "kind-icons/soft3d/256/unknown.png"
        );
    }

    #[test]
    fn lookup_by_path() {
        assert!(Assets.load("icons/folder.svg").unwrap().is_some());
        assert!(Assets.load("icons/nope.svg").unwrap().is_none());
    }
}
