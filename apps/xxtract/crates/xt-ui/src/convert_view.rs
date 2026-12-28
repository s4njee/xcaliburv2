//! The compact Convert dialog reuses Add's Blackbird format controls.

use gpui::{AnyElement, Context, IntoElement, Role, div, prelude::*};
use xt_core::{archive_output::suffix, caps::unavailable_reason, compression::CompressionPreset};

use crate::{
    bb::{self, Button},
    browser::Browser,
    chrome,
    create_view::{section, segment, segments},
    extract_ui::display_path,
    extract_view::{button, footer, modal_frame, title_bar},
    scale::px,
    theme::Palette,
    widgets,
};

impl Browser {
    pub(crate) fn render_convert(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let d = self.convert_dialog.as_ref()?;
        let close = button(
            "convert-close",
            "×",
            Button::Ghost,
            false,
            p,
            cx,
            |this, w, cx| this.dismiss_modal(w, cx),
        );
        let cancel = button(
            "convert-cancel",
            "Cancel",
            Button::Default,
            true,
            p,
            cx,
            |this, w, cx| this.dismiss_modal(w, cx),
        );
        let path_text = |path| {
            div()
                .font_family(p.mono)
                .text_color(p.text_secondary)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(display_path(path))
        };
        if d.confirm {
            let title = "Replace existing archive?";
            let content = div()
                .size_full()
                .flex()
                .flex_col()
                .child(title_bar(title.into(), "", close, p))
                .child(
                    div()
                        .p(px(18.))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child("An archive already exists at the output path.")
                        .child(path_text(&d.path)),
                )
                .child(footer(p).child(div().flex_1()).child(cancel).child(button(
                    "convert-replace",
                    "Replace archive",
                    Button::Danger,
                    true,
                    p,
                    cx,
                    |this, w, cx| this.submit_convert(true, w, cx),
                )));
            return Some(
                modal_frame(
                    self,
                    "convert-overwrite",
                    title,
                    (520., 218.),
                    content,
                    p,
                    cx,
                )
                .into_any_element(),
            );
        }

        let formats = segments("Target format", p)
            .children(d.formats.iter().map(|support| {
                let format = support.format;
                segment(
                    "convert-format",
                    suffix(format),
                    format == d.format,
                    unavailable_reason(&support.convert)
                        .or_else(|| d.busy.then(|| "An output operation is in progress.".into())),
                    p,
                    cx,
                    move |this, _, cx| this.set_convert_format(format, cx),
                )
            }))
            .when(d.loading, |row| row.child("Looking up formats…"));
        let levels = d.support().and_then(|support| support.levels);
        let levels = segments("Compression level", p).children(
            CompressionPreset::ALL.into_iter().map(|preset| {
                let reason = if d.busy {
                    Some("An output operation is in progress.".into())
                } else if levels.is_none() {
                    Some("This format has no compression level.".into())
                } else if preset.level(levels).is_none() {
                    Some("This format does not offer level zero.".into())
                } else {
                    None
                };
                segment(
                    "convert-level",
                    preset.label(),
                    d.preset == preset && reason.is_none(),
                    reason,
                    p,
                    cx,
                    move |this, _, cx| this.set_convert_preset(preset, cx),
                )
            }),
        );
        let browse = if d.busy {
            widgets::unavailable(
                bb::button("convert-browse", "Browse…", Button::Disabled, true, p),
                "Browse…",
                "An output operation is in progress.",
            )
            .into_any_element()
        } else {
            button(
                "convert-browse",
                "Browse…",
                Button::Default,
                true,
                p,
                cx,
                |this, _, cx| this.browse_convert_output(cx),
            )
            .into_any_element()
        };
        let submit = if d.can_submit() {
            button(
                "convert-submit",
                "Convert archive",
                Button::Primary,
                true,
                p,
                cx,
                |this, w, cx| this.submit_convert(false, w, cx),
            )
            .into_any_element()
        } else {
            widgets::unavailable(
                bb::button(
                    "convert-submit",
                    "Convert archive",
                    Button::Disabled,
                    true,
                    p,
                ),
                "Convert archive",
                if d.busy {
                    "An output operation is in progress."
                } else {
                    "Choose a writable format and an output filename."
                },
            )
            .into_any_element()
        };
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .child(title_bar("Convert archive".into(), "", close, p))
            .child(
                div()
                    .id("convert-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(section("Source", p).child(path_text(&d.source)))
                    .child(section("Target format", p).child(formats))
                    .child(section("Compression level", p).child(levels))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(px(8.))
                            .child(
                                section("Output archive", p).flex_1().min_w_0().child(
                                    div()
                                        .id("convert-path")
                                        .debug_selector(|| "convert-path".into())
                                        .font_family(p.mono)
                                        .child(d.field.clone()),
                                ),
                            )
                            .child(browse),
                    )
                    .child(if let Some(error) = d.error.as_deref() {
                        div()
                            .id("convert-error")
                            .debug_selector(|| "convert-error".into())
                            .role(Role::Status)
                            .text_color(p.error_text)
                            .child(error.to_owned())
                            .into_any_element()
                    } else {
                        div()
                            .text_color(p.text_secondary)
                            .child("The source archive is kept.")
                            .into_any_element()
                    }),
            )
            .child(footer(p).child(div().flex_1()).child(cancel).child(submit));
        Some(
            modal_frame(
                self,
                "convert-dialog",
                "Convert archive",
                (640., if chrome::panels(p) { 400. } else { 380. }),
                content,
                p,
                cx,
            )
            .into_any_element(),
        )
    }
}
