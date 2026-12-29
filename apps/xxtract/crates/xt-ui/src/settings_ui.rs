//! Settings share the browser's modal, state writer, and extraction defaults.

use gpui::{AnyElement, Context, IntoElement, Window, div, prelude::*};
#[cfg(windows)]
use xt_core::explorer::{ExplorerCommand, ExplorerCommands, has_package_identity};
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

#[cfg(windows)]
pub(crate) enum ExplorerSettings {
    Available {
        original: ExplorerCommands,
        edited: ExplorerCommands,
        save_error: Option<String>,
    },
    Unavailable(String),
}

#[cfg(windows)]
#[derive(Default)]
pub(crate) enum ExplorerSetup {
    #[default]
    Unseen,
    Choosing(Option<String>),
    Finished,
}

impl Browser {
    #[cfg(windows)]
    pub(crate) fn offer_explorer_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.explorer_setup, ExplorerSetup::Unseen)
            || self.modal_return.is_some()
            || !has_package_identity()
        {
            return;
        }
        if matches!(ExplorerCommands::configured(), Ok(None)) {
            self.show_explorer_setup(window, cx);
        } else {
            self.explorer_setup = ExplorerSetup::Finished;
        }
    }

    #[cfg(windows)]
    pub(crate) fn show_explorer_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.explorer_setup = ExplorerSetup::Choosing(None);
        self.capture_modal_focus(window, cx);
        cx.notify();
    }

    #[cfg(windows)]
    fn choose_explorer_setup(
        &mut self,
        commands: ExplorerCommands,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ExplorerSetup::Choosing(save_error) = &mut self.explorer_setup else {
            return;
        };
        // A choice saved in another window while setup was open takes precedence.
        let result = ExplorerCommands::configured().and_then(|configured| {
            if configured.is_some() {
                Ok(())
            } else {
                commands.save()
            }
        });
        if let Err(error) = result {
            *save_error = Some(format!("Could not save Explorer settings. {error}"));
            cx.notify();
        } else {
            self.dismiss_explorer_setup(window, cx);
        }
    }

    #[cfg(windows)]
    pub(crate) fn dismiss_explorer_setup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(self.explorer_setup, ExplorerSetup::Choosing(_)) {
            return false;
        }
        self.explorer_setup = ExplorerSetup::Finished;
        self.restore_modal_focus(window, cx);
        cx.notify();
        true
    }

    #[cfg(windows)]
    pub(crate) fn render_explorer_setup(
        &self,
        p: Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        use gpui::Role;

        let ExplorerSetup::Choosing(error) = &self.explorer_setup else {
            return None;
        };
        let detail = "Choose whether xxtract commands appear in the Windows 11 Explorer menu. You can change this in Settings.";
        let body = div()
            .size_full()
            .flex()
            .flex_col()
            .child(title_bar(
                "Explorer menu setup".into(),
                "",
                button(
                    "explorer-setup-close",
                    "×",
                    Button::Ghost,
                    false,
                    p,
                    cx,
                    |this, window, cx| {
                        this.dismiss_explorer_setup(window, cx);
                    },
                ),
                p,
            ))
            .child(
                div()
                    .flex_1()
                    .px(px(18.))
                    .py(px(16.))
                    .child(
                        div()
                            .id("explorer-setup-detail")
                            .role(Role::Label)
                            .aria_label(detail)
                            .child(detail),
                    )
                    .when_some(error.as_ref(), |content, error| {
                        content.child(
                            div()
                                .id("explorer-setup-error")
                                .role(Role::Alert)
                                .aria_label(error.clone())
                                .text_color(p.error_text)
                                .child(error.clone()),
                        )
                    }),
            )
            .child(
                footer(p)
                    .child(button(
                        "explorer-setup-later",
                        "Not now",
                        Button::Ghost,
                        true,
                        p,
                        cx,
                        |this, window, cx| {
                            this.dismiss_explorer_setup(window, cx);
                        },
                    ))
                    .child(div().flex_1())
                    .child(button(
                        "explorer-setup-hide",
                        "Hide Explorer commands",
                        Button::Default,
                        true,
                        p,
                        cx,
                        |this, window, cx| {
                            this.choose_explorer_setup(ExplorerCommands::hidden(), window, cx);
                        },
                    ))
                    .child(button(
                        "explorer-setup-show",
                        "Show Explorer commands",
                        Button::Primary,
                        true,
                        p,
                        cx,
                        |this, window, cx| {
                            this.choose_explorer_setup(ExplorerCommands::default(), window, cx);
                        },
                    )),
            );
        Some(
            modal_frame(
                self,
                "explorer-setup",
                "Explorer menu setup",
                (580., 228.),
                body,
                p,
                cx,
            )
            .into_any_element(),
        )
    }

    pub(crate) fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if matches!(self.explorer_setup, ExplorerSetup::Choosing(_)) {
            return;
        }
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
        #[cfg(windows)]
        {
            self.explorer_settings = Some(if has_package_identity() {
                match ExplorerCommands::load() {
                    Ok(original) => ExplorerSettings::Available {
                        original,
                        edited: original,
                        save_error: None,
                    },
                    Err(error) => ExplorerSettings::Unavailable(format!(
                        "Could not read Explorer settings. {error}"
                    )),
                }
            } else {
                ExplorerSettings::Unavailable(
                    "Install the MSIX to configure the Windows 11 Explorer menu here.".into(),
                )
            });
        }
        self.capture_modal_focus(window, cx);
        cx.notify();
    }

    pub(crate) fn close_settings(
        &mut self,
        apply: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        #[cfg(windows)]
        if apply
            && let Some(ExplorerSettings::Available {
                original,
                edited,
                save_error,
            }) = &mut self.explorer_settings
            && edited != original
            && let Err(error) = edited.save()
        {
            *save_error = Some(format!("Could not save Explorer settings. {error}"));
            cx.notify();
            return true;
        }
        let Some(settings) = self.settings_dialog.take() else {
            return false;
        };
        #[cfg(windows)]
        {
            self.explorer_settings = None;
        }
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
        let group = if cfg!(windows) {
            "Move the archive to the Recycle Bin after extraction"
        } else {
            "Move the archive to Trash after extraction"
        };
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
            .child(group_section(group, p).child(trash))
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
                if cfg!(windows) {
                    "Use Windows Credential Manager for archive passwords"
                } else {
                    "Use the desktop keyring for archive passwords"
                },
                draft.use_keyring && crate::keyring::UNAVAILABLE.is_none(),
                crate::keyring::UNAVAILABLE,
                p,
                cx,
                |this, _, cx| this.change_settings(cx, |draft| draft.use_keyring ^= true),
            ));
        #[cfg(windows)]
        let pane = pane.child(self.explorer_settings_section(p, cx));
        let footer = footer(p).justify_end();
        #[cfg(windows)]
        let footer = if let Some(ExplorerSettings::Available {
            save_error: Some(error),
            ..
        }) = &self.explorer_settings
        {
            footer.child(label(error.clone(), p).mr_auto())
        } else {
            footer
        };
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
                footer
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

    #[cfg(windows)]
    fn explorer_settings_section(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let title = "Windows 11 Explorer menu";
        let mut section = group_section(title, p)
            .id("settings-explorer-menu")
            .role(gpui::Role::Group)
            .aria_label(title);
        match &self.explorer_settings {
            Some(ExplorerSettings::Available { edited, .. }) => {
                let commands = [
                    (
                        "settings-explorer-open",
                        "Open archive",
                        ExplorerCommand::Open,
                    ),
                    (
                        "settings-explorer-here",
                        "Extract here",
                        ExplorerCommand::ExtractHere,
                    ),
                    (
                        "settings-explorer-folder",
                        "Extract to archive folder",
                        ExplorerCommand::ExtractToFolder,
                    ),
                    (
                        "settings-explorer-choose",
                        "Extract to…",
                        ExplorerCommand::ChooseDestination,
                    ),
                    (
                        "settings-explorer-test",
                        "Test archive",
                        ExplorerCommand::Test,
                    ),
                    (
                        "settings-explorer-add",
                        "Add to archive…",
                        ExplorerCommand::Add,
                    ),
                    (
                        "settings-explorer-zip",
                        "Add to ZIP",
                        ExplorerCommand::AddZip,
                    ),
                    ("settings-explorer-7z", "Add to 7z", ExplorerCommand::Add7z),
                    (
                        "settings-explorer-checksums",
                        "SHA-256 checksums…",
                        ExplorerCommand::Checksums,
                    ),
                ];
                section = section.children(commands.map(|(id, caption, command)| {
                    checkbox(
                        id,
                        caption,
                        edited.enabled(command),
                        None,
                        p,
                        cx,
                        move |this, _, cx| {
                            if let Some(ExplorerSettings::Available {
                                edited, save_error, ..
                            }) = &mut this.explorer_settings
                            {
                                edited.toggle(command);
                                *save_error = None;
                                cx.notify();
                            }
                        },
                    )
                }));
            }
            Some(ExplorerSettings::Unavailable(reason)) => {
                section = section.child(
                    label(reason.clone(), p)
                        .id("settings-explorer-unavailable")
                        .role(gpui::Role::Label)
                        .aria_label(reason.clone()),
                );
            }
            None => {}
        }
        section.child(div().child(button(
            "settings-windows-default-apps",
            "Open Windows Default apps",
            Button::Default,
            false,
            p,
            cx,
            |_, _, cx| cx.open_url("ms-settings:defaultapps"),
        )))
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
