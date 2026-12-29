//! The Blackbird Archive Info artboard. Unknown facts stay unknown.

use gpui::{
    AnyElement, ClipboardItem, Context, ExternalPaths, FontWeight, IntoElement, Role, div,
    prelude::*,
};
use xt_core::{
    checksums::{Algorithm, Comparison},
    engine::{archive::Format, browse::ArchiveInfo, codec::Filter, job::Status},
    fmt::{self, UNKNOWN},
    integrity::{ResultKind, TestReport},
};

use crate::{
    bb::{self, Button, Progress, ProgressStyle, Tone},
    browser::{Browser, Tab},
    chrome,
    extract_view::{action, button, caption, modal_frame, title_bar},
    info_ui::{HashState, InfoDialog, InfoPage},
    scale::px,
    theme::Palette,
    widgets,
};

impl Browser {
    pub(crate) fn render_info(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let dialog = self.info_dialog.as_ref()?;
        let tab = self.tabs.iter().find(|tab| tab.id == dialog.tab)?;
        let session = tab.session()?;
        let name = tab.name();
        let body = match dialog.page {
            InfoPage::Summary => {
                let summary = info_summary(&session.info, p);
                #[cfg(windows)]
                let summary = div().child(summary).when(
                    !session.is_temporary()
                        && (session.info.encrypted_headers || session.info.encrypted_entries > 0),
                    |d| {
                        let id = tab.id;
                        d.child(
                            div()
                                .mt(px(12.))
                                .child(button(
                                    "info-forget-password",
                                    "Forget saved password",
                                    Button::Ghost,
                                    dialog.credential_note != Some(crate::keyring::REMOVING),
                                    p,
                                    cx,
                                    move |this, _, cx| this.forget_windows_password(id, cx),
                                ))
                                .children(dialog.credential_note),
                        )
                    },
                );
                summary.into_any_element()
            }
            InfoPage::Test => self.test_results(tab, dialog, p, cx),
            InfoPage::Checksums => self.checksums_view(dialog, p, cx),
        };
        let tabs = div()
            .id("info-tabs")
            .role(Role::TabList)
            .aria_label("Info sections")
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
                    ("info-tab-summary", "Summary", InfoPage::Summary),
                    ("info-tab-tests", "Test results", InfoPage::Test),
                    ("info-tab-checksums", "Checksums", InfoPage::Checksums),
                ]
                .map(|(id, label, page)| {
                    let active = dialog.page == page;
                    let el = div()
                        .id(id)
                        .debug_selector(move || id.into())
                        .h_full()
                        .px(px(14.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .border_b_2()
                        .border_color(if active { p.accent } else { p.bg_sidebar })
                        .text_color(if active { p.text_primary } else { p.text_dim })
                        .child(label)
                        .when_some(
                            (page == InfoPage::Test)
                                .then(|| tab.test_report.as_ref().map(|report| report.errors()))
                                .flatten()
                                .filter(|&errors| errors > 0),
                            |d, errors| {
                                d.child(
                                    div()
                                        .rounded(px(p.radius_chip))
                                        .px(px(6.))
                                        .text_size(px(10.5))
                                        .bg(p.error_tint)
                                        .text_color(p.error_text)
                                        .child(format!(
                                            "{errors} {}",
                                            if errors == 1 { "error" } else { "errors" }
                                        )),
                                )
                            },
                        );
                    widgets::focusable_button(
                        el,
                        label,
                        p,
                        action(cx, move |this, _, cx| this.set_info_page(page, cx)),
                    )
                    .role(Role::Tab)
                    .aria_selected(active)
                    .into_any_element()
                }),
            );
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .child(title_bar(
                name,
                "Archive info",
                button(
                    "info-close-title",
                    "×",
                    Button::Ghost,
                    false,
                    p,
                    cx,
                    |this, window, cx| {
                        this.close_info_dialog(window, cx);
                    },
                ),
                p,
            ))
            .child(tabs)
            .child(
                div()
                    .id("info-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(20.))
                    .py(px(18.))
                    .child(body),
            );
        Some(
            modal_frame(
                self,
                "archive-info-dialog",
                "Archive info",
                (820., 640.),
                content,
                p,
                cx,
            )
            .into_any_element(),
        )
    }

    fn checksums_view(&self, dialog: &InfoDialog, p: Palette, cx: &Context<Self>) -> AnyElement {
        let ready = match &dialog.hashes {
            HashState::Ready(hashes) => Some(hashes),
            _ => None,
        };
        let result = dialog
            .reference_error
            .as_deref()
            .map(|error| (error.to_owned(), p.error_text))
            .or_else(|| {
                let hashes = ready?;
                (!dialog.reference_value.trim().is_empty()).then(|| {
                    match hashes.compare(&dialog.reference_value, dialog.reference_kind) {
                        Comparison::Match(kind) => (
                            format!("{} matches this archive.", kind.label()),
                            p.progress_complete,
                        ),
                        Comparison::Mismatch => (
                            "The checksum does not match this archive.".into(),
                            p.error_text,
                        ),
                        Comparison::Invalid => (
                            "Enter a CRC32, SHA-256, or BLAKE3 checksum.".into(),
                            p.status_warn,
                        ),
                    }
                })
            });
        div()
            .id("info-checksums")
            .debug_selector(|| "info-checksums".into())
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.drop_checksum_reference(paths.paths(), cx);
            }))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().text_color(p.text_secondary).child("Checksum of"))
                    .child(
                        div()
                            .id("checksum-scope")
                            .role(Role::RadioGroup)
                            .aria_label("Checksum scope")
                            .flex()
                            .items_center()
                            .gap(px(1.))
                            .p(px(1.))
                            .bg(p.bg_panel)
                            .rounded(px(p.radius_control))
                            .border_1()
                            .border_color(p.border_default)
                            .child(
                                div()
                                    .id("checksum-archive")
                                    .role(Role::RadioButton)
                                    .aria_toggled(true.into())
                                    .bg(chrome::selected(p))
                                    .text_color(p.text_primary)
                                    .rounded(px(p.radius_chip))
                                    .px(px(8.))
                                    .py(px(5.))
                                    .child("Archive file"),
                            )
                            .children(["Selected item", "Every item"].map(|label| {
                                widgets::tip(
                                    "Member checksum scopes require xc VER-4.",
                                    div()
                                        .id(label)
                                        .role(Role::RadioButton)
                                        .aria_label(label)
                                        .aria_description("Member checksums require xc VER-4.")
                                        .a11y_synthetic_children(|b| b.parent_node().set_disabled())
                                        .px(px(8.))
                                        .py(px(5.))
                                        .text_color(p.text_dim)
                                        .child(label),
                                )
                            })),
                    ),
            )
            .children(match &dialog.hashes {
                HashState::Reading { progress, .. } => {
                    let (done, total) = progress.counts();
                    let fraction = if total == 0 {
                        0.
                    } else {
                        (done as f64 / total as f64).min(1.) as f32
                    };
                    Some(
                        div()
                            .id("checksum-reading")
                            .role(Role::Status)
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(div().text_color(p.text_secondary).child(if total > 0 {
                                format!("Calculating… {} of {}", fmt::size(done), fmt::size(total))
                            } else {
                                "Calculating…".into()
                            }))
                            .child(bb::progress(
                                "checksum-progress",
                                "Archive checksum progress",
                                fraction,
                                Progress::Active,
                                ProgressStyle {
                                    thin: true,
                                    show_text: false,
                                },
                                p,
                            ))
                            .into_any_element(),
                    )
                }
                HashState::Failed(error) => Some(
                    div()
                        .id("checksum-failed")
                        .role(Role::Alert)
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().text_color(p.error_text).child(error.clone()))
                        .child(button(
                            "checksum-retry",
                            "Try again",
                            Button::Default,
                            false,
                            p,
                            cx,
                            |this, _, cx| this.compute_info_checksums(cx),
                        ))
                        .into_any_element(),
                ),
                HashState::Idle | HashState::Ready(_) => None,
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .children(Algorithm::ALL.map(|algorithm| {
                        let id = match algorithm {
                            Algorithm::Crc32 => "checksum-copy-crc32",
                            Algorithm::Sha256 => "checksum-copy-sha256",
                            Algorithm::Blake3 => "checksum-copy-blake3",
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                div()
                                    .w(px(110.))
                                    .flex_none()
                                    .text_color(p.text_dim)
                                    .child(algorithm.label()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .font_family(p.mono)
                                    .text_size(px(12.))
                                    .child(
                                        ready
                                            .map_or(UNKNOWN, |hashes| hashes.hex(algorithm))
                                            .to_owned(),
                                    ),
                            )
                            .child(if ready.is_some() {
                                button(
                                    id,
                                    "Copy",
                                    Button::Ghost,
                                    false,
                                    p,
                                    cx,
                                    move |this, _, cx| {
                                        if let Some(dialog) = &this.info_dialog
                                            && let HashState::Ready(hashes) = &dialog.hashes
                                        {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                hashes.hex(algorithm).to_owned(),
                                            ));
                                        }
                                    },
                                )
                                .aria_label(format!("Copy {}", algorithm.label()))
                                .into_any_element()
                            } else {
                                widgets::unavailable(
                                    bb::button(id, "Copy", Button::Disabled, false, p),
                                    "Copy",
                                    "Wait for the archive checksums.",
                                )
                                .into_any_element()
                            })
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(caption("Compare with", p))
                    .child(
                        div()
                            .id("checksum-reference")
                            .debug_selector(|| "checksum-reference".into())
                            .font_family(p.mono)
                            .child(dialog.reference.clone()),
                    ),
            )
            .when_some(result, |d, (message, color)| {
                d.child(
                    div()
                        .id("checksum-comparison")
                        .debug_selector(|| "checksum-comparison".into())
                        .role(Role::Status)
                        .text_color(color)
                        .child(message),
                )
            })
            .into_any_element()
    }

    fn test_results(
        &self,
        tab: &Tab,
        dialog: &InfoDialog,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let result = tab.test_report.as_deref();
        let test_action = {
            let label = if result.is_some() {
                "Test again"
            } else {
                "Test archive"
            };
            if let Some(reason) = tab.cannot_test() {
                widgets::tip(
                    reason.clone(),
                    bb::button("info-test-again", label, Button::Disabled, false, p)
                        .aria_label(label)
                        .aria_description(reason)
                        .a11y_synthetic_children(|b| b.parent_node().set_disabled()),
                )
                .into_any_element()
            } else {
                button(
                    "info-test-again",
                    label,
                    Button::Default,
                    false,
                    p,
                    cx,
                    |this, window, cx| this.test_archive(window, cx),
                )
                .into_any_element()
            }
        };
        let Some(report) = result else {
            return div().flex().flex_col().gap(px(14.))
                .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD)
                    .child(if tab.test_job.is_some() { "Testing archive…" } else { "No test results yet" }))
                .child(div().text_color(p.text_secondary)
                    .child("The current xc engine tests the whole archive. Selected-entry testing is not available."))
                .child(div().flex().child(test_action))
                .into_any_element();
        };
        let category = match report.status {
            Status::Succeeded => Progress::Complete,
            Status::Failed | Status::Partial => Progress::Error,
            Status::Cancelled => Progress::Stopped,
        };
        let fraction = if report.status == Status::Succeeded {
            1.
        } else if report.total == 0 {
            0.
        } else {
            (report.checked as f32 / report.total as f32).min(1.)
        };
        let flagged = report.errors() > 0;
        div()
            .id("info-test-results")
            .debug_selector(|| "info-test-results".into())
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                div()
                    .id("info-test-summary")
                    .role(Role::Group)
                    .aria_label(report.headline())
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .p(px(14.))
                    .bg(if flagged { p.error_tint } else { p.bg_chrome })
                    .border_1()
                    .border_color(if flagged {
                        p.error_text.opacity(0.35)
                    } else {
                        p.border_default
                    })
                    .rounded(px(p.radius_card))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text_primary)
                                    .child(report.headline()),
                            )
                            .child(div().text_color(p.text_secondary).child(format!(
                                "Tested {} in {}.",
                                report.tested_at,
                                report.duration_label()
                            ))),
                    )
                    .child(widgets::unavailable(
                        bb::button("info-repair", "Repair archive…", Button::Disabled, true, p),
                        "Repair archive…",
                        "xc does not support repairing archives.",
                    )),
            )
            .child(bb::progress(
                "info-test-progress",
                "Archive test coverage",
                fraction,
                category,
                ProgressStyle {
                    thin: true,
                    show_text: false,
                },
                p,
            ))
            .child(test_table(report, dialog.problems_only, p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(if dialog.problems_only {
                        button(
                            "info-test-filter",
                            "Show all results",
                            Button::Default,
                            false,
                            p,
                            cx,
                            flip_test_filter,
                        )
                    } else {
                        button(
                            "info-test-filter",
                            "Show only problems",
                            Button::Default,
                            false,
                            p,
                            cx,
                            flip_test_filter,
                        )
                    })
                    .child(button(
                        "info-copy-report",
                        "Copy report",
                        Button::Ghost,
                        false,
                        p,
                        cx,
                        |this, _, cx| {
                            let Some(dialog) = this.info_dialog.as_ref() else {
                                return;
                            };
                            if let Some(tab) = this.tabs.iter().find(|tab| tab.id == dialog.tab)
                                && let Some(report) = tab.test_report.as_ref()
                            {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    report.plain_text(&tab.path, dialog.problems_only),
                                ));
                            }
                        },
                    ))
                    .child(div().flex_1())
                    .child(test_action),
            )
            .into_any_element()
    }
}

fn flip_test_filter(this: &mut Browser, _: &mut gpui::Window, cx: &mut Context<Browser>) {
    if let Some(dialog) = &mut this.info_dialog {
        dialog.problems_only = !dialog.problems_only;
        cx.notify();
    }
}

fn info_summary(info: &ArchiveInfo, p: Palette) -> impl IntoElement {
    let method = match info.format {
        Format::Tar(Filter::None) => "Stored",
        Format::Tar(filter) => filter.name(),
        _ => UNKNOWN,
    };
    let encryption = if info.encrypted_headers {
        "File names encrypted".into()
    } else if info.encrypted_entries > 0 {
        format!("{} encrypted entries", fmt::count(info.encrypted_entries))
    } else {
        "None reported".into()
    };
    let solid = info
        .solid
        .map_or(UNKNOWN, |solid| if solid { "Yes" } else { "No" });
    let prefix = if info.prefix == 0 {
        "No".into()
    } else {
        format!("Unconfirmed · {} prefix", fmt::size(info.prefix))
    };
    let other = info.entries.saturating_sub(info.files + info.directories);
    let mut breakdown = format!(
        "{} files · {} folders",
        fmt::count(info.files),
        fmt::count(info.directories),
    );
    if other > 0 {
        breakdown.push_str(&format!(" · {} other", fmt::count(other)));
    }
    let unpacked_hint = if other > 0 {
        format!("{} bytes in regular files", fmt::count(info.unpacked_size))
    } else {
        format!("{} bytes", fmt::count(info.unpacked_size))
    };
    let ratio_hint = match (info.ratio, other) {
        (Some(_), 0) => "of unpacked size",
        (Some(_), _) => "of unpacked regular files",
        (None, 0) => "No unpacked data",
        (None, _) => "No regular-file data",
    };
    let props = [
        ("Type", info.format_name.clone()),
        ("Method", method.into()),
        ("Dictionary", UNKNOWN.into()),
        ("Solid", solid.into()),
        ("Encryption", encryption),
        ("Recovery record", UNKNOWN.into()),
        ("Locked", UNKNOWN.into()),
        ("Self-extracting", prefix),
        (
            "Created on",
            info.creator
                .as_deref()
                .map(fmt::label)
                .unwrap_or_else(|| UNKNOWN.into()),
        ),
    ];
    div()
        .id("info-summary")
        .debug_selector(|| "info-summary".into())
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(
            div()
                .flex()
                .gap(px(10.))
                .child(archive_stat(
                    "info-items",
                    "Items",
                    fmt::count(info.entries),
                    breakdown,
                    false,
                    p,
                ))
                .child(archive_stat(
                    "info-unpacked",
                    "Unpacked",
                    fmt::size(info.unpacked_size),
                    unpacked_hint,
                    false,
                    p,
                ))
                .child(archive_stat(
                    "info-packed",
                    "Packed",
                    fmt::size(info.archive_size),
                    format!("{} bytes on disk", fmt::count(info.archive_size)),
                    false,
                    p,
                ))
                .child(archive_stat(
                    "info-ratio",
                    "Ratio",
                    info.ratio.map_or_else(|| UNKNOWN.into(), fmt::ratio),
                    ratio_hint.into(),
                    true,
                    p,
                )),
        )
        .child(
            div()
                .flex()
                .gap(px(24.))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(caption("Format", p))
                        .children(props.into_iter().map(|(label, value)| {
                            div()
                                .flex()
                                .items_start()
                                .gap(px(12.))
                                .child(
                                    div()
                                        .w(px(120.))
                                        .flex_none()
                                        .text_color(p.text_dim)
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .text_color(p.text_body)
                                        .child(value),
                                )
                        })),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .when(info.is_split(), |d| {
                            d.child(caption("Volumes", p)).child(
                                div()
                                    .text_color(p.text_secondary)
                                    .child(if info.multi_volume {
                                        "Only one volume was read.".into()
                                    } else {
                                        format!("{} volumes", fmt::count(info.volumes))
                                    }),
                            )
                        })
                        .when_some(
                            info.comment
                                .as_deref()
                                .filter(|comment| !comment.is_empty()),
                            |d, comment| {
                                d.child(caption("Comment", p)).child(
                                    div()
                                        .id("info-comment")
                                        .debug_selector(|| "info-comment".into())
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .p(px(10.))
                                        .rounded(px(p.radius_card))
                                        .border_1()
                                        .border_color(p.border_subtle)
                                        .bg(p.bg_panel)
                                        .font_family(p.mono)
                                        .children(comment.lines().map(|line| {
                                            div().child(if line.is_empty() {
                                                " ".into()
                                            } else {
                                                fmt::label(line)
                                            })
                                        })),
                                )
                            },
                        ),
                ),
        )
}

fn archive_stat(
    id: &'static str,
    label: &'static str,
    value: String,
    sub: String,
    tint: bool,
    p: Palette,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Group)
        .aria_label(label)
        .aria_description(format!("{value}, {sub}"))
        .min_w_0()
        .flex_1()
        .p(px(p.space_12))
        .flex()
        .flex_col()
        .gap(px(5.))
        .bg(p.bg_chrome)
        .rounded(px(p.radius_card))
        .border_1()
        .border_color(p.border_default)
        .child(crate::extract_view::label(label, p))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(22.))
                .line_height(px(24.2))
                .text_color(if tint { p.accent } else { p.text_primary })
                .child(value),
        )
        .child(div().text_size(px(11.)).text_color(p.text_dim).child(sub))
}

fn test_table(report: &TestReport, problems_only: bool, p: Palette) -> impl IntoElement {
    let row = || {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .min_h(px(28.))
            .px(px(12.))
    };
    let heading = |text: &'static str| {
        div()
            .id(text)
            .role(Role::ColumnHeader)
            .child(chrome::caption(text, p))
    };
    div()
        .id("info-result-table")
        .debug_selector(|| "info-result-table".into())
        .role(Role::Table)
        .aria_label("Archive test report")
        .rounded(px(p.radius_card))
        .overflow_hidden()
        .border_1()
        .border_color(p.border_default)
        .child(
            row()
                .id("info-result-header")
                .role(Role::Row)
                .bg(p.bg_chrome)
                .text_size(px(10.5))
                .text_color(p.text_dim)
                .child(heading("Result").w(px(80.)).flex_none())
                .child(heading("File").flex_1().min_w_0())
                .child(heading("Size").w(px(82.)).flex_none().text_right())
                .child(heading("Detail").flex_1().min_w_0()),
        )
        .children(
            report
                .visible_rows(problems_only)
                .enumerate()
                .map(|(i, entry)| {
                    let tone = match entry.kind {
                        ResultKind::Error => Tone::Error,
                        ResultKind::Warning => Tone::Warn,
                        ResultKind::Summary => Tone::Default,
                    };
                    row()
                        .id(("info-result-row", i))
                        .role(Role::Row)
                        .debug_selector(move || format!("info-result-row-{i}"))
                        .border_t_1()
                        .border_color(p.border_row)
                        .bg(if i % 2 == 1 { p.bg_row_alt } else { p.bg_app })
                        .child(
                            div()
                                .id("result-kind")
                                .role(Role::Cell)
                                .flex()
                                .items_center()
                                .w(px(80.))
                                .flex_none()
                                .child(bb::chip("result-chip", entry.kind.label(), tone, false, p)),
                        )
                        .child(
                            div()
                                .id("result-file")
                                .role(Role::Cell)
                                .min_w_0()
                                .flex_1()
                                .font_family(p.mono)
                                .text_size(px(11.5))
                                .text_color(if entry.kind == ResultKind::Error {
                                    p.error_text
                                } else {
                                    p.text_body
                                })
                                .child(entry.file()),
                        )
                        .child(
                            div()
                                .id("result-size")
                                .role(Role::Cell)
                                .w(px(82.))
                                .flex_none()
                                .text_right()
                                .text_color(p.text_muted)
                                .child(entry.size_label()),
                        )
                        .child(
                            div()
                                .id("result-detail")
                                .role(Role::Cell)
                                .flex_1()
                                .min_w_0()
                                .py(px(4.))
                                .text_color(p.text_secondary)
                                .child(entry.detail.clone()),
                        )
                }),
        )
        .when(
            problems_only && report.visible_rows(true).next().is_none(),
            |table| table.child(row().text_color(p.text_dim).child("No reported problems.")),
        )
}
