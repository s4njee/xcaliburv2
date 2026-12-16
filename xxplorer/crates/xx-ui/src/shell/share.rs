//! Sharing files with people and apps the system's way (MAC-S6): AirDrop, Mail, Messages, Notes
//! and whatever else the share sheet offers. For iCloud files it also invites people (MAC-C6).

use std::path::PathBuf;

use gpui::{
    ClickEvent, Context, IntoElement, Pixels, Point, StatefulInteractiveElement, Styled, Window,
    point,
};

use super::Shell;
use crate::scale::px;
use crate::theme::Palette;
use crate::widgets::{nav_button, tip};

impl Shell {
    /// Shown once the menu that asked for it is gone. From the menu bar the pointer is outside
    /// the window, so the sheet comes to where the toolbar's button is.
    pub(super) fn share_files(
        &mut self,
        paths: Vec<PathBuf>,
        at: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let size = window.viewport_size();
        let inside = at.y > px(0.) && at.y < size.height && at.x > px(0.) && at.x < size.width;
        let at = if inside {
            at
        } else {
            point(size.width - px(60.), px(40.))
        };
        cx.spawn(async move |this, cx| {
            if !xx_sys::share_sheet::show(&paths, at.x.into(), at.y.into()) {
                let _ = this.update(cx, |this, cx| {
                    this.status_notice("Couldn't open the share sheet".to_owned(), cx)
                });
            }
        })
        .detach();
    }

    #[cfg(target_os = "macos")]
    pub(super) fn airdrop(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if !xx_sys::share_sheet::airdrop(&paths) {
                let _ = this.update(cx, |this, cx| {
                    let text = "AirDrop can't send this. Check that Wi-Fi and Bluetooth are on.";
                    this.status_notice(text.to_owned(), cx)
                });
            }
        })
        .detach();
    }

    pub(super) fn share_button(
        &self,
        width: f32,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let can = self.listing.selection_len() > 0 && !self.is_trash() && !self.covered();
        tip(
            "Share",
            nav_button("share", "share", can, p)
                .w(px(if p.panels { width - 4. } else { width }))
                .flex_none()
                .role(gpui::Role::Button)
                .aria_label("Share")
                .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                    let paths = this.selected_paths();
                    if !paths.is_empty() && !this.is_trash() && !this.covered() {
                        this.share_files(paths, event.position(), window, cx);
                    }
                })),
        )
    }
}
