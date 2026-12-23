//! Quick Look by the system (MAC-Q2): inside ours for what we can't draw ourselves, or Apple's
//! own panel instead of ours if the settings say so.

use std::path::PathBuf;

use gpui::{AnyElement, Context, IntoElement, Styled, Window, canvas};
use xx_core::Entry;
use xx_core::config::PreviewType;
use xx_sys::quick_look_view::{self, Host, Look};

use super::Shell;
use super::rich_preview::Special;

/// The system's view lives in the window as long as this element is drawn.
#[derive(Default)]
struct NativeLook {
    look: Option<Look>,
}

/// Videos macOS has no player for.
const NOT_PLAYED: [&str; 9] = [
    "x-matroska",
    "webm",
    "x-msvideo",
    "vnd.avi",
    "x-flv",
    "ogg",
    "x-theora+ogg",
    "x-ogm+ogg",
    "x-ms-wmv",
];

/// Whether the system shows `e` better than we do. `drawn`: what we have for it, once loaded.
/// `play`: audio and video may play (`[preview] play_media`, S19); if not, they get our
/// thumbnail and details, which stand still.
pub(super) fn wanted(e: &Entry, drawn: Option<(bool, Option<&Special>)>, play: bool) -> bool {
    if e.online_only || !crate::thumbnails::shows_contents(e) {
        return false;
    }
    if e.is_dir {
        return true;
    }
    if !e.is_regular_file() || e.size == 0 {
        return false;
    }
    let mime = e.mime.as_deref().unwrap_or_default();
    let (top, sub) = mime.split_once('/').unwrap_or((mime, ""));
    match top {
        // Ours zooms further, but stands still.
        "image" => return sub == "gif",
        // Of these our thumbnail at least shows a frame, if FFmpeg is there.
        "video" => return play && !NOT_PLAYED.contains(&sub),
        "audio" => return play,
        _ => {}
    }
    if matches!(
        PreviewType::of(mime),
        PreviewType::Pdf | PreviewType::Office
    ) || sub.starts_with("x-iwork")
        || sub.starts_with("vnd.apple.")
    {
        return true;
    }
    matches!(
        drawn,
        Some((
            false,
            None | Some(Special::Unreadable(_) | Special::Hex { .. })
        ))
    )
}

/// The system's view of `path`, filling its place.
pub(super) fn body(
    path: PathBuf,
    dark: bool,
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let native = window.use_keyed_state("quick-look-native", cx, |_, _| NativeLook::default());
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            // Test windows have no views to put it in.
            if cfg!(test) {
                return;
            }
            native.update(cx, |native, _| {
                if native.look.is_none() {
                    native.look = Host::of(window).and_then(|host| Look::new(&host));
                }
                if let Some(look) = &mut native.look {
                    let (at, size) = (bounds.origin, bounds.size);
                    let at = (
                        at.x.into(),
                        at.y.into(),
                        size.width.into(),
                        size.height.into(),
                    );
                    look.place(&path, at, dark);
                }
            });
        },
    )
    .size_full()
    .into_any_element()
}

impl Shell {
    /// Apple's panel takes the place of ours.
    pub(super) fn system_quick_look(cx: &gpui::App) -> bool {
        !cfg!(test) && crate::settings::general(cx).system_quick_look
    }

    /// Open Apple's panel on the selection, or close it.
    pub(super) fn toggle_system_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = quick_look_view::panel_is_open();
        self.show_in_panel(!open, window, cx);
    }

    /// Have the panel follow the selection while it is open.
    pub(super) fn follow_in_panel(&mut self, cx: &mut Context<Self>) {
        if Self::system_quick_look(cx) && self.visible && quick_look_view::panel_is_open() {
            let files = self.panel_files();
            cx.spawn(async move |_, _| quick_look_view::update_panel(&files))
                .detach();
        }
    }

    fn panel_files(&self) -> Vec<PathBuf> {
        let selected = self.listing.selected_entries();
        let mut files: Vec<PathBuf> = (selected.iter())
            .filter(|e| !e.online_only)
            .map(|e| e.path.clone())
            .collect();
        if selected.is_empty()
            && let Some(one) = self.preview_target().filter(|e| !e.online_only)
        {
            files.push(one.path);
        }
        files
    }

    fn show_in_panel(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        let files = self.panel_files();
        if open && files.is_empty() {
            return;
        }
        let Some(host) = Host::of(window) else {
            return;
        };
        // Our window loses the keys to the panel at once, which must not happen in an update.
        cx.spawn(async move |_, _| match open {
            true => quick_look_view::open_panel(&host, &files),
            false => quick_look_view::close_panel(),
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_gets_what_we_cannot_draw() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a");
        std::fs::write(&file, "x").unwrap();
        let entry = xx_core::fs::stat_entry(&file).unwrap();
        let is = |mime: &str, drawn: Option<(bool, Option<&Special>)>| {
            let mut e = entry.clone();
            e.mime = Some(mime.into());
            wanted(&e, drawn, true)
        };
        for mime in [
            "video/mp4",
            "audio/mpeg",
            "application/pdf",
            "application/x-iwork-keynote-sffkey",
            "application/rtf",
            "image/gif",
        ] {
            assert!(is(mime, None), "{mime}");
        }
        assert!(!is("image/png", Some((false, None))));
        // S19: with play_media off, ours, which doesn't play.
        let mut e = entry.clone();
        e.mime = Some("video/mp4".into());
        assert!(!wanted(&e, None, false));
        e.mime = Some("audio/mpeg".into());
        assert!(!wanted(&e, None, false));
        e.mime = Some("application/pdf".into());
        assert!(wanted(&e, None, false), "only media is played");
        assert!(!is("video/x-matroska", Some((false, None))));
        assert!(!is("text/plain", Some((true, None))));
        assert!(!is("application/x-foo", None), "not before we have looked");
        assert!(is("application/x-foo", Some((false, None))));
        let mut folder = xx_core::fs::stat_entry(folder.path()).unwrap();
        assert!(!wanted(&folder, None, true));
        folder.path = "/tmp/a.pages".into();
        assert!(wanted(&folder, None, true));
    }
}
