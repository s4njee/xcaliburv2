//! The preview pane's width (S19), for every window, kept in
//! `~/.local/state/xxplorer/preview-width` so the pane reopens as it was last left.

use std::path::{Path, PathBuf};

use gpui::{App, AppContext, Global};

/// Design units: the design's 300, and how far a drag may take it.
pub const DEFAULT: u16 = 300;
pub const MIN: u16 = 220;
pub const MAX: u16 = 720;

struct Width {
    width: u16,
    file: Option<PathBuf>,
}
impl Global for Width {}

pub fn init(cx: &mut App) {
    let file = xx_desktop::xdg::state_home().join("xxplorer/preview-width");
    cx.set_global(Width {
        width: load(&file),
        file: Some(file),
    });
}

/// The design's width when not set up (tests).
pub fn get(cx: &App) -> u16 {
    cx.try_global::<Width>().map_or(DEFAULT, |w| w.width)
}

/// Every window's pane takes `width` now (while dragging); [`save`] writes it down.
pub fn set(width: u16, cx: &mut App) {
    let width = width.clamp(MIN, MAX);
    match cx.try_global::<Width>() {
        Some(w) if w.width == width => {}
        Some(w) => {
            let file = w.file.clone();
            cx.set_global(Width { width, file });
            cx.refresh_windows();
        }
        None => cx.set_global(Width { width, file: None }),
    }
}

/// Remember the width, for the next time the pane opens.
pub fn save(cx: &mut App) {
    let Some(w) = cx.try_global::<Width>() else {
        return;
    };
    let (width, Some(file)) = (w.width, w.file.clone()) else {
        return;
    };
    cx.background_spawn(async move {
        let saved = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&file, format!("{width}\n")));
        if let Err(error) = saved {
            tracing::warn!(
                "couldn't save the preview width to {}: {error}",
                file.display()
            );
        }
    })
    .detach();
}

/// The width in `file`, or the design's when there is none or it can't be read.
fn load(file: &Path) -> u16 {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| text.trim().parse::<u16>().ok())
        .map_or(DEFAULT, |width| width.clamp(MIN, MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_are_read_back_and_kept_in_range() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("preview-width");
        assert_eq!(load(&file), DEFAULT, "none yet");
        std::fs::write(&file, "420\n").unwrap();
        assert_eq!(load(&file), 420);
        std::fs::write(&file, "5000").unwrap();
        assert_eq!(load(&file), MAX);
        std::fs::write(&file, "wide").unwrap();
        assert_eq!(load(&file), DEFAULT);
    }

    #[gpui::test]
    fn a_drag_is_clamped(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            assert_eq!(get(cx), DEFAULT);
            set(100, cx);
            assert_eq!(get(cx), MIN);
            set(480, cx);
            assert_eq!(get(cx), 480);
        });
    }
}
