//! Crop controls and cancellable samples for the Dimensions tab.
use std::{ops::Range, path::PathBuf, time::Duration};

use anyhow::{Context as _, ensure};
use gpui::{
    App, Context, Entity, IntoElement, ObjectFit, ParentElement, Styled, div, img, prelude::*,
};
use mkit::segmented_control::{Item, SegmentedControl};
use xx_convert::{
    CropInsets, CropMode, CropPreview, CropReport, Media, PixelAspect, VideoFrameSize,
    VideoGeometry,
};
use xx_ops::JobControl;

use super::{Convert, number};
use crate::{scale::px, theme::palette};

const EDGES: [&str; 4] = ["Top", "Left", "Right", "Bottom"];

struct Work<K, V> {
    key: K,
    control: JobControl,
    result: Option<anyhow::Result<V>>,
}

impl<K, V> Drop for Work<K, V> {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

#[derive(Default)]
pub(super) struct CropEditor {
    picker: Option<Entity<SegmentedControl>>,
    analysis: Option<Work<(PathBuf, Range<u64>), CropReport>>,
    preview: Option<Work<(PathBuf, u64), CropPreview>>,
    generation: u64,
}

impl Convert {
    pub(super) fn configure_video_crop(&mut self, mode: CropMode, cx: &mut Context<Self>) {
        let (value, margins) = match mode {
            CropMode::Automatic => ("automatic", CropInsets::default()),
            CropMode::Conservative => ("conservative", CropInsets::default()),
            CropMode::None => ("none", CropInsets::default()),
            CropMode::Custom(margins) => ("custom", margins),
        };
        let picker = cx.new(|_| {
            SegmentedControl::new(
                "Cropping",
                vec![
                    Item::new("automatic", "Automatic")
                        .tooltip("Crop to the typical picture area across the selected range"),
                    Item::new("conservative", "Conservative")
                        .tooltip("Keep the picture area seen in any sampled frame"),
                    Item::new("none", "None"),
                    Item::new("custom", "Custom"),
                ],
                Some(value.into()),
            )
        });
        self.fields
            .subscriptions
            .push(cx.observe(&picker, |_, _, cx| cx.notify()));
        self.crop_editor.picker = Some(picker);
        for (name, value) in
            EDGES
                .into_iter()
                .zip([margins.top, margins.left, margins.right, margins.bottom])
        {
            self.text(name, &value.to_string(), cx);
        }
    }

    fn crop_selection<'a>(&self, cx: &'a App) -> &'a str {
        self.crop_editor
            .picker
            .as_ref()
            .and_then(|picker| picker.read(cx).value())
            .unwrap_or("none")
    }

    pub(super) fn read_video_crop(&self, cx: &App) -> anyhow::Result<CropMode> {
        Ok(match self.crop_selection(cx) {
            "automatic" => CropMode::Automatic,
            "conservative" => CropMode::Conservative,
            "custom" => {
                let edge = |name| {
                    number(self.string(name, cx), 0, u32::MAX, name).map(|value| value.unwrap_or(0))
                };
                CropMode::Custom(CropInsets {
                    top: edge("Top")?,
                    left: edge("Left")?,
                    right: edge("Right")?,
                    bottom: edge("Bottom")?,
                })
            }
            _ => CropMode::None,
        })
    }

    fn crop_range(&self, cx: &App) -> anyhow::Result<Range<u64>> {
        let (start, end) = self.read_video_range(cx)?.millis();
        let duration = self.media.first().and_then(|media| media.duration_ms);
        let end = end
            .or(duration)
            .context("Enter an end time to detect black bars without a known duration")?;
        ensure!(
            start < end && duration.is_none_or(|d| end <= d),
            "Enter a valid time range to detect black bars"
        );
        Ok(start..end)
    }

    fn detected_crop(&self, cx: &App) -> anyhow::Result<&CropReport> {
        let range = self.crop_range(cx)?;
        self.crop_editor
            .analysis
            .as_ref()
            .filter(|work| work.key.0 == self.sources[0].path && work.key.1 == range)
            .and_then(|work| work.result.as_ref())
            .context("Sampling the selected range for black bars…")?
            .as_ref()
            .map_err(|err| anyhow::anyhow!("{err:#}"))
    }

    pub(super) fn resolved_video_crop(
        &self,
        mode: CropMode,
        cx: &App,
    ) -> anyhow::Result<CropInsets> {
        mode.insets(if mode.detects() {
            Some(self.detected_crop(cx)?)
        } else {
            None
        })
    }

    pub(super) fn planned_video_size(
        &self,
        geometry: VideoGeometry,
        cx: &App,
    ) -> anyhow::Result<VideoFrameSize> {
        geometry.plan_with_crop(
            self.media
                .first()
                .context("Waiting for video dimensions…")?,
            self.resolved_video_crop(geometry.crop, cx)?,
        )
    }

    pub(super) fn sync_video_crop(&mut self, copy: bool, cx: &mut Context<Self>) {
        let Some((tools, media)) = self.tools.zip(self.media.first()) else {
            return;
        };
        if self.kind != super::Kind::Video || copy {
            self.crop_editor.analysis = None;
            self.crop_editor.preview = None;
            return;
        }
        let path = self.sources[0].path.clone();
        let range = self.crop_range(cx).ok();
        let needs_analysis = matches!(self.crop_selection(cx), "automatic" | "conservative");
        if let Some(range) = range.clone().filter(|_| needs_analysis) {
            self.sync_crop_analysis(path.clone(), range, tools, media.clone(), cx);
        } else if self
            .crop_editor
            .analysis
            .as_ref()
            .is_some_and(|work| work.result.is_none() || range.as_ref() != Some(&work.key.1))
        {
            self.crop_editor.analysis = None;
        }
        if self.tabs.read(cx).value() == Some("Dimensions") {
            let at = range.map_or_else(
                || {
                    self.read_video_range(cx)
                        .map_or(0, |range| range.start_us / 1000)
                },
                |range| range.start + (range.end - range.start) / 2,
            );
            self.sync_crop_preview(path, at, tools, cx);
        } else {
            self.crop_editor.preview = None;
        }
    }

    fn sync_crop_analysis(
        &mut self,
        path: PathBuf,
        range: Range<u64>,
        tools: &'static xx_convert::Tools,
        media: Media,
        cx: &mut Context<Self>,
    ) {
        if self
            .crop_editor
            .analysis
            .as_ref()
            .is_some_and(|work| work.key.0 == path && work.key.1 == range)
        {
            return;
        }
        let key = (path.clone(), range.clone());
        self.crop_editor.generation = self.crop_editor.generation.wrapping_add(1);
        let generation = self.crop_editor.generation;
        let control = JobControl::default();
        self.crop_editor.analysis = Some(Work {
            key: key.clone(),
            control: control.clone(),
            result: None,
        });
        let executor = cx.background_executor().clone();
        let task = cx.background_spawn(async move {
            executor.timer(Duration::from_millis(220)).await;
            control.check()?;
            xx_convert::detect_crop(tools, &path, &media, range, &control)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(work) = &mut this.crop_editor.analysis
                    && work.key == key
                    && generation == this.crop_editor.generation
                {
                    work.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn sync_crop_preview(
        &mut self,
        path: PathBuf,
        at: u64,
        tools: &'static xx_convert::Tools,
        cx: &mut Context<Self>,
    ) {
        if self
            .crop_editor
            .preview
            .as_ref()
            .is_some_and(|work| work.key.0 == path && work.key.1 == at)
        {
            return;
        }
        let key = (path.clone(), at);
        let control = JobControl::default();
        let lookup = control.clone();
        self.crop_editor.preview = Some(Work {
            key: key.clone(),
            control: control.clone(),
            result: None,
        });
        let executor = cx.background_executor().clone();
        let task = cx.background_spawn(async move {
            executor.timer(Duration::from_millis(220)).await;
            control.check()?;
            xx_convert::crop_preview(tools, &path, at, &control)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(work) = &mut this.crop_editor.preview
                    && work.key == key
                    && !lookup.is_cancelled()
                {
                    work.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn render_video_crop(&self, cx: &App) -> impl IntoElement {
        let p = palette(cx);
        let mode = self.read_video_crop(cx);
        let crop = mode
            .as_ref()
            .ok()
            .and_then(|&mode| self.resolved_video_crop(mode, cx).ok())
            .unwrap_or_default();
        let note = match mode {
            Ok(mode) if mode.detects() => match self.detected_crop(cx) {
                Ok(r) if r.usable == 0 => format!(
                    "No reliable picture edges in {} sampled frames. No crop applied.",
                    r.sampled
                ),
                Ok(r) if crop == CropInsets::default() => format!(
                    "No consistent bars to remove across {} sampled frames.",
                    r.sampled
                ),
                Ok(r) => format!(
                    "{} frames sampled. Remove {} top, {} left, {} right and {} bottom.",
                    r.sampled, crop.top, crop.left, crop.right, crop.bottom
                ),
                Err(error) => error.to_string(),
            },
            Ok(CropMode::None) => "Keep the entire frame.".into(),
            Ok(CropMode::Custom(_)) => {
                "Enter pixels to remove from each edge before rotation and scaling.".into()
            }
            Err(error) => error.to_string(),
            _ => String::new(),
        };
        let editable = self.crop_selection(cx) == "custom";
        let edge = |key, value| {
            div()
                .w(px(65.))
                .flex_none()
                .when(editable, |d| d.child(self.labeled_text(key, cx)))
                .when(!editable, |d| {
                    d.flex()
                        .flex_col()
                        .items_center()
                        .text_color(p.text_muted)
                        .child(div().text_size(px(10.)).child(key))
                        .child(
                            div()
                                .font_family(crate::theme::mono())
                                .child(format!("{value}")),
                        )
                })
        };
        div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .min_w(px(280.))
            .flex_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(5.))
                    .child(div().text_color(p.text_muted).child("Cropping"))
                    .children(self.crop_editor.picker.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(5.))
                    .rounded(p.corner(4.))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.surface)
                    .p(px(8.))
                    .child(edge("Top", crop.top))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(edge("Left", crop.left))
                            .child(self.crop_frame(crop, cx))
                            .child(edge("Right", crop.right)),
                    )
                    .child(edge("Bottom", crop.bottom)),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(p.text_muted)
                    .child(note),
            )
    }

    fn crop_frame(&self, crop: CropInsets, cx: &App) -> impl IntoElement {
        let p = palette(cx);
        let (w, h, display) = self
            .media
            .first()
            .and_then(|media| {
                let (w, h) = media.dimensions?;
                let display = VideoFrameSize {
                    storage: (w, h),
                    pixel_aspect: media.pixel_aspect.unwrap_or(PixelAspect::SQUARE),
                }
                .display();
                Some((w.max(1), h.max(1), display))
            })
            .unwrap_or((16, 9, (16, 9)));
        let (dw, dh) = (display.0 as f32, display.1.max(1) as f32);
        let factor = (116. / dw).min(68. / dh);
        let (width, height) = (px(dw * factor), px(dh * factor));
        let frame = self
            .crop_editor
            .preview
            .as_ref()
            .and_then(|work| work.result.as_ref())
            .and_then(|result| result.as_ref().ok());
        let bar = || div().absolute().bg(p.surface.opacity(0.73));
        let (l, r, t, b) = if crop.dimensions((w, h)).is_ok() {
            (
                width * (crop.left as f32 / w as f32),
                width * (crop.right as f32 / w as f32),
                height * (crop.top as f32 / h as f32),
                height * (crop.bottom as f32 / h as f32),
            )
        } else {
            (px(0.), px(0.), px(0.), px(0.))
        };
        div()
            .w(px(116.))
            .h(px(68.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .relative()
                    .overflow_hidden()
                    .w(width)
                    .h(height)
                    .bg(p.muted)
                    .when_some(frame, |d, frame| {
                        d.child(
                            img(frame.path().to_owned())
                                .size_full()
                                .object_fit(ObjectFit::Fill),
                        )
                    })
                    .child(bar().top_0().left_0().w_full().h(t))
                    .child(bar().bottom_0().left_0().w_full().h(b))
                    .child(bar().top(t).left_0().w(l).h(height - t - b))
                    .child(bar().top(t).right_0().w(r).h(height - t - b))
                    .child(
                        div()
                            .absolute()
                            .left(l)
                            .top(t)
                            .w(width - l - r)
                            .h(height - t - b)
                            .border_1()
                            .border_color(p.selection_ring),
                    ),
            )
    }
}
