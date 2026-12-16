//! Geometry controls from the Convert Video Dimensions board.
use anyhow::Context as _;
use gpui::{App, Context, IntoElement, ParentElement, Styled, div, prelude::*};
use xx_convert::{
    Anamorphic, Codec, Job, PixelAspect, RESOLUTION_LIMITS, Rotation, VideoGeometry, VideoJob,
    VideoSize,
};

use super::{Convert, index_of, number};
use crate::{scale::px, theme::palette};

const LIMIT: &str = "Resolution limit";
const LEGACY_LIMIT: &str = "Limit in pixels";
const ASPECT: &str = "Keep aspect";
const NEVER_UPSCALE: &str = "Never enlarge";
const ANAMORPHIC: &str = "Anamorphic";
const PIXEL_WIDTH: &str = "Pixel width";
const PIXEL_HEIGHT: &str = "Pixel height";
const ROTATE: &str = "Rotate";
const FLIP: &str = "Flip horizontally";
const CUSTOM: usize = RESOLUTION_LIMITS.len() + 1;
const LEGACY: usize = CUSTOM + 1;

impl Convert {
    pub(super) fn configure_video_dimensions(&mut self, job: &VideoJob, cx: &mut Context<Self>) {
        let geometry = job.geometry();
        let size = self
            .media
            .first()
            .and_then(|media| geometry.plan(media).ok())
            .map_or((1920, 1080), |size| size.storage);
        let (mode, legacy, width, height, keep_aspect) = match geometry.size {
            VideoSize::Source => (0, 1080, size.0, size.1, true),
            VideoSize::Limit(n) => (
                RESOLUTION_LIMITS
                    .iter()
                    .position(|&limit| limit == n)
                    .map_or(LEGACY, |i| i + 1),
                n,
                size.0,
                size.1,
                true,
            ),
            VideoSize::Custom {
                width,
                height,
                keep_aspect,
            } => (CUSTOM, 1080, width, height, keep_aspect),
        };
        let mut options = vec![super::Choice::enabled("Same as source")];
        options.extend(
            [
                "4K 2160p", "1440p", "1080p", "720p", "576p", "480p", "360p", "Custom",
            ]
            .map(super::Choice::enabled),
        );
        if mode == LEGACY {
            options.push(super::Choice::enabled("Custom limit"));
        }
        self.choose(LIMIT, options, mode, cx);
        self.text(LEGACY_LIMIT, &legacy.to_string(), cx);
        self.text("Width", &width.to_string(), cx);
        self.text("Height", &height.to_string(), cx);
        self.toggle(ASPECT, keep_aspect, cx);
        self.toggle(NEVER_UPSCALE, geometry.never_upscale, cx);
        let (aspect_mode, sar) = match geometry.anamorphic {
            Anamorphic::Off => (0, PixelAspect::SQUARE),
            Anamorphic::Automatic => (1, PixelAspect::SQUARE),
            Anamorphic::Custom(sar) => (2, sar),
        };
        self.pick(ANAMORPHIC, ["Off", "Automatic", "Custom"], aspect_mode, cx);
        let (a, b) = sar.terms();
        self.text(PIXEL_WIDTH, &a.to_string(), cx);
        self.text(PIXEL_HEIGHT, &b.to_string(), cx);
        self.pick(
            ROTATE,
            ["0°", "90°", "180°", "270°"],
            index_of(Rotation::ALL, geometry.rotation),
            cx,
        );
        self.toggle(FLIP, geometry.flip, cx);
        self.configure_video_crop(geometry.crop, cx);
    }

    pub(super) fn read_video_dimensions(&self, cx: &App) -> anyhow::Result<VideoGeometry> {
        let integer = |label, max| number(self.string(label, cx), 1, max, label);
        let edge = |label| {
            number(self.string(label, cx), 2, 8192, label)?
                .with_context(|| format!("Enter {label} in pixels"))
        };
        let size = match self.choice(LIMIT, cx) {
            CUSTOM => VideoSize::Custom {
                width: edge("Width")?,
                height: edge("Height")?,
                keep_aspect: self.checked(ASPECT),
            },
            LEGACY => VideoSize::Limit(edge(LEGACY_LIMIT)?),
            n => n
                .checked_sub(1)
                .and_then(|i| RESOLUTION_LIMITS.get(i))
                .copied()
                .map_or(VideoSize::Source, VideoSize::Limit),
        };
        let anamorphic = match self.choice(ANAMORPHIC, cx) {
            1 => Anamorphic::Automatic,
            2 => {
                let a = integer(PIXEL_WIDTH, u16::MAX.into())?
                    .context("Enter the pixel aspect width")? as u16;
                let b = integer(PIXEL_HEIGHT, u16::MAX.into())?
                    .context("Enter the pixel aspect height")? as u16;
                Anamorphic::Custom(PixelAspect::new(a, b).context("Invalid pixel aspect ratio")?)
            }
            _ => Anamorphic::Off,
        };
        Ok(VideoGeometry {
            size,
            anamorphic,
            rotation: Rotation::ALL[self.choice(ROTATE, cx)],
            flip: self.checked(FLIP),
            crop: self.read_video_crop(cx)?,
            never_upscale: self.choice(LIMIT, cx) == CUSTOM && self.checked(NEVER_UPSCALE),
        })
    }

    pub(super) fn attach_video_dimensions(
        &self,
        job: &mut VideoJob,
        cx: &App,
    ) -> anyhow::Result<()> {
        if job.codec == Codec::Copy {
            job.height = None;
            return Ok(());
        }
        let geometry = self.read_video_dimensions(cx)?;
        if geometry.crop.detects()
            || self
                .media
                .first()
                .is_some_and(|source| source.dimensions.is_some())
        {
            self.planned_video_size(geometry, cx)?;
        }
        if let Some(Job::Video(preset)) = self.base.as_ref()
            && geometry == preset.geometry()
        {
            job.height = preset.height;
            job.geometry = preset.geometry;
        } else {
            job.height = None;
            job.geometry = Some(geometry);
        }
        Ok(())
    }

    pub(super) fn render_video_dimensions(&self, cx: &App) -> impl IntoElement {
        let p = palette(cx);
        let mode = self.choice(LIMIT, cx);
        let aspect_mode = self.choice(ANAMORPHIC, cx);
        let output = self.read_video_dimensions(cx).and_then(|geometry| {
            let size = self.planned_video_size(geometry, cx)?;
            let (w, h) = size.storage;
            let (n, d) = size.aspect();
            let (dw, dh) = size.display();
            let storage = if size.pixel_aspect == PixelAspect::SQUARE {
                "storage = display".to_owned()
            } else {
                format!("display {dw} × {dh}")
            };
            Ok(format!("{w} × {h} · {n}:{d} · {storage}"))
        });
        let transform = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .flex_1()
            .min_w(px(310.))
            .child(self.pick_row(LIMIT, cx))
            .when(mode == CUSTOM, |d| {
                d.child(
                    self.row(
                        "Size",
                        div()
                            .flex()
                            .items_end()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(div().w(px(85.)).child(self.labeled_text("Width", cx)))
                            .child(div().w(px(85.)).child(self.labeled_text("Height", cx)))
                            .child(self.check(ASPECT))
                            .child(self.check(NEVER_UPSCALE)),
                        cx,
                    ),
                )
            })
            .when(mode == LEGACY, |d| d.child(self.text_row(LEGACY_LIMIT, cx)))
            .child(self.pick_row(ANAMORPHIC, cx))
            .when(aspect_mode == 2, |d| {
                d.child(
                    self.row(
                        "Pixel aspect",
                        div()
                            .flex()
                            .items_end()
                            .gap(px(8.))
                            .child(div().w(px(85.)).child(self.labeled_text(PIXEL_WIDTH, cx)))
                            .child(div().w(px(85.)).child(self.labeled_text(PIXEL_HEIGHT, cx))),
                        cx,
                    ),
                )
            })
            .child(
                self.row(
                    ROTATE,
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(12.))
                        .child(div().w(px(115.)).child(self.fields.picks[ROTATE].clone()))
                        .child(self.check(FLIP)),
                    cx,
                ),
            )
            .child(self.row(
                "Output",
                match output {
                    Ok(output) => div().font_family(crate::theme::mono()).child(output),
                    Err(error) => div().text_color(p.text_muted).child(error.to_string()),
                },
                cx,
            ));
        div()
            .flex()
            .flex_wrap()
            .gap(px(18.))
            .child(transform)
            .child(self.render_video_crop(cx))
    }
}
