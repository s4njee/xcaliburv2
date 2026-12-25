//! Folder Gallery view, distinct from the photo-library location in the Places sidebar.

use gpui::{
    AnyElement, Context, IntoElement, MouseButton, MouseUpEvent, ParentElement, Role,
    StatefulInteractiveElement, Styled, div, prelude::*, relative, uniform_list,
};

use super::Shell;
use super::views::Grid;
use crate::scale::{px, units};
use crate::theme::Palette;

pub(super) const STRIP_PAD: f32 = 4.;
/// Around a thumbnail, above and below, and what its name takes with the gap over it.
pub(super) const TILE_PAD: f32 = 4.;
const NAME: f32 = 18.;

impl Shell {
    fn gallery_strip_width(&self) -> f32 {
        (self.settings.strip_size() + 32.).max(88.)
    }

    pub(super) fn gallery_grid(&self) -> Grid {
        let measured = units(self.view_bounds.size.width);
        let width = if self.view_bounds_mode == self.settings.mode && measured > 1. {
            measured
        } else {
            self.gallery_strip_width()
        };
        let tile_w = (width - 2. * STRIP_PAD).max(1.);
        let icon = self.settings.strip_size().min((tile_w - 12.).max(1.));
        let tile_h = icon + NAME + 2. * TILE_PAD;
        Grid {
            cols: 1,
            tile_w,
            tile_h,
            gap: 2.,
            row_h: tile_h + 2.,
            icon,
            pad: TILE_PAD,
        }
    }

    pub(super) fn render_gallery_view(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let g = self.gallery_grid();
        let list = uniform_list(
            "gallery-rows",
            self.listing.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                this.cloud.on_screen = range.clone();
                let ahead = range.end
                    ..range
                        .end
                        .saturating_add(range.len())
                        .min(this.listing.len());
                for entry in &this.listing.entries()[ahead] {
                    crate::thumbnails::prefetch(entry, g.icon, cx);
                }
                range
                    .map(|ix| this.render_tile_row(ix..ix + 1, g, p, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full()
        .px(px(STRIP_PAD))
        .py(px(STRIP_PAD));
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(self.render_gallery_preview(p, cx))
            .child(
                div()
                    .id("gallery-filmstrip")
                    .role(Role::ListBox)
                    .aria_label("Folder thumbnails")
                    .w(px(self.gallery_strip_width()))
                    .max_w(relative(0.45))
                    .h_full()
                    .flex_none()
                    .relative()
                    .overflow_hidden()
                    .bg(p.surface)
                    .border_l_1()
                    .border_color(p.border)
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::view_mouse_down))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| this.band_end(cx)),
                    )
                    .child(list)
                    .child(self.view_overlay(p, cx)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use xx_core::ViewMode;

    #[gpui::test]
    fn the_strip_walks_the_folder_and_the_preview_follows(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(temp.path().join(name), name).unwrap();
        }
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
        });
        let folder = temp.path().to_path_buf();
        let (shell, cx) = cx.add_window_view(|_, cx| Shell::new(folder, cx));
        cx.run_until_parked();
        let shown = |shell: &Shell| shell.preview_target().map(|e| e.display_name);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.set_view_mode(ViewMode::Gallery, cx);
                assert_eq!(
                    shown(shell).as_deref(),
                    Some("a.txt"),
                    "never empty at first"
                );
                shell.move_cursor(super::super::Move::Down, false, cx);
                assert_eq!(shown(shell).as_deref(), Some("b.txt"));
                shell.move_cursor(super::super::Move::Right, false, cx);
                assert_eq!(shown(shell).as_deref(), Some("c.txt"));
                shell.move_cursor(super::super::Move::Left, true, cx);
                assert_eq!(shown(shell), None, "several items have no one preview");
            })
        });
        cx.run_until_parked();
        // The strip is beside the preview, not the whole width.
        cx.update(|window, cx| {
            let strip = shell.read(cx).view_bounds;
            assert!(strip.size.width < window.viewport_size().width * 0.45);
            assert!(strip.right() >= window.viewport_size().width - gpui::px(20.));
        });
        // F11 puts the details beside both.
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.move_cursor(super::super::Move::Left, false, cx);
                shell.toggle_inspector(cx);
            })
        });
        cx.run_until_parked();
        let details = cx.debug_bounds("preview-rows").unwrap();
        cx.update(|window, cx| {
            let strip = shell.read(cx).view_bounds;
            assert!(details.left() >= strip.right());
            assert!(details.right() <= window.viewport_size().width);
        });
    }
}
