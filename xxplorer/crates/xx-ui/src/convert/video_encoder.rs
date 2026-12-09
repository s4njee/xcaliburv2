//! Native tune/profile/level choices that follow the selected encoder and output geometry.
use anyhow::{Context as _, ensure};
use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Styled, Subscription, div,
};
use mkit::select::{OptionItem, Select};
use xx_convert::{Codec, EncoderOptions, Fps, Level, Profile, Rate, Tune, VideoJob, output_fps};

use super::{Convert, number};
use crate::{scale::px, theme::palette};

struct Picker<T> {
    choices: Vec<(T, String, bool)>,
    select: Entity<Select>,
    _sub: Subscription,
}

impl<T: Copy + PartialEq> Picker<T> {
    fn sync(
        slot: &mut Option<Self>,
        label: &'static str,
        choices: Vec<(T, String, bool)>,
        value: T,
        cx: &mut Context<Convert>,
    ) {
        if slot
            .as_ref()
            .is_some_and(|pick| pick.choices == choices && pick.value(cx) == value)
        {
            return;
        }
        let active = choices
            .iter()
            .position(|(key, _, _)| value == *key)
            .unwrap_or_default();
        let disabled = choices.len() < 2;
        let select = cx.new(|_| {
            Select::new(
                label,
                choices
                    .iter()
                    .enumerate()
                    .map(|(i, (_, name, enabled))| {
                        OptionItem::new(i.to_string(), name).disabled(!enabled)
                    })
                    .collect(),
                Some(active.to_string()),
            )
            .disabled(disabled)
        });
        let sub = cx.observe(&select, |_, _, cx| cx.notify());
        *slot = Some(Self {
            choices,
            select,
            _sub: sub,
        });
    }

    fn value(&self, cx: &App) -> T {
        let index = self
            .select
            .read(cx)
            .value()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        self.choices[index].0
    }
}

#[derive(Default)]
pub(super) struct EncoderEditor {
    codec: Option<Codec>,
    initial: EncoderOptions,
    tune: Option<Picker<Tune>>,
    profile: Option<Picker<Profile>>,
    level: Option<Picker<Option<Level>>>,
}

impl EncoderEditor {
    pub(super) fn new(initial: EncoderOptions) -> Self {
        Self {
            initial,
            ..Default::default()
        }
    }

    fn read(&self, cx: &App) -> EncoderOptions {
        EncoderOptions {
            tune: self
                .tune
                .as_ref()
                .map_or(self.initial.tune, |p| p.value(cx)),
            profile: self
                .profile
                .as_ref()
                .map_or(self.initial.profile, |p| p.value(cx)),
            level: self
                .level
                .as_ref()
                .map_or(self.initial.level, |p| p.value(cx)),
        }
    }
}

impl Convert {
    pub(super) fn read_video_fps(&self, codec: Codec, cx: &App) -> anyhow::Result<Fps> {
        Ok(match self.choice("Framerate mode", cx) {
            1 | 2 if codec != Codec::Copy => {
                let rate = number(self.string("Framerate", cx), 1, 240, "Framerate")?
                    .context("Enter a framerate")? as u16;
                if self.choice("Framerate mode", cx) == 1 {
                    Fps::Constant(rate)
                } else {
                    Fps::Peak(rate)
                }
            }
            _ => Fps::Source,
        })
    }

    pub(super) fn sync_encoder_options(&mut self, cx: &mut Context<Self>) {
        let Some((codec, device)) = self.codecs.get(self.choice("Video codec", cx)) else {
            return;
        };
        let (codec, device) = (*codec, device.as_deref());
        let old_codec = self.encoder_editor.codec.replace(codec);
        let selected = if old_codec.is_some_and(|old| old != codec) {
            EncoderOptions::default()
        } else {
            self.encoder_editor.read(cx)
        };
        if codec == Codec::Copy {
            self.encoder_editor = EncoderEditor {
                codec: Some(codec),
                ..Default::default()
            };
            return;
        }
        let Some(tools) = self.tools else { return };
        let rate = self
            .read_video_rate(codec, cx)
            .unwrap_or((Rate::Quality(codec.quality_default()), Default::default()))
            .0;
        let tune = codec.tunes();
        let mut tune_choices = vec![(
            Tune::None,
            if tune.is_empty() {
                "Not available".into()
            } else {
                "None".into()
            },
            true,
        )];
        tune_choices.extend(tune.iter().map(|&t| (t, t.label().into(), true)));
        if selected.tune != Tune::None && !tune.contains(&selected.tune) {
            tune_choices.push((
                selected.tune,
                format!("{} · unavailable", selected.tune.label()),
                false,
            ));
        }
        let fixed = codec.fixed_profile();
        // Keep Auto in the model for legacy presets. On a fixed encoder its label
        // names the actual profile and the one-item control can't be changed.
        let mut profile_choices = vec![(
            Profile::Auto,
            fixed.unwrap_or(Profile::Auto).label().into(),
            true,
        )];
        profile_choices.extend(
            codec
                .adjustable_profiles()
                .iter()
                .copied()
                .filter(|&profile| tools.profile_available(codec, device, profile))
                .map(|profile| {
                    let allowed = EncoderOptions::profile_allowed(codec, rate, profile);
                    let name = if allowed {
                        profile.label().into()
                    } else {
                        format!("{} · unavailable at RF 0", profile.label())
                    };
                    (profile, name, allowed)
                }),
        );
        let profile = if fixed == Some(selected.profile) {
            Profile::Auto
        } else {
            selected.profile
        };
        if profile != Profile::Auto && !profile_choices.iter().any(|&(p, _, _)| p == profile) {
            profile_choices.push((profile, format!("{} · unavailable", profile.label()), false));
        }
        let size = self
            .read_video_dimensions(cx)
            .ok()
            .and_then(|geometry| self.planned_video_size(geometry, cx).ok());
        let fps = self.media.first().and_then(|media| {
            Some(output_fps(
                self.read_video_fps(codec, cx).ok()?,
                self.read_video_filters(cx).ok()?,
                media,
            ))
            .flatten()
        });
        let mut level_choices = vec![(None, "Auto".into(), true)];
        level_choices.extend(codec.levels().map(|level| {
            let opts = EncoderOptions {
                tune: Tune::None,
                profile,
                level: Some(level),
            };
            let okay = opts.validate(codec, rate).is_ok()
                && size.is_some_and(|size| {
                    opts.validate_level(codec, rate, size.storage, fps).is_ok()
                });
            (Some(level), level.to_string(), okay)
        }));
        if let Some(level) = selected.level
            && !level_choices.iter().any(|&(n, _, _)| n == Some(level))
        {
            level_choices.push((Some(level), format!("{level} · unavailable"), false));
        }
        Picker::sync(
            &mut self.encoder_editor.tune,
            "Tune",
            tune_choices,
            selected.tune,
            cx,
        );
        Picker::sync(
            &mut self.encoder_editor.profile,
            "Profile",
            profile_choices,
            profile,
            cx,
        );
        Picker::sync(
            &mut self.encoder_editor.level,
            "Level",
            level_choices,
            selected.level,
            cx,
        );
    }

    pub(super) fn attach_encoder_options(
        &self,
        job: &mut VideoJob,
        cx: &App,
    ) -> anyhow::Result<()> {
        let mut options = self.encoder_editor.read(cx);
        let media = self.media.first().context("The source is unavailable")?;
        // A stored typed fixed profile and Auto for the same codec have identical
        // output. Preserve the saved preset's representation when unchanged.
        if options.profile == Profile::Auto
            && let Some(fixed) = job.codec.fixed_profile()
            && let Some(xx_convert::Job::Video(preset)) = &self.base
            && preset.codec == job.codec
            && preset.encoder_options.profile == fixed
        {
            options.profile = fixed;
        }
        options.validate(job.codec, job.rate)?;
        ensure!(
            self.tools.is_some_and(|tools| tools.profile_available(
                job.codec,
                job.device.as_deref(),
                options.profile
            )),
            "This device does not support the selected encoder profile"
        );
        if options.level.is_some() {
            let size = self.planned_video_size(job.geometry(), cx)?;
            options.validate_level(
                job.codec,
                job.rate,
                size.storage,
                output_fps(job.fps, job.filters, media),
            )?;
        }
        job.encoder_options = options;
        Ok(())
    }

    pub(super) fn render_encoder_options(&self, cx: &App) -> impl IntoElement {
        let muted = palette(cx).text_muted;
        let field = |label, select: Option<Entity<Select>>| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(div().text_size(px(11.)).text_color(muted).child(label))
                .children(select)
        };
        let editor = &self.encoder_editor;
        div()
            .flex()
            .gap(px(8.))
            .child(field(
                "Tune",
                editor.tune.as_ref().map(|p| p.select.clone()),
            ))
            .child(field(
                "Profile",
                editor.profile.as_ref().map(|p| p.select.clone()),
            ))
            .child(field(
                "Level",
                editor.level.as_ref().map(|p| p.select.clone()),
            ))
    }
}
