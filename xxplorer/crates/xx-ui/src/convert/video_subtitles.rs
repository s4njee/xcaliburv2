//! Embedded and imported tracks in the video Convert sheet.
use std::path::PathBuf;

use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, PathPromptOptions, Role, Styled,
    Subscription, div, prelude::*,
};
use mkit::button::{Button, Size, Variant};
use mkit::checkbox::{ChangeRequested, Checkbox};
use xx_convert::{
    Codec, Container, MAX_SUBTITLE_TRACKS, SidecarKind, SubtitleSource, SubtitleStream,
    SubtitleTrack, VideoJob,
};

use super::Convert;
use crate::{scale::px, theme::palette};

#[derive(Default)]
pub(super) struct SubtitleEditor {
    init: bool,
    next_id: usize,
    rows: Vec<Row>,
    issue: Option<String>,
}

#[derive(Clone, Copy)]
enum Flag {
    Keep,
    Burn,
    Default,
}

struct Row {
    id: usize,
    info: SubtitleStream,
    track: SubtitleTrack,
    keep: Entity<Checkbox>,
    burn: Entity<Checkbox>,
    default: Entity<Checkbox>,
    _subscriptions: [Subscription; 3],
}

impl Row {
    fn flag(&mut self, flag: Flag, checked: bool, cx: &mut Context<Convert>) {
        let (value, control) = match flag {
            Flag::Keep => (&mut self.track.keep, &self.keep),
            Flag::Burn => (&mut self.track.burn, &self.burn),
            Flag::Default => (&mut self.track.default, &self.default),
        };
        if *value != checked {
            *value = checked;
            control.update(cx, |c, cx| c.set_checked(checked, cx));
        }
    }

    fn sidecar(&self) -> bool {
        matches!(self.track.source, SubtitleSource::Sidecar(_))
    }
}

impl Convert {
    pub(super) fn configure_video_subtitles(&mut self, job: &VideoJob, cx: &mut Context<Self>) {
        // Source selections stay put when changing encoding presets in this dialog.
        if self.subtitle_editor.init {
            return;
        }
        self.subtitle_editor.init = true;
        let streams = self
            .media
            .first()
            .map(|source| source.subtitles.clone())
            .unwrap_or_default();
        for (index, info) in streams.into_iter().enumerate() {
            let source = SubtitleSource::Embedded(index);
            let track = job
                .subtitles
                .iter()
                .find(|t| t.source == source)
                .cloned()
                .unwrap_or(SubtitleTrack {
                    source,
                    keep: false,
                    burn: false,
                    default: false,
                });
            self.add_subtitle_row(track, info, cx);
        }
    }

    fn add_subtitle_row(
        &mut self,
        track: SubtitleTrack,
        info: SubtitleStream,
        cx: &mut Context<Self>,
    ) {
        let id = self.subtitle_editor.next_id;
        self.subtitle_editor.next_id += 1;
        let mut checkbox = |label, flag, value| {
            let entity = cx.new(|_| Checkbox::controlled(label, value));
            let sub = cx.subscribe(&entity, move |this, _, event: &ChangeRequested, cx| {
                this.change_subtitle(id, flag, event.0, cx);
            });
            (entity, sub)
        };
        let (keep, keep_sub) = checkbox("Keep", Flag::Keep, track.keep);
        let (burn, burn_sub) = checkbox("Burn in", Flag::Burn, track.burn);
        let (default, default_sub) = checkbox("Default", Flag::Default, track.default);
        self.subtitle_editor.rows.push(Row {
            id,
            info,
            track,
            keep,
            burn,
            default,
            _subscriptions: [keep_sub, burn_sub, default_sub],
        });
    }

    fn change_subtitle(&mut self, id: usize, flag: Flag, checked: bool, cx: &mut Context<Self>) {
        let default_already = self.subtitle_editor.rows.iter().any(|r| r.track.default);
        for row in &mut self.subtitle_editor.rows {
            if row.id == id {
                row.flag(flag, checked, cx);
                match (flag, checked) {
                    (Flag::Keep, false) => row.flag(Flag::Default, false, cx),
                    (Flag::Keep, true) if row.info.default && !default_already => {
                        row.flag(Flag::Default, true, cx)
                    }
                    (Flag::Default, true) => row.flag(Flag::Keep, true, cx),
                    _ => (),
                }
            } else if checked && matches!(flag, Flag::Burn | Flag::Default) {
                row.flag(flag, false, cx);
            }
        }
        cx.notify();
    }

    fn import_subtitles(&mut self, cx: &mut Context<Self>) {
        let source = self.sources[0].path.clone();
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import subtitle files".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = pick.await {
                let _ = this.update(cx, |this, cx| {
                    if this.sources[0].path == source {
                        this.drop_subtitles(paths, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn drop_subtitles(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.kind != super::Kind::Video || paths.is_empty() {
            return;
        }
        let Some(tools) = self.tools else { return };
        let container = Container::ALL[self.choice("Container", cx)];
        let mut invalid = 0;
        let mut overflow = false;
        for path in paths {
            let Some(kind) = SidecarKind::from_path(&path).filter(|_| path.is_absolute()) else {
                invalid += 1;
                continue;
            };
            let source = SubtitleSource::Sidecar(path);
            if self
                .subtitle_editor
                .rows
                .iter()
                .any(|r| r.track.source == source)
            {
                continue;
            }
            if self
                .subtitle_editor
                .rows
                .iter()
                .filter(|r| r.sidecar())
                .count()
                >= MAX_SUBTITLE_TRACKS
            {
                overflow = true;
                break;
            }
            let info = kind.stream();
            let track = SubtitleTrack {
                source,
                keep: info.can_keep(tools, container, true),
                burn: false,
                default: false,
            };
            self.add_subtitle_row(track, info, cx);
        }
        self.subtitle_editor.issue = if overflow {
            Some(format!(
                "Import at most {MAX_SUBTITLE_TRACKS} subtitle files."
            ))
        } else if invalid > 0 {
            Some("Only .srt, .ass and .vtt files can be imported here.".into())
        } else {
            None
        };
        self.tabs
            .update(cx, |tabs, cx| tabs.set_value(Some("Subtitles".into()), cx));
        cx.notify();
    }

    pub(super) fn attach_video_subtitles(&self, job: &mut VideoJob) -> anyhow::Result<()> {
        job.subtitles = self
            .subtitle_editor
            .rows
            .iter()
            .filter(|r| r.track.keep || r.track.burn)
            .map(|r| r.track.clone())
            .collect();
        xx_convert::validate_subtitles(
            job,
            self.tools.expect("installed tools have been probed"),
            self.media.first().map_or(&[], |m| &m.subtitles),
        )
    }

    pub(super) fn render_video_subtitles(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let tools = self.tools.expect("tab is only shown after probing");
        let container = Container::ALL[self.choice("Container", cx)];
        let codec = self
            .codecs
            .get(self.choice("Video codec", cx))
            .map_or(Codec::Copy, |(c, _)| *c);
        let trimmed = self
            .read_video_range(cx)
            .is_ok_and(|range| range.start_us != 0 || range.end_us.is_some());
        let import = || {
            Button::new("Import subtitles…")
                .id(85240)
                .size(Size::Small)
                .variant(Variant::Outline)
                .on_click(cx.listener(|this, _, _, cx| this.import_subtitles(cx)))
        };
        let panel = div().flex().flex_col().gap(px(10.));
        let panel = if self.subtitle_editor.rows.is_empty() {
            panel.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .p(px(24.))
                    .rounded(p.corner(5.))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.surface)
                    .child("This video has no subtitle tracks")
                    .child(div().text_color(p.text_muted).child(
                        "Import a sidecar file or drop .srt, .ass or .vtt onto this dialog.",
                    ))
                    .child(import()),
            )
        } else {
            panel.child(div().flex().flex_col().rounded(p.corner(4.)).border_1().border_color(p.border).bg(p.surface)
                .children(self.subtitle_editor.rows.iter().map(|r| {
                    let supported = r.info.can_keep(tools, container, trimmed || r.sidecar() || r.track.burn);
                    let burn = r.info.can_burn(tools, codec);
                    let (name, origin) = match &r.track.source {
                        SubtitleSource::Embedded(n) => (r.info.title.clone().unwrap_or_else(|| format!("Subtitle {}", n + 1)), "Embedded"),
                        SubtitleSource::Sidecar(path) => (path.file_name().unwrap_or_default().to_string_lossy().into_owned(), "Imported"),
                    };
                    let mut detail = vec![origin.to_owned(), r.info.label().into()];
                    if let Some(language) = &r.info.language { detail.push(language.to_uppercase()); }
                    if r.info.forced { detail.push("Forced".into()); }
                    if !supported { detail.push(format!("Cannot keep in {} with these settings", container.label())); }
                    if !burn { detail.push(if codec == Codec::Copy { "Passthru cannot burn subtitles" } else { "Burn-in needs a text track and libass" }.into()); }
                    let disabled = |label| div().text_color(p.text_muted).child(label);
                    let id = r.id;
                    div().id(("convert-subtitle-row", id)).role(Role::Group).aria_label(name.clone()).flex().flex_wrap().items_center().gap(px(9.)).p(px(8.)).border_b_1().border_color(p.border)
                        .child(div().min_w(px(165.)).flex_1().flex().flex_col().gap(px(3.))
                            .child(div().truncate().child(name))
                            .child(div().text_size(px(11.)).text_color(p.text_muted).child(detail.join(" · "))))
                        .child(div().w(px(68.)).when(supported || r.track.keep, |d| d.child(r.keep.clone())).when(!supported && !r.track.keep, |d| d.child(disabled("Keep"))))
                        .child(div().w(px(78.)).when(burn || r.track.burn, |d| d.child(r.burn.clone())).when(!burn && !r.track.burn, |d| d.child(disabled("Burn in"))))
                        .child(div().w(px(82.)).when(r.track.keep, |d| d.child(r.default.clone())).when(!r.track.keep, |d| d.child(disabled("Default"))))
                        .child(div().w(px(76.)).when(r.sidecar(), |d| d.child(Button::new("Remove").id(85300 + id).variant(Variant::Ghost).size(Size::Small)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.subtitle_editor.rows.retain(|row| row.id != id);
                                cx.notify();
                            })))))
                }))).child(div().flex().items_center().gap(px(10.)).child(import())
                    .child(div().text_size(px(11.)).text_color(p.text_muted).child("Keep adds a selectable track. Burn in makes one track part of the picture.")))
        };
        panel.when_some(self.subtitle_editor.issue.as_deref(), |d, issue| {
            d.child(div().text_color(p.warning).child(issue.to_owned()))
        })
    }
}
