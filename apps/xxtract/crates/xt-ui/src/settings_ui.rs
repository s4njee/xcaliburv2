//! Settings share the browser's modal, state writer, and extraction defaults.

use gpui::{AnyElement, Context, IntoElement, Window, div, prelude::*};
use xt_core::{
    browse::Column,
    state::{Settings, ViewMode},
};

use crate::{
    bb::Button,
    browser::Browser,
    create_view::{segment, segments},
    extract_ui::{POLICIES, TRASH_CHOICES},
    extract_view::{button, checkbox, footer, label, modal_frame, title_bar},
    scale::px,
    theme::Palette,
};

impl Browser {
    pub(crate) fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_dialog.is_some()
            || self.create_dialog.is_some()
            || self.convert_dialog.is_some()
            || self.info_dialog.is_some()
            || self.extract_dialog.is_some()
            || self.extract_preparation.is_some()
            || self.jobs.shown.is_some()
        {
            return;
        }
        self.settings_dialog = Some(self.settings());
        self.capture_modal_focus(window, cx);
        cx.notify();
    }

    pub(crate) fn close_settings(
        &mut self,
        apply: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(settings) = self.settings_dialog.take() else {
            return false;
        };
        if apply {
            if self.default_view != settings.default_view {
                self.use_default_view(settings.default_view);
            }
            if !settings.use_keyring {
                self.clear_keyring_choices();
            }
            self.apply_settings(&settings);
            self.write_state();
        }
        self.restore_modal_focus(window, cx);
        cx.notify();
        true
    }

    fn change_settings(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Settings)) {
        if let Some(draft) = self.settings_dialog.as_mut() {
            change(draft);
            cx.notify();
        }
    }

    pub(crate) fn render_settings(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let draft = self.settings_dialog.as_ref()?;
        let group = "Default archive view";
        let views = segments(group, p).children(
            [
                ("Details", ViewMode::Details),
                ("List", ViewMode::List),
                ("Thumbnails", ViewMode::Thumbnails),
            ]
            .map(|(label, mode)| {
                segment(
                    group,
                    label,
                    draft.default_view == mode,
                    None,
                    p,
                    cx,
                    move |this, _, cx| this.change_settings(cx, |draft| draft.default_view = mode),
                )
            }),
        );
        let column_ids = [
            "settings-column-encrypted",
            "settings-column-name",
            "settings-column-size",
            "settings-column-packed",
            "settings-column-ratio",
            "settings-column-modified",
            "settings-column-attr",
            "settings-column-crc",
            "settings-column-method",
        ];
        let columns = div().flex().flex_wrap().gap(px(10.)).children(
            Column::ALL
                .into_iter()
                .zip(column_ids)
                .enumerate()
                .map(|(i, (col, id))| {
                    checkbox(
                        id,
                        col.label(),
                        !draft.hidden_columns[i],
                        (col == Column::Name).then_some("The name column is always shown."),
                        p,
                        cx,
                        move |this, _, cx| {
                            this.change_settings(cx, |draft| draft.hidden_columns[i] ^= true)
                        },
                    )
                }),
        );
        let group = "If a file already exists";
        let conflicts = segments(group, p).children(POLICIES.map(|(label, policy)| {
            segment(
                group,
                label,
                draft.extract.conflicts == policy,
                None,
                p,
                cx,
                move |this, _, cx| {
                    this.change_settings(cx, |draft| draft.extract.conflicts = policy)
                },
            )
        }));
        let group = "Move the archive to Trash after extraction";
        let trash = segments(group, p).children(TRASH_CHOICES.map(|(policy, _, label)| {
            segment(
                group,
                label,
                draft.extract.trash == policy,
                None,
                p,
                cx,
                move |this, _, cx| this.change_settings(cx, |draft| draft.extract.trash = policy),
            )
        }));
        let pane = div()
            .id("settings-options")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(16.))
            .py(px(12.))
            .text_size(px(12.))
            .child(group_section("Default archive view", p).child(views))
            .child(group_section("Details columns", p).child(columns))
            .child(checkbox(
                "settings-reopen",
                "Reopen archive tabs on startup",
                draft.reopen_tabs,
                None,
                p,
                cx,
                |this, _, cx| this.change_settings(cx, |draft| draft.reopen_tabs ^= true),
            ))
            .child(group_section("If a file already exists", p).child(conflicts))
            .child(checkbox(
                "settings-archive-folder",
                "Create a folder named after the archive",
                draft.extract.archive_folder,
                None,
                p,
                cx,
                |this, _, cx| {
                    this.change_settings(cx, |draft| draft.extract.archive_folder ^= true)
                },
            ))
            .child(checkbox(
                "settings-strip-folder",
                "Strip a single top-level folder",
                draft.extract.strip_top_directory,
                None,
                p,
                cx,
                |this, _, cx| {
                    this.change_settings(cx, |draft| draft.extract.strip_top_directory ^= true)
                },
            ))
            .child(checkbox(
                "settings-show-destination",
                "Open the destination after Extract To",
                draft.extract.open_when_done,
                None,
                p,
                cx,
                |this, _, cx| {
                    this.change_settings(cx, |draft| draft.extract.open_when_done ^= true)
                },
            ))
            .child(group_section("Move the archive to Trash after extraction", p).child(trash))
            .child(self.temp_limit_control(
                "Temporary copy per opened member",
                false,
                draft.temp.open_mib,
                p,
                cx,
            ))
            .child(self.temp_limit_control(
                "Temporary copies per drag",
                true,
                draft.temp.drag_mib,
                p,
                cx,
            ))
            .child(checkbox(
                "settings-keyring",
                "Use the desktop keyring for archive passwords",
                draft.use_keyring && !cfg!(target_os = "macos"),
                cfg!(target_os = "macos")
                    .then_some("Saving passwords in the Mac's Keychain is not available yet"),
                p,
                cx,
                |this, _, cx| this.change_settings(cx, |draft| draft.use_keyring ^= true),
            ));
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .child(title_bar(
                "Settings".into(),
                "",
                button(
                    "settings-close",
                    "Close",
                    Button::Ghost,
                    false,
                    p,
                    cx,
                    |this, w, cx| {
                        this.close_settings(false, w, cx);
                    },
                ),
                p,
            ))
            .child(pane)
            .child(
                footer(p)
                    .justify_end()
                    .child(button(
                        "settings-cancel",
                        "Cancel",
                        Button::Default,
                        false,
                        p,
                        cx,
                        |this, w, cx| {
                            this.close_settings(false, w, cx);
                        },
                    ))
                    .child(button(
                        "settings-apply",
                        "Apply",
                        Button::Primary,
                        false,
                        p,
                        cx,
                        |this, w, cx| {
                            this.close_settings(true, w, cx);
                        },
                    )),
            );
        Some(
            modal_frame(
                self,
                "settings-dialog",
                "Settings",
                (650., 640.),
                content,
                p,
                cx,
            )
            .into_any_element(),
        )
    }

    fn temp_limit_control(
        &self,
        group: &'static str,
        drag: bool,
        value: u16,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let choices = [
            (64, "64 MiB"),
            (128, "128 MiB"),
            (256, "256 MiB"),
            (512, "512 MiB"),
            (1024, "1 GiB"),
            (2048, "2 GiB"),
        ];
        group_section(group, p).child(
            segments(group, p).children(
                choices
                    .into_iter()
                    .filter(move |(size, _)| !drag || *size <= 512)
                    .map(|(size, label)| {
                        segment(
                            group,
                            label,
                            value == size,
                            None,
                            p,
                            cx,
                            move |this, _, cx| {
                                this.change_settings(cx, |draft| {
                                    if drag {
                                        draft.temp.drag_mib = size;
                                    } else {
                                        draft.temp.open_mib = size;
                                    }
                                });
                            },
                        )
                    }),
            ),
        )
    }
}

fn group_section(title: &'static str, p: Palette) -> gpui::Div {
    div().flex().flex_col().gap(px(6.)).child(label(title, p))
}
