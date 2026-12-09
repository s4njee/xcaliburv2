use std::path::PathBuf;

use gpui::{AppContext, Context, Entity, ParentElement, Subscription, Window, div};
use mkit::context_menu::MenuItem;
use mkit::dialog::{Dialog, OpenChanged};

use super::Shell;
use crate::convert::{Convert, Event, Kind};

pub(super) struct Prompt {
    dialog: Entity<Dialog>,
    _subscriptions: [Subscription; 2],
}

pub(super) fn menu(entries: &[&xx_core::Entry], cx: &gpui::App) -> Option<MenuItem> {
    let mut choices = Vec::new();
    for (kind, token) in [(Kind::Video, "video"), (Kind::Images, "images")] {
        let count = entries
            .iter()
            .filter(|entry| Kind::from_entry(entry) == Some(kind))
            .count();
        if count == 0 {
            continue;
        }
        let label = match kind {
            Kind::Video if count > 1 => format!("Convert video… ({count} selected, choose one)"),
            Kind::Images if count > 1 => format!("Convert {count} images…"),
            _ => format!("{}…", kind.title()),
        };
        let mut action = MenuItem::new(format!("convert:{token}"), label);
        if kind == Kind::Video && count > 1 {
            action = action.disabled(true);
        }
        choices.push(action);
        if kind == Kind::Images || count == 1 {
            choices.extend(
                crate::convert::presets::quick(kind, cx)
                    .into_iter()
                    .map(|entry| {
                        MenuItem::new(format!("convert:{token}:{}", entry.id), entry.menu_label())
                    }),
            );
        }
    }
    (!choices.is_empty()).then(|| MenuItem::new("convert", "Convert").submenu(choices))
}

impl Shell {
    pub(super) fn convert_selection(
        &mut self,
        _: &super::ConvertSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.convert_prompt.is_some() || self.is_trash() {
            return;
        }
        let entries = self.listing.selected_entries();
        let images = entries
            .iter()
            .filter(|entry| Kind::from_entry(entry) == Some(Kind::Images))
            .map(|entry| (*entry).clone())
            .collect::<Vec<_>>();
        if !images.is_empty() {
            self.show_convert(images, Kind::Images, window, cx);
            return;
        }
        let mut videos = entries
            .into_iter()
            .filter(|entry| Kind::from_entry(entry) == Some(Kind::Video));
        if let (Some(video), None) = (videos.next(), videos.next()) {
            self.show_convert(vec![video.clone()], Kind::Video, window, cx);
        }
    }

    pub(super) fn convert_action(
        &mut self,
        action: &str,
        targets: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (kind, preset) = action
            .split_once(':')
            .map_or((action, None), |(kind, id)| (kind, Some(id)));
        let kind = match kind {
            "images" => Kind::Images,
            "video" => Kind::Video,
            _ => return,
        };
        let mut entries = self
            .listing
            .selected_entries()
            .into_iter()
            .filter(|entry| targets.contains(&entry.path) && Kind::from_entry(entry) == Some(kind))
            .cloned()
            .collect::<Vec<_>>();
        if entries.is_empty()
            && let [path] = targets
            && let Some(entry) = self.gallery_conversion_entry(path, cx)
            && Kind::from_entry(&entry) == Some(kind)
        {
            entries.push(entry);
        }
        if entries.is_empty() || (kind == Kind::Video && entries.len() != 1) {
            return;
        }
        if let Some(preset) = preset {
            if let Some(entry) = crate::convert::presets::lookup(kind, preset, cx) {
                let paths = entries.into_iter().map(|entry| entry.path).collect();
                self.queue_conversion_preset(kind, entry.id, entry.job, paths, cx);
            }
        } else {
            self.show_convert(entries, kind, window, cx);
        }
    }

    fn queue_conversion_preset(
        &mut self,
        kind: Kind,
        id: String,
        job: xx_convert::Job,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if let xx_convert::Job::Video(video) = &job
            && video.has_extra_options()
            && let [path] = paths.as_slice()
        {
            let path = path.clone();
            let video = video.extra_validation_job();
            let task = cx.background_spawn(async move {
                let tools = xx_convert::Tools::cached();
                let control = xx_ops::JobControl::default();
                let media = xx_convert::probe_video(tools, &path, &control)?;
                xx_convert::validate_video_extras(tools, &path, &media, &video, &control)
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |shell, cx| match result {
                    Ok(()) => {
                        crate::convert::presets::note(kind, id, cx);
                        crate::operations::enqueue_conversion(job, paths, cx);
                    }
                    Err(error) => {
                        shell.status_notice(format!("Cannot use this preset · {error:#}"), cx)
                    }
                });
            })
            .detach();
            return;
        }
        crate::convert::presets::note(kind, id, cx);
        crate::operations::enqueue_conversion(job, paths, cx);
    }

    pub(super) fn show_convert(
        &mut self,
        entries: Vec<xx_core::Entry>,
        kind: Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| Convert::new(entries, kind, cx));
        let dialog = cx.new(|_| {
            Dialog::with_content(kind.title(), {
                let view = view.clone();
                move || div().child(view.clone())
            })
        });
        let events = cx.subscribe_in(&view, window, move |shell, _, event: &Event, window, cx| {
            if let Event::Queue { job, paths } = event {
                crate::operations::enqueue_conversion(job.as_ref().clone(), paths.clone(), cx);
            }
            shell.convert_prompt = None;
            shell.focus_listing(window, cx);
            cx.notify();
        });
        let dismissed = cx.subscribe_in(
            &dialog,
            window,
            |shell, _, event: &OpenChanged, window, cx| {
                if !event.0 {
                    shell.convert_prompt = None;
                    shell.focus_listing(window, cx);
                    cx.notify();
                }
            },
        );
        self.convert_prompt = Some(Prompt {
            dialog,
            _subscriptions: [events, dismissed],
        });
        cx.notify();
    }

    pub(crate) fn convert_dialog(&self) -> Option<Entity<Dialog>> {
        self.convert_prompt
            .as_ref()
            .map(|prompt| prompt.dialog.clone())
    }
}
