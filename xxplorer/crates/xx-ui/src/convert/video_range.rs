//! Time, frame, and chapter editors share a single input-relative range.
use anyhow::{Context as _, ensure};
use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Styled, Subscription, div,
    prelude::*,
};
use mkit::button::{Button, Size, Variant};
use mkit::segmented_control::{Item, SegmentedControl, ValueChanged};
use xx_convert::{FrameIndex, VideoJob, VideoRange};
use xx_ops::JobControl;

use super::{Choice, Convert, parse_time, time};
use crate::{scale::px, theme::palette};

const START_FRAME: &str = "Start frame";
const END_FRAME: &str = "End frame";
const FIRST_CHAPTER: &str = "First chapter";
const LAST_CHAPTER: &str = "Last chapter";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Mode {
    #[default]
    Time,
    Frames,
    Chapters,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Time => "Time",
            Self::Frames => "Frames",
            Self::Chapters => "Chapters",
        }
    }
}

#[derive(Default)]
pub(super) struct RangeEditor {
    pub mode: Mode,
    picker: Option<Entity<SegmentedControl>>,
    _picker_subscription: Option<Subscription>,
    index: Option<anyhow::Result<FrameIndex>>,
    request: Option<JobControl>,
    pub pending: VideoRange,
    time_precision: Option<VideoRange>,
    pub strip: super::video_filmstrip::Filmstrip,
}

impl Drop for RangeEditor {
    fn drop(&mut self) {
        if let Some(request) = self.request.take() {
            request.cancel();
        }
    }
}

impl Convert {
    pub(super) fn configure_video_range(&mut self, job: &VideoJob, cx: &mut Context<Self>) {
        let mut editor = std::mem::take(&mut self.range_editor);
        let range = job.range().unwrap_or_default();
        editor.mode = Mode::Time;
        editor.pending = range;
        editor.time_precision = Some(range);
        let chapters = self
            .media
            .first()
            .map_or(&[][..], |source| source.chapters.as_slice());
        let chapter_choices: Vec<_> = chapters
            .iter()
            .enumerate()
            .map(|(i, c)| {
                Choice::enabled(format!(
                    "{} · {}",
                    c.title
                        .clone()
                        .unwrap_or_else(|| format!("Chapter {}", i + 1)),
                    time(c.start_ms)
                ))
            })
            .collect();
        editor.picker = Some(cx.new(|_| {
            SegmentedControl::controlled(
                "Range by",
                vec![
                    Item::new("Time", "Time"),
                    Item::new("Frames", "Frames").tooltip(
                        "Use the actual presentation timestamps, including variable frame rate",
                    ),
                    Item::new("Chapters", "Chapters")
                        .disabled(chapter_choices.is_empty())
                        .tooltip(if chapter_choices.is_empty() {
                            "This video has no chapters"
                        } else {
                            "Use a consecutive range of source chapters"
                        }),
                ],
                Some("Time".into()),
            )
        }));
        if let Some(picker) = &editor.picker {
            editor._picker_subscription =
                Some(cx.subscribe(picker, |this, _, event: &ValueChanged, cx| {
                    let next = match event.0.as_deref() {
                        Some("Frames") => Mode::Frames,
                        Some("Chapters") => Mode::Chapters,
                        _ => Mode::Time,
                    };
                    this.select_range_mode(next, cx);
                }));
        }
        self.choose(FIRST_CHAPTER, chapter_choices.clone(), 0, cx);
        let last = chapter_choices.len().saturating_sub(1);
        self.choose(LAST_CHAPTER, chapter_choices, last, cx);
        let (start, end) = range.millis();
        self.text("Start", &time(start), cx);
        self.text("End", &end.map(time).unwrap_or_default(), cx);
        self.text(START_FRAME, "1", cx);
        self.text(END_FRAME, "", cx);
        self.range_editor = editor;
        self.configure_filmstrip(cx);
    }

    pub(super) fn total_video_us(&self) -> Option<u64> {
        self.media.first()?.duration_ms?.checked_mul(1000)
    }

    fn select_range_mode(&mut self, next: Mode, cx: &mut Context<Self>) {
        let range = self
            .read_video_range(cx)
            .unwrap_or(self.range_editor.pending);
        self.set_range_mode(next, cx);
        self.range_editor.pending = range;
        match next {
            Mode::Time => self.write_time_fields(range, cx),
            Mode::Chapters => {
                if let Some(source) = self.media.first() {
                    let (start, end) = range.millis();
                    let chapters = &source.chapters;
                    if !chapters.is_empty() {
                        let first = chapters
                            .iter()
                            .position(|ch| ch.end_ms > start)
                            .unwrap_or(chapters.len() - 1);
                        let last = end
                            .map_or(chapters.len() - 1, |end| {
                                chapters
                                    .partition_point(|ch| ch.start_ms < end)
                                    .saturating_sub(1)
                            })
                            .max(first);
                        self.fields.picks[FIRST_CHAPTER]
                            .update(cx, |pick, cx| pick.set_value(Some(first.to_string()), cx));
                        self.fields.picks[LAST_CHAPTER]
                            .update(cx, |pick, cx| pick.set_value(Some(last.to_string()), cx));
                    }
                }
            }
            Mode::Frames => {
                if self.range_editor.index.is_none() {
                    self.load_frame_index(cx);
                } else {
                    self.write_frame_fields(range, cx);
                }
            }
        }
        cx.notify();
    }

    fn set_range_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.range_editor.mode = mode;
        if let Some(picker) = &self.range_editor.picker {
            picker.update(cx, |picker, cx| {
                picker.set_value(Some(mode.label().into()), cx)
            });
        }
    }

    pub(super) fn load_frame_index(&mut self, cx: &mut Context<Self>) {
        if self.range_editor.request.is_some() {
            return;
        }
        let Some((tools, media)) = self.tools.zip(self.media.first().cloned()) else {
            return;
        };
        let control = JobControl::default();
        let path = self.sources[0].path.clone();
        self.range_editor.request = Some(control.clone());
        let worker = control.clone();
        let task = cx.background_spawn(async move {
            xx_convert::index_video_frames(tools, &path, &media, &worker)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if control.is_cancelled() {
                    return;
                }
                this.range_editor.request = None;
                this.range_editor.index = Some(result);
                if this.range_editor.mode == Mode::Frames {
                    this.write_frame_fields(this.range_editor.pending, cx);
                }
                this.finish_pending_step(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn frame_index(&self) -> anyhow::Result<&FrameIndex> {
        self.range_editor
            .index
            .as_ref()
            .context("Reading the source frame timestamps…")?
            .as_ref()
            .map_err(|err| anyhow::anyhow!("{err:#}"))
    }

    pub(super) fn frame_index_finished(&self) -> bool {
        self.range_editor.index.is_some()
    }

    fn field_frame(&self, name: &'static str, cx: &App) -> anyhow::Result<Option<usize>> {
        let s = self.string(name, cx).trim();
        if s.is_empty() {
            return Ok(None);
        }
        ensure!(
            s.bytes().all(|b| b.is_ascii_digit()),
            "Enter {name} as a frame number"
        );
        Ok(Some(s.parse::<usize>().with_context(|| {
            format!("Enter {name} as a valid frame number")
        })?))
    }

    pub(super) fn read_video_range(&self, cx: &App) -> anyhow::Result<VideoRange> {
        let range = match self.range_editor.mode {
            Mode::Time => {
                let start = parse_time(self.string("Start", cx))
                    .context("Enter Start as hh:mm:ss.mmm")?
                    .unwrap_or(0);
                let end =
                    parse_time(self.string("End", cx)).context("Enter End as hh:mm:ss.mmm")?;
                if let Some(exact) = self
                    .range_editor
                    .time_precision
                    .filter(|p| p.millis() == (start, end))
                {
                    exact
                } else {
                    VideoRange::from_ms(start, end)?
                }
            }
            Mode::Frames => {
                let frames = self.frame_index()?;
                frames.range(
                    self.field_frame(START_FRAME, cx)?.unwrap_or(1),
                    self.field_frame(END_FRAME, cx)?.unwrap_or(frames.count()),
                )?
            }
            Mode::Chapters => {
                let source = self.media.first().context("The source is unavailable")?;
                let start = self.choice(FIRST_CHAPTER, cx);
                let end = self.choice(LAST_CHAPTER, cx);
                ensure!(start <= end, "Last chapter must not precede First chapter");
                let from = source
                    .chapters
                    .get(start)
                    .context("This video has no chapters")?;
                let to = source.chapters.get(end).context("Select an end chapter")?;
                VideoRange::from_ms(
                    from.start_ms,
                    Some(to.end_ms.min(source.duration_ms.unwrap_or(u64::MAX))),
                )?
            }
        };
        if let Some(length) = self.total_video_us() {
            // Media duration is reported to the millisecond. Actual frame timestamps can
            // have sub-ms precision, so allow the half-ms reporting tolerance for them.
            let rounding = if self.range_editor.mode == Mode::Frames {
                500
            } else {
                0
            };
            ensure!(
                range.start_us < length.saturating_add(rounding)
                    && range
                        .end_us
                        .is_none_or(|end| end <= length.saturating_add(rounding)),
                "Range is past the end of the source"
            );
        }
        Ok(range)
    }

    fn write_time_fields(&mut self, range: VideoRange, cx: &mut Context<Self>) {
        self.range_editor.time_precision = Some(range);
        let (start, end) = range.millis();
        self.fields.texts["Start"].update(cx, |field, cx| field.set_value(time(start), cx));
        self.fields.texts["End"].update(cx, |field, cx| {
            field.set_value(end.map(time).unwrap_or_default(), cx)
        });
    }

    fn write_frame_fields(&mut self, range: VideoRange, cx: &mut Context<Self>) {
        if let Ok(index) = self.frame_index() {
            let first = index.nearest(range.start_us);
            let last = range
                .end_us
                .map(|us| index.nearest(us).saturating_sub(1).max(first));
            self.fields.texts[START_FRAME]
                .update(cx, |field, cx| field.set_value(first.to_string(), cx));
            self.fields.texts[END_FRAME].update(cx, |field, cx| {
                field.set_value(last.map(|n| n.to_string()).unwrap_or_default(), cx)
            });
        }
    }

    pub(super) fn write_range_from_strip(&mut self, range: VideoRange, cx: &mut Context<Self>) {
        self.range_editor.pending = range;
        if self.range_editor.mode == Mode::Frames && self.frame_index().is_ok() {
            self.write_frame_fields(range, cx);
        } else {
            if self.range_editor.mode != Mode::Time {
                self.set_range_mode(Mode::Time, cx);
            }
            self.write_time_fields(range, cx);
        }
        cx.notify();
    }

    pub(super) fn render_video_range(&self, copy: bool, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let range = self.read_video_range(cx);
        let duration = range.as_ref().ok().and_then(|r| {
            r.end_us
                .or_else(|| self.total_video_us())
                .and_then(|end| end.checked_sub(r.start_us))
        });
        let compact_label = |text| {
            div()
                .text_size(px(11.))
                .text_color(p.text_muted)
                .child(text)
        };
        let chapter = |key| {
            div()
                .w(px(160.))
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(compact_label(key))
                .child(self.fields.picks[key].clone())
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .border_t_1()
            .border_color(p.border)
            .pt(px(8.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap(px(5.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(compact_label("Range by"))
                            .children(self.range_editor.picker.clone()),
                    )
                    .when(self.range_editor.mode == Mode::Time, |d| {
                        d.child(div().w(px(114.)).child(self.labeled_text("Start", cx)))
                            .child(div().w(px(114.)).child(self.labeled_text("End", cx)))
                    })
                    .when(
                        self.range_editor.mode == Mode::Frames && self.frame_index().is_ok(),
                        |d| {
                            d.child(div().w(px(91.)).child(self.labeled_text(START_FRAME, cx)))
                                .child(div().w(px(91.)).child(self.labeled_text(END_FRAME, cx)))
                        },
                    )
                    .when(self.range_editor.mode == Mode::Chapters, |d| {
                        d.child(chapter(FIRST_CHAPTER)).child(chapter(LAST_CHAPTER))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(compact_label("Duration"))
                            .child(
                                div()
                                    .h(px(34.))
                                    .flex()
                                    .items_center()
                                    .font_family(crate::theme::mono())
                                    .child(
                                        duration.map_or("Until end".into(), |us| {
                                            time(us.div_ceil(1000))
                                        }),
                                    ),
                            ),
                    )
                    .child(div().flex_1())
                    .when(self.total_video_us().is_some(), |d| {
                        d.child(
                            Button::new("Start at playhead  I")
                                .id(85401)
                                .size(Size::Small)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.use_playhead(true, cx)),
                                ),
                        )
                        .child(
                            Button::new("End at playhead  O")
                                .id(85402)
                                .size(Size::Small)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.use_playhead(false, cx)),
                                ),
                        )
                    })
                    .child(
                        Button::new("Whole video")
                            .id(85103)
                            .size(Size::Small)
                            .variant(Variant::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_range_mode(Mode::Time, cx);
                                this.write_range_from_strip(VideoRange::default(), cx);
                            })),
                    ),
            )
            .when_some(range.err(), |d, error| {
                d.child(
                    div()
                        .text_color(p.warning)
                        .text_size(px(11.))
                        .child(error.to_string()),
                )
            })
            .when(copy, |d| {
                d.child(
                    div()
                        .text_color(p.warning)
                        .text_size(px(11.))
                        .child("Passthru cuts may snap to keyframes."),
                )
            })
            .when_some(self.total_video_us().filter(|&n| n > 0), |d, duration| {
                d.child(self.render_filmstrip(duration, cx))
            })
    }
}
