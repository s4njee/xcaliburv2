//! Add-to-archive state, native choosers, and request dispatch.

use std::path::{Path, PathBuf};

use gpui::{Context, Entity, Focusable, PathPromptOptions, Subscription, Window, prelude::*};
use mkit::{
    select::{OptionItem, Select, ValueChanged},
    text_field::{InputChanged, TextField},
};
use xt_core::{
    archive_output::{ArchiveOutput, SourceSummary, output_exists, suggested_archive, with_format},
    caps::Caps,
    compression::CompressionPreset,
    engine::{
        archive::Format,
        cancel::{self, CancelToken},
        capabilities::Support,
        job::Request,
    },
    profiles::{self, Profile},
    trash::TrashBatch,
};

use crate::{
    browser::Browser,
    extract_ui::display_path,
    job_ui::{CreateStep, JobLaunch},
};

pub(crate) struct PendingCreate {
    pub(crate) request: Request,
    next: CreateStep,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(crate) enum AddPage {
    #[default]
    General,
    Advanced,
    Encryption,
    Comment,
}

pub(crate) struct ProfileName {
    pub(crate) field: Entity<TextField>,
    pub(crate) saving: bool,
    pub(crate) error: Option<String>,
}

pub(crate) struct CreateDialog {
    pub(crate) page: AddPage,
    pub(crate) sources: Vec<PathBuf>,
    pub(crate) path: PathBuf,
    pub(crate) field: Entity<TextField>,
    _field_sub: Subscription,
    pub(crate) formats: Vec<Support>,
    pub(crate) format: Format,
    pub(crate) preset: CompressionPreset,
    pub(crate) summary: Option<SourceSummary>,
    pub(crate) summary_error: Option<String>,
    pub(crate) loading_formats: bool,
    pub(crate) picking: bool,
    pub(crate) checking: bool,
    pub(crate) verify_after: bool,
    pub(crate) trash_originals: bool,
    pub(crate) confirm: Option<PendingCreate>,
    pub(crate) error: Option<String>,
    pub(crate) profiles: Vec<Profile>,
    pub(crate) profile_select: Option<Entity<Select>>,
    profile_subscription: Option<Subscription>,
    pub(crate) profile_file: Option<PathBuf>,
    pub(crate) profile_error: Option<String>,
    pub(crate) naming: Option<ProfileName>,
    auto_path: bool,
    scan: CancelToken,
}

impl CreateDialog {
    pub(crate) fn support(&self) -> Option<&Support> {
        self.formats
            .iter()
            .find(|support| support.format == self.format)
    }

    pub(crate) fn can_create(&self) -> bool {
        !self.checking
            && !self.picking
            && !self.sources.is_empty()
            && self.path.file_name().is_some()
            && self
                .support()
                .is_some_and(|support| support.create.is_available())
    }

    pub(crate) fn can_test(&self) -> bool {
        self.support()
            .is_some_and(|support| support.test.is_available())
    }

    fn after_create(&self) -> (bool, bool) {
        let test = self.verify_after && self.can_test();
        (test, test && self.trash_originals)
    }

    fn request(&self) -> XcResult<Request> {
        let Some(support) = self.support() else {
            return Err(xt_core::engine::error::Error::invalid_request(
                "Choose a writable format.",
            ));
        };
        ArchiveOutput {
            path: self.path.clone(),
            support,
            preset: self.preset,
            overwrite: false,
        }
        .create(self.sources.clone())
    }

    fn write_path(&mut self, path: PathBuf, cx: &mut Context<Browser>) {
        let text = display_path(&path);
        self.path = path;
        self.field.update(cx, |field, cx| field.set_value(text, cx));
        self.error = None;
    }

    pub(crate) fn current_profile(&self, name: String) -> Profile {
        let (verify, offer_trash) = self.after_create();
        Profile {
            name,
            format: self.format,
            level: self.preset,
            verify,
            offer_trash,
        }
    }

    fn matching_profile(&self) -> Option<String> {
        self.profiles
            .iter()
            .position(|profile| profile == &self.current_profile(profile.name.clone()))
            .map(|index| index.to_string())
    }

    fn sync_profile(&self, cx: &mut Context<Browser>) {
        if let Some(select) = &self.profile_select {
            let matching = self.matching_profile().or_else(|| Some("custom".into()));
            if select.read(cx).value() != matching.as_deref() {
                select.update(cx, |s, cx| s.set_value(matching, cx));
            }
        }
    }
}

type XcResult<T> = xt_core::engine::Result<T>;

impl Drop for CreateDialog {
    fn drop(&mut self) {
        self.scan.cancel();
    }
}

impl Browser {
    pub(crate) fn choose_add_sources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_create_dialog(Vec::new(), window, cx) {
            self.pick_create_sources(false, cx);
        }
    }

    pub(crate) fn receive_source_drop(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // An empty window accepts ordinary files as new archive sources.
        // A drop of known archive filenames keeps the open-archive shortcut.
        if !paths.is_empty()
            && self.tabs.is_empty()
            && paths
                .iter()
                .any(|path| !xt_core::caps::readable_path_hint(path))
        {
            self.open_create_dialog(paths.to_vec(), window, cx);
        } else {
            for path in paths {
                self.open(path.clone(), cx);
            }
        }
    }

    pub(crate) fn open_create_dialog(
        &mut self,
        sources: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.create_dialog.is_some()
            || self.extract_dialog.is_some()
            || self.extract_preparation.is_some()
            || self.jobs.shown.is_some()
        {
            return false;
        }
        let path = suggested_archive(&sources, Format::Zip);
        let text = display_path(&path);
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx)
                .with_label("Archive path")
                .with_placeholder("Archive filename");
            field.set_value(text, cx);
            field
        });
        let field_sub = cx.subscribe(&field, |this, _, event: &InputChanged, cx| {
            let Some(d) = &mut this.create_dialog else {
                return;
            };
            let value = Path::new(&event.0);
            d.path = if let Ok(relative) = value.strip_prefix("~")
                && let Some(home) = std::env::var_os("HOME")
            {
                PathBuf::from(home).join(relative)
            } else {
                value.to_path_buf()
            };
            if let Some(format) = Format::from_path(&d.path)
                && d.formats
                    .iter()
                    .any(|support| support.format == format && support.create.is_available())
            {
                d.format = format;
                if d.support()
                    .is_some_and(|support| d.preset.level(support.levels).is_none())
                {
                    d.preset = CompressionPreset::Normal;
                }
            }
            d.auto_path = false;
            d.error = None;
            d.sync_profile(cx);
            cx.notify();
        });
        #[cfg(test)]
        let test_profile_file = self.test_profiles.clone();
        self.create_dialog = Some(CreateDialog {
            page: AddPage::General,
            sources,
            path,
            field: field.clone(),
            _field_sub: field_sub,
            formats: Vec::new(),
            format: Format::Zip,
            preset: CompressionPreset::Normal,
            summary: None,
            summary_error: None,
            loading_formats: true,
            picking: false,
            checking: false,
            verify_after: true,
            trash_originals: false,
            confirm: None,
            error: None,
            profiles: Profile::builtins().into(),
            profile_select: None,
            profile_subscription: None,
            profile_file: None,
            profile_error: None,
            naming: None,
            auto_path: true,
            scan: CancelToken::new(),
        });
        self.capture_modal_focus(window, cx);
        field.focus_handle(cx).focus(window, cx);
        self.scan_create_sources(cx);
        cx.spawn(async move |this, cx| {
            let (formats, file, profiles) = cx
                .background_spawn(async move {
                    #[cfg(not(test))]
                    let file = xt_core::state::Store::discover().map(|store| store.profiles_file());
                    #[cfg(test)]
                    let file = test_profile_file;
                    let profiles = file.as_deref().map(profiles::load).transpose();
                    (Caps::load(None), file, profiles)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(d) = this.create_dialog.as_mut().filter(|d| d.field == field) else {
                    return;
                };
                d.loading_formats = false;
                match formats {
                    Ok(caps) => {
                        d.formats = caps.formats().to_vec();
                        if !d.support().is_some_and(|s| s.create.is_available())
                            && let Some(format) = d
                                .formats
                                .iter()
                                .find(|s| s.create.is_available())
                                .map(|s| s.format)
                        {
                            d.format = format;
                            d.write_path(with_format(&d.path, d.format), cx);
                        }
                    }
                    Err(err) => d.error = Some(err.to_string()),
                }
                match profiles {
                    Ok(Some(profiles)) => d.profiles = profiles,
                    Ok(None) => {}
                    Err(err) => d.profile_error = Some(format!("Could not read profiles. {err}")),
                }
                d.profile_file = file;
                this.rebuild_create_profile_select(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        true
    }

    pub(crate) fn close_create_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = &mut self.create_dialog else {
            return false;
        };
        if dialog.naming.take().is_some() {
            self.capture_modal_focus(window, cx);
        } else if dialog.confirm.take().is_some() {
            dialog.field.focus_handle(cx).focus(window, cx);
        } else {
            self.create_dialog = None;
            self.restore_modal_focus(window, cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn set_create_format(&mut self, format: Format, cx: &mut Context<Self>) {
        let Some(d) = &mut self.create_dialog else {
            return;
        };
        let Some(support) = d
            .formats
            .iter()
            .find(|support| support.format == format && support.create.is_available())
        else {
            return;
        };
        if d.preset.level(support.levels).is_none() {
            d.preset = CompressionPreset::Normal;
        }
        d.format = format;
        let path = if d.path.as_os_str().is_empty() {
            suggested_archive(&d.sources, format)
        } else {
            with_format(&d.path, format)
        };
        d.write_path(path, cx);
        d.sync_profile(cx);
        cx.notify();
    }

    pub(crate) fn set_create_preset(&mut self, preset: CompressionPreset, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.create_dialog
            && d.support()
                .is_some_and(|s| preset.level(s.levels).is_some())
        {
            d.preset = preset;
            d.error = None;
            d.sync_profile(cx);
            cx.notify();
        }
    }

    pub(crate) fn pick_create_sources(&mut self, directories: bool, cx: &mut Context<Self>) {
        let Some(d) = self.create_dialog.as_mut().filter(|d| !d.picking) else {
            return;
        };
        d.picking = true;
        let field = d.field.clone();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            directories,
            files: !directories,
            multiple: true,
            prompt: Some(
                if directories {
                    "Add folders"
                } else {
                    "Add files"
                }
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let result = picker.await;
            let _ = this.update(cx, |this, cx| {
                let Some(d) = this.create_dialog.as_mut().filter(|d| d.field == field) else {
                    return;
                };
                d.picking = false;
                match result {
                    Ok(Ok(Some(paths))) => {
                        for path in paths {
                            if !d.sources.contains(&path) {
                                d.sources.push(path);
                            }
                        }
                        if d.auto_path {
                            d.write_path(suggested_archive(&d.sources, d.format), cx);
                        }
                        this.scan_create_sources(cx);
                    }
                    Ok(Err(err)) => d.error = Some(err.to_string()),
                    Ok(Ok(None)) | Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn clear_create_sources(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.create_dialog {
            d.sources.clear();
            if d.auto_path {
                d.write_path(suggested_archive(&d.sources, d.format), cx);
            }
            self.scan_create_sources(cx);
            cx.notify();
        }
    }

    pub(crate) fn browse_create_output(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.create_dialog.as_mut().filter(|d| !d.picking) else {
            return;
        };
        d.picking = true;
        let field = d.field.clone();
        let path = d.path.clone();
        cx.spawn(async move |this, cx| {
            let (dir, name) = cx
                .background_spawn(async move {
                    let parent = path.parent().unwrap_or(Path::new(""));
                    let dir = std::path::absolute(parent).or_else(|_| std::env::current_dir());
                    (
                        dir,
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .map(str::to_owned),
                    )
                })
                .await;
            let result: gpui::Result<Option<PathBuf>> = match dir {
                Ok(dir) => cx
                    .update(|cx| cx.prompt_for_new_path(&dir, name.as_deref()))
                    .await
                    .unwrap_or(Ok(None)),
                Err(err) => Err(err.into()),
            };
            let _ = this.update(cx, |this, cx| {
                let Some(d) = this.create_dialog.as_mut().filter(|d| d.field == field) else {
                    return;
                };
                d.picking = false;
                match result {
                    Ok(Some(path)) => {
                        d.auto_path = false;
                        d.write_path(with_format(&path, d.format), cx);
                    }
                    Ok(None) => {}
                    Err(err) => d.error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn scan_create_sources(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &mut self.create_dialog else {
            return;
        };
        d.scan.cancel();
        d.scan = CancelToken::new();
        d.summary = None;
        d.summary_error = None;
        if d.sources.is_empty() {
            return;
        }
        let cancel = d.scan.clone();
        let cancel_worker = cancel.clone();
        let paths = d.sources.clone();
        cx.spawn(async move |this, cx| {
            let summary = cx
                .background_spawn(async move { SourceSummary::scan(&paths, &cancel_worker) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if cancel.is_cancelled() {
                    return;
                }
                let Some(d) = &mut this.create_dialog else {
                    return;
                };
                match summary {
                    Ok(summary) => d.summary = Some(summary),
                    Err(err) => {
                        d.summary_error = Some(format!("Could not count all inputs. {err}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn toggle_verify_after(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.create_dialog
            && d.can_test()
        {
            d.verify_after = !d.verify_after;
            if !d.verify_after {
                d.trash_originals = false;
            }
            d.error = None;
            d.sync_profile(cx);
            cx.notify();
        }
    }

    pub(crate) fn toggle_create_trash(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.create_dialog
            && d.verify_after
            && d.can_test()
        {
            d.trash_originals = !d.trash_originals;
            d.error = None;
            d.sync_profile(cx);
            cx.notify();
        }
    }

    pub(crate) fn set_add_page(&mut self, page: AddPage, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.create_dialog {
            d.page = page;
            cx.notify();
        }
    }

    fn rebuild_create_profile_select(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &mut self.create_dialog else {
            return;
        };
        let options = d
            .profiles
            .iter()
            .enumerate()
            .map(|(index, profile)| {
                let reason = profile.unavailable(&d.formats);
                let label = reason.as_deref().map_or_else(
                    || profile.name.clone(),
                    |r| format!("{} — {r}", profile.name),
                );
                OptionItem::new(index.to_string(), label).disabled(reason.is_some())
            })
            .chain(std::iter::once(
                OptionItem::new("custom", "Custom").disabled(true),
            ))
            .collect();
        let value = d.matching_profile().or_else(|| Some("custom".into()));
        let select = cx.new(|_| Select::controlled("Profile", options, value));
        let sub = cx.subscribe(&select, |this, select, event: &ValueChanged, cx| {
            if let Some(index) = event.0.as_deref().and_then(|id| id.parse::<usize>().ok())
                && this
                    .create_dialog
                    .as_ref()
                    .is_some_and(|d| d.profile_select.as_ref() == Some(&select))
            {
                this.apply_create_profile(index, cx);
            }
        });
        d.profile_select = Some(select);
        d.profile_subscription = Some(sub);
    }

    fn apply_create_profile(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(d) = self
            .create_dialog
            .as_mut()
            .filter(|d| !d.checking && !d.picking)
        else {
            return;
        };
        let Some(profile) = d
            .profiles
            .get(index)
            .filter(|p| p.unavailable(&d.formats).is_none())
            .cloned()
        else {
            return;
        };
        let path = if d.auto_path || d.path.as_os_str().is_empty() {
            suggested_archive(&d.sources, profile.format)
        } else {
            with_format(&d.path, profile.format)
        };
        d.format = profile.format;
        d.preset = profile.level;
        d.verify_after = profile.verify;
        d.trash_originals = profile.offer_trash;
        d.write_path(path, cx);
        if let Some(select) = &d.profile_select {
            select.update(cx, |s, cx| s.set_value(Some(index.to_string()), cx));
        }
        cx.notify();
    }

    pub(crate) fn name_create_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.create_dialog.as_mut().filter(|d| {
            d.profile_file.is_some() && !d.checking && !d.picking && d.naming.is_none()
        }) else {
            return;
        };
        let field = cx.new(|cx| TextField::new(cx).with_label("Profile name"));
        d.naming = Some(ProfileName {
            field: field.clone(),
            saving: false,
            error: None,
        });
        self.capture_modal_focus(window, cx);
        field.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub(crate) fn save_create_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.create_dialog else {
            return;
        };
        let Some(naming) = d.naming.as_ref().filter(|n| !n.saving) else {
            return;
        };
        let Some(path) = d.profile_file.clone() else {
            return;
        };
        let field = naming.field.clone();
        let name = field.read(cx).text().trim().to_owned();
        let profile = d.current_profile(name.clone());
        let Some(naming) = d.naming.as_mut() else {
            return;
        };
        if let Some(reason) = profile.unavailable(&d.formats) {
            naming.error = Some(reason);
            cx.notify();
            return;
        }
        naming.saving = true;
        naming.error = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { profiles::save_new(&path, profile) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(d) = &mut this.create_dialog else {
                    return;
                };
                let Some(naming) = d.naming.as_mut().filter(|n| n.field == field) else {
                    return;
                };
                match result {
                    Ok(profiles) => {
                        d.profiles = profiles;
                        let index = d.profiles.iter().position(|p| p.name == name);
                        d.naming = None;
                        d.profile_error = None;
                        this.rebuild_create_profile_select(cx);
                        if let Some(index) = index
                            && let Some(select) = this
                                .create_dialog
                                .as_ref()
                                .and_then(|d| d.profile_select.as_ref())
                        {
                            select.update(cx, |s, cx| s.set_value(Some(index.to_string()), cx));
                        }
                        this.capture_modal_focus(window, cx);
                    }
                    Err(error) => {
                        naming.error = Some(error.to_string());
                        naming.saving = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn submit_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self
            .create_dialog
            .as_mut()
            .filter(|d| d.can_create() && d.confirm.is_none())
        else {
            return;
        };
        let path = with_format(&d.path, d.format);
        d.write_path(path.clone(), cx);
        let request = match d.request() {
            Ok(request) => request,
            Err(err) => {
                d.error = Some(err.to_string());
                cx.notify();
                return;
            }
        };
        let options = d.after_create();
        let sources = options.1.then(|| d.sources.clone());
        d.checking = true;
        let field = d.field.clone();
        let token = d.scan.clone();
        cx.spawn_in(window, async move |this, cx| {
            let preparation = cx
                .background_spawn(async move {
                    cancel::scope(&token, || {
                        cancel::check().map_err(|e| e.to_string())?;
                        let exists = output_exists(&path).map_err(|e| e.to_string())?;
                        let originals = sources
                            .map(|paths| TrashBatch::capture(&paths, &path))
                            .transpose()
                            .map_err(|e| {
                                format!("Could not prepare to move the originals to Trash. {e}")
                            })?;
                        let next = if options.0 {
                            CreateStep::Verify(originals)
                        } else {
                            CreateStep::None
                        };
                        Ok::<_, String>((exists, next))
                    })
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(d) = this.create_dialog.as_mut().filter(|d| d.field == field) else {
                    return;
                };
                d.checking = false;
                if d.after_create() != options
                    || !d.request().is_ok_and(|current| current == request)
                {
                    cx.notify();
                    return;
                }
                match preparation {
                    Ok((true, next)) => {
                        d.confirm = Some(PendingCreate { request, next });
                        this.capture_modal_focus(window, cx);
                    }
                    Ok((false, next)) => {
                        this.start_create(PendingCreate { request, next }, window, cx)
                    }
                    Err(err) => d.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn replace_create_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut pending) = self.create_dialog.as_mut().and_then(|d| d.confirm.take()) else {
            return;
        };
        if let Request::Create(request) = &mut pending.request {
            request.overwrite = true;
            self.start_create(pending, window, cx);
        }
    }

    fn start_create(
        &mut self,
        pending: PendingCreate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Request::Create(options) = &pending.request else {
            return;
        };
        let name = options
            .archive
            .file_name()
            .map(Path::new)
            .map(display_path)
            .unwrap_or_else(|| display_path(&options.archive));
        let estimate = self
            .create_dialog
            .as_ref()
            .and_then(|d| d.summary)
            .map(|summary| (summary.files.saturating_add(summary.folders), summary.bytes));
        match self.launch_job(
            JobLaunch {
                request: pending.request,
                name,
                open_when_done: false,
                estimate,
                preferences: None,
                trash: None,
                create_step: pending.next,
            },
            window,
            cx,
        ) {
            Ok(()) => self.create_dialog = None,
            Err(message) => {
                if let Some(d) = &mut self.create_dialog {
                    d.error = Some(message);
                    d.field.focus_handle(cx).focus(window, cx);
                }
                cx.notify();
            }
        }
    }
}
