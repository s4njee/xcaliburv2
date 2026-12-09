//! Extra native settings are checked on a background thread before either queue action.
use std::{path::PathBuf, time::Duration};

use gpui::{App, AppContext, Context, IntoElement, ParentElement, Styled, div, prelude::*};
use mkit::text_field::TextField;
use xx_convert::{Codec, Job, VideoJob};
use xx_ops::JobControl;

use super::Convert;
use crate::{scale::px, theme::palette};

const FIELD: &str = "Extra options";

pub(super) struct Trial {
    key: (PathBuf, VideoJob),
    control: JobControl,
    result: Option<anyhow::Result<()>>,
}

impl Drop for Trial {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

impl Convert {
    pub(super) fn configure_extra_options(&mut self, job: &VideoJob, cx: &mut Context<Self>) {
        self.extra_trial = None;
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx)
                .with_label(FIELD)
                .with_placeholder("key=value:key=value");
            field.set_value(job.extra_options.as_str(), cx);
            field
        });
        self.fields
            .subscriptions
            .push(cx.observe(&field, |_, _, cx| cx.notify()));
        self.fields.texts.insert(FIELD, field);
    }

    pub(super) fn attach_extra_options(&self, job: &mut VideoJob, cx: &App) -> anyhow::Result<()> {
        let text = self.string(FIELD, cx).trim();
        job.codec.check_extra_options(text)?;
        job.extra_options = text.into();
        Ok(())
    }

    pub(super) fn extra_options_ready(&self, job: &Job) -> bool {
        let Job::Video(job) = job else { return true };
        !job.has_extra_options()
            || self.extra_trial.as_ref().is_some_and(|trial| {
                trial.key.0 == self.sources[self.current].path
                    && trial.key.1 == job.extra_validation_job()
                    && matches!(trial.result, Some(Ok(())))
            })
    }

    pub(super) fn sync_extra_options(&mut self, job: Option<&Job>, cx: &mut Context<Self>) {
        let (Some(tools), Some(media), Some(Job::Video(job))) =
            (self.tools, self.media.first(), job)
        else {
            self.extra_trial = None;
            return;
        };
        if !job.has_extra_options() {
            self.extra_trial = None;
            return;
        }
        let path = self.sources[self.current].path.clone();
        let key = (path, job.extra_validation_job());
        if self
            .extra_trial
            .as_ref()
            .is_some_and(|trial| trial.key == key)
        {
            return;
        }
        let control = JobControl::default();
        self.extra_trial = Some(Trial {
            key: key.clone(),
            control: control.clone(),
            result: None,
        });
        let executor = cx.background_executor().clone();
        let task_control = control.clone();
        let media = media.clone();
        let task = cx.background_spawn(async move {
            executor.timer(Duration::from_millis(300)).await;
            task_control.check()?;
            xx_convert::validate_video_extras(tools, &key.0, &media, &key.1, &task_control)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if !control.is_cancelled()
                    && let Some(trial) = &mut this.extra_trial
                {
                    trial.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn extra_field_error(&self, codec: Codec, cx: &App) -> Option<String> {
        codec
            .check_extra_options(self.string(FIELD, cx))
            .err()
            .map(|err| err.to_string())
            .or_else(|| {
                let trial = self.extra_trial.as_ref()?.result.as_ref()?;
                trial.as_ref().err().map(|error| format!("{error:#}"))
            })
    }

    pub(super) fn sync_extra_field_message(&self, cx: &mut Context<Self>) {
        if let Some((codec, _)) = self.codecs.get(self.choice("Video codec", cx))
            && *codec != Codec::Copy
            && let Some(field) = self.fields.texts.get(FIELD)
        {
            let error = self.extra_field_error(*codec, cx);
            field.update(cx, |field, _| field.set_validation_message(error));
        }
    }

    pub(super) fn render_extra_options(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let codec = self
            .codecs
            .get(self.choice("Video codec", cx))
            .map(|(codec, _)| *codec);
        div().when_some(codec, |d, codec| {
            let current = self.string(FIELD, cx);
            let description = if current.trim().is_empty() {
                Some(format!("Try {}", codec.extra_example()))
            } else if self.extra_field_error(codec, cx).is_some() {
                None
            } else {
                Some(
                    match self.extra_trial.as_ref().map(|trial| &trial.result) {
                        Some(Some(Ok(()))) => "Encoder accepted these options",
                        Some(None) => "Testing one frame…",
                        _ => "Complete the other settings to test these options",
                    }
                    .into(),
                )
            };
            d.flex()
                .flex_col()
                .gap(px(4.))
                .child(self.labeled_text(FIELD, cx))
                .when_some(description, |d, description| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(p.text_muted)
                            .child(description),
                    )
                })
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(p.text_muted)
                        .child(format!(
                            "Supported keys · {}",
                            codec.extra_keys().collect::<Vec<_>>().join(", ")
                        )),
                )
        })
    }
}
