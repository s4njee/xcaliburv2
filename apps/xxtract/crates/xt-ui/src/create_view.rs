//! Blackbird Add to archive artboard and the overwrite confirmation.

use crate::{
    bb::{self, Button},
    browser::Browser,
    chrome,
    create_ui::{AddPage, CreateDialog, PendingCreate},
    extract_ui::display_path,
    extract_view::{action, button, caption, checkbox, footer, modal_frame, title_bar},
    scale::px,
    theme::Palette,
    widgets,
};
use gpui::{AnyElement, Context, Div, FontWeight, IntoElement, Role, div, prelude::*};
use xt_core::{
    archive_output::suffix,
    caps::unavailable_reason,
    compression::CompressionPreset,
    engine::{capabilities::Solid, job::Request},
    fmt,
};

gpui::actions!(create, [SubmitCreate]);

pub(crate) fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([gpui::KeyBinding::new(
        "enter",
        SubmitCreate,
        Some("AddArchivePath"),
    )]);
}

impl Browser {
    pub(crate) fn render_create(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let d = self.create_dialog.as_ref()?;
        if let Some(naming) = &d.naming {
            return Some(self.render_profile_name(naming, p, cx));
        }
        if let Some(PendingCreate {
            request: Request::Create(replacement),
            ..
        }) = &d.confirm
        {
            let content = div()
                .size_full()
                .flex()
                .flex_col()
                .child(title_bar(
                    "Replace existing archive?".into(),
                    "",
                    button(
                        "create-overwrite-close",
                        "×",
                        Button::Ghost,
                        false,
                        p,
                        cx,
                        |this, w, cx| {
                            this.dismiss_modal(w, cx);
                        },
                    ),
                    p,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(18.))
                        .child("An archive already exists at this path. Replace it?")
                        .child(
                            div()
                                .font_family(p.mono)
                                .text_color(p.text_secondary)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(display_path(&replacement.archive)),
                        ),
                )
                .child(
                    footer(p)
                        .child(div().flex_1())
                        .child(button(
                            "create-overwrite-no",
                            "Cancel",
                            Button::Default,
                            true,
                            p,
                            cx,
                            |this, w, cx| {
                                this.dismiss_modal(w, cx);
                            },
                        ))
                        .child(button(
                            "create-overwrite-yes",
                            "Replace archive",
                            Button::Danger,
                            true,
                            p,
                            cx,
                            |this, w, cx| {
                                this.replace_create_output(w, cx);
                            },
                        )),
                );
            return Some(
                modal_frame(
                    self,
                    "create-overwrite",
                    "Replace existing archive?",
                    (520., 218.),
                    content,
                    p,
                    cx,
                )
                .into_any_element(),
            );
        }

        let summary = match d.summary {
            Some(summary) => format!(
                "{} {}, {} {} · {}",
                fmt::count(summary.folders),
                if summary.folders == 1 {
                    "folder"
                } else {
                    "folders"
                },
                fmt::count(summary.files),
                if summary.files == 1 { "file" } else { "files" },
                fmt::size(summary.bytes),
            ),
            None if d.sources.is_empty() => "Choose files or folders".into(),
            None if d.summary_error.is_some() => {
                format!("{} selected", fmt::count(d.sources.len() as u64))
            }
            None => "Counting inputs…".into(),
        };
        let tabs = div()
            .id("create-tabs")
            .role(Role::TabList)
            .aria_label("Archive options")
            .h(px(34.))
            .flex_none()
            .flex()
            .items_stretch()
            .gap(px(2.))
            .px(px(14.))
            .bg(p.bg_sidebar)
            .border_b_1()
            .border_color(p.border_default)
            .children(
                [
                    ("create-tab-general", "General", AddPage::General),
                    ("create-tab-advanced", "Advanced", AddPage::Advanced),
                    ("create-tab-encryption", "Encryption", AddPage::Encryption),
                    ("create-tab-comment", "Comment", AddPage::Comment),
                ]
                .map(|(id, name, page)| {
                    let selected = d.page == page;
                    widgets::focusable_button(
                        div()
                            .id(id)
                            .debug_selector(move || id.into())
                            .h_full()
                            .px(px(14.))
                            .flex()
                            .items_center()
                            .border_b_2()
                            .border_color(if selected { p.accent } else { p.bg_sidebar })
                            .text_color(if selected { p.text_primary } else { p.text_dim })
                            .child(name),
                        name,
                        p,
                        action(cx, move |this, _, cx| this.set_add_page(page, cx)),
                    )
                    .role(Role::Tab)
                    .aria_selected(selected)
                }),
            );

        let body = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(caption("Archive", p))
                            .child(
                                div()
                                    .id("create-path")
                                    .debug_selector(|| "create-path".into())
                                    .key_context("AddArchivePath")
                                    .on_action(cx.listener(|this, _: &SubmitCreate, w, cx| {
                                        this.submit_create(w, cx)
                                    }))
                                    .font_family(p.mono)
                                    .child(d.field.clone()),
                            ),
                    )
                    .child(if d.picking {
                        disabled_button(
                            "create-browse",
                            "Browse…",
                            "Finish the current chooser first.",
                            p,
                        )
                    } else {
                        button(
                            "create-browse",
                            "Browse…",
                            Button::Default,
                            true,
                            p,
                            cx,
                            |this, _, cx| this.browse_create_output(cx),
                        )
                        .into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(20.))
                    .child(section("Format", p).child(self.archive_formats(d, p, cx)))
                    .child(section("Compression level", p).child(self.archive_levels(d, p, cx))),
            )
            .child(
                div()
                    .flex()
                    .gap(px(24.))
                    .child(self.create_controls(d, p, cx))
                    .child(self.create_options(d, p, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(caption("Sources", p))
                    .child(button(
                        "create-add-files",
                        "Add files…",
                        Button::Default,
                        false,
                        p,
                        cx,
                        |this, _, cx| this.pick_create_sources(false, cx),
                    ))
                    .child(button(
                        "create-add-folders",
                        "Add folders…",
                        Button::Default,
                        false,
                        p,
                        cx,
                        |this, _, cx| this.pick_create_sources(true, cx),
                    ))
                    .when(!d.sources.is_empty(), |body| {
                        body.child(button(
                            "create-clear-sources",
                            "Clear sources",
                            Button::Ghost,
                            false,
                            p,
                            cx,
                            |this, _, cx| this.clear_create_sources(cx),
                        ))
                    }),
            )
            .when_some(d.summary_error.as_ref(), |body, error| {
                body.child(div().text_color(p.text_secondary).child(error.clone()))
            });
        let body = div()
            .id("create-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(18.))
            .child(match d.page {
                AddPage::General => body.into_any_element(),
                _ => self.create_extra_page(d, p, cx),
            })
            .when_some(
                d.error.as_deref().or(d.profile_error.as_deref()),
                |body, error| {
                    body.child(
                        div()
                            .id("create-error")
                            .mt(px(10.))
                            .role(Role::Alert)
                            .text_color(p.error_text)
                            .child(error.to_owned()),
                    )
                },
            );
        let password_error = d.password_error(cx);
        let reason = if d.checking {
            "Checking the archive path."
        } else if d.sources.is_empty() {
            "Add files or folders first."
        } else {
            password_error.unwrap_or("Choose an archive path and a writable format.")
        };
        let foot = footer(p)
            .child(div().text_color(p.text_dim).child("Profile"))
            .child(
                div()
                    .id("create-profile")
                    .debug_selector(|| "create-profile".into())
                    .w(px(165.))
                    .flex_none()
                    .children(d.profile_select.clone()),
            )
            .child(if d.profile_file.is_some() && !d.picking && !d.checking {
                button(
                    "create-save-profile",
                    "Save as profile…",
                    Button::Ghost,
                    false,
                    p,
                    cx,
                    |this, w, cx| this.name_create_profile(w, cx),
                )
                .into_any_element()
            } else {
                disabled_button(
                    "create-save-profile",
                    "Save as profile…",
                    "Profile storage is not available right now.",
                    p,
                )
            })
            .child(div().flex_1())
            .child(button(
                "create-cancel",
                "Cancel",
                Button::Default,
                true,
                p,
                cx,
                |this, w, cx| {
                    this.dismiss_modal(w, cx);
                },
            ))
            .child(if d.can_create() && password_error.is_none() {
                button(
                    "create-submit",
                    "Create archive",
                    Button::Primary,
                    true,
                    p,
                    cx,
                    |this, w, cx| this.submit_create(w, cx),
                )
                .into_any_element()
            } else {
                disabled_button("create-submit", "Create archive", reason, p)
            });
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .child(title_bar(
                "Add to archive".into(),
                summary,
                button(
                    "create-close",
                    "×",
                    Button::Ghost,
                    false,
                    p,
                    cx,
                    |this, w, cx| this.dismiss_modal(w, cx),
                ),
                p,
            ))
            .child(tabs)
            .child(body)
            .child(foot);
        Some(
            modal_frame(
                self,
                "create-dialog",
                "Add to archive",
                (880., 720.),
                content,
                p,
                cx,
            )
            .into_any_element(),
        )
    }

    fn archive_formats(
        &self,
        d: &CreateDialog,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let mut formats: Vec<_> = d.formats.iter().collect();
        // Keep the familiar container formats first, then the codec variants.
        formats.sort_by_key(|s| match s.format {
            xt_core::engine::archive::Format::SevenZip => 0,
            xt_core::engine::archive::Format::Zip => 1,
            _ => 2,
        });
        segments("Archive format", p)
            .children(formats.into_iter().map(|support| {
                let format = support.format;
                let label = suffix(format);
                let reason = unavailable_reason(&support.create);
                segment(
                    "create-format",
                    label,
                    d.format == format,
                    reason,
                    p,
                    cx,
                    move |this, _, cx| this.set_create_format(format, cx),
                )
            }))
            .when(d.loading_formats, |row| row.child("Looking up formats…"))
    }

    fn archive_levels(&self, d: &CreateDialog, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let levels = d
            .support()
            .and_then(|s| s.create_levels_for(d.tuning.method.as_deref()));
        segments("Compression level", p).children(CompressionPreset::ALL.into_iter().map(
            |preset| {
                let reason = if levels.is_none() {
                    Some("This format has no compression level.".into())
                } else if levels.is_some_and(|levels| levels.max == 0)
                    && preset != CompressionPreset::Store
                {
                    Some("The selected method stores files without compression.".into())
                } else if preset.level(levels).is_none() {
                    Some("This format does not offer level zero.".into())
                } else {
                    None
                };
                segment(
                    "create-level",
                    preset.label(),
                    d.preset == preset && reason.is_none(),
                    reason,
                    p,
                    cx,
                    move |this, _, cx| this.set_create_preset(preset, cx),
                )
            },
        ))
    }

    fn create_controls(&self, d: &CreateDialog, p: Palette, cx: &Context<Self>) -> Div {
        let support = d.support();
        let method = d.tuning.method.as_deref().unwrap_or_else(|| {
            match support.map(|support| support.methods.as_slice()) {
                Some([only]) => only.as_str(),
                Some([]) => "Stored",
                _ => "Auto",
            }
        });
        let dictionary = d
            .tuning
            .dictionary_bytes
            .map(|bytes| fmt::size(u64::from(bytes)));
        let threads = d.tuning.threads.map(|count| count.to_string());
        let solid = support.map_or("—", |support| {
            if support.solid == Solid::Always {
                "Solid"
            } else {
                "Non-solid"
            }
        });
        let fields = [
            (
                "Method",
                method,
                "See Advanced for the format's compression methods.",
            ),
            (
                "Dictionary",
                dictionary.as_deref().unwrap_or("Engine default"),
                "See Advanced for dictionary memory settings.",
            ),
            (
                "Word size",
                "Engine default",
                "Choosing word size requires xc CRT-1.",
            ),
            (
                "Solid block",
                solid,
                "The archive format determines solid mode.",
            ),
            (
                "CPU threads",
                threads.as_deref().unwrap_or("Engine default"),
                "See Advanced for the CPU thread limit.",
            ),
            (
                "Split into volumes",
                "Don't split",
                "This format cannot create numbered volumes.",
            ),
            (
                "Update mode",
                "Create new archive",
                "Editing an existing archive requires xc CRT-4.",
            ),
            (
                "Paths",
                "Engine default",
                "Explicit path mappings require xc CRT-1.",
            ),
        ];
        div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(14.))
            .children(fields.as_chunks::<2>().0.iter().map(|pair| {
                div()
                    .flex()
                    .gap(px(12.))
                    .children(pair.iter().map(|&(label, value, reason)| {
                        let field = section(label, p).flex_1().min_w_0();
                        if label == "Split into volumes"
                            && support.is_some_and(|support| support.create_volumes())
                        {
                            field
                                .child(
                                    div()
                                        .id("create-volume-select")
                                        .debug_selector(|| "create-volume-select".into())
                                        .child(d.volume_select.clone()),
                                )
                                .children((d.split_choice(cx) == Some("custom")).then(|| {
                                    div()
                                        .id("create-volume-custom")
                                        .debug_selector(|| "create-volume-custom".into())
                                        .child(d.volume_custom.clone())
                                }))
                        } else {
                            field.child(disabled_value(label, value, reason, p))
                        }
                    }))
            }))
    }

    fn create_options(&self, d: &CreateDialog, p: Palette, cx: &Context<Self>) -> Div {
        use xt_core::engine::capabilities::Attribute;
        let has = |what| {
            d.support()
                .is_some_and(|s| s.write_metadata.contains(&what))
        };
        let trash_reason = if d.split_choice(cx).is_some() {
            Some("Keep the originals when creating a split archive.")
        } else {
            (!d.will_verify()).then_some("Enable testing before moving originals.")
        };
        let options = [
            (
                "create-symlinks",
                "Store symbolic links as links",
                has(Attribute::Symlinks),
                "xc chooses metadata preservation for this format.",
            ),
            (
                "create-owner",
                "Store owner and permissions",
                has(Attribute::Owner) && has(Attribute::Mode),
                "xc chooses metadata preservation for this format.",
            ),
            (
                "create-times",
                "Keep created and accessed times",
                false,
                "xc does not expose this archive metadata option.",
            ),
            (
                "create-open-files",
                "Compress files open in other apps",
                false,
                "xc does not expose an open-file override.",
            ),
            (
                "create-sfx",
                "Create self-extracting archive (SFX)",
                false,
                "xc does not create SFX archives.",
            ),
        ];
        div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .child(caption("Options", p))
                    .child(checkbox(
                        "create-test-after",
                        "Test archive after compressing",
                        d.will_verify(),
                        if d.encryption.is_some() {
                            Some("Encrypted archives are verified before publication.")
                        } else {
                            (!d.can_test()).then_some("xc cannot test this format in this build.")
                        },
                        p,
                        cx,
                        |this, _, cx| this.toggle_verify_after(cx),
                    ))
                    .children(options.into_iter().map(|(id, name, enabled, reason)| {
                        checkbox(id, name, enabled, Some(reason), p, cx, |_, _, _| {})
                    }))
                    .child(checkbox(
                        "create-trash-sources",
                        if cfg!(windows) {
                            "Move originals to the Recycle Bin when done"
                        } else {
                            "Move originals to Trash when done"
                        },
                        trash_reason.is_none() && d.trash_originals,
                        trash_reason,
                        p,
                        cx,
                        |this, _, cx| this.toggle_create_trash(cx),
                    )),
            )
            .child(estimate_card(
                "Memory",
                "Memory estimates need xc CRT-7.",
                &["Memory to compress", "Memory to extract"],
                p,
            ))
            .child(estimate_card(
                "Estimate",
                "Size and duration estimates need xc CRT-7.",
                &["Estimate"],
                p,
            ))
    }
}

pub(crate) fn section(label: &'static str, p: Palette) -> Div {
    div().flex().flex_col().gap(px(6.)).child(caption(label, p))
}

pub(crate) fn segments(label: &'static str, p: Palette) -> gpui::Stateful<Div> {
    div()
        .id(label)
        .role(Role::RadioGroup)
        .aria_label(label)
        .flex()
        .flex_wrap()
        .gap(px(1.))
        .rounded(px(p.radius_control))
        .p(px(1.))
        .map(|d| {
            if chrome::panels(p) {
                d.bg(p.bg_control)
            } else {
                d.bg(p.bg_panel).border_1().border_color(p.border_default)
            }
        })
}

pub(crate) fn segment<F>(
    group: &'static str,
    label: impl Into<gpui::SharedString>,
    selected: bool,
    reason: Option<String>,
    p: Palette,
    cx: &Context<Browser>,
    select: F,
) -> AnyElement
where
    F: Fn(&mut Browser, &mut gpui::Window, &mut Context<Browser>) + 'static,
{
    let label = label.into();
    let selector = format!("{group}-{label}");
    let control = div()
        .id(gpui::SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .h(px(23.))
        .px(px(7.))
        .flex()
        .items_center()
        .rounded(px(p.radius_chip))
        .text_color(if reason.is_some() {
            p.text_dim
        } else if selected {
            p.text_primary
        } else {
            p.text_secondary
        })
        .when(selected, |d| d.bg(chrome::selected(p)))
        .child(label.clone());
    if let Some(reason) = reason {
        widgets::tip(
            reason.clone(),
            control
                .role(Role::RadioButton)
                .aria_label(label)
                .aria_description(reason)
                .aria_toggled(false.into())
                .a11y_synthetic_children(|b| b.parent_node().set_disabled()),
        )
        .into_any_element()
    } else {
        widgets::focusable_button(control, label, p, action(cx, select))
            .role(Role::RadioButton)
            .aria_toggled(selected.into())
            .when(!selected || !chrome::panels(p), |d| {
                d.hover(move |style| {
                    style.bg(if chrome::panels(p) {
                        chrome::hover(p)
                    } else {
                        p.accent_tint.into()
                    })
                })
            })
            .into_any_element()
    }
}

pub(crate) fn disabled_button(
    id: &'static str,
    label: &'static str,
    reason: &'static str,
    p: Palette,
) -> AnyElement {
    widgets::unavailable(
        bb::button(id, label, Button::Disabled, true, p),
        label,
        reason,
    )
    .into_any_element()
}

pub(crate) fn disabled_value(
    label: &'static str,
    value: &str,
    reason: &'static str,
    p: Palette,
) -> AnyElement {
    let row = div()
        .id(label)
        .role(Role::ComboBox)
        .aria_label(label)
        .aria_description(reason)
        .a11y_synthetic_children(|b| b.parent_node().set_disabled())
        .h(px(26.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(4.))
        .rounded(px(p.radius_control))
        .bg(p.bg_panel)
        .border_1()
        .border_color(p.border_control)
        .text_color(p.text_dim)
        .child(
            div()
                .min_w_0()
                .flex_1()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(value.to_owned()),
        )
        .child("▾");
    widgets::tip(reason, row).into_any_element()
}

fn estimate_card(
    label: &'static str,
    reason: &'static str,
    rows: &[&'static str],
    p: Palette,
) -> impl IntoElement {
    let card = div()
        .id(label)
        .role(Role::Group)
        .aria_label(label)
        .aria_description(reason)
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(12.))
        .bg(p.bg_chrome)
        .border_1()
        .border_color(p.border_default)
        .rounded(px(p.radius_card))
        .children(rows.iter().map(|row| {
            div()
                .flex()
                .justify_between()
                .text_color(p.text_dim)
                .child(*row)
                .child(div().font_weight(FontWeight::MEDIUM).child(fmt::UNKNOWN))
        }));
    widgets::tip(reason, card)
}
