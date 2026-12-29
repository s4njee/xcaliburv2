//! Blackbird extraction artboard. The pinned mkit Dialog adds its own header
//! and panel padding, so this thin frame supplies the design's exact chrome.

use crate::{
    bb::{self, Button, Progress, ProgressStyle},
    browser::Browser,
    chrome,
    extract_ui::{
        DismissModal, ExtractSource, NextModalControl, POLICIES, PreviousModalControl, display_path,
    },
    scale::px,
    theme::{Palette, box_shadow},
    widgets,
};
use gpui::{
    AnyElement, App, Context, Div, FontWeight, IntoElement, Role, Stateful, Window, div, prelude::*,
};
use xt_core::fmt;

pub(crate) fn action<F>(
    cx: &Context<Browser>,
    callback: F,
) -> impl Fn(&mut Window, &mut App) + 'static
where
    F: Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
{
    let handle = cx.weak_entity();
    move |window, app| {
        let _ = handle.update(app, |this, cx| callback(this, window, cx));
    }
}

pub(crate) fn modal_frame(
    browser: &Browser,
    id: &'static str,
    label: impl Into<gpui::SharedString>,
    dimensions: (f32, f32),
    content: impl IntoElement,
    p: Palette,
    cx: &Context<Browser>,
) -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p(px(10.))
        .occlude()
        .bg(p.bg_canvas.opacity(0.66))
        .child(
            div()
                .id(id)
                .debug_selector(|| id.into())
                .role(Role::Dialog)
                .aria_label(label.into())
                .w(px(dimensions.0))
                .h(px(dimensions.1))
                .max_w_full()
                .max_h_full()
                .track_focus(&browser.modal_focus)
                .tab_group()
                .key_context("BlackbirdDialog")
                .on_action(cx.listener(|this, _: &DismissModal, w, cx| this.dismiss_modal(w, cx)))
                .on_action(cx.listener(|this, _: &NextModalControl, w, cx| {
                    this.cycle_modal_focus(true, w, cx)
                }))
                .on_action(cx.listener(|this, _: &PreviousModalControl, w, cx| {
                    this.cycle_modal_focus(false, w, cx)
                }))
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(p.radius_native_window))
                .border_1()
                .border_color(p.border_window)
                .bg(p.bg_app)
                .shadow(vec![box_shadow(p.shadow_modal)])
                .child(content),
        )
}

pub(crate) fn title_bar(
    title: String,
    subtitle: impl Into<gpui::SharedString>,
    close: impl IntoElement,
    p: Palette,
) -> Div {
    marked_title_bar(title, subtitle, close, None, p)
}

pub(crate) fn marked_title_bar(
    title: String,
    subtitle: impl Into<gpui::SharedString>,
    close: impl IntoElement,
    indicator: Option<gpui::Rgba>,
    p: Palette,
) -> Div {
    let subtitle = subtitle.into();
    div()
        .h(px(42.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(10.))
        .pl(px(14.))
        .pr(px(8.))
        .bg(p.bg_toolbar)
        .border_b_1()
        .border_color(p.border_default)
        // Dark's titles have no app mark, as xxplorer's have none; a job's state still shows.
        .when(indicator.is_some() || !chrome::panels(p), |bar| {
            bar.child(
                div()
                    .flex_none()
                    .when_some(indicator, |d, color| {
                        d.size(px(7.)).rounded_full().bg(color)
                    })
                    .when(indicator.is_none(), |d| {
                        d.size(px(10.))
                            .rounded(px(2.))
                            .border_2()
                            .border_color(p.accent)
                    }),
            )
        })
        .child(
            div()
                .text_size(px(13.))
                .font_weight(if chrome::panels(p) {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::SEMIBOLD
                })
                .text_color(p.text_primary)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(title),
        )
        // An absent label is not a text node. GPUI still shapes an empty
        // string and can spend several milliseconds on its cold font path.
        .when(!subtitle.is_empty(), |bar| {
            bar.child(
                div()
                    .id("dialog-subtitle")
                    .debug_selector(|| "dialog-subtitle".into())
                    .text_color(p.text_dim)
                    .text_size(px(12.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(subtitle),
            )
        })
        .child(div().flex_1())
        .child(close)
}

pub(crate) fn footer(p: Palette) -> Div {
    div()
        .h(px(56.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(16.))
        .when(!chrome::panels(p), |d| d.bg(p.bg_chrome))
        .border_t_1()
        .border_color(p.border_default)
}

pub(crate) fn button<F>(
    id: &'static str,
    label: &'static str,
    variant: Button,
    large: bool,
    p: Palette,
    cx: &Context<Browser>,
    f: F,
) -> Stateful<Div>
where
    F: Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
{
    widgets::focusable_button(
        bb::button(id, label, variant, large, p),
        label,
        p,
        action(cx, f),
    )
}

/// The caption of a group of controls, in capitals in Blackbird.
pub(crate) fn caption(value: &str, p: Palette) -> Div {
    label(chrome::caption(value, p), p)
}

/// A caption written as it is in every theme.
pub(crate) fn label(value: impl Into<gpui::SharedString>, p: Palette) -> Div {
    div()
        .map(|d| {
            if chrome::panels(p) {
                d.text_size(px(12.)).line_height(px(16.))
            } else {
                d.text_size(px(10.))
            }
        })
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.text_dim)
        .child(value.into())
}

fn checkbox_indicator(checked: bool, p: Palette) -> impl IntoElement {
    div()
        .size(px(13.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .rounded(px(2.))
        .border_color(if checked { p.accent } else { p.border_strong })
        .bg(if checked { p.accent } else { p.bg_panel })
        .when(checked, |d| {
            d.child(div().text_color(p.on_accent).text_size(px(10.)).child("✓"))
        })
}

pub(crate) fn checkbox<F>(
    id: &'static str,
    label: &'static str,
    checked: bool,
    reason: Option<&'static str>,
    p: Palette,
    cx: &Context<Browser>,
    f: F,
) -> AnyElement
where
    F: Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
{
    let row = div()
        .id(id)
        .debug_selector(|| id.into())
        .h(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(12.))
        .text_color(p.text_secondary)
        .child(checkbox_indicator(checked, p))
        .child(label);
    let row = if let Some(reason) = reason {
        widgets::tip(
            reason,
            row.aria_label(label)
                .aria_description(reason)
                .text_color(p.text_dim)
                .a11y_synthetic_children(|b| b.parent_node().set_disabled()),
        )
    } else {
        widgets::focusable_button(row, label, p, action(cx, f))
    };
    row.role(Role::CheckBox)
        .aria_toggled(checked.into())
        .into_any_element()
}

fn radio<F>(
    label: &'static str,
    checked: bool,
    reason: Option<&'static str>,
    p: Palette,
    cx: &Context<Browser>,
    f: F,
) -> AnyElement
where
    F: Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
{
    let row = div()
        .id(label)
        .h(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_color(p.text_secondary)
        .text_size(px(12.))
        .child(
            div()
                .size(px(13.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(if checked { p.accent } else { p.border_strong })
                .bg(p.bg_panel)
                .when(checked, |d| {
                    d.child(div().size(px(7.)).rounded_full().bg(p.accent))
                }),
        )
        .child(label);
    let row = if let Some(reason) = reason {
        widgets::tip(
            reason,
            row.text_color(p.text_dim)
                .aria_label(label)
                .aria_description(reason)
                .a11y_synthetic_children(|b| b.parent_node().set_disabled()),
        )
    } else {
        widgets::focusable_button(row, label, p, action(cx, f))
    };
    row.role(Role::RadioButton)
        .aria_toggled(checked.into())
        .into_any_element()
}

fn line_text(value: impl Into<gpui::SharedString>) -> Div {
    div()
        .min_w_0()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .child(value.into())
}

impl Browser {
    pub(crate) fn render_extract_preparation(
        &self,
        p: Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if self.extract_preparation.is_none() || self.desktop_flow.is_some() {
            return None;
        }
        let label = if self.stopping_extraction_preparation() {
            "Cancelling preparation…"
        } else {
            "Preparing extraction…"
        };
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("extract-preparation-status")
                    .role(Role::Status)
                    .flex_1()
                    .p(px(16.))
                    .child(label),
            )
            .child(footer(p).justify_end().child(button(
                "extract-preparation-cancel",
                "Cancel",
                Button::Default,
                true,
                p,
                cx,
                |this, window, cx| this.dismiss_modal(window, cx),
            )));
        Some(
            modal_frame(
                self,
                "extract-preparation",
                label,
                (440., 150.),
                content,
                p,
                cx,
            )
            .into_any_element(),
        )
    }

    pub(crate) fn render_extract(&mut self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let d = self.extract_dialog.as_mut()?;
        let reveal_destination = std::mem::take(&mut d.reveal_destination);
        let d = self.extract_dialog.as_ref()?;
        let (verb, mut subtitle) = match &d.source {
            ExtractSource::Archive(session) => {
                let archive = &session.info;
                (
                    "Extract",
                    format!(
                        "{} · {} items · {}",
                        archive.format_name,
                        fmt::count(archive.entries),
                        fmt::size(archive.unpacked_size)
                    ),
                )
            }
            ExtractSource::Locked(_) => ("Extract", "Encrypted archive".into()),
            ExtractSource::Stream(stream) => (
                "Decompress",
                format!(
                    "{} stream · {} compressed",
                    stream.filter.name(),
                    fmt::size(stream.packed_size)
                ),
            ),
        };
        let title = format!("{verb} “{}”", d.name);
        if let Some(step) = self.standalone_step() {
            subtitle = format!("{step} · {subtitle}");
        }
        let preview = d.preview.as_deref().unwrap_or(&d.destination);
        let preview_path = display_path(preview);
        let can_submit =
            !d.destination.as_os_str().is_empty() && self.extract_preparation.is_none();
        let (submit_label, unavailable_reason) = if self.stopping_extraction_preparation() {
            ("Cancelling…", "Waiting for preparation to stop")
        } else if self.extract_preparation.is_some() {
            ("Preparing…", "Preparing extraction")
        } else {
            (verb, "Choose a destination folder.")
        };
        let locked = self.standalone_destination_locked();
        let mut dest_header = div()
            .flex()
            .gap(px(8.))
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(p.mono)
                    .child(d.field.clone()),
            )
            .child(button(
                "extract-browse",
                "Browse…",
                Button::Default,
                true,
                p,
                cx,
                |this, _, cx| this.choose_destination(cx),
            ));
        if d.creating_folder {
            dest_header = dest_header.flex_col().items_stretch().child(
                div()
                    .flex()
                    .gap(px(8.))
                    .items_center()
                    .child(div().flex_1().child(d.folder_field.clone()))
                    .child(button(
                        "extract-create-folder",
                        "Create",
                        Button::Primary,
                        false,
                        p,
                        cx,
                        |this, _, cx| this.create_destination_folder(cx),
                    ))
                    .child(button(
                        "extract-abandon-folder",
                        "Cancel",
                        Button::Ghost,
                        false,
                        p,
                        cx,
                        |this, _, cx| {
                            if let Some(dialog) = &mut this.extract_dialog {
                                dialog.creating_folder = false;
                                cx.notify();
                            }
                        },
                    )),
            );
        }
        let left = div()
            .id("extract-destination-column")
            .debug_selector(|| "extract-destination-column".into())
            .flex_basis(px(0.))
            .flex_grow(1.1)
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(caption("Destination", p))
            .when(locked, |left| {
                left.child(line_text(display_path(&d.destination)).font_family(p.mono))
                    .child(
                        div()
                            .text_color(p.text_secondary)
                            .child("Using the batch destination."),
                    )
            })
            .when(!locked, |left| {
                left.child(dest_header)
                    .child(self.destination_tree(reveal_destination, p, cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(button(
                                "extract-new-folder",
                                "＋ New folder",
                                Button::Default,
                                false,
                                p,
                                cx,
                                |this, w, cx| this.new_destination_folder(w, cx),
                            ))
                            .child(div().flex_1())
                            .child(button(
                                "extract-recent",
                                "Recent ▾",
                                Button::Default,
                                false,
                                p,
                                cx,
                                |this, _, cx| {
                                    if let Some(dialog) = &mut this.extract_dialog {
                                        dialog.show_recent = !dialog.show_recent;
                                        cx.notify();
                                    }
                                },
                            )),
                    )
                    .when(d.show_recent, |left| {
                        left.child(
                            div()
                                .id("extract-recent-paths")
                                .max_h(px(122.))
                                .overflow_y_scroll()
                                .p(px(4.))
                                .border_1()
                                .border_color(p.border_default)
                                .rounded(px(p.radius_card))
                                .bg(p.bg_elevated)
                                .when(d.recent.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .p(px(5.))
                                            .text_color(p.text_dim)
                                            .child("No recent extraction folders"),
                                    )
                                })
                                .children(d.recent.iter().enumerate().map(|(i, entry)| {
                                    let path = entry.path.clone();
                                    let label = display_path(&path);
                                    widgets::focusable_button(
                                        div()
                                            .id(("extract-recent-path", i))
                                            .px(px(6.))
                                            .h(px(25.))
                                            .flex()
                                            .items_center()
                                            .hover(move |s| s.bg(p.bg_control))
                                            .child(line_text(label.clone())),
                                        label,
                                        p,
                                        action(cx, move |this, _, cx| {
                                            this.set_destination(path.clone(), cx)
                                        }),
                                    )
                                })),
                        )
                    })
            })
            .child(space_card(d, p))
            .when_some(d.error.as_ref(), |el, error| {
                el.child(
                    div()
                        .id("extract-destination-error")
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .text_color(p.error_text)
                        .child(error.clone()),
                )
            });
        let right = div()
            .id("extract-options-column")
            .debug_selector(|| "extract-options-column".into())
            .flex_basis(px(0.))
            .flex_grow(1.)
            .min_w_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(16.));
        let right = if !matches!(d.source, ExtractSource::Stream(_)) {
            let archive = d.source.archive().map(|session| &session.info);
            let temporary = d
                .source
                .archive()
                .is_some_and(|session| session.is_temporary());
            right
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(caption("Extract", p))
                    .child(if archive.is_some() {
                        self.extract_scope(p, cx).into_any_element()
                    } else {
                        div().child("All items").into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(caption("Paths", p))
                            .child(radio(
                                "Keep folder paths",
                                true,
                                None,
                                p,
                                cx,
                                |this, _, cx| {
                                    if let Some(dialog) = &mut this.extract_dialog {
                                        dialog.preferences.strip_top_directory = false;
                                        this.inspect_destination(false, cx);
                                    }
                                },
                            ))
                            .child(radio(
                                "Flatten (no paths)",
                                false,
                                Some("xc does not yet support extracting every file directly into one folder."),
                                p,
                                cx,
                                |_, _, _| {},
                            ))
                            .child(radio(
                                "Absolute paths",
                                false,
                                Some("Files are confined to the chosen extraction folder."),
                                p,
                                cx,
                                |_, _, _| {},
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(caption("If a file exists", p))
                            .children(POLICIES.map(|(name, policy)| {
                                radio(
                                    name,
                                    d.preferences.conflicts == policy,
                                    None,
                                    p,
                                    cx,
                                    move |this, _, cx| {
                                        if let Some(dialog) = &mut this.extract_dialog {
                                            dialog.preferences.conflicts = policy;
                                            cx.notify();
                                        }
                                    },
                                )
                            }))
                            .child(radio(
                                "Rename existing",
                                false,
                                Some("xc can rename the incoming file with Keep both."),
                                p,
                                cx,
                                |_, _, _| {},
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .child(caption("Options", p))
                    .child(checkbox(
                        "extract-archive-folder",
                        "Put in a folder named after the archive",
                        d.preferences.archive_folder,
                        None,
                        p,
                        cx,
                        |this, _, cx| {
                            if let Some(dialog) = &mut this.extract_dialog {
                                dialog.preferences.archive_folder =
                                    !dialog.preferences.archive_folder;
                                this.inspect_destination(false, cx);
                            }
                        },
                    ))
                    .child(checkbox(
                        "extract-strip-top",
                        "Drop a duplicate top folder",
                        d.single_top && d.preferences.strip_top_directory,
                        if archive.is_none() {
                            Some("Unlock the headers to check the top-level folder.")
                        } else {
                            (!d.single_top)
                                .then_some("The archive does not have a single top-level folder.")
                        },
                        p,
                        cx,
                        |this, _, cx| {
                            if let Some(dialog) = &mut this.extract_dialog {
                                dialog.preferences.strip_top_directory =
                                    !dialog.preferences.strip_top_directory;
                                this.inspect_destination(false, cx);
                            }
                        },
                    ))
                    .child(checkbox(
                        "extract-salvage",
                        "Keep broken files",
                        false,
                        Some("Salvage needs xc support (VER-3)."),
                        p,
                        cx,
                        |_, _, _| {},
                    ))
                    .child(checkbox(
                        "extract-metadata",
                        "Restore permissions and timestamps",
                        true,
                        Some("Uses the engine default until xc adds metadata profiles (EXT-7)."),
                        p,
                        cx,
                        |_, _, _| {},
                    ))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .gap(px(8.))
                            .child("Delete archive afterwards")
                            .child(if temporary || archive.is_none_or(|archive| archive.is_split()) {
                                widgets::unavailable(
                                    bb::button("extract-trash", "Never ▾", Button::Disabled, false, p),
                                    "Delete archive afterwards",
                                    if temporary {
                                        "The nested copy is cleaned up when xxtract closes."
                                    } else if archive.is_none() {
                                        "The archive is kept until it can be opened and checked."
                                    } else {
                                        "xxtract keeps every part of a split archive."
                                    },
                                ).into_any_element()
                            } else {
                                div().w(px(156.)).child(d.trash_select.clone()).into_any_element()
                            }),
                    ),
            )
            .when(
                archive.is_none_or(|archive| archive.encrypted_headers || archive.encrypted_entries > 0),
                |el| {
                    el.child(
                        div()
                            .p(px(12.))
                            .bg(p.accent_tint)
                            .rounded(px(p.radius_card))
                            .border_1()
                            .border_color(p.accent.opacity(0.35))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child("xxtract will ask for the password during extraction."),
                    )
                },
            )
        } else {
            let can_choose_folder = self.standalone_can_choose_stream_folder();
            right
                .child(caption("Output", p))
                .child(div().text_color(p.text_secondary).child(
                    "This stream decompresses to one file. The compressed source stays in place.",
                ))
                .when(can_choose_folder, |right| {
                    right.child(checkbox(
                        "extract-archive-folder",
                        "Put each input in its own folder",
                        d.preferences.archive_folder,
                        None,
                        p,
                        cx,
                        |this, _, cx| {
                            if let Some(dialog) = &mut this.extract_dialog {
                                dialog.preferences.archive_folder =
                                    !dialog.preferences.archive_folder;
                                dialog.replace_stream_output = false;
                                dialog.error = None;
                                this.inspect_destination(false, cx);
                            }
                        },
                    ))
                })
                .when(d.stream_output_exists, |d| {
                    d.child(
                        div()
                            .text_color(p.status_warn)
                            .child("The output already exists."),
                    )
                })
                .when(
                    !can_choose_folder || !d.preferences.archive_folder,
                    |right| {
                        right.child(checkbox(
                            "stream-replace-output",
                            "Replace the existing file",
                            d.replace_stream_output,
                            None,
                            p,
                            cx,
                            |this, _, cx| {
                                if let Some(dialog) = &mut this.extract_dialog {
                                    dialog.replace_stream_output = !dialog.replace_stream_output;
                                    dialog.error = None;
                                    cx.notify();
                                }
                            },
                        ))
                    },
                )
        };
        let form = div()
            .size_full()
            .flex()
            .flex_col()
            .child(title_bar(
                title.clone(),
                subtitle,
                button(
                    "extract-close",
                    "×",
                    Button::Ghost,
                    false,
                    p,
                    cx,
                    |this, w, cx| this.dismiss_modal(w, cx),
                ),
                p,
            ))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(px(22.))
                    .px(px(20.))
                    .py(px(18.))
                    .child(left)
                    .child(right),
            )
            .child(
                footer(p)
                    .child(checkbox(
                        "extract-open-destination",
                        "Open the folder when done",
                        d.preferences.open_when_done,
                        locked.then_some("This was set for the batch."),
                        p,
                        cx,
                        |this, _, cx| {
                            if let Some(dialog) = &mut this.extract_dialog {
                                dialog.preferences.open_when_done =
                                    !dialog.preferences.open_when_done;
                                cx.notify();
                            }
                        },
                    ))
                    .child(div().flex_1())
                    .child(
                        line_text(format!("→ {preview_path}"))
                            .id("extract-output-preview")
                            .role(Role::Status)
                            .aria_label(format!("Output path {preview_path}"))
                            .font_family(p.mono)
                            .text_color(p.text_dim),
                    )
                    .child(button(
                        "extract-cancel",
                        "Cancel",
                        Button::Default,
                        true,
                        p,
                        cx,
                        |this, w, cx| this.dismiss_modal(w, cx),
                    ))
                    .child(if can_submit {
                        button(
                            "extract-submit",
                            verb,
                            Button::Primary,
                            true,
                            p,
                            cx,
                            |this, w, cx| this.submit_extraction(false, w, cx),
                        )
                        .into_any_element()
                    } else {
                        widgets::unavailable(
                            bb::button("extract-submit", submit_label, Button::Disabled, true, p),
                            submit_label,
                            unavailable_reason,
                        )
                        .into_any_element()
                    }),
            );
        Some(
            modal_frame(self, "extract-dialog", title, (880., 660.), form, p, cx)
                .into_any_element(),
        )
    }

    fn extract_scope(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let d = self.extract_dialog.as_ref().expect("extract form");
        let all = format!(
            "All {} items",
            fmt::count(d.source.archive().expect("archive scope").info.entries)
        );
        let selected = format!("Selected ({})", fmt::count(d.selected_count as u64));
        div()
            .flex()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(p.radius_control))
            .border_1()
            .border_color(p.border_control)
            .children([(false, all), (true, selected)].map(|(selected, label)| {
                let row = div()
                    .id(if selected {
                        "extract-scope-selected"
                    } else {
                        "extract-scope-all"
                    })
                    .debug_selector(move || {
                        if selected {
                            "extract-scope-selected".into()
                        } else {
                            "extract-scope-all".into()
                        }
                    })
                    .h(px(25.))
                    .px(px(12.))
                    .rounded(px(p.radius_control))
                    .flex()
                    .items_center()
                    .when(d.selected == selected, |d| d.bg(p.bg_control_selected))
                    .child(label.clone());
                if selected && d.selected_count == 0 {
                    widgets::tip(
                        "Select an archive entry first.",
                        row.text_color(p.text_dim)
                            .role(Role::Button)
                            .aria_description("Select an archive entry first.")
                            .a11y_synthetic_children(|b| b.parent_node().set_disabled()),
                    )
                    .into_any_element()
                } else {
                    widgets::focusable_button(
                        row,
                        label,
                        p,
                        action(cx, move |this, _, cx| {
                            if let Some(dialog) = &mut this.extract_dialog {
                                dialog.selected = selected;
                                cx.notify();
                            }
                        }),
                    )
                    .aria_selected(d.selected == selected)
                    .into_any_element()
                }
            }))
    }

    // Independent roots and lazy branches model xxplorer's folder tree. Port
    // reference: crates/xx-ui/src/shell/folder_tree.rs at c53afb29.
    fn destination_tree(&self, reveal: bool, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let d = self.extract_dialog.as_ref().expect("extract form");
        let mut rows = Vec::new();
        let mut stack = d
            .roots
            .iter()
            .rev()
            .map(|root| (&root.path, 0, root.space))
            .collect::<Vec<_>>();
        while let Some((path, depth, space)) = stack.pop() {
            rows.push((path, depth, space));
            if d.expanded.contains(path)
                && let Some(children) = d.branches.get(path)
            {
                stack.extend(
                    children
                        .iter()
                        .rev()
                        .filter(|child| !d.roots.iter().any(|root| root.path == **child))
                        .map(|child| (child, depth + 1, None)),
                );
            }
        }
        rows.extend(
            d.quick
                .iter()
                .filter(|path| !rows.iter().any(|(existing, _, _)| *existing == *path))
                .map(|path| (path, 0, None))
                .collect::<Vec<_>>(),
        );
        let predicted = d.preview.as_ref().filter(|path| **path != d.destination);
        let mut items = Vec::with_capacity(rows.len() + 1);
        let mut added_preview = false;
        for (path, depth, space) in rows {
            items.push((path, depth, false, space));
            if path == &d.destination
                && let Some(next) = predicted
            {
                items.push((next, depth + 1, true, None));
                added_preview = true;
            }
        }
        if !added_preview && let Some(next) = predicted {
            items.push((next, 0, true, None));
        }
        if reveal
            && let Some(index) = items
                .iter()
                .position(|(path, _, _, _)| *path == &d.destination)
        {
            d.tree_scroll.scroll_to_item(index);
        }
        div()
            .id("extract-folder-tree")
            .debug_selector(|| "extract-folder-tree".into())
            .role(Role::Tree)
            .aria_label("Destination folders")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&d.tree_scroll)
            .flex()
            .flex_col()
            .gap(px(1.))
            .p(px(6.))
            .bg(p.bg_panel)
            .border_1()
            .border_color(p.border_control)
            .rounded(px(p.radius_card))
            .children(
                items
                    .into_iter()
                    .enumerate()
                    .map(|(i, (path, depth, new, space))| {
                        let name = path.file_name().map_or_else(
                            || display_path(path),
                            |name| fmt::label(&name.to_string_lossy()),
                        );
                        let selected = path == &d.destination;
                        let expanded = d.expanded.contains(path);
                        let empty = d.branches.get(path).is_some_and(Vec::is_empty);
                        let target = path.clone();
                        let expand = path.clone();
                        let row = div()
                            .id(("extract-directory", i))
                            .role(Role::TreeItem)
                            .aria_label(name.clone())
                            .aria_selected(selected || new)
                            .h(px(26.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .pl(px(8. + 16. * depth.min(10) as f32))
                            .pr(px(8.))
                            .rounded(px(p.radius_control))
                            .text_size(px(12.5))
                            .text_color(if selected || new {
                                p.text_primary
                            } else {
                                p.text_secondary
                            })
                            .when(selected || new, |el| {
                                el.bg(if chrome::panels(p) {
                                    chrome::selected(p)
                                } else {
                                    p.accent.opacity(0.13).into()
                                })
                            })
                            .when(!(selected || new) || !chrome::panels(p), |el| {
                                el.hover(move |el| {
                                    el.bg(if chrome::panels(p) {
                                        chrome::hover(p)
                                    } else {
                                        p.bg_chrome.into()
                                    })
                                })
                            })
                            .child(div().w(px(12.)).flex_none().when(!new && !empty, |el| {
                                el.child(widgets::focusable_button(
                                    div().id("caret").child(widgets::icon(
                                        if expanded {
                                            "chevron-down"
                                        } else {
                                            "chevron-right"
                                        },
                                        12.,
                                        p.text_dim,
                                    )),
                                    if expanded {
                                        "Collapse folder"
                                    } else {
                                        "Expand folder"
                                    },
                                    p,
                                    action(cx, move |this, _, cx| {
                                        this.toggle_destination(expand.clone(), cx);
                                        cx.stop_propagation();
                                    }),
                                ))
                            }))
                            .child(widgets::icon(
                                "folder",
                                14.,
                                if selected && chrome::panels(p) {
                                    p.text_primary
                                } else if selected {
                                    p.accent_text
                                } else {
                                    p.text_muted
                                },
                            ))
                            .child(line_text(name.clone()).flex_1())
                            .when_some(space, |el, space| {
                                el.child(
                                    div()
                                        .id(("extract-root-space", i))
                                        .debug_selector(|| "extract-root-space".into())
                                        .flex_none()
                                        .text_size(px(11.))
                                        .text_color(p.text_dim)
                                        .child(format!("{} free", fmt::size(space.free))),
                                )
                            });
                        if new {
                            row.child(bb::chip(
                                "extract-new-chip",
                                "new",
                                bb::Tone::Accent,
                                false,
                                p,
                            ))
                            .into_any_element()
                        } else {
                            widgets::focusable_button(
                                row,
                                name,
                                p,
                                action(cx, move |this, _, cx| {
                                    this.set_destination(target.clone(), cx);
                                }),
                            )
                            .role(Role::TreeItem)
                            .into_any_element()
                        }
                    }),
            )
    }
}

fn space_card(d: &crate::extract_ui::ExtractDialog, p: Palette) -> impl IntoElement {
    let needs = d.needed();
    let short = needs.is_some_and(|needs| d.space.is_some_and(|s| s.free < needs));
    let label = d.space.map_or_else(
        || "Free space unavailable".into(),
        |s| format!("{} free", fmt::size(s.free)),
    );
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .px(px(12.))
        .py(px(10.))
        .border_1()
        .border_color(p.border_default)
        .rounded(px(p.radius_card))
        .bg(p.bg_chrome)
        .child(
            div()
                .flex()
                .justify_between()
                .gap(px(8.))
                .child(div().text_color(p.text_secondary).child(label))
                .child(
                    div()
                        .text_color(if short { p.status_warn } else { p.text_dim })
                        .child(needs.map_or_else(
                            || "Output size unknown".into(),
                            |needs| format!("needs {}", fmt::size(needs)),
                        )),
                ),
        )
        .when_some(d.space.filter(|s| s.total > 0), |d, s| {
            d.child(bb::progress(
                "extract-disk-space",
                "Disk space used",
                1. - (s.free as f64 / s.total as f64) as f32,
                Progress::Stopped,
                ProgressStyle {
                    thin: true,
                    show_text: false,
                },
                p,
            ))
        })
        .when(short, |d| {
            d.child(
                div()
                    .text_color(p.status_warn)
                    .child("This destination may not have enough free space."),
            )
        })
}
