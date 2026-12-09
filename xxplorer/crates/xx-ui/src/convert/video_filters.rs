//! Filter controls backed by typed, validated FFmpeg options.
use anyhow::Context as _;
use gpui::{
    App, Context, Entity, IntoElement, ParentElement, Styled, Subscription, div, prelude::*,
};
use mkit::button::{Button, Size, Variant};
use mkit::checkbox::{ChangeRequested, Checkbox};
use xx_convert::{
    Codec, ColorSpace, Container, Deinterlace, DeinterlaceMode, Denoise, Detelecine,
    InterlaceDetection, Strength, ToneMap, VideoFilters, VideoJob,
};

use super::{Choice, Convert, index_of, number};
use crate::{scale::px, theme::palette};

const TELECINE: &str = "Detelecine";
const INTERLACE: &str = "Interlace detection";
const DEINTERLACE: &str = "Deinterlace";
const DEINTERLACE_MODE: &str = "Deinterlace mode";
const DENOISE: &str = "Denoise";
const DENOISE_STRENGTH: &str = "Denoise strength";
const CHROMA: &str = "Chroma blur";
const SHARPEN: &str = "Sharpen";
const SHARPEN_STRENGTH: &str = "Sharpen strength";
const DEBLOCK: &str = "Deblock";
const COLOR: &str = "Colorspace";
const GRAY: &str = "Grayscale";
const THRESHOLD_I: &str = "Interlaced ×100";
const THRESHOLD_P: &str = "Progressive ×100";
const TONE: &str = "Tone-map HDR to SDR (BT.709)";
const STRENGTHS: [&str; 4] = ["Ultralight", "Light", "Medium", "Strong"];
const TELECINE_OPTIONS: [Detelecine; 4] = [
    Detelecine::Off,
    Detelecine::Default,
    Detelecine::TopFirst,
    Detelecine::BottomFirst,
];
const DEINTERLACE_OPTIONS: [Deinterlace; 3] =
    [Deinterlace::Off, Deinterlace::Yadif, Deinterlace::Bwdif];
const MODES: [DeinterlaceMode; 3] = [
    DeinterlaceMode::Frame,
    DeinterlaceMode::SkipSpatial,
    DeinterlaceMode::Bob,
];
const DENOISE_OPTIONS: [Denoise; 3] = [Denoise::Off, Denoise::NlMeans, Denoise::Hqdn3d];
const COLOR_OPTIONS: [ColorSpace; 3] = [ColorSpace::Off, ColorSpace::Bt709, ColorSpace::Bt2020];

#[derive(Default)]
pub(super) struct FilterEditor {
    tone: ToneMap,
    checkbox: Option<Entity<Checkbox>>,
    _tone_subscription: Option<Subscription>,
}

impl Convert {
    pub(super) fn configure_video_filters(&mut self, job: &VideoJob, cx: &mut Context<Self>) {
        let Some(tools) = self.tools else {
            return;
        };
        let f = job.filters;
        let choice = |name: &str, required: &[&str]| {
            let available = required.iter().all(|filter| tools.filter_available(filter));
            Choice {
                available,
                title: if available {
                    name.to_owned()
                } else {
                    format!("{name} · not installed")
                },
            }
        };
        let choices = |labels: &[&str], required: &[&str]| {
            labels
                .iter()
                .enumerate()
                .map(|(i, label)| choice(label, if i == 0 { &[] } else { required }))
                .collect()
        };
        self.choose(
            TELECINE,
            choices(
                &["Off", "Default", "Top field first", "Bottom field first"],
                &["fieldmatch", "decimate"],
            ),
            index_of(TELECINE_OPTIONS, f.detelecine),
            cx,
        );
        let (selection, interlaced, progressive) = match f.interlace {
            InterlaceDetection::Off => (0, 104, 150),
            InterlaceDetection::Default => (1, 104, 150),
            InterlaceDetection::LessSensitive => (2, 150, 200),
            InterlaceDetection::Custom {
                interlaced,
                progressive,
            } => (3, interlaced, progressive),
        };
        self.choose(
            INTERLACE,
            choices(&["Off", "Default", "Less sensitive", "Custom"], &["idet"]),
            selection,
            cx,
        );
        self.text(THRESHOLD_I, &interlaced.to_string(), cx);
        self.text(THRESHOLD_P, &progressive.to_string(), cx);
        self.choose(
            DEINTERLACE,
            vec![
                choice("Off", &[]),
                choice("Yadif", &["yadif"]),
                choice("Bwdif", &["bwdif"]),
            ],
            index_of(DEINTERLACE_OPTIONS, f.deinterlace),
            cx,
        );
        self.pick(
            DEINTERLACE_MODE,
            ["Default", "Skip spatial check", "Bob"],
            index_of(MODES, f.deinterlace_mode),
            cx,
        );
        self.choose(
            DENOISE,
            vec![
                choice("Off", &[]),
                choice("NLMeans", &["nlmeans"]),
                choice("HQDN3D", &["hqdn3d"]),
            ],
            index_of(DENOISE_OPTIONS, f.denoise),
            cx,
        );
        self.pick(
            DENOISE_STRENGTH,
            STRENGTHS,
            index_of(Strength::ALL, f.denoise_strength),
            cx,
        );
        let index = |s: Option<Strength>| s.map_or(0, |s| index_of(Strength::ALL, s) + 1);
        let optional = ["Off", "Ultralight", "Light", "Medium", "Strong"];
        self.choose(
            CHROMA,
            choices(&optional, &["unsharp"]),
            index(f.chroma_blur),
            cx,
        );
        self.choose(
            SHARPEN,
            choices(&["Off", "Unsharp"], &["unsharp"]),
            usize::from(f.sharpen.is_some()),
            cx,
        );
        self.pick(
            SHARPEN_STRENGTH,
            STRENGTHS,
            index_of(Strength::ALL, f.sharpen.unwrap_or_default()),
            cx,
        );
        self.choose(
            DEBLOCK,
            choices(&optional, &["deblock"]),
            index(f.deblock),
            cx,
        );
        self.configure_colorspace(index_of(COLOR_OPTIONS, f.colorspace), cx);
        self.toggle(GRAY, f.grayscale, cx);
        self.configure_tone_checkbox(f.tone_map, cx);
    }

    fn configure_colorspace(&mut self, selected: usize, cx: &mut Context<Self>) {
        let needs_zscale = self.media.first().is_some_and(|m| {
            m.hdr.is_some() || matches!(m.color.matrix.as_deref(), Some("bt2020c" | "gbr"))
        });
        let tool = if needs_zscale { "zscale" } else { "colorspace" };
        let supported = self.tools.is_some_and(|tools| tools.filter_available(tool));
        self.choose(
            COLOR,
            ["Off", "BT.709", "BT.2020"]
                .into_iter()
                .enumerate()
                .map(|(i, label)| {
                    if i == 0 || supported {
                        Choice::enabled(label)
                    } else {
                        Choice {
                            title: format!("{label} · not installed"),
                            available: false,
                        }
                    }
                })
                .collect(),
            selected,
            cx,
        );
    }

    fn configure_tone_checkbox(&mut self, tone: ToneMap, cx: &mut Context<Self>) {
        let checkbox = cx.new(|_| {
            Checkbox::controlled(TONE, false)
                .disabled(self.media.first().is_none_or(|m| m.hdr.is_none()))
        });
        let subscription = cx.subscribe(&checkbox, |this, entity, event: &ChangeRequested, cx| {
            this.filter_editor.tone = if event.0 { ToneMap::On } else { ToneMap::Off };
            entity.update(cx, |checkbox, cx| checkbox.set_checked(event.0, cx));
            cx.notify();
        });
        self.filter_editor = FilterEditor {
            tone,
            checkbox: Some(checkbox),
            _tone_subscription: Some(subscription),
        };
    }

    pub(super) fn rebind_source_filters(&mut self, cx: &mut Context<Self>) {
        self.configure_colorspace(self.choice(COLOR, cx), cx);
        self.configure_tone_checkbox(self.filter_editor.tone, cx);
    }

    pub(super) fn sync_video_filters(&mut self, cx: &mut Context<Self>) {
        let Some((codec, container)) = self.filter_video_format(cx) else {
            return;
        };
        let active = self
            .media
            .first()
            .is_some_and(|media| self.filter_editor.tone.active(codec, container, media));
        if let Some(checkbox) = &self.filter_editor.checkbox
            && active != checkbox.read(cx).is_checked()
        {
            checkbox.update(cx, |checkbox, cx| checkbox.set_checked(active, cx));
        }
    }

    fn filter_video_format(&self, cx: &App) -> Option<(Codec, Container)> {
        let codec = self.codecs.get(self.choice("Video codec", cx))?.0;
        Some((codec, Container::ALL[self.choice("Container", cx)]))
    }

    pub(super) fn read_video_filters(&self, cx: &App) -> anyhow::Result<VideoFilters> {
        let strength = |key| Strength::ALL[self.choice(key, cx)];
        let optional = |key| {
            self.choice(key, cx)
                .checked_sub(1)
                .map(|i| Strength::ALL[i])
        };
        let threshold = |key| {
            number(self.string(key, cx), 1, 1000, key)?
                .map(|n| n as u16)
                .with_context(|| format!("Enter {key}"))
        };
        let deinterlace = DEINTERLACE_OPTIONS[self.choice(DEINTERLACE, cx)];
        let denoise = DENOISE_OPTIONS[self.choice(DENOISE, cx)];
        Ok(VideoFilters {
            detelecine: TELECINE_OPTIONS[self.choice(TELECINE, cx)],
            interlace: match self.choice(INTERLACE, cx) {
                1 => InterlaceDetection::Default,
                2 => InterlaceDetection::LessSensitive,
                3 => InterlaceDetection::Custom {
                    interlaced: threshold(THRESHOLD_I)?,
                    progressive: threshold(THRESHOLD_P)?,
                },
                _ => InterlaceDetection::Off,
            },
            deinterlace,
            deinterlace_mode: if deinterlace == Deinterlace::Off {
                DeinterlaceMode::Frame
            } else {
                MODES[self.choice(DEINTERLACE_MODE, cx)]
            },
            denoise,
            denoise_strength: if denoise == Denoise::Off {
                Strength::Light
            } else {
                strength(DENOISE_STRENGTH)
            },
            chroma_blur: optional(CHROMA),
            sharpen: (self.choice(SHARPEN, cx) == 1).then(|| strength(SHARPEN_STRENGTH)),
            deblock: optional(DEBLOCK),
            colorspace: COLOR_OPTIONS[self.choice(COLOR, cx)],
            tone_map: self.filter_editor.tone,
            grayscale: self.checked(GRAY),
        })
    }

    fn filter_row(
        &self,
        key: &'static str,
        tune: Option<&'static str>,
        cx: &App,
    ) -> impl IntoElement {
        self.row(
            key,
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.fields.picks[key].clone()),
                )
                .when_some(tune, |d, tune| {
                    d.child(
                        div()
                            .min_w(px(106.))
                            .flex_1()
                            .child(self.fields.picks[tune].clone()),
                    )
                }),
            cx,
        )
    }

    pub(super) fn render_video_filters(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let column = || div().flex().flex_col().min_w(px(305.)).flex_1().gap(px(8.));
        let hdr = self.media.first().and_then(|m| m.hdr);
        let note = if hdr.is_none() {
            "This source is SDR. Tone mapping applies only to HLG or PQ sources."
        } else if self.filter_editor.tone == ToneMap::Automatic {
            "Automatic turns this on if the selected encoder cannot keep 10-bit HDR."
        } else {
            "Override for HDR sources."
        };
        let has_gray = self
            .tools
            .is_some_and(|tools| tools.filter_available("hue"));
        let available = self.tools.is_some_and(|tools| {
            ["zscale", "tonemap", "sidedata"]
                .iter()
                .all(|name| tools.filter_available(name))
        });
        div().flex().flex_col().gap(px(9.))
            .child(div().flex().flex_wrap().gap(px(20.))
                .child(column()
                    .child(self.filter_row(TELECINE, None, cx))
                    .child(self.filter_row(INTERLACE, None, cx))
                    .when(self.choice(INTERLACE, cx) == 3, |d| d.child(div().flex().gap(px(8.)).justify_end()
                        .child(div().w(px(124.)).child(self.labeled_text(THRESHOLD_I, cx)))
                        .child(div().w(px(124.)).child(self.labeled_text(THRESHOLD_P, cx)))))
                    .child(self.filter_row(DEINTERLACE, (self.choice(DEINTERLACE, cx) != 0).then_some(DEINTERLACE_MODE), cx))
                    .child(self.filter_row(DENOISE, (self.choice(DENOISE, cx) != 0).then_some(DENOISE_STRENGTH), cx)))
                .child(column()
                    .child(self.filter_row(CHROMA, None, cx))
                    .child(self.filter_row(SHARPEN, (self.choice(SHARPEN, cx) != 0).then_some(SHARPEN_STRENGTH), cx))
                    .child(self.filter_row(DEBLOCK, None, cx))
                    .child(self.filter_row(COLOR, None, cx))))
            .child(div().flex().flex_wrap().items_center().gap(px(12.))
                .children(self.filter_editor.checkbox.clone())
                .when(has_gray, |d| d.child(self.check(GRAY)))
                .when(!has_gray, |d| d.child(div().text_color(p.text_muted).child("Grayscale · not installed")))
                .when(hdr.is_some() && self.filter_editor.tone != ToneMap::Automatic, |d| d.child(
                    Button::new("Use automatic").id(85199).size(Size::Small).variant(Variant::Ghost)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.filter_editor.tone = ToneMap::Automatic;
                            cx.notify();
                        })))))
            .child(div().text_size(px(11.)).text_color(p.text_muted).child(note))
            .when(!available && hdr.is_some(), |d| d.child(div().text_size(px(11.)).text_color(p.warning)
                .child("This FFmpeg build cannot tone-map HDR. Use a build with zscale and tonemap, or turn tone mapping off.")))
    }
}
