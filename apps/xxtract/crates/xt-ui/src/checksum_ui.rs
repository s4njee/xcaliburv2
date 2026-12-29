//! Checksums for files selected in Windows Explorer.

use std::{collections::HashSet, path::PathBuf};

use gpui::{AnyElement, ClipboardItem, Context, IntoElement, Role, Window, div, prelude::*};
use xt_core::{
    checksums::{sha256, sha256_expectations},
    engine::cancel::CancelToken,
    fmt,
};

use crate::{
    bb::Button,
    browser::Browser,
    create_view::disabled_button,
    extract_ui::display_path,
    extract_view::{button, footer, modal_frame, title_bar},
    scale::px,
    theme::Palette,
};

struct FileChecksum {
    path: PathBuf,
    hash: Result<String, String>,
    comparison: Option<&'static str>,
}

pub(crate) struct ChecksumDialog {
    paths: Vec<PathBuf>,
    cancel: CancelToken,
    choosing: bool,
    checking: bool,
    rows: Vec<FileChecksum>,
    message: Option<String>,
}

impl Drop for ChecksumDialog {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Browser {
    pub(crate) fn begin_checksums(
        &mut self,
        mut paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut references = paths.iter().enumerate().filter_map(|(index, path)| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("sha256"))
                .then_some(index)
        });
        let reference = match (paths.len(), references.next(), references.next()) {
            (n, Some(i), None) if n > 1 => Some(paths.remove(i)),
            _ => None,
        };
        self.checksum_dialog = Some(ChecksumDialog {
            paths,
            cancel: CancelToken::new(),
            choosing: false,
            checking: false,
            rows: Vec::new(),
            message: None,
        });
        self.capture_modal_focus(window, cx);
        self.check_files(reference, cx);
    }

    fn check_files(&mut self, reference: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(dialog) = self.checksum_dialog.as_mut().filter(|d| !d.checking) else {
            return;
        };
        dialog.checking = true;
        dialog.message = None;
        dialog.rows.clear();
        let paths = dialog.paths.clone();
        let cancel = dialog.cancel.clone();
        cx.spawn(async move |this, cx| {
            let worker_cancel = cancel.clone();
            let (rows, message) = cx
                .background_spawn(async move {
                    let expected = reference
                        .as_ref()
                        .map(|file| {
                            let selected: Vec<_> = paths
                                .iter()
                                .map(|path| dunce::simplified(path).to_owned())
                                .collect();
                            sha256_expectations(file, &selected)
                        })
                        .transpose();
                    let message = match &expected {
                        Ok(_) => reference
                            .as_deref()
                            .map(|path| format!("Compared with {}", display_path(path))),
                        Err(error) => Some(fmt::label(&error.to_string())),
                    };
                    let expected = expected.ok().flatten();
                    let mut rows = Vec::new();
                    for (index, path) in paths.into_iter().enumerate() {
                        if worker_cancel.is_cancelled() {
                            break;
                        }
                        let hash = sha256(&path, &worker_cancel)
                            .map_err(|error| fmt::label(&error.to_string()));
                        let comparison = expected.as_ref().and_then(|entries| {
                            hash.as_ref().ok().map(|hash| match &entries[index] {
                                Some(expected) if hash.eq_ignore_ascii_case(expected) => "Match",
                                Some(_) => "Mismatch",
                                None => "Missing from checksum file",
                            })
                        });
                        rows.push(FileChecksum {
                            path,
                            hash,
                            comparison,
                        });
                    }
                    (rows, message)
                })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                let Some(dialog) = &mut this.checksum_dialog else {
                    return;
                };
                dialog.checking = false;
                dialog.rows = rows;
                dialog.message = message;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_checksum_reference(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self
            .checksum_dialog
            .as_mut()
            .filter(|d| !d.checking && !d.choosing)
        else {
            return;
        };
        dialog.choosing = true;
        #[cfg(not(test))]
        let folder = dialog
            .paths
            .first()
            .and_then(|p| p.parent())
            .map(std::path::Path::to_owned);
        cx.spawn(async move |this, cx| {
            #[cfg(not(test))]
            let choice = crate::chooser::checksum_at(folder.as_deref())
                .map_err(|_| "Could not open the system file chooser.");
            #[cfg(test)]
            let choice = {
                let prompt = cx.update(|cx| {
                    cx.prompt_for_paths(gpui::PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some("Choose SHA-256 reference".into()),
                    })
                });
                Ok::<_, &str>(
                    prompt
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .flatten()
                        .and_then(|paths| paths.into_iter().next()),
                )
            };
            let _ = this.update(cx, |this, cx| {
                let Some(dialog) = &mut this.checksum_dialog else {
                    return;
                };
                dialog.choosing = false;
                match choice {
                    Ok(Some(path)) => this.check_files(Some(path), cx),
                    Ok(None) => cx.notify(),
                    Err(error) => {
                        dialog.message = Some(error.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn copy_sha256(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self
            .checksum_dialog
            .as_mut()
            .filter(|d| !d.checking && !d.choosing)
        else {
            return;
        };
        let mut names = HashSet::new();
        let unique_names = dialog
            .rows
            .iter()
            .all(|row| names.insert(row.path.file_name()));
        let mut lines = Vec::new();
        for row in &dialog.rows {
            let Ok(hash) = &row.hash else { continue };
            let path = dunce::simplified(&row.path);
            let name = if unique_names {
                path.file_name().and_then(|name| name.to_str())
            } else {
                path.to_str()
            };
            let Some(name) = name.filter(|name| !name.contains(['\r', '\n'])) else {
                dialog.message =
                    Some("A filename cannot be written to a UTF-8 checksum list.".into());
                cx.notify();
                return;
            };
            lines.push(format!("{hash}  {name}"));
        }
        if !lines.is_empty() {
            let count = lines.len();
            cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\r\n")));
            dialog.message = Some(if count == 1 {
                "Copied one SHA-256 checksum.".into()
            } else {
                format!("Copied {count} SHA-256 checksums.")
            });
            cx.notify();
        }
    }

    pub(crate) fn render_checksums(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let dialog = self.checksum_dialog.as_ref()?;
        let title = "SHA-256 checksums";
        let ready = !dialog.checking && !dialog.choosing;
        let busy_reason = "Wait for the current checksum operation to finish.";
        let status = if dialog.checking {
            "Calculating SHA-256…"
        } else {
            dialog
                .message
                .as_deref()
                .unwrap_or("Choose a checksum file to verify the selected files.")
        };
        let list = div()
            .id("checksum-files")
            .role(Role::List)
            .aria_label("Selected files")
            .flex_1()
            .overflow_y_scroll()
            .px(px(16.))
            .children(dialog.rows.iter().enumerate().map(|(index, row)| {
                let label = display_path(&row.path);
                let value = row
                    .hash
                    .as_ref()
                    .map_or_else(|err| err.clone(), Clone::clone);
                let comparison = row.comparison.unwrap_or("");
                let color = if row.hash.is_err()
                    || matches!(comparison, "Mismatch" | "Missing from checksum file")
                {
                    p.error_text
                } else {
                    p.text_body
                };
                div()
                    .id(("checksum-file", index))
                    .role(Role::ListItem)
                    .aria_label(format!("{label}. {comparison} {value}"))
                    .py(px(8.))
                    .border_b_1()
                    .border_color(p.border_default)
                    .child(div().text_color(p.text_primary).child(label))
                    .child(
                        div()
                            .font_family(p.mono)
                            .text_size(px(12.))
                            .text_color(color)
                            .child(value),
                    )
                    .when(!comparison.is_empty(), |row| {
                        row.child(div().text_color(color).child(comparison))
                    })
            }));
        let panel = div()
            .size_full()
            .flex()
            .flex_col()
            .child(title_bar(title.into(), "", gpui::Empty, p))
            .child(
                div()
                    .id("checksum-status")
                    .role(Role::Status)
                    .aria_label(status.to_owned())
                    .px(px(16.))
                    .py(px(8.))
                    .child(status.to_owned()),
            )
            .child(list)
            .child(
                footer(p)
                    .child(if ready {
                        button(
                            "checksum-verify",
                            "Choose checksum file…",
                            Button::Default,
                            true,
                            p,
                            cx,
                            |this, _, cx| this.choose_checksum_reference(cx),
                        )
                        .into_any_element()
                    } else {
                        disabled_button("checksum-verify", "Choose checksum file…", busy_reason, p)
                    })
                    .child(if ready && dialog.rows.iter().any(|row| row.hash.is_ok()) {
                        button(
                            "checksum-copy",
                            "Copy SHA-256",
                            Button::Default,
                            true,
                            p,
                            cx,
                            |this, _, cx| this.copy_sha256(cx),
                        )
                        .into_any_element()
                    } else {
                        let reason = if ready {
                            "No checksums are available to copy."
                        } else {
                            busy_reason
                        };
                        disabled_button("checksum-copy", "Copy SHA-256", reason, p)
                    })
                    .child(div().flex_1())
                    .child(button(
                        "checksum-close",
                        "Close",
                        Button::Default,
                        true,
                        p,
                        cx,
                        |this, window, _| {
                            this.checksum_dialog = None;
                            window.remove_window();
                        },
                    )),
            );
        Some(
            modal_frame(self, "checksum-dialog", title, (820., 580.), panel, p, cx)
                .into_any_element(),
        )
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use crate::{
        DesktopAction,
        browser_tests::{add_browser, click_debug, wait_for_job_state},
    };
    use gpui::TestAppContext;
    use std::fs;

    #[gpui::test]
    fn explorer_checksum_selection_verifies_and_copies_the_calculated_hashes(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("写真 & 100%.txt");
        let second = dir.path().join("changed.txt");
        let third = dir.path().join("missing.txt");
        let reference = dir.path().join("selected.sha256");
        let invalid = dir.path().join("invalid.txt");
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        for file in [&first, &second, &third] {
            fs::write(file, b"abc").unwrap();
        }
        fs::write(
            &reference,
            format!(
                "{hash}  写真 & 100%.txt\n{} *changed.txt\n{hash}  unselected.txt\n",
                "0".repeat(64)
            ),
        )
        .unwrap();
        fs::write(&invalid, "This is not a checksum list.\n").unwrap();
        cx.update(crate::init);
        let (view, cx) = add_browser(cx, Browser::new_without_session);
        cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(800.)));
        cx.update(|window, app| {
            view.update(app, |browser, cx| {
                browser.begin_desktop(
                    DesktopAction::Checksums,
                    vec![first, second, third, reference],
                    window,
                    cx,
                );
            });
        });
        let ready = |browser: &Browser| {
            browser
                .checksum_dialog
                .as_ref()
                .is_some_and(|d| !d.checking && !d.choosing)
        };
        wait_for_job_state(&view, cx, ready);
        view.read_with(cx, |browser, _| {
            let dialog = browser.checksum_dialog.as_ref().unwrap();
            let results: Vec<_> = dialog.rows.iter().map(|row| row.comparison).collect();
            assert_eq!(
                results,
                [
                    Some("Match"),
                    Some("Mismatch"),
                    Some("Missing from checksum file")
                ]
            );
        });
        click_debug(cx, "checksum-copy");
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap(),
            format!("{hash}  写真 & 100%.txt\r\n{hash}  changed.txt\r\n{hash}  missing.txt")
        );

        click_debug(cx, "checksum-verify");
        cx.simulate_path_prompt_response(|options| {
            assert!(options.files && !options.directories && !options.multiple);
            Some(vec![invalid])
        });
        wait_for_job_state(&view, cx, ready);
        view.read_with(cx, |browser, _| {
            let dialog = browser.checksum_dialog.as_ref().unwrap();
            assert!(
                dialog
                    .message
                    .as_deref()
                    .unwrap()
                    .contains("Invalid SHA-256 record")
            );
            assert_eq!(dialog.rows.len(), 3);
            assert!(
                dialog
                    .rows
                    .iter()
                    .all(|row| row.hash.is_ok() && row.comparison.is_none())
            );
        });
    }
}
