//! Metadata tab controls for the video board. Keep location separate so it is opt-in.
use gpui::{App, Context, IntoElement, ParentElement, Styled, div, prelude::*};
use xx_convert::{ChapterMode, Job, VideoJob, VideoMetadata};

use super::{Convert, number};
use crate::{scale::px, theme::palette};

impl Convert {
    pub(super) fn configure_video_metadata(&mut self, job: &VideoJob, cx: &mut Context<Self>) {
        let metadata = job.metadata_options();
        let (mode, minutes) = match metadata.chapters {
            ChapterMode::None => (0, 5),
            ChapterMode::Source => (1, 5),
            ChapterMode::EveryMinutes(n) => (2, n),
        };
        self.pick(
            "Chapter markers",
            ["None", "Keep source markers", "Add at intervals"],
            mode,
            cx,
        );
        self.text("Minutes between markers", &minutes.to_string(), cx);
        self.toggle("Keep date taken", metadata.keep_date, cx);
        self.toggle("Keep camera details", metadata.keep_camera, cx);
        self.toggle("Keep location", metadata.keep_location, cx);
        self.text(
            "Title tag",
            metadata.title.as_deref().unwrap_or_default(),
            cx,
        );
    }

    pub(super) fn attach_video_metadata(&self, job: &mut VideoJob, cx: &App) -> anyhow::Result<()> {
        use anyhow::Context as _;
        let chapters = match self.choice("Chapter markers", cx) {
            1 => ChapterMode::Source,
            2 => ChapterMode::EveryMinutes(
                number(
                    self.string("Minutes between markers", cx),
                    1,
                    1440,
                    "Chapter interval",
                )?
                .context("Enter the number of minutes between chapters")? as u16,
            ),
            _ => ChapterMode::None,
        };
        let title = self.string("Title tag", cx).trim();
        let metadata = VideoMetadata {
            keep_date: self.checked("Keep date taken"),
            keep_camera: self.checked("Keep camera details"),
            keep_location: self.checked("Keep location"),
            chapters,
            title: (!title.is_empty()).then(|| title.to_string()),
        };
        let duration = job
            .end_ms
            .or_else(|| self.media.first()?.duration_ms)
            .map(|end| end.saturating_sub(job.start_ms));
        metadata.validate(duration)?;
        if let Some(Job::Video(preset)) = self.base.as_ref()
            && preset.metadata_options() == metadata
        {
            job.metadata = preset.metadata.clone();
            job.keep_metadata = preset.keep_metadata;
        } else {
            job.metadata = Some(metadata);
        }
        Ok(())
    }

    pub(super) fn render_video_metadata(&self, cx: &App) -> impl IntoElement {
        let p = palette(cx);
        let chapter_count = self.media.first().map_or(0, |source| source.chapters.len());
        div().flex().flex_col().gap(px(10.)).max_w(px(560.))
            .child(self.pick_row("Chapter markers", cx))
            .when(self.choice("Chapter markers", cx) == 1, |d| {
                d.child(div().text_color(p.text_muted).child(if chapter_count == 0 {
                    "The source has no chapter markers.".into()
                } else { format!("{chapter_count} source markers. Only markers in the selected range are kept.") }))
            })
            .when(self.choice("Chapter markers", cx) == 2, |d| {
                d.child(self.text_row("Minutes between markers", cx))
            })
            .child(
                div().flex().items_center().flex_wrap().gap(px(14.))
                    .child(self.check("Keep date taken"))
                    .child(self.check("Keep camera details"))
                    .child(self.check("Keep location")),
            )
            .child(self.check("Keep the original modification time"))
            .child(self.text_row("Title tag", cx))
    }
}
