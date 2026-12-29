//! Convert to a new archive using the writable formats xc advertises.

use std::path::{Path, PathBuf};

use gpui::{Context, Entity, Focusable, Subscription, Window, prelude::*};
use mkit::text_field::{InputChanged, TextField};
use xt_core::{
    archive_output::{ArchiveOutput, convert_output_exists, with_format},
    caps::Caps,
    compression::CompressionPreset,
    engine::{archive::Format, capabilities::Support},
};

use crate::{
    browser::Browser,
    extract_ui::display_path,
    job_ui::{CreateStep, JobLaunch},
};

pub(crate) struct ConvertDialog {
    pub(crate) source: PathBuf,
    default_path: PathBuf,
    name: String,
    pub(crate) path: PathBuf,
    pub(crate) field: Entity<TextField>,
    _edit: Subscription,
    pub(crate) formats: Vec<Support>,
    pub(crate) format: Format,
    pub(crate) preset: CompressionPreset,
    pub(crate) loading: bool,
    pub(crate) busy: bool,
    pub(crate) confirm: bool,
    pub(crate) error: Option<String>,
}

impl ConvertDialog {
    pub(crate) fn support(&self) -> Option<&Support> {
        self.formats
            .iter()
            .find(|support| support.format == self.format)
    }

    pub(crate) fn can_submit(&self) -> bool {
        !self.busy
            && self.path.file_name().is_some()
            && self.path != Path::new("-")
            && self.support().is_some_and(|s| s.convert.is_available())
    }

    fn set_path(&mut self, path: PathBuf, cx: &mut Context<Browser>) {
        let label = display_path(&path);
        self.path = path;
        self.field
            .update(cx, |field, cx| field.set_value(label, cx));
        self.error = None;
    }
}

impl Browser {
    pub(crate) fn cannot_convert(&self) -> Option<String> {
        self.cannot_extract().or_else(|| {
            self.tab()
                .and_then(|tab| tab.session())
                .filter(|s| s.info.entries == 0)
                .map(|_| "There are no members to convert.".into())
        })
    }

    pub(crate) fn show_convert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.convert_dialog.is_some()
            || self.info_dialog.is_some()
            || self.create_dialog.is_some()
            || self.extract_dialog.is_some()
            || self.extract_preparation.is_some()
            || self.jobs.shown.is_some()
        {
            return;
        }
        if let Some(reason) = self.cannot_convert() {
            self.notice = Some(reason);
            cx.notify();
            return;
        }
        let Some((tab, session)) = self.tab().and_then(|tab| Some((tab, tab.session()?))) else {
            return;
        };
        let source = session.info.path.clone();
        let source_format = session.info.format;
        let name = tab.name();
        let format = if source_format == Format::Zip {
            Format::SevenZip
        } else {
            Format::Zip
        };
        let default_path = tab.nested.as_ref().map_or_else(
            || source.clone(),
            |nested| {
                nested
                    .destination
                    .join(source.file_name().unwrap_or(source.as_os_str()))
            },
        );
        let path = with_format(&default_path, format);
        let label = display_path(&path);
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).with_label("Output archive");
            field.set_value(label, cx);
            field
        });
        let edit = cx.subscribe(&field, |this, field, edit: &InputChanged, cx| {
            if let Some(d) = this.convert_dialog.as_mut().filter(|d| d.field == field) {
                let path = Path::new(&edit.0);
                d.path = if let Ok(relative) = path.strip_prefix("~")
                    && let Some(home) = std::env::var_os("HOME")
                {
                    PathBuf::from(home).join(relative)
                } else {
                    path.to_owned()
                };
                d.error = None;
                cx.notify();
            }
        });
        self.convert_dialog = Some(ConvertDialog {
            source,
            default_path,
            name,
            path,
            field: field.clone(),
            _edit: edit,
            formats: Vec::new(),
            format,
            preset: CompressionPreset::Normal,
            loading: true,
            busy: false,
            confirm: false,
            error: None,
        });
        self.capture_modal_focus(window, cx);
        field.focus_handle(cx).focus(window, cx);
        cx.spawn(async move |this, cx| {
            let formats = cx.background_spawn(async { Caps::load(None) }).await;
            let _ = this.update(cx, |this, cx| {
                let Some(d) = this.convert_dialog.as_mut().filter(|d| d.field == field) else {
                    return;
                };
                d.loading = false;
                match formats {
                    Ok(caps) => {
                        d.formats = caps.formats().to_vec();
                        if !d.support().is_some_and(|s| s.convert.is_available())
                            && let Some(fallback) = d
                                .formats
                                .iter()
                                .find(|s| s.convert.is_available() && s.format != source_format)
                                .map(|s| s.format)
                        {
                            d.format = fallback;
                            d.set_path(with_format(&d.path, fallback), cx);
                        }
                    }
                    Err(err) => d.error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn dismiss_convert(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.convert_dialog.as_mut() else {
            return false;
        };
        if std::mem::take(&mut d.confirm) {
            d.field.focus_handle(cx).focus(window, cx);
        } else {
            self.convert_dialog = None;
            self.restore_modal_focus(window, cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn set_convert_format(&mut self, format: Format, cx: &mut Context<Self>) {
        let Some(d) = self.convert_dialog.as_mut().filter(|d| !d.busy) else {
            return;
        };
        let Some(support) = d
            .formats
            .iter()
            .find(|s| s.format == format && s.convert.is_available())
        else {
            return;
        };
        if d.preset.level(support.levels).is_none() {
            d.preset = CompressionPreset::Normal;
        }
        let basis = if d.path.file_name().is_some() {
            &d.path
        } else {
            &d.default_path
        };
        let path = with_format(basis, format);
        d.format = format;
        d.set_path(path, cx);
        cx.notify();
    }

    pub(crate) fn set_convert_preset(&mut self, preset: CompressionPreset, cx: &mut Context<Self>) {
        if let Some(d) = self.convert_dialog.as_mut().filter(|d| !d.busy)
            && d.support()
                .is_some_and(|s| preset.level(s.levels).is_some())
        {
            d.preset = preset;
            cx.notify();
        }
    }

    pub(crate) fn browse_convert_output(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.convert_dialog.as_mut().filter(|d| !d.busy) else {
            return;
        };
        d.busy = true;
        let field = d.field.clone();
        let suggested = d.path.clone();
        let source = d.source.clone();
        cx.spawn(async move |this, cx| {
            let (dir, name) = cx
                .background_spawn(async move {
                    let path = if suggested.file_name().is_some() {
                        &suggested
                    } else {
                        &source
                    };
                    let parent = path.parent().unwrap_or(Path::new(""));
                    let dir = std::path::absolute(parent);
                    let name = path.file_name().map(std::ffi::OsStr::to_owned);
                    (dir, name)
                })
                .await;
            let chosen: gpui::Result<Option<PathBuf>> = match dir {
                #[cfg(any(not(windows), test))]
                Ok(dir) => cx
                    .update(|cx| {
                        cx.prompt_for_new_path(
                            &dir,
                            name.as_deref().and_then(std::ffi::OsStr::to_str),
                        )
                    })
                    .await
                    .unwrap_or(Ok(None)),
                #[cfg(all(windows, not(test)))]
                Ok(dir) => crate::chooser::save_at(&dir, name.as_deref())
                    .map_err(|error| std::io::Error::other(error.to_string()).into()),
                Err(err) => Err(err.into()),
            };
            let _ = this.update(cx, |this, cx| {
                let Some(d) = this.convert_dialog.as_mut().filter(|d| d.field == field) else {
                    return;
                };
                d.busy = false;
                match chosen {
                    Ok(Some(path)) => d.set_path(with_format(&path, d.format), cx),
                    Ok(None) => {}
                    Err(error) => d.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn submit_convert(
        &mut self,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self
            .convert_dialog
            .as_mut()
            .filter(|d| d.can_submit() && d.confirm == replace)
        else {
            return;
        };
        let path = with_format(&d.path, d.format);
        d.set_path(path.clone(), cx);
        let Some(support) = d.support() else {
            return;
        };
        let request = match (ArchiveOutput {
            path: path.clone(),
            support,
            preset: d.preset,
            overwrite: replace,
        })
        .convert(d.source.clone())
        {
            Ok(request) => request,
            Err(err) => {
                d.confirm = false;
                d.error = Some(err.to_string());
                cx.notify();
                return;
            }
        };
        d.confirm = false;
        d.busy = true;
        let field = d.field.clone();
        let source = d.source.clone();
        let output = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let probe = cx
                .background_spawn(async move { convert_output_exists(&source, &output) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(d) = this.convert_dialog.as_mut().filter(|d| d.field == field) else {
                    return;
                };
                d.busy = false;
                // Edits during the asynchronous probe invalidate its answer.
                if d.path != path {
                    cx.notify();
                    return;
                }
                match probe {
                    Ok(exists) if exists && !replace => {
                        d.confirm = true;
                        this.capture_modal_focus(window, cx);
                    }
                    Ok(_) => {
                        let launch = JobLaunch {
                            request,
                            name: d.name.clone(),
                            open_when_done: false,
                            estimate: None,
                            preferences: None,
                            trash: None,
                            create_step: CreateStep::None,
                        };
                        match this.launch_job(launch, window, cx) {
                            Ok(_) => this.convert_dialog = None,
                            Err(error) => {
                                if let Some(d) = &mut this.convert_dialog {
                                    d.error = Some(error);
                                }
                            }
                        }
                    }
                    Err(error) => d.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
