//! Encoder-aware quality and average-bitrate controls.
use anyhow::Context as _;
use gpui::{App, AppContext, Context, Entity, IntoElement, ParentElement, Styled, div, prelude::*};
use mkit::button::{Button, Size, Variant};
use mkit::segmented_control::{Item, SegmentedControl};
use xx_convert::{Codec, PassMode, Rate, VideoJob};

use super::{Convert, number};
use crate::{scale::px, theme::palette};

const QUALITY: &str = "Constant quality";
const BITRATE: &str = "Average bitrate";
const MULTI: &str = "Multi-pass encoding";
const TURBO: &str = "Turbo first pass";

#[derive(Default)]
pub(super) struct RateEditor {
    control: Option<Entity<SegmentedControl>>,
}

impl Convert {
    pub(super) fn configure_video_rate(&mut self, job: &VideoJob, cx: &mut Context<Self>) {
        let mode = if matches!(job.rate, Rate::Bitrate(_)) {
            "bitrate"
        } else {
            "quality"
        };
        let control = cx.new(|_| {
            SegmentedControl::new(
                "Rate control",
                vec![Item::new("quality", QUALITY), Item::new("bitrate", BITRATE)],
                Some(mode.into()),
            )
        });
        self.fields
            .subscriptions
            .push(cx.observe(&control, |_, _, cx| cx.notify()));
        self.rate_editor.control = Some(control);
        self.slide(
            QUALITY,
            match job.rate {
                Rate::Quality(n) => n,
                _ => job.codec.quality_default(),
            },
            0,
            51,
            cx,
        );
        self.text(
            BITRATE,
            &match job.rate {
                Rate::Bitrate(n) => n,
                _ => 3000,
            }
            .to_string(),
            cx,
        );
        self.toggle(MULTI, job.passes != PassMode::Single, cx);
        self.toggle(TURBO, job.passes == PassMode::Turbo, cx);
    }

    fn average_bitrate(&self, cx: &App) -> bool {
        self.rate_editor
            .control
            .as_ref()
            .and_then(|choice| choice.read(cx).value())
            == Some("bitrate")
    }

    pub(super) fn read_video_rate(
        &self,
        codec: Codec,
        cx: &App,
    ) -> anyhow::Result<(Rate, PassMode)> {
        if codec == Codec::Copy || !self.average_bitrate(cx) {
            return Ok((Rate::Quality(self.value(QUALITY, cx)), PassMode::Single));
        }
        let kbps = number(self.string(BITRATE, cx), 1, 1_000_000, BITRATE)?
            .context("Enter an average bitrate in kb/s")?;
        let passes = if codec.supports_two_pass() && self.checked(MULTI) {
            if codec.supports_turbo_first_pass() && self.checked(TURBO) {
                PassMode::Turbo
            } else {
                PassMode::TwoPass
            }
        } else {
            PassMode::Single
        };
        Ok((Rate::Bitrate(kbps), passes))
    }

    pub(super) fn render_video_rate(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let codec = self
            .codecs
            .get(self.choice("Video codec", cx))
            .map_or(Codec::H264, |(codec, _)| *codec);
        let body = div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .rounded(p.corner(4.))
            .border_1()
            .border_color(p.border)
            .bg(p.surface)
            .p(px(9.));
        let body = if self.average_bitrate(cx) {
            let multi = self.checked(MULTI) && codec.supports_two_pass();
            body.child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(div().w(px(146.)).child(self.labeled_text(BITRATE, cx)))
                    .child(
                        div()
                            .h(px(35.))
                            .flex()
                            .items_center()
                            .text_color(p.text_muted)
                            .child("kb/s"),
                    ),
            )
            .when(codec.supports_two_pass(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(12.))
                        .child(self.check(MULTI))
                        .when(multi && codec.supports_turbo_first_pass(), |d| {
                            d.child(self.check(TURBO))
                        }),
                )
            })
            .when(multi && !codec.supports_turbo_first_pass(), |d| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.text_muted)
                        .child("SVT-AV1 chooses the analysis speed itself."),
                )
            })
            .when(!codec.supports_two_pass(), |d| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.text_muted)
                        .child("This encoder does not offer two full passes."),
                )
            })
        } else {
            let suggested = codec.quality_default();
            body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(QUALITY)
                    .child(div().font_family(crate::theme::mono()).child(format!(
                        "{} {}",
                        codec.quality_label(),
                        self.value(QUALITY, cx)
                    ))),
            )
            .child(self.fields.sliders[QUALITY].clone())
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(10.))
                    .text_color(p.text_muted)
                    .child("0")
                    .child("Lower number, higher quality")
                    .child("51"),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(p.text_muted)
                    .child(codec.quality_guidance()),
            )
            .child(
                Button::new(format!(
                    "Use suggested {} {suggested}",
                    codec.quality_label()
                ))
                .id(85510)
                .size(Size::Small)
                .variant(Variant::Ghost)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.fields.sliders[QUALITY].update(cx, |slider, cx| {
                        slider.set_value(vec![f64::from(suggested)], cx)
                    });
                })),
            )
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(p.text_muted)
                            .child("Quality"),
                    )
                    .children(self.rate_editor.control.clone()),
            )
            .child(body)
    }

    pub(super) fn render_encoder_speed(&self, cx: &App) -> impl IntoElement {
        let p = palette(cx);
        let key = "Encoder preset";
        let speed = self
            .codecs
            .get(self.choice("Video codec", cx))
            .and_then(|(codec, _)| codec.encoder_speed(self.value(key, cx)));
        div().when_some(speed, |d, speed| {
            d.flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    self.row(
                        key,
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().child(self.fields.sliders[key].clone()))
                            .child(
                                div()
                                    .w(px(78.))
                                    .text_right()
                                    .font_family(crate::theme::mono())
                                    .child(speed.label()),
                            ),
                        cx,
                    ),
                )
                .child(
                    div()
                        .pl(px(147.))
                        .text_size(px(11.))
                        .text_color(p.text_muted)
                        .child("Faster, larger  ↔  Slower, smaller"),
                )
        })
    }
}
