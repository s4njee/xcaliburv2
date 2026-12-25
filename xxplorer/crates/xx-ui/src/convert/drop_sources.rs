//! Route regular-file drops to the source strip or the video subtitle editor.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use gpui::{AppContext, Context, IntoElement, ParentElement, Styled, div, prelude::*};
use mkit::button::{Button, Size, Variant};
use xx_convert::{GainCarrier, GainSource, ImageHeader, Media, SidecarKind, Tools, VideoJob};
use xx_core::Entry;
use xx_desktop::mime::MimeDb;
use xx_ops::JobControl;

use super::{Convert, Kind};
use crate::{scale::px, theme::palette};

#[derive(Default)]
pub(super) struct SourceDrops {
    work: Option<Check>,
    queued: Vec<PathBuf>,
    replace: Option<Replacement>,
    notice: Option<(String, bool)>,
}

impl SourceDrops {
    pub(super) fn busy(&self) -> bool {
        self.work.is_some() || self.replace.is_some()
    }

    pub(super) fn visible(&self) -> bool {
        self.busy() || self.notice.is_some()
    }
}

struct Check(JobControl);

impl Drop for Check {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct Replacement {
    entry: Entry,
    probe: SourceProbe,
    subtitles: Vec<PathBuf>,
}

pub(super) struct SourceProbe {
    media: Media,
    header: Option<ImageHeader>,
    gain: GainSource,
}

impl SourceProbe {
    pub(super) fn initial(tools: &Tools, kind: Kind, path: &Path) -> Self {
        if kind == Kind::Video {
            let media =
                xx_convert::probe_video(tools, path, &JobControl::default()).unwrap_or_default();
            return Self::video(media);
        }
        let info = xx_meta::read(path, xx_meta::Format::Image);
        let orientation = info.image_orientation.unwrap_or(1);
        let header = info.dimensions.map(|(w, h)| ImageHeader {
            dimensions: if (5..=8).contains(&orientation) {
                (h, w)
            } else {
                (w, h)
            },
            orientation,
        });
        Self::image(tools, path, header)
    }

    fn image(tools: &Tools, path: &Path, header: Option<ImageHeader>) -> Self {
        let gain = xx_convert::probe_gain_source(tools, path);
        Self {
            media: Media {
                dimensions: header.map(|header| header.oriented(true)),
                hdr: (gain.carrier != GainCarrier::None).then_some("gain map"),
                ..Media::default()
            },
            header,
            gain,
        }
    }

    fn video(media: Media) -> Self {
        Self {
            media,
            header: None,
            gain: GainSource::default(),
        }
    }
}

#[derive(Default)]
struct Dropped {
    sources: Vec<(Entry, SourceProbe)>,
    subtitles: Vec<PathBuf>,
    ignored: usize,
    duplicate: usize,
}

fn identity(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn classify_drop(
    tools: &Tools,
    kind: Kind,
    current: &[PathBuf],
    paths: Vec<PathBuf>,
    mime: Option<&MimeDb>,
    control: &JobControl,
) -> Result<Dropped> {
    let mut result = Dropped::default();
    let mut seen = HashSet::new();
    for path in current {
        control.check()?;
        seen.insert(identity(path));
    }
    let mut candidates = Vec::new();
    for path in paths {
        control.check()?;
        let entry = path
            .is_absolute()
            .then(|| xx_core::fs::stat_entry(&path))
            .flatten()
            .filter(Entry::is_regular_file);
        let Some(mut entry) = entry else {
            result.ignored += 1;
            continue;
        };
        if !seen.insert(identity(&path)) {
            result.duplicate += 1;
            continue;
        }
        if kind == Kind::Video && SidecarKind::from_path(&path).is_some() {
            result.subtitles.push(path);
            continue;
        }
        if let Some(mime) = mime {
            mime.annotate(&mut entry);
        }
        if Kind::from_entry(&entry) != Some(kind) {
            result.ignored += 1;
            continue;
        }
        candidates.push(entry);
    }
    ensure!(
        kind != Kind::Video || candidates.len() <= 1,
        "Drop one video at a time to replace the source."
    );
    for entry in candidates {
        control.check()?;
        let probe = match kind {
            Kind::Images => xx_convert::probe_image(tools, &entry.path, control)
                .map(|header| SourceProbe::image(tools, &entry.path, Some(header))),
            Kind::Video => {
                xx_convert::probe_video(tools, &entry.path, control).map(SourceProbe::video)
            }
        };
        control.check()?;
        match probe {
            Ok(probe) => result.sources.push((entry, probe)),
            Err(error) if kind == Kind::Video => {
                return Err(error.context(format!("Cannot open {} as a video", entry.display_name)));
            }
            Err(_) => result.ignored += 1,
        }
    }
    Ok(result)
}

impl Convert {
    pub(super) fn publish_source_probes(&mut self, probes: impl IntoIterator<Item = SourceProbe>) {
        for probe in probes {
            self.media.push(probe.media);
            self.image_headers.push(probe.header);
            self.image_gains.push(probe.gain);
        }
        debug_assert_eq!(self.sources.len(), self.media.len());
    }

    pub(super) fn drop_sources(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.source_drops.queued.extend(paths);
        self.probe_next_drop(cx);
    }

    fn probe_next_drop(&mut self, cx: &mut Context<Self>) {
        if self.source_drops.busy() || self.source_drops.queued.is_empty() {
            return;
        }
        let Some(tools) = self.tools else {
            return;
        };
        let paths = std::mem::take(&mut self.source_drops.queued);
        let current = self
            .sources
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let kind = self.kind;
        let mime = cx
            .try_global::<crate::Desktop>()
            .map(|desktop| desktop.mime.clone());
        let control = JobControl::default();
        self.source_drops.work = Some(Check(control.clone()));
        self.source_drops.notice = None;
        let worker = control.clone();
        let task = cx.background_spawn(async move {
            classify_drop(tools, kind, &current, paths, mime.as_deref(), &worker)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if control.is_cancelled() {
                    return;
                }
                this.source_drops.work = None;
                this.apply_source_drop(result, cx);
                this.probe_next_drop(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_source_drop(&mut self, result: Result<Dropped>, cx: &mut Context<Self>) {
        let mut drop = match result {
            Ok(drop) => drop,
            Err(error) => {
                self.source_drops.notice = Some((format!("{error:#}"), true));
                return;
            }
        };
        if self.kind == Kind::Video {
            if let Some((entry, probe)) = drop.sources.pop() {
                self.source_drops.replace = Some(Replacement {
                    entry,
                    probe,
                    subtitles: drop.subtitles,
                });
                return;
            }
            if !drop.subtitles.is_empty() {
                self.drop_subtitles(drop.subtitles, cx);
                return;
            }
        }
        let added = drop.sources.len();
        if added != 0 {
            let (entries, probes): (Vec<_>, Vec<_>) = drop.sources.into_iter().unzip();
            self.sources.extend(entries);
            self.publish_source_probes(probes);
            self.invalidate_name_plan();
        }
        let message = match (added, drop.ignored, drop.duplicate) {
            (0, 0, 0) => return,
            (0, 0, _) => "Those files are already selected.".into(),
            (0, _, _) => match self.kind {
                Kind::Images => "No readable images in the drop.".into(),
                Kind::Video => "Drop a video or an SRT, ASS or WebVTT subtitle file.".into(),
            },
            (1, 0, _) => "Added 1 image to the batch.".into(),
            (n, 0, _) => format!("Added {n} images to the batch."),
            (n, ignored, _) => {
                format!("Images added: {n} · Unreadable or unsupported files skipped: {ignored}")
            }
        };
        self.source_drops.notice = Some((message, added == 0 && drop.ignored != 0));
    }

    fn replace_video_from_drop(&mut self, cx: &mut Context<Self>) {
        let Some(Replacement {
            entry,
            probe,
            subtitles,
        }) = self.source_drops.replace.take()
        else {
            return;
        };
        self.sources = vec![entry];
        self.current = 0;
        self.media.clear();
        self.image_headers.clear();
        self.image_gains.clear();
        self.publish_source_probes([probe]);
        self.invalidate_name_plan();
        self.range_editor = Default::default();
        self.configure_video_range(&VideoJob::default(), cx);
        self.rebind_source_audio(cx);
        self.rebind_source_filters(cx);
        self.subtitle_editor = Default::default();
        self.configure_video_subtitles(&VideoJob::default(), cx);
        self.drop_subtitles(subtitles, cx);
        self.probe_next_drop(cx);
        cx.notify();
    }

    pub(super) fn render_source_drop(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        div().when(self.source_drops.work.is_some(), |d| {
            d.child(div().text_size(px(12.)).text_color(p.text_muted).child("Checking dropped files…"))
        }).when_some(self.source_drops.notice.as_ref(), |d, (notice, warning)| {
            d.child(div().text_size(px(12.)).text_color(if *warning { p.warning } else { p.text_muted }).child(notice.clone()))
        }).when_some(self.source_drops.replace.as_ref(), |d, replacement| {
            d.child(div().rounded(p.corner(5.)).border_1().border_color(p.border).bg(p.surface).p(px(8.)).flex().flex_wrap().items_center().gap(px(8.))
                .child(div().flex_1().min_w(px(220.)).flex().flex_col().gap(px(4.))
                    .child(div().truncate().child(format!("Replace the current video with {}?", replacement.entry.display_name)))
                    .child(div().text_size(px(12.)).text_color(p.text_muted).child("This resets the range, audio tracks and subtitles. Encoding and destination settings stay.")))
                .child(Button::new("Keep current").id(85113).size(Size::Small).variant(Variant::Ghost)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.source_drops.replace = None;
                        this.probe_next_drop(cx);
                        cx.notify();
                    })))
                .child(Button::new("Replace video").id(85114).size(Size::Small)
                    .on_click(cx.listener(|this, _, _, cx| this.replace_video_from_drop(cx)))))
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn same_source_aliases_and_non_files_do_not_join_a_batch() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source.png");
        let alias = temp.path().join("alias.png");
        let unrelated = temp.path().join("unrelated.txt");
        let folder = temp.path().join("folder.png");
        fs::write(&source, b"original").unwrap();
        fs::write(&unrelated, b"other kind").unwrap();
        fs::create_dir(&folder).unwrap();
        symlink(&source, &alias).unwrap();
        let result = classify_drop(
            &Tools::default(),
            Kind::Images,
            std::slice::from_ref(&source),
            vec![
                source.clone(),
                alias,
                unrelated,
                folder,
                "relative.png".into(),
            ],
            None,
            &JobControl::default(),
        )
        .unwrap();
        assert_eq!(result.duplicate, 2);
        assert_eq!(result.ignored, 3);
        assert!(result.sources.is_empty());
        assert_eq!(fs::read(source).unwrap(), b"original");
    }

    #[test]
    fn video_drops_distinguish_subtitles_and_refuse_ambiguous_replacements() {
        let temp = tempfile::tempdir().unwrap();
        let subtitles = temp.path().join("sidecar.srt");
        let first = temp.path().join("first.mp4");
        let second = temp.path().join("second.mkv");
        for path in [&subtitles, &first, &second] {
            fs::write(path, b"fixture").unwrap();
        }
        let video = |paths| {
            classify_drop(
                &Tools::default(),
                Kind::Video,
                &[],
                paths,
                None,
                &JobControl::default(),
            )
        };
        assert_eq!(
            video(vec![subtitles.clone()]).unwrap().subtitles,
            std::slice::from_ref(&subtitles)
        );
        let ambiguous = video(vec![first, second, subtitles]).err().unwrap();
        assert!(ambiguous.to_string().contains("one video at a time"));
    }
}
