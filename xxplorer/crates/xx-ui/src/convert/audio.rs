//! Audio rows in the Convert Video board. Every row maps to an output stream.
use std::collections::HashSet;

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Role, Styled, Subscription, div,
    prelude::*,
};
use mkit::button::{Button, Size, Variant};
use mkit::select::{OptionItem, Select, ValueChanged};
use xx_convert::{
    AudioCodec, AudioPassthrough, AudioStream, AudioTemplate, AudioTrack, Container, CopyAudio,
    Mixdown, PresetAudio, SAMPLE_RATES, Tools, VideoJob, supports_audio_copy,
};

use super::{Convert, index_of};
use crate::{scale::px, theme::palette};

const COLUMNS: [f32; 8] = [156., 167., 101., 117., 104., 86., 84., 42.];
const HEADINGS: [&str; 8] = [
    "Source track",
    "Codec",
    "Bitrate",
    "Mixdown",
    "Sample rate",
    "Gain",
    "DRC",
    "Remove",
];

#[derive(Default)]
pub(super) struct AudioEditor {
    rows: Vec<Row>,
    next_id: usize,
    original: Vec<AudioTrack>,
    explicit: bool,
    legacy_codec: AudioCodec,
    legacy_bitrate: Option<u16>,
    recipe: PresetAudio,
    template: Option<AudioTemplate>,
    fallback: Option<Picker>,
    _container_subscription: Option<Subscription>,
}

struct Picker {
    control: Entity<Select>,
    _observe: Subscription,
}

impl Picker {
    fn new(
        label: String,
        choices: Vec<OptionItem>,
        selected: impl ToString,
        cx: &mut Context<Convert>,
    ) -> Self {
        let control = cx.new(|_| Select::new(label, choices, Some(selected.to_string())));
        let observe = cx.observe(&control, |_, _, cx| cx.notify());
        Self {
            control,
            _observe: observe,
        }
    }

    fn read<T: std::str::FromStr>(&self, cx: &App) -> Option<T> {
        self.control.read(cx).value()?.parse().ok()
    }

    fn draw(&self) -> Entity<Select> {
        self.control.clone()
    }
}

struct Row {
    id: usize,
    source: Picker,
    codec: Picker,
    bitrate: Picker,
    mixdown: Picker,
    rate: Picker,
    gain: Picker,
    drc: Picker,
    _remap: Subscription,
}

impl Row {
    fn job(&self, cx: &App) -> AudioTrack {
        let codec = enum_value(&self.codec, AudioCodec::ALL, cx);
        let mut track = AudioTrack {
            source: self.source.read(cx).unwrap_or_default(),
            codec,
            ..AudioTrack::default()
        };
        if codec != AudioCodec::Passthrough {
            track.bitrate = codec.has_bitrate().then(|| self.bitrate.read(cx)).flatten();
            track.mixdown = enum_value(&self.mixdown, Mixdown::ALL, cx);
            track.sample_rate = self.rate.read(cx);
            track.gain_db = self.gain.read(cx).unwrap_or_default();
            track.drc = self.drc.read(cx).unwrap_or_default();
        }
        track
    }
}

fn enum_value<T: Copy, const N: usize>(picker: &Picker, values: [T; N], cx: &App) -> T {
    values
        .get(picker.read::<usize>(cx).unwrap_or_default())
        .copied()
        .unwrap_or(values[0])
}

fn entries<T: ToString>(
    values: impl IntoIterator<Item = T>,
    label: impl Fn(T) -> String,
) -> Vec<OptionItem> {
    values
        .into_iter()
        .map(|v| OptionItem::new(v.to_string(), label(v)))
        .collect()
}

fn optional<T: Copy + Ord + ToString>(
    mut values: Vec<T>,
    selected: Option<T>,
    label: impl Fn(T) -> String,
) -> Vec<OptionItem> {
    values.extend(selected);
    values.sort_unstable();
    values.dedup();
    let mut items = vec![OptionItem::new("auto", "Auto")];
    items.extend(entries(values, label));
    items
}

fn codecs(
    tools: &Tools,
    container: Container,
    source: Option<&AudioStream>,
    fallback: bool,
    selected: AudioCodec,
) -> Vec<OptionItem> {
    AudioCodec::ALL
        .into_iter()
        .enumerate()
        .filter_map(|(i, codec)| {
            if fallback && codec.encoder(container).is_none() && codec != selected {
                return None;
            }
            let available = tools.audio_available(codec, container);
            if codec == AudioCodec::HeAac && !available && codec != selected {
                return None;
            }
            let reason = match codec {
                AudioCodec::Passthrough if fallback => Some("select an encoder"),
                AudioCodec::AutoPassthrough if fallback => Some("select an encoder"),
                AudioCodec::Passthrough
                    if !source
                        .and_then(|s| s.codec.as_deref())
                        .is_some_and(|c| supports_audio_copy(container, c)) =>
                {
                    Some("source is incompatible")
                }
                AudioCodec::Passthrough | AudioCodec::AutoPassthrough => None,
                _ if !codec.accepts(container) => Some("container is incompatible"),
                _ if !available => Some("encoder unavailable"),
                _ => None,
            };
            let label = reason.map_or_else(
                || codec.label().to_owned(),
                |reason| format!("{} — {reason}", codec.label()),
            );
            Some(OptionItem::new(i.to_string(), label).disabled(reason.is_some()))
        })
        .collect()
}

fn source_label(index: usize, source: &AudioStream) -> String {
    let mut items = vec![(index + 1).to_string()];
    if let Some(language) = source
        .language
        .as_deref()
        .filter(|s| !s.is_empty() && *s != "und")
    {
        items.push(language.to_ascii_uppercase());
    }
    if let Some(codec) = source.codec.as_deref() {
        items.push(codec.to_ascii_uppercase());
    }
    if let Some(n) = source.channels {
        items.push(match n {
            1 => "Mono".into(),
            2 => "Stereo".into(),
            6 => "5.1".into(),
            _ => format!("{n} ch"),
        });
    }
    items.join(" · ")
}

impl Convert {
    fn source_audio(&self) -> &[AudioStream] {
        self.media
            .first()
            .map(|m| m.audio.as_slice())
            .unwrap_or_default()
    }

    fn audio_container(&self, cx: &App) -> Container {
        Container::ALL[self.choice("Container", cx)]
    }

    pub(super) fn configure_audio(&mut self, job: &VideoJob, cx: &mut Context<Self>) {
        let mut seed = job.clone();
        seed.audio = true;
        let original = seed.selected_audio(self.source_audio());
        self.audio = AudioEditor {
            original: original.clone(),
            explicit: job.audio_tracks.is_some(),
            legacy_codec: job.audio_codec,
            legacy_bitrate: job.audio_kbps,
            recipe: job.preset_audio,
            template: job.audio_template.clone(),
            ..AudioEditor::default()
        };
        self.toggle("No audio", !job.audio, cx);
        for codec in CopyAudio::ALL {
            self.toggle(
                codec.label(),
                job.audio_passthrough.allowed.contains(&codec),
                cx,
            );
        }
        self.refresh_audio_codecs(Some(job.audio_passthrough.fallback), cx);
        for track in original.into_iter().take(64) {
            self.add_audio_row(track, cx);
        }
        let container = self.fields.picks["Container"].clone();
        self.audio._container_subscription =
            Some(cx.subscribe(&container, |this, _, _: &ValueChanged, cx| {
                this.refresh_audio_codecs(None, cx)
            }));
    }

    pub(super) fn rebind_source_audio(&mut self, cx: &mut Context<Self>) {
        let mut settings = VideoJob::default();
        self.attach_audio(&mut settings, cx);
        // Ordinals and per-track processing belonged to the previous clip.
        // Retain the preset's source-independent audio recipe and No audio.
        settings.audio_tracks = None;
        settings.preset_audio = self.audio.recipe;
        settings.audio_template = self.audio.template.clone();
        self.configure_audio(&settings, cx);
    }

    pub(super) fn attach_audio(&self, job: &mut VideoJob, cx: &App) {
        job.audio = !self.checked("No audio");
        job.audio_codec = self.audio.legacy_codec;
        job.audio_kbps = self.audio.legacy_bitrate;
        let tracks: Vec<_> = self.audio.rows.iter().map(|row| row.job(cx)).collect();
        job.audio_tracks = (self.audio.explicit || tracks != self.audio.original).then_some(tracks);
        if job.audio_tracks.is_none() {
            job.preset_audio = self.audio.recipe;
            job.audio_template = self.audio.template.clone();
        }
        job.audio_passthrough = AudioPassthrough {
            allowed: CopyAudio::ALL
                .into_iter()
                .filter(|codec| self.checked(codec.label()))
                .collect(),
            fallback: self
                .audio
                .fallback
                .as_ref()
                .map_or(AudioCodec::Auto, |picker| {
                    enum_value(picker, AudioCodec::ALL, cx)
                }),
        };
    }

    fn refresh_audio_codecs(&mut self, fallback: Option<AudioCodec>, cx: &mut Context<Self>) {
        let Some(tools) = self.tools else {
            return;
        };
        let container = self.audio_container(cx);
        let fallback = fallback
            .or_else(|| {
                self.audio
                    .fallback
                    .as_ref()
                    .map(|picker| enum_value(picker, AudioCodec::ALL, cx))
            })
            .unwrap_or_default();
        self.audio.fallback = Some(Picker::new(
            "Audio passthru fallback".into(),
            codecs(tools, container, None, true, fallback),
            index_of(AudioCodec::ALL, fallback),
            cx,
        ));
        for index in 0..self.audio.rows.len() {
            self.refresh_audio_row(index, cx);
        }
        cx.notify();
    }

    fn refresh_audio_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tools) = self.tools else {
            return;
        };
        let Some(row) = self.audio.rows.get(index) else {
            return;
        };
        let codec = enum_value(&row.codec, AudioCodec::ALL, cx);
        let source = self
            .source_audio()
            .get(row.source.read::<usize>(cx).unwrap_or_default());
        let options = codecs(tools, self.audio_container(cx), source, false, codec);
        let picker = Picker::new(
            format!("Output track {} codec", row.id + 1),
            options,
            index_of(AudioCodec::ALL, codec),
            cx,
        );
        self.audio.rows[index].codec = picker;
        cx.notify();
    }

    fn add_audio_row(&mut self, track: AudioTrack, cx: &mut Context<Self>) {
        if self.audio.rows.len() >= 64 {
            return;
        }
        let Some(tools) = self.tools else {
            return;
        };
        let id = self.audio.next_id;
        let streams = self.source_audio();
        let mut sources: Vec<_> = streams
            .iter()
            .enumerate()
            .map(|(i, source)| OptionItem::new(i.to_string(), source_label(i, source)))
            .collect();
        if track.source >= streams.len() {
            sources.push(
                OptionItem::new(
                    track.source.to_string(),
                    format!("Track {} is missing", track.source.saturating_add(1)),
                )
                .disabled(true),
            );
        }
        let codec_choices = codecs(
            tools,
            self.audio_container(cx),
            streams.get(track.source),
            false,
            track.codec,
        );
        self.audio.next_id += 1;
        let label = |name| format!("Output track {} {name}", id + 1);
        let source = Picker::new(label("source"), sources, track.source, cx);
        let remap = cx.subscribe(&source.control, move |this, _, _: &ValueChanged, cx| {
            if let Some(index) = this.audio.rows.iter().position(|row| row.id == id) {
                this.refresh_audio_row(index, cx);
            }
        });
        let bitrate = optional(
            vec![
                32, 48, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 640,
            ],
            track.bitrate,
            |n| format!("{n} kb/s"),
        );
        let rate = optional(SAMPLE_RATES.to_vec(), track.sample_rate, |n| {
            if n % 1000 == 0 {
                format!("{} kHz", n / 1000)
            } else {
                format!("{:.1} kHz", f64::from(n) / 1000.)
            }
        });
        let mut gains = vec![-24, -18, -12, -9, -6, -3, 0, 3, 6, 9, 12, 18, 24];
        gains.push(track.gain_db);
        gains.sort_unstable();
        gains.dedup();
        let mut ratios = vec![0, 15, 20, 25, 30];
        if !ratios.contains(&track.drc) {
            ratios.push(track.drc);
        }
        self.audio.rows.push(Row {
            id,
            source,
            codec: Picker::new(
                label("codec"),
                codec_choices,
                index_of(AudioCodec::ALL, track.codec),
                cx,
            ),
            bitrate: Picker::new(
                label("bitrate"),
                bitrate,
                track.bitrate.map_or("auto".into(), |v| v.to_string()),
                cx,
            ),
            mixdown: Picker::new(
                label("mixdown"),
                entries(0..Mixdown::ALL.len(), |i| Mixdown::ALL[i].label().into()),
                index_of(Mixdown::ALL, track.mixdown),
                cx,
            ),
            rate: Picker::new(
                label("sample rate"),
                rate,
                track.sample_rate.map_or("auto".into(), |v| v.to_string()),
                cx,
            ),
            gain: Picker::new(
                label("gain"),
                entries(gains, |db| {
                    if db == 0 {
                        "0 dB".into()
                    } else {
                        format!("{db:+} dB")
                    }
                }),
                track.gain_db,
                cx,
            ),
            drc: Picker::new(
                label("compress dynamics"),
                entries(ratios, |r| {
                    if r == 0 {
                        "Off".into()
                    } else {
                        format!("{}.{}:1", r / 10, r % 10)
                    }
                }),
                track.drc,
                cx,
            ),
            _remap: remap,
        });
        cx.notify();
    }

    fn unused_audio(&self, cx: &App) -> Vec<usize> {
        let used: HashSet<usize> = self
            .audio
            .rows
            .iter()
            .filter_map(|r| r.source.read(cx))
            .collect();
        (0..self.source_audio().len())
            .filter(|i| !used.contains(i))
            .collect()
    }

    pub(super) fn render_audio(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let no_audio = self.checked("No audio");
        let row_shell = || div().flex().items_center().gap(px(8.)).px(px(8.));
        let cell = |column: usize, element: gpui::AnyElement| {
            div()
                .id(("audio-cell", column))
                .role(Role::Cell)
                .w(px(COLUMNS[column]))
                .flex_none()
                .child(element)
        };
        let controls = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(8.))
            .child(
                Button::new("Add track")
                    .id(85200)
                    .size(Size::Small)
                    .disabled(
                        no_audio || self.source_audio().is_empty() || self.audio.rows.len() >= 64,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        let source = this.unused_audio(cx).first().copied().unwrap_or_default();
                        this.add_audio_row(
                            AudioTrack {
                                source,
                                ..AudioTrack::default()
                            },
                            cx,
                        );
                    })),
            )
            .child(
                Button::new("Add all remaining")
                    .id(85201)
                    .size(Size::Small)
                    .variant(Variant::Ghost)
                    .disabled(
                        no_audio || self.unused_audio(cx).is_empty() || self.audio.rows.len() >= 64,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        for source in this.unused_audio(cx) {
                            this.add_audio_row(
                                AudioTrack {
                                    source,
                                    ..AudioTrack::default()
                                },
                                cx,
                            );
                        }
                    })),
            )
            .child(div().flex_1())
            .child(self.check("No audio"));
        div().flex().flex_col().min_w_0().gap(px(10.))
            .when(!no_audio && !self.audio.rows.is_empty(), |d| d.child(
                div().id("convert-audio-scroll").overflow_x_scroll().w_full().child(
                    div().id("convert-audio-table").role(Role::Table).aria_label("Audio tracks")
                        .w(px(COLUMNS.iter().sum::<f32>() + 74.)).rounded(p.corner(5.)).border_1().border_color(p.border)
                        .child(row_shell().id("convert-audio-columns").role(Role::Row)
                            .bg(p.surface).min_h(px(28.)).text_color(p.text_muted).text_size(px(11.))
                            .children(HEADINGS.iter().enumerate().map(|(i, title)|
                                div().id(("audio-heading", i)).role(Role::ColumnHeader).w(px(COLUMNS[i])).flex_none().child(*title))))
                        .children(self.audio.rows.iter().map(|row| {
                            let codec = enum_value(&row.codec, AudioCodec::ALL, cx);
                            let id = row.id;
                            let opts = |picker: &Picker, enabled| {
                                if enabled { picker.draw().into_any_element() }
                                else { div().text_color(p.text_muted).px(px(8.)).child("—").into_any_element() }
                            };
                            let process = codec != AudioCodec::Passthrough;
                            row_shell().id(("convert-audio-row", id)).role(Role::Row).min_h(px(44.))
                                .border_t_1().border_color(p.border)
                                .child(cell(0, row.source.draw().into_any_element()))
                                .child(cell(1, row.codec.draw().into_any_element()))
                                .child(cell(2, opts(&row.bitrate, process && codec.has_bitrate())))
                                .child(cell(3, opts(&row.mixdown, process)))
                                .child(cell(4, opts(&row.rate, process)))
                                .child(cell(5, opts(&row.gain, process)))
                                .child(cell(6, opts(&row.drc, process)))
                                .child(cell(7, Button::new("×").id(85300 + id).size(Size::Small).variant(Variant::Ghost)
                                    .aria_label(format!("Remove output track {}", id + 1))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.audio.rows.retain(|row| row.id != id);
                                        cx.notify();
                                    })).into_any_element()))
                        })),
                )))
            .when(!no_audio && self.audio.rows.is_empty(), |d| {
                d.child(div().text_color(p.text_muted).child(if self.source_audio().is_empty() { "No audio streams in the source." } else { "No output tracks. Add one from the source." }))
            })
            .child(controls)
            .when(!no_audio && !self.audio.rows.is_empty(), |d| d.child(
                div().flex().flex_col().gap(px(8.)).p(px(10.)).bg(p.surface)
                    .child(div().text_color(p.text_muted).text_size(px(11.)).child("AUTO PASSTHRU"))
                    .child(div().flex().flex_wrap().gap(px(16.)).children(CopyAudio::ALL.into_iter().map(|codec| self.check(codec.label()))))
                    .child(div().flex().flex_wrap().items_center().gap(px(10.))
                        .child("If passthru isn’t possible, encode as")
                        .children(self.audio.fallback.as_ref().map(|picker| div().w(px(185.)).child(picker.draw()))))
                    .child(div().text_color(p.text_muted).text_size(px(11.)).child("Auto passthru uses the fallback when a track needs processing. DRC compresses audio dynamics."))
                    .when(self.audio_container(cx) == Container::Mp4, |d| d.child(div().text_color(p.warning).text_size(px(11.)).child("Some MP4 players do not play Opus tracks."))),
            ))
    }
}
