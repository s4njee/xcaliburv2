//! Add-to-archive state, native choosers, and request dispatch.

use std::{
    num::NonZeroU64,
    path::{Path, PathBuf},
};

#[cfg(any(not(windows), test))]
use gpui::PathPromptOptions;
use gpui::{Context, Entity, Focusable, Subscription, Window, prelude::*};
use mkit::{
    select::{OptionItem, Select, ValueChanged},
    text_field::{InputChanged, TextField},
};
use xt_core::{
    archive_output::{ArchiveOutput, SourceSummary, output_exists, suggested_archive, with_format},
    caps::Caps,
    compression::{CompressionPreset, CompressionTuning},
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
    job_ui::{CreateStep, CreateVerification, JobLaunch},
    password_input::{Changed as PasswordChanged, PasswordInput},
};

pub(crate) struct PendingCreate {
    pub(crate) request: Request,
    next: CreateStep,
}

pub(crate) struct CreateEncryption {
    pub(crate) password: Entity<PasswordInput>,
    pub(crate) confirmation: Entity<PasswordInput>,
    _subscriptions: [Subscription; 2],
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
    pub(crate) tuning: CompressionTuning,
    pub(crate) volume_select: Entity<Select>,
    pub(crate) volume_custom: Entity<TextField>,
    _volume_subs: [Subscription; 2],
    pub(crate) summary: Option<SourceSummary>,
    pub(crate) summary_error: Option<String>,
    pub(crate) loading_formats: bool,
    pub(crate) picking: bool,
    pub(crate) checking: bool,
    pub(crate) verify_after: bool,
    verify_before_publish: bool,
    pub(crate) encryption: Option<CreateEncryption>,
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

    pub(crate) fn encryption_unavailable(&self) -> Option<&'static str> {
        match self.support() {
            None => Some("The archive format is still loading."),
            Some(support) if !support.write_encrypted.is_available() => {
                Some("This format or build cannot write password-protected archives.")
            }
            Some(_) => None,
        }
    }

    pub(crate) fn password_error(&self, cx: &gpui::App) -> Option<&'static str> {
        let encryption = self.encryption.as_ref()?;
        self.encryption_unavailable().or_else(|| {
            let first = encryption.password.read(cx).secret();
            let second = encryption.confirmation.read(cx).secret();
            if first.expose().is_empty() || second.expose().is_empty() {
                Some("Enter and confirm the archive password.")
            } else if first != second {
                Some("The passwords do not match.")
            } else {
                None
            }
        })
    }

    pub(crate) fn will_verify(&self) -> bool {
        self.encryption.is_some() || self.verify_after && self.can_test()
    }

    pub(crate) fn split_choice<'a>(&self, cx: &'a gpui::App) -> Option<&'a str> {
        if !self.support().is_some_and(Support::create_volumes) {
            return None;
        }
        self.volume_select
            .read(cx)
            .value()
            .filter(|choice| *choice != "none")
    }

    fn volume_size(&self, cx: &gpui::App) -> XcResult<Option<NonZeroU64>> {
        let Some(choice) = self.split_choice(cx) else {
            return Ok(None);
        };
        let size = if choice == "custom" {
            self.volume_custom
                .read(cx)
                .text()
                .trim()
                .parse::<u64>()
                .ok()
                .and_then(|mib| mib.checked_mul(1 << 20))
        } else {
            choice.parse::<u64>().ok()
        };
        size.and_then(NonZeroU64::new).map(Some).ok_or_else(|| {
            xt_core::engine::Error::invalid_request("Enter a positive volume size in whole MiB.")
        })
    }

    fn after_create(&self, cx: &gpui::App) -> (bool, bool) {
        let test = self.will_verify();
        (
            test,
            test && self.trash_originals && self.split_choice(cx).is_none(),
        )
    }

    fn request(&self, cx: &gpui::App) -> XcResult<Request> {
        let Some(support) = self.support() else {
            return Err(xt_core::engine::error::Error::invalid_request(
                "Choose a writable format.",
            ));
        };
        let output = ArchiveOutput {
            path: self.path.clone(),
            support,
            preset: self.preset,
            overwrite: false,
        };
        let volume_size = self.volume_size(cx)?;
        if volume_size.is_some()
            || self.encryption.is_some()
            || self.verify_before_publish
            || !self.tuning.is_default()
        {
            output.create_tuned(
                self.sources.clone(),
                &self.tuning,
                self.verify_before_publish,
                self.encryption.is_some(),
                volume_size,
            )
        } else {
            output.create(self.sources.clone())
        }
    }

    fn write_path(&mut self, path: PathBuf, cx: &mut Context<Browser>) {
        let text = display_path(&path);
        self.path = path;
        self.field.update(cx, |field, cx| field.set_value(text, cx));
        self.error = None;
    }

    pub(crate) fn current_profile(&self, name: String) -> Profile {
        let verify = self.verify_after && self.can_test();
        let offer_trash = verify && self.trash_originals;
        Profile {
            name,
            format: self.format,
            level: self.preset,
            tuning: self.tuning.clone(),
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
            self.open_paths(paths.to_vec(), cx);
        }
    }

    pub(crate) fn open_create_dialog(
        &mut self,
        sources: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.open_create_in_format(sources, Format::Zip, false, window, cx)
    }

    pub(crate) fn open_create_in_format(
        &mut self,
        sources: Vec<PathBuf>,
        format: Format,
        verify_before_publish: bool,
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
        let path = suggested_archive(&sources, format);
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
        let volume_select = cx.new(|_| {
            Select::new(
                "Split into volumes",
                vec![
                    OptionItem::new("none", "Don't split"),
                    OptionItem::new("4294967295", "4 GB — FAT32"),
                    OptionItem::new("25000000000", "25 GB — Blu-ray"),
                    OptionItem::new("custom", "Custom…"),
                ],
                Some("none".into()),
            )
        });
        let volume_custom = cx.new(|cx| {
            TextField::new(cx)
                .with_label("Volume size in MiB")
                .with_placeholder("Size in MiB")
        });
        let volume_subs = [
            cx.subscribe(&volume_select, |this, _, _: &ValueChanged, cx| {
                this.volume_changed(cx)
            }),
            cx.subscribe(&volume_custom, |this, _, _: &InputChanged, cx| {
                this.volume_changed(cx)
            }),
        ];
        #[cfg(test)]
        let test_profile_file = self.test_profiles.clone();
        self.create_dialog = Some(CreateDialog {
            page: AddPage::General,
            sources,
            path,
            field: field.clone(),
            _field_sub: field_sub,
            formats: Vec::new(),
            format,
            preset: CompressionPreset::Normal,
            tuning: CompressionTuning::default(),
            volume_select,
            volume_custom,
            _volume_subs: volume_subs,
            summary: None,
            summary_error: None,
            loading_formats: true,
            picking: false,
            checking: false,
            verify_after: true,
            verify_before_publish,
            encryption: None,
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
        if d.format != format {
            d.tuning = CompressionTuning::default();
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
            && d.support().is_some_and(|s| {
                preset
                    .level(s.create_levels_for(d.tuning.method.as_deref()))
                    .is_some()
            })
        {
            d.preset = preset;
            d.error = None;
            d.sync_profile(cx);
            cx.notify();
        }
    }

    fn volume_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.create_dialog {
            d.error = None;
            cx.notify();
        }
    }

    pub(crate) fn set_create_tuning(&mut self, tuning: CompressionTuning, cx: &mut Context<Self>) {
        let Some(d) = self
            .create_dialog
            .as_mut()
            .filter(|d| !d.checking && !d.picking)
        else {
            return;
        };
        let Some(support) = d.support() else {
            return;
        };
        let preferred = if support
            .create_levels_for(tuning.method.as_deref())
            .is_some_and(|levels| levels.max == 0)
        {
            CompressionPreset::Store
        } else {
            d.preset
        };
        let Some(preset) = [preferred, CompressionPreset::Normal]
            .into_iter()
            .find(|&preset| tuning.encoding(support, preset).is_ok())
        else {
            return;
        };
        d.preset = preset;
        d.tuning = tuning;
        d.error = None;
        d.sync_profile(cx);
        cx.notify();
    }

    pub(crate) fn pick_create_sources(&mut self, directories: bool, cx: &mut Context<Self>) {
        let Some(d) = self.create_dialog.as_mut().filter(|d| !d.picking) else {
            return;
        };
        d.picking = true;
        let field = d.field.clone();
        #[cfg(any(not(windows), test))]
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
            #[cfg(any(not(windows), test))]
            let result = picker.await.unwrap_or(Ok(None));
            #[cfg(all(windows, not(test)))]
            let result: gpui::Result<Option<Vec<PathBuf>>> = crate::chooser::sources(directories)
                .map(|paths| (!paths.is_empty()).then_some(paths))
                .map_err(|error| std::io::Error::other(error.to_string()).into());
            let _ = this.update(cx, |this, cx| {
                let Some(d) = this.create_dialog.as_mut().filter(|d| d.field == field) else {
                    return;
                };
                d.picking = false;
                match result {
                    Ok(Some(paths)) => {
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
                    Err(err) => d.error = Some(err.to_string()),
                    Ok(None) => {}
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
                    (dir, path.file_name().map(std::ffi::OsStr::to_owned))
                })
                .await;
            let result: gpui::Result<Option<PathBuf>> = match dir {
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
            && d.encryption.is_none()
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
            && d.will_verify()
            && d.split_choice(cx).is_none()
        {
            d.trash_originals = !d.trash_originals;
            d.error = None;
            d.sync_profile(cx);
            cx.notify();
        }
    }

    pub(crate) fn toggle_create_encryption(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.create_dialog.as_mut().filter(|d| !d.checking) else {
            return;
        };
        if d.encryption.take().is_some() {
            if !d.will_verify() {
                d.trash_originals = false;
            }
            d.error = None;
            cx.notify();
            return;
        }
        if d.encryption_unavailable().is_some() {
            return;
        }
        let password = cx.new(|cx| PasswordInput::labeled("Password", "create-password", cx));
        let confirmation =
            cx.new(|cx| PasswordInput::labeled("Confirm password", "create-confirm-password", cx));
        let subscriptions = [&password, &confirmation].map(|field| {
            cx.subscribe(field, |this, _, _: &PasswordChanged, cx| {
                if let Some(d) = &mut this.create_dialog {
                    d.error = None;
                }
                cx.notify();
            })
        });
        password.focus_handle(cx).focus(window, cx);
        d.encryption = Some(CreateEncryption {
            password,
            confirmation,
            _subscriptions: subscriptions,
        });
        d.error = None;
        cx.notify();
    }

    pub(crate) fn toggle_create_password_visibility(&mut self, cx: &mut Context<Self>) {
        if let Some(encryption) = self
            .create_dialog
            .as_ref()
            .and_then(|d| d.encryption.as_ref())
        {
            encryption
                .password
                .update(cx, |field, cx| field.toggle_reveal(cx));
            encryption
                .confirmation
                .update(cx, |field, cx| field.toggle_reveal(cx));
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
        d.tuning = profile.tuning;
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
        if let Some(error) = d.password_error(cx) {
            d.page = AddPage::Encryption;
            d.error = Some(error.into());
            cx.notify();
            return;
        }
        let path = with_format(&d.path, d.format);
        d.write_path(path.clone(), cx);
        let request = match d.request(cx) {
            Ok(request) => request,
            Err(err) => {
                d.error = Some(err.to_string());
                cx.notify();
                return;
            }
        };
        let options = d.after_create(cx);
        let encrypted = d.encryption.is_some();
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
                                format!(
                                    "Could not prepare to move the originals to {}. {e}",
                                    crate::job_ui::TRASH_DESTINATION
                                )
                            })?;
                        let next = if options.0 {
                            CreateStep::Verify(CreateVerification {
                                originals,
                                already_verified: encrypted,
                            })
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
                if d.after_create(cx) != options
                    || !d.request(cx).is_ok_and(|current| current == request)
                {
                    cx.notify();
                    return;
                }
                if let Some(error) = d.password_error(cx) {
                    d.error = Some(error.into());
                    cx.notify();
                    return;
                }
                match preparation {
                    Ok((true, next)) if matches!(request, Request::Create(_)) => {
                        d.confirm = Some(PendingCreate { request, next });
                        this.capture_modal_focus(window, cx);
                    }
                    Ok((_, next)) => this.start_create(PendingCreate { request, next }, window, cx),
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
        let path = match &pending.request {
            Request::Create(options) => &options.archive,
            Request::CreateMapped(options) => &options.archive,
            _ => return,
        };
        let name = path
            .file_name()
            .map(Path::new)
            .map(display_path)
            .unwrap_or_else(|| display_path(path));
        let estimate = self
            .create_dialog
            .as_ref()
            .and_then(|d| d.summary)
            .map(|summary| (summary.files.saturating_add(summary.folders), summary.bytes));
        let password = self
            .create_dialog
            .as_ref()
            .and_then(|d| d.encryption.as_ref())
            .map(|encryption| encryption.password.read(cx).secret().clone());
        match self.launch_job_with_password(
            JobLaunch {
                request: pending.request,
                name,
                open_when_done: false,
                estimate,
                preferences: None,
                trash: None,
                create_step: pending.next,
            },
            password,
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
