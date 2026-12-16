//! Debounced size measurements for the video rate tab.
use std::{path::PathBuf, sync::Arc, time::Duration};

use gpui::{AppContext, Context, IntoElement, ParentElement, Styled, div};
use xx_convert::{Codec, SizeBasis, VideoEstimate, VideoJob, VideoRange, VideoSourceSize};
use xx_ops::JobControl;

use super::{Convert, Kind};
use crate::{scale::px, theme::palette};

struct Pending<K, T> {
    key: K,
    control: JobControl,
    result: Option<anyhow::Result<T>>,
}

impl<K, T> Drop for Pending<K, T> {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

type Source = Pending<(PathBuf, VideoRange, bool), Arc<VideoSourceSize>>;
type Output = Pending<(PathBuf, VideoJob), VideoEstimate>;

#[derive(Default)]
pub(super) struct Sizes {
    source: Option<Source>,
    output: Option<Output>,
}

impl Convert {
    pub(super) fn sync_video_sizes(&mut self, job: Option<&VideoJob>, cx: &mut Context<Self>) {
        if self.kind != Kind::Video {
            self.sizes = Sizes::default();
            return;
        }
        let Some((tools, media, range)) = self
            .tools
            .zip(self.media.first())
            .and_then(|(tools, media)| Some((tools, media, self.read_video_range(cx).ok()?)))
        else {
            self.sizes = Sizes::default();
            return;
        };
        let path = &self.sources[0].path;
        let needs_packets = job.is_some_and(|job| job.needs_stream_sizes(tools, media));
        // Every trimmed measurement includes per-stream sizes. Only a whole
        // file needs to distinguish between a stat and a full packet scan.
        let key = (
            path.clone(),
            range,
            needs_packets && range == VideoRange::default(),
        );
        if self.sizes.source.as_ref().is_none_or(|p| p.key != key) {
            self.sizes.output = None;
            let control = JobControl::default();
            self.sizes.source = Some(Pending {
                key: key.clone(),
                control: control.clone(),
                result: None,
            });
            let executor = cx.background_executor().clone();
            let media = media.clone();
            let task_control = control.clone();
            let task = cx.background_spawn(async move {
                if range != VideoRange::default() || needs_packets {
                    executor.timer(Duration::from_millis(320)).await;
                }
                task_control.check()?;
                xx_convert::measure_video_source(
                    tools,
                    &key.0,
                    &media,
                    range,
                    needs_packets,
                    &task_control,
                )
                .map(Arc::new)
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    if !control.is_cancelled()
                        && let Some(source) = &mut this.sizes.source
                    {
                        source.result = Some(result);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        let Some(mut job) = job.cloned() else {
            self.sizes.output = None;
            return;
        };
        job.output = Default::default();
        job.faststart = false;
        let source = self
            .sizes
            .source
            .as_ref()
            .and_then(|old| old.result.as_ref());
        if needs_packets && source.is_none() {
            self.sizes.output = None;
            return;
        }
        let measured = source.and_then(|result| result.as_ref().ok()).cloned();
        if self
            .sizes
            .output
            .as_ref()
            .is_some_and(|o| o.key.0 == *path && o.key.1 == job)
        {
            return;
        }
        let key = (path.clone(), job);
        let control = JobControl::default();
        self.sizes.output = Some(Pending {
            key: key.clone(),
            control: control.clone(),
            result: None,
        });
        let executor = cx.background_executor().clone();
        let media = media.clone();
        let task_control = control.clone();
        let task = cx.background_spawn(async move {
            executor.timer(Duration::from_millis(320)).await;
            xx_convert::estimate_video(
                tools,
                &key.0,
                &media,
                &key.1,
                measured.as_deref(),
                &task_control,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if !control.is_cancelled()
                    && let Some(output) = &mut this.sizes.output
                {
                    output.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn render_video_sizes(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let output = self.sizes.output.as_ref().and_then(|p| p.result.as_ref());
        let source = self.sizes.source.as_ref().and_then(|p| p.result.as_ref());
        let rate = |bytes: u64, duration_us: Option<u64>| {
            let Some(us) = duration_us.filter(|&us| us > 0) else {
                return String::new();
            };
            let megabits = bytes as f64 * 8. / us as f64;
            if megabits >= 1. {
                format!("{megabits:.1} Mb/s · ")
            } else {
                format!("{:.0} kb/s · ", megabits * 1000.)
            }
        };
        let (out_bytes, out_hint) = match output {
            Some(Ok(out)) => {
                let hint = match out.basis {
                    SizeBasis::TargetBitrate => "Target rates",
                    SizeBasis::CopiedStreams => "Stream payload",
                    SizeBasis::WholeEncode => "Encoded the selected range",
                    SizeBasis::ThreeSamples => "Three 2-second samples",
                    SizeBasis::CalibratedSamples => "Samples plus a longer check",
                };
                (
                    format!("≈ {}", xx_core::format_size(out.bytes)),
                    format!("{}{hint}", rate(out.bytes, Some(out.duration_us))),
                )
            }
            Some(Err(err)) => ("Unavailable".into(), err.to_string()),
            None if self.sizes.output.is_some() => ("—".into(), "Estimating…".into()),
            None if self
                .sizes
                .source
                .as_ref()
                .is_some_and(|p| p.result.is_none()) =>
            {
                ("—".into(), "Waiting for source sizes…".into())
            }
            None => ("—".into(), "Enter valid output settings".into()),
        };
        let (src_bytes, src_hint) = match source {
            Some(Ok(source)) => (
                xx_core::format_size(source.bytes),
                format!(
                    "{}{}",
                    rate(source.bytes, source.duration_us),
                    if source.whole_file {
                        "Whole file"
                    } else {
                        "Video + audio packets"
                    }
                ),
            ),
            Some(Err(err)) => ("Unavailable".into(), err.to_string()),
            None if self.sizes.source.is_some() => ("—".into(), "Measuring source…".into()),
            None => ("—".into(), "Enter a valid range".into()),
        };
        let card = |label, size: String, hint: String| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .p(px(10.))
                .rounded(p.corner(4.))
                .border_1()
                .border_color(p.border)
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.text_muted)
                        .child(label),
                )
                .child(div().text_size(px(18.)).text_color(p.text).child(size))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.text_muted)
                        .child(hint),
                )
        };
        let copy = self
            .codecs
            .get(self.choice("Video codec", cx))
            .is_some_and(|(codec, _)| *codec == Codec::Copy);
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(card("Estimated size", out_bytes, out_hint))
                    .child(card("Source, same range", src_bytes, src_hint)),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(p.text_muted)
                    .child(if copy {
                        "The container and keyframe snapping can change the final size."
                    } else {
                        "Estimate only. The final size varies with the footage and container."
                    }),
            )
    }
}
