//! Review HandBrake presets before saving them in the normal preset catalogue.
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AppContext, Context, Entity, Focusable, IntoElement, ParentElement, PathPromptOptions, Styled,
    Window, div, prelude::*,
};
use mkit::button::{Button, Variant};
use mkit::text_field::TextField;
use xx_convert::HandBrakeImport;

use super::{Convert, presets};
use crate::{scale::px, theme::palette};

#[derive(Default)]
pub(super) struct Importer {
    sheet: Option<Sheet>,
    generation: usize,
}

struct Sheet {
    path: Entity<TextField>,
    stage: Stage,
    error: Option<String>,
}

enum Stage {
    Choose,
    Reading,
    Review(Arc<HandBrakeImport>),
    Saving(Arc<HandBrakeImport>),
    Done(Vec<String>),
}

impl Importer {
    pub(super) fn active(&self) -> bool {
        self.sheet.is_some()
    }
}

impl Convert {
    pub(super) fn start_preset_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preset_import.active() {
            return;
        }
        let path = cx.new(|cx| {
            TextField::new(cx)
                .with_label("Preset file")
                .with_placeholder("HandBrake preset JSON")
        });
        let focus = path.read(cx).focus_handle(cx);
        self.preset_import.sheet = Some(Sheet {
            path,
            stage: Stage::Choose,
            error: None,
        });
        cx.on_next_frame(window, move |_, window, cx| window.focus(&focus, cx));
        cx.notify();
    }

    fn dismiss_import(&mut self, cx: &mut Context<Self>) {
        if self
            .preset_import
            .sheet
            .as_ref()
            .is_some_and(|sheet| matches!(sheet.stage, Stage::Saving(_)))
        {
            return;
        }
        self.preset_import.generation = self.preset_import.generation.wrapping_add(1);
        self.preset_import.sheet = None;
        cx.notify();
    }

    fn browse_import(&self, cx: &mut Context<Self>) {
        let generation = self.preset_import.generation;
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a HandBrake preset export".into()),
        });
        cx.spawn(async move |this, cx| {
            let picked = pick.await;
            let _ = this.update(cx, |this, cx| {
                if this.preset_import.generation != generation {
                    return;
                }
                match picked {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.review_import(path, cx);
                        }
                    }
                    Ok(Err(error)) => {
                        if let Some(sheet) = &mut this.preset_import.sheet {
                            sheet.error = Some(format!(
                                "Could not open the file picker. Enter the path instead. {error}"
                            ));
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    fn review_typed_import(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.preset_import.sheet else {
            return;
        };
        let typed = sheet.path.read(cx).text();
        if typed.trim().is_empty() {
            sheet.error = Some("Choose a HandBrake preset JSON file.".into());
            cx.notify();
            return;
        }
        let path = PathBuf::from(typed.trim());
        let path = if path.is_relative() {
            self.sources
                .first()
                .and_then(|source| source.path.parent())
                .map_or(path.clone(), |dir| dir.join(&path))
        } else {
            path
        };
        self.review_import(path, cx);
    }

    fn review_import(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.preset_import.sheet else {
            return;
        };
        if !matches!(sheet.stage, Stage::Choose) {
            return;
        }
        self.preset_import.generation = self.preset_import.generation.wrapping_add(1);
        let generation = self.preset_import.generation;
        sheet.stage = Stage::Reading;
        sheet.error = None;
        cx.notify();
        let read = cx.background_spawn(async move { xx_convert::read_handbrake_presets(&path) });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.preset_import.generation != generation {
                    return;
                }
                if let Some(sheet) = &mut this.preset_import.sheet {
                    match result {
                        Ok(report) => sheet.stage = Stage::Review(Arc::new(report)),
                        Err(error) => {
                            sheet.stage = Stage::Choose;
                            sheet.error = Some(format!("{error:#}"));
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn save_import(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.preset_import.sheet else {
            return;
        };
        let Stage::Review(report) = &sheet.stage else {
            return;
        };
        if report.importable() == 0 {
            return;
        }
        let report = report.clone();
        sheet.stage = Stage::Saving(report.clone());
        sheet.error = None;
        cx.notify();
        let save = cx.background_spawn(async move {
            let mut names = Vec::new();
            let book = presets::edit(|book| {
                names = report.append_to(book)?;
                Ok(())
            })?;
            Ok::<_, anyhow::Error>((book, names))
        });
        cx.spawn(async move |this, cx| {
            let result = save.await;
            if let Ok((book, _)) = &result {
                cx.update(|cx| cx.set_global(presets::Catalog(book.clone())));
            }
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((book, names)) => {
                        // Refresh the picker without replacing the open clip's settings.
                        let selection = this.selected_preset(cx).map(|entry| entry.id.clone());
                        this.install_presets(&book, selection, cx);
                        if let Some(sheet) = &mut this.preset_import.sheet {
                            sheet.stage = Stage::Done(names);
                        }
                    }
                    Err(error) => {
                        if let Some(sheet) = &mut this.preset_import.sheet {
                            if let Stage::Saving(report) = &sheet.stage {
                                sheet.stage = Stage::Review(report.clone());
                            }
                            sheet.error = Some(format!("{error:#}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_preset_import(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .border_b_1()
            .border_color(p.border)
            .pb(px(8.));
        let Some(sheet) = &self.preset_import.sheet else {
            return panel;
        };
        panel = panel.child("Import HandBrake presets");
        let saving = matches!(sheet.stage, Stage::Saving(_));
        let close = Button::new(if matches!(sheet.stage, Stage::Done(_)) {
            "Done"
        } else {
            "Cancel import"
        })
        .id(85113)
        .variant(Variant::Ghost)
        .disabled(saving)
        .on_click(cx.listener(|this, _, _, cx| this.dismiss_import(cx)));
        panel = match &sheet.stage {
            Stage::Choose => panel.child(
                div().flex().items_center().gap(px(8.))
                    .child(div().min_w_0().flex_1().child(sheet.path.clone()))
                    .child(Button::new("Browse…").id(85114).variant(Variant::Outline)
                        .on_click(cx.listener(|this, _, _, cx| this.browse_import(cx))))
                    .child(Button::new("Review").id(85115)
                        .on_click(cx.listener(|this, _, _, cx| this.review_typed_import(cx))))
                    .child(close),
            ),
            Stage::Reading => panel.child(div().flex().items_center().gap(px(8.)).child("Reading presets…").child(close)),
            Stage::Review(report) | Stage::Saving(report) => panel
                .child(div().text_color(p.text_muted).child(format!(
                    "{} of {} presets can be imported. Review any skipped settings below.",
                    report.importable(), report.entries.len()
                )))
                .child(
                    div().id("handbrake-import-report").max_h(px(124.)).overflow_y_scroll()
                        .children(report.entries.iter().map(|entry| {
                            let name = if let Some(video) = &entry.video {
                                format!("{} · {} · {}", entry.name, video.container.label(), video.codec.label())
                            } else {
                                format!("{} · Not imported", entry.name)
                            };
                            let unavailable = entry.video.as_ref().is_some_and(|video| {
                                self.tools.is_some_and(|tools| !video.preset_available(tools))
                            });
                            div().py(px(3.)).child(name)
                                .when(unavailable, |d| d.child(div().text_size(px(11.)).text_color(p.warning)
                                    .child("Can be saved, but an encoder required by this preset is unavailable.")))
                                .children(entry.notes.iter().map(|note| {
                                div().text_size(px(11.)).text_color(p.text_muted).child(note.clone())
                            }))
                        })),
                )
                .child(div().flex().items_center().gap(px(8.))
                    .child(Button::new(if saving { "Importing…" } else { "Import and save" })
                        .id(85116).disabled(saving || report.importable() == 0)
                        .on_click(cx.listener(|this, _, _, cx| this.save_import(cx))))
                    .child(close)),
            Stage::Done(names) => panel
                .child(format!("Saved {} preset{} under Saved presets.", names.len(), if names.len() == 1 { "" } else { "s" }))
                .child(div().id("saved-handbrake-presets").max_h(px(80.)).overflow_y_scroll()
                    .children(names.iter().map(|name| div().child(name.clone()))))
                .child(close),
        };
        if let Some(error) = &sheet.error {
            panel = panel.child(div().text_color(p.warning).child(error.clone()));
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::Kind;

    /// CV-1003: the dialog reviews an export, with what it skips, before anything is saved.
    #[gpui::test]
    async fn an_export_is_reviewed_before_it_is_saved(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        let fixtures =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../spikes/convert/fixtures");
        // No video, which the dialog says once it has looked; the presets don't depend on it.
        let source = xx_core::fs::stat_entry(&fixtures.join("handbrake-presets.json")).unwrap();
        let (view, cx) = cx.add_window_view(|_, cx| Convert::new(vec![source], Kind::Video, cx));
        let stage = |view: &Convert| match view.preset_import.sheet.as_ref().map(|s| &s.stage) {
            Some(Stage::Review(report)) => Some(report.clone()),
            _ => None,
        };

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.start_preset_import(window, cx);
                view.review_import(fixtures.join("no-such-export.json"), cx);
            })
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            let sheet = view.preset_import.sheet.as_ref().unwrap();
            assert!(matches!(sheet.stage, Stage::Choose) && sheet.error.is_some());
            view.review_import(fixtures.join("handbrake-presets.json"), cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            let report = stage(view).expect("the review");
            assert_eq!((report.importable(), report.entries.len()), (3, 4));
            let refused = report.entries.iter().find(|entry| entry.video.is_none());
            assert!(!refused.unwrap().notes.is_empty());
            assert!(
                report
                    .entries
                    .iter()
                    .any(|e| e.video.is_some() && !e.notes.is_empty())
            );
            let _ = view.render_preset_import(cx);
            view.dismiss_import(cx);
            assert!(!view.preset_import.active());
        });
    }
}
