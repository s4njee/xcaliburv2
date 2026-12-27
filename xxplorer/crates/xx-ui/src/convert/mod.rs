//! The Convert image and video sheets, laid out from the Blackbird Convert boards.
mod audio;
mod destination;
mod drop_sources;
mod handbrake;
mod image_colour;
mod image_format;
mod image_geometry;
pub(crate) mod presets;
mod preview;
mod video_crop;
mod video_dimensions;
mod video_encoder;
mod video_estimate;
mod video_extra;
mod video_filmstrip;
mod video_filters;
mod video_metadata;
mod video_range;
mod video_rate;
mod video_subtitles;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, AppContext, Context, Entity, EventEmitter, Focusable, FontWeight, IntoElement,
    ObjectFit, ParentElement, Render, Role, Styled, Subscription, Window, div, img, prelude::*,
};
use mkit::button::{Button, Size, Variant};
use mkit::checkbox::{ChangeRequested, Checkbox};
use mkit::select::{OptionItem, Select, ValueChanged};
use mkit::slider::Slider;
use mkit::tabs::{Item, Tabs};
use mkit::text_field::TextField;
use xx_convert::{
    Codec, Container, Existing, Format, Fps, GainSource, ImageJob, ImageMetadata, Job, Media,
    Output, Tools, VideoJob,
};

use crate::{scale::px, theme::palette};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Images,
    Video,
}

const TRASH_ORIGINALS: &str = crate::words::on_windows(
    "Move originals to Recycle Bin afterwards",
    "Move originals to Trash afterwards",
);
const IMAGE_EXIF: &str = "Date taken, camera and lens (EXIF)";
const IMAGE_GPS: &str = "Location (GPS)";
const IMAGE_XMP: &str = "Tags, ratings and captions (XMP)";
const IMAGE_THUMBNAIL: &str = "Embedded thumbnail";

impl Kind {
    pub(crate) fn from_entry(entry: &xx_core::Entry) -> Option<Self> {
        if entry.is_dir {
            return None;
        }
        match xx_meta::format(&entry.display_name, entry.mime.as_deref()) {
            Some(xx_meta::Format::Image) => Some(Self::Images),
            Some(xx_meta::Format::Video) => Some(Self::Video),
            _ => None,
        }
    }
    fn matches(self, job: &Job) -> bool {
        matches!(
            (self, job),
            (Self::Images, Job::Image(_)) | (Self::Video, Job::Video(_))
        )
    }
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Images => "Convert images",
            Self::Video => "Convert video",
        }
    }
    fn default_job(self) -> Job {
        match self {
            Self::Images => Job::Image(xx_convert::image_preset(0)),
            Self::Video => Job::video(xx_convert::video_preset(0)),
        }
    }
}

pub(crate) enum Event {
    Close,
    Queue { job: Box<Job>, paths: Vec<PathBuf> },
}
impl EventEmitter<Event> for Convert {}

#[derive(Clone)]
struct Choice {
    title: String,
    available: bool,
}
impl Choice {
    fn enabled(label: impl Into<String>) -> Self {
        Self {
            title: label.into(),
            available: true,
        }
    }
}

#[derive(Default)]
struct Fields {
    picks: HashMap<&'static str, Entity<Select>>,
    texts: HashMap<&'static str, Entity<TextField>>,
    toggles: HashMap<&'static str, (bool, Entity<Checkbox>)>,
    sliders: HashMap<&'static str, Entity<Slider>>,
    watches: HashMap<&'static str, Subscription>,
    subscriptions: Vec<Subscription>,
}

#[derive(Clone)]
enum EditPreset {
    Save(Box<Job>),
    Rename(String),
    Delete(String),
}

pub(crate) struct Convert {
    sources: Vec<xx_core::Entry>,
    kind: Kind,
    current: usize,
    media: Vec<Media>,
    image_headers: Vec<Option<xx_convert::ImageHeader>>,
    image_gains: Vec<GainSource>,
    gain_picker: Option<image_colour::GainPicker>,
    format_editor: image_format::FormatEditor,
    tools: Option<&'static Tools>,
    codecs: Vec<(Codec, Option<String>)>,
    preset: Entity<Select>,
    preset_sub: Option<Subscription>,
    preset_entries: Vec<presets::Entry>,
    base: Option<Job>,
    /// The settings as the preset set them, read back from the form: what an edit is measured by.
    opened: Option<Job>,
    /// The footer is asking whether to discard the edits.
    asking: bool,
    preset_name: Entity<TextField>,
    preset_edit: Option<EditPreset>,
    saving_preset: bool,
    preset_import: handbrake::Importer,
    preset_error: Option<String>,
    destination: destination::Destination,
    source_drops: drop_sources::SourceDrops,
    comparison: preview::Comparison,
    tabs: Entity<Tabs>,
    fields: Fields,
    audio: audio::AudioEditor,
    crop_editor: video_crop::CropEditor,
    filter_editor: video_filters::FilterEditor,
    subtitle_editor: video_subtitles::SubtitleEditor,
    range_editor: video_range::RangeEditor,
    rate_editor: video_rate::RateEditor,
    encoder_editor: video_encoder::EncoderEditor,
    extra_trial: Option<video_extra::Trial>,
    image_editor: image_geometry::ImageEditor,
    sizes: video_estimate::Sizes,
    _subscriptions: Vec<Subscription>,
}

impl Convert {
    fn mtime_label(&self) -> &'static str {
        if self.kind == Kind::Images {
            "Give new files the originals’ dates (keeps Gallery order)"
        } else {
            "Keep the original modification time"
        }
    }

    pub(crate) fn new(sources: Vec<xx_core::Entry>, kind: Kind, cx: &mut Context<Self>) -> Self {
        let names: &[&str] = match kind {
            Kind::Images => &["Format", "Size & crop", "Colour", "Metadata"],
            Kind::Video => &[
                "Dimensions",
                "Filters",
                "Video",
                "Audio",
                "Subtitles",
                "Metadata",
            ],
        };
        let tabs = cx.new(|_| {
            Tabs::new(
                "Conversion settings",
                names.iter().map(|&label| Item::new(label, label)).collect(),
                Some(
                    if kind == Kind::Video {
                        "Video"
                    } else {
                        names[0]
                    }
                    .into(),
                ),
            )
        });
        let preset = cx.new(|_| Select::new("Preset", Vec::new(), None).disabled(true));
        let preset_name = cx.new(|cx| TextField::new(cx).with_label("Preset name"));
        let comparison = preview::Comparison::new(cx);
        let subscriptions = vec![cx.observe(&tabs, |_, _, cx| cx.notify())];
        let paths: Vec<_> = sources.iter().map(|source| source.path.clone()).collect();
        let read = cx.background_spawn(async move {
            let tools = Tools::cached();
            let probes = paths
                .iter()
                .map(|path| drop_sources::SourceProbe::initial(tools, kind, path))
                .collect::<Vec<_>>();
            (tools, probes, xx_convert::Presets::load(&presets::path()))
        });
        cx.spawn(async move |this, cx| {
            let (tools, probes, book) = read.await;
            let _ = this.update(cx, |this, cx| {
                this.publish_source_probes(probes);
                this.tools = Some(tools);
                let book = match book {
                    Ok(book) => book,
                    Err(error) => {
                        this.preset_error = Some(format!("{error:#}"));
                        xx_convert::Presets::default()
                    }
                };
                let fallback = if this.kind == Kind::Video
                    && this.media.first().is_some_and(|result| {
                        result.codec.as_deref() == Some("hevc") && result.ten_bit
                    })
                    && tools.video_available(Codec::Hevc10)
                {
                    "builtin:2"
                } else {
                    "builtin:0"
                };
                let recent = if this.kind == Kind::Images {
                    &book.recent_images
                } else {
                    &book.recent_video
                };
                this.install_presets(
                    &book,
                    recent.iter().map(String::as_str).chain([fallback]),
                    cx,
                );
                this.configure_selected_preset(cx);
            });
        })
        .detach();
        Self {
            sources,
            kind,
            current: 0,
            media: Vec::new(),
            image_headers: Vec::new(),
            image_gains: Vec::new(),
            gain_picker: None,
            format_editor: image_format::FormatEditor::default(),
            tools: None,
            codecs: Vec::new(),
            preset,
            preset_sub: None,
            preset_entries: Vec::new(),
            base: None,
            opened: None,
            asking: false,
            preset_name,
            preset_edit: None,
            saving_preset: false,
            preset_import: Default::default(),
            preset_error: None,
            destination: destination::Destination::default(),
            source_drops: drop_sources::SourceDrops::default(),
            comparison,
            tabs,
            fields: Fields::default(),
            audio: audio::AudioEditor::default(),
            crop_editor: video_crop::CropEditor::default(),
            filter_editor: video_filters::FilterEditor::default(),
            subtitle_editor: video_subtitles::SubtitleEditor::default(),
            range_editor: video_range::RangeEditor::default(),
            rate_editor: video_rate::RateEditor::default(),
            encoder_editor: video_encoder::EncoderEditor::default(),
            extra_trial: None,
            image_editor: image_geometry::ImageEditor::default(),
            sizes: video_estimate::Sizes::default(),
            _subscriptions: subscriptions,
        }
    }

    fn install_presets(
        &mut self,
        book: &xx_convert::Presets,
        preferred: impl IntoIterator<Item = impl AsRef<str>>,
        cx: &mut Context<Self>,
    ) {
        self.preset_entries = presets::entries(self.kind, book, self.tools);
        let default = preferred
            .into_iter()
            .find_map(|id| {
                self.preset_entries
                    .iter()
                    .find(|entry| entry.id == id.as_ref() && entry.available)
            })
            .or_else(|| {
                self.preset_entries
                    .iter()
                    .find(|entry| entry.available && entry.id.starts_with("builtin:"))
            })
            .map(|entry| entry.id.clone());
        let mut options = Vec::new();
        let mut group = None;
        for entry in &self.preset_entries {
            if entry.group.as_deref() != group {
                group = entry.group.as_deref();
                if let Some(label) = group {
                    options.push(
                        OptionItem::new(format!("heading:{}", options.len()), label).disabled(true),
                    );
                }
            }
            options.push(
                OptionItem::new(
                    &entry.id,
                    if group.is_some() {
                        format!(" {}", entry.label)
                    } else {
                        entry.label.clone()
                    },
                )
                .disabled(!entry.available),
            );
        }
        self.preset = cx.new(|_| Select::new("Preset", options, default));
        self.preset_sub = Some(cx.subscribe(&self.preset, |this, _, _: &ValueChanged, cx| {
            this.configure_selected_preset(cx);
        }));
        cx.notify();
    }

    fn selected_preset(&self, cx: &gpui::App) -> Option<&presets::Entry> {
        let selected = self.preset.read(cx).value()?;
        self.preset_entries
            .iter()
            .find(|entry| entry.id == selected)
    }

    fn configure_selected_preset(&mut self, cx: &mut Context<Self>) {
        let job = self
            .selected_preset(cx)
            .map_or_else(|| self.kind.default_job(), |entry| entry.job.clone());
        self.configure(job, cx);
    }

    fn edit_preset(&mut self, edit: EditPreset, window: &mut Window, cx: &mut Context<Self>) {
        if self.preset_import.active() {
            return;
        }
        let name = match &edit {
            EditPreset::Save(_) => "",
            EditPreset::Rename(name) | EditPreset::Delete(name) => name,
        };
        self.preset_name
            .update(cx, |field, cx| field.set_value(name, cx));
        self.preset_edit = Some(edit);
        self.preset_error = None;
        let focus = self.preset_name.read(cx).focus_handle(cx);
        cx.on_next_frame(window, move |_, window, cx| window.focus(&focus, cx));
        cx.notify();
    }

    fn save_preset(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.preset_edit.clone() else {
            return;
        };
        if self.saving_preset {
            return;
        }
        let text = self.preset_name.read(cx).text().trim().to_string();
        let deleting = matches!(edit, EditPreset::Delete(_));
        let saved = match &edit {
            EditPreset::Save(settings) => Some(settings.as_ref().clone()),
            _ => None,
        };
        self.saving_preset = true;
        cx.notify();
        let save = cx.background_spawn(async move {
            let mut select = format!("named:{text}");
            let book = presets::edit(|book| match edit {
                EditPreset::Save(settings) => book.add(&text, *settings),
                EditPreset::Rename(old) => book.rename(&old, &text),
                EditPreset::Delete(old) => {
                    book.delete(&old);
                    select = "builtin:0".into();
                    Ok(())
                }
            })?;
            Ok::<_, anyhow::Error>((book, select))
        });
        cx.spawn(async move |this, cx| {
            let result = save.await;
            if let Ok((book, _)) = &result {
                cx.update(|cx| cx.set_global(presets::Catalog(book.clone())));
            }
            let _ = this.update(cx, |this, cx| {
                this.saving_preset = false;
                match result {
                    Ok((book, select)) => {
                        this.install_presets(&book, [select], cx);
                        if deleting {
                            this.configure_selected_preset(cx);
                        } else {
                            this.base = this.selected_preset(cx).map(|entry| entry.job.clone());
                        }
                        if saved.is_some() {
                            this.opened = saved;
                        }
                        this.preset_edit = None;
                        this.preset_error = None;
                    }
                    Err(error) => this.preset_error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn configure(&mut self, job: Job, cx: &mut Context<Self>) {
        self.fields = Fields::default();
        self.base = Some(job.clone());
        self.opened = None;
        self.asking = false;
        let Some(tools) = self.tools else {
            return;
        };
        let out = job.output();
        self.pick(
            "If a file exists",
            ["Add a number", "Overwrite", "Skip"],
            match out.existing {
                Existing::Number => 0,
                Existing::Overwrite => 1,
                Existing::Skip => 2,
            },
            cx,
        );
        self.text("File name", &out.pattern, cx);
        self.configure_destination(out, cx);
        self.toggle(self.mtime_label(), out.keep_mtime, cx);
        match job {
            Job::Image(job) => {
                self.choose(
                    "Format",
                    Format::ALL
                        .into_iter()
                        .map(|f| {
                            let available = tools.image_available(f);
                            Choice {
                                available,
                                title: if available {
                                    f.label().into()
                                } else {
                                    format!("{} · install {}", f.label(), f.install_hint())
                                },
                            }
                        })
                        .collect(),
                    index_of(Format::ALL, job.format),
                    cx,
                );
                self.configure_image_format(&job, tools, cx);
                self.configure_image_colour(&job, cx);
                let metadata = job.metadata();
                self.toggle(IMAGE_EXIF, metadata.exif, cx);
                self.toggle(IMAGE_GPS, metadata.gps, cx);
                self.toggle(IMAGE_XMP, metadata.xmp, cx);
                self.toggle(IMAGE_THUMBNAIL, metadata.thumbnail, cx);
                self.toggle(TRASH_ORIGINALS, job.trash_originals, cx);
                self.pick(
                    "Save to",
                    ["Next to originals", "Subfolder", "Other folder…"],
                    if job.output.folder.is_some() {
                        2
                    } else {
                        usize::from(job.output.subfolder.is_some())
                    },
                    cx,
                );
                self.text(
                    "Subfolder",
                    job.output.subfolder.as_deref().unwrap_or("converted"),
                    cx,
                );
                self.configure_image_geometry(&job, cx);
            }
            Job::Video(job) => {
                let mut choices = Vec::new();
                self.codecs.clear();
                for codec in Codec::SOFTWARE
                    .into_iter()
                    .filter(|&c| c != Codec::Copy && tools.video_available(c))
                {
                    self.codecs.push((codec, None));
                    choices.push(Choice::enabled(format!("Software · {}", codec.label())));
                }
                for hardware in &tools.hardware {
                    self.codecs
                        .push((hardware.codec, Some(hardware.device.clone())));
                    choices.push(Choice::enabled(format!(
                        "{} · {}",
                        hardware.label,
                        hardware.codec.label()
                    )));
                }
                if tools.video_available(Codec::Copy) {
                    self.codecs.push((Codec::Copy, None));
                    choices.push(Choice::enabled(Codec::Copy.label()));
                }
                let codec = self
                    .codecs
                    .iter()
                    .position(|(codec, device)| *codec == job.codec && device == &job.device)
                    .unwrap_or(0);
                self.choose("Video codec", choices, codec, cx);
                self.pick(
                    "Container",
                    Container::ALL.map(Container::label),
                    index_of(Container::ALL, job.container),
                    cx,
                );
                self.pick(
                    "Framerate mode",
                    ["Same as source", "Constant", "Peak"],
                    match job.fps {
                        Fps::Source => 0,
                        Fps::Constant(_) => 1,
                        Fps::Peak(_) => 2,
                    },
                    cx,
                );
                self.text(
                    "Framerate",
                    &match job.fps {
                        Fps::Source => 30,
                        Fps::Constant(n) | Fps::Peak(n) => n,
                    }
                    .to_string(),
                    cx,
                );
                self.configure_video_rate(&job, cx);
                self.encoder_editor = video_encoder::EncoderEditor::new(job.encoder_options);
                self.configure_extra_options(&job, cx);
                self.slide("Encoder preset", job.effort, 0, 9, cx);
                self.configure_video_range(&job, cx);
                self.configure_video_dimensions(&job, cx);
                self.configure_video_filters(&job, cx);
                self.configure_video_subtitles(&job, cx);
                self.configure_audio(&job, cx);
                self.configure_video_metadata(&job, cx);
                self.toggle("Web optimized", job.faststart, cx);
            }
        }
        cx.notify();
    }

    fn choose(
        &mut self,
        key: &'static str,
        options: Vec<Choice>,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let entity = cx.new(|_| {
            Select::new(
                key,
                options
                    .into_iter()
                    .enumerate()
                    .map(|(i, option)| {
                        OptionItem::new(i.to_string(), option.title).disabled(!option.available)
                    })
                    .collect(),
                Some(index.to_string()),
            )
        });
        self.fields
            .watches
            .insert(key, cx.observe(&entity, |_, _, cx| cx.notify()));
        self.fields.picks.insert(key, entity);
    }

    fn pick<const N: usize>(
        &mut self,
        key: &'static str,
        labels: [&str; N],
        index: usize,
        cx: &mut Context<Self>,
    ) {
        self.choose(
            key,
            labels.into_iter().map(Choice::enabled).collect(),
            index,
            cx,
        );
    }

    fn text(&mut self, key: &'static str, initial: &str, cx: &mut Context<Self>) {
        let entity = cx.new(|cx| {
            let mut field = TextField::new(cx).with_label(key);
            field.set_value(initial, cx);
            field
        });
        self.fields
            .watches
            .insert(key, cx.observe(&entity, |_, _, cx| cx.notify()));
        self.fields.texts.insert(key, entity);
    }

    fn toggle(&mut self, key: &'static str, initial: bool, cx: &mut Context<Self>) {
        let entity = cx.new(|_| Checkbox::controlled(key, initial));
        self.fields.watches.insert(
            key,
            cx.subscribe(&entity, move |this, entity, event: &ChangeRequested, cx| {
                if let Some((value, _)) = this.fields.toggles.get_mut(key) {
                    *value = event.0;
                }
                entity.update(cx, |checkbox, cx| checkbox.set_checked(event.0, cx));
                cx.notify();
            }),
        );
        self.fields.toggles.insert(key, (initial, entity));
    }

    fn slide(&mut self, key: &'static str, initial: u8, min: u8, max: u8, cx: &mut Context<Self>) {
        let entity =
            cx.new(|_| Slider::new(key, f64::from(initial), f64::from(min), f64::from(max), 1.));
        self.fields
            .watches
            .insert(key, cx.observe(&entity, |_, _, cx| cx.notify()));
        self.fields.sliders.insert(key, entity);
    }

    fn choice(&self, key: &'static str, cx: &gpui::App) -> usize {
        self.fields
            .picks
            .get(key)
            .and_then(|pick| pick.read(cx).value()?.parse().ok())
            .unwrap_or_default()
    }
    fn string<'a>(&self, key: &'static str, cx: &'a gpui::App) -> &'a str {
        self.fields.texts[key].read(cx).text()
    }
    fn checked(&self, key: &'static str) -> bool {
        self.fields.toggles[key].0
    }
    fn value(&self, key: &'static str, cx: &gpui::App) -> u8 {
        self.fields.sliders[key].read(cx).values()[0] as u8
    }

    fn job(&self, cx: &gpui::App) -> anyhow::Result<Job> {
        use anyhow::{Context as _, ensure};
        let tools = self.tools.context("Checking installed encoders…")?;
        let location = self.choice("Save to", cx);
        let directory = self.string("Folder", cx).trim();
        let folder = if self.kind == Kind::Video {
            !directory.is_empty()
        } else {
            location == 2
        };
        if folder {
            ensure!(
                self.destination_folder(directory).is_absolute(),
                "Enter an absolute destination folder"
            );
        }
        let pattern = self.string("File name", cx);
        ensure!(!pattern.is_empty(), "Enter a file name pattern");
        let output = Output {
            subfolder: (self.kind == Kind::Images && location == 1)
                .then(|| self.string("Subfolder", cx).to_owned()),
            folder: folder.then(|| self.destination_folder(directory)),
            pattern: pattern.to_owned(),
            existing: match self.choice("If a file exists", cx) {
                1 => Existing::Overwrite,
                2 => Existing::Skip,
                _ => Existing::Number,
            },
            keep_mtime: self.checked(self.mtime_label()),
        };
        match self.kind {
            Kind::Images => {
                let format = Format::ALL[self.choice("Format", cx)];
                ensure!(
                    tools.image_available(format),
                    "Install {} to convert to {}, then restart xxplorer",
                    format.install_hint(),
                    format.label()
                );
                let geometry = self.read_image_geometry(cx)?;
                let colour = self.read_image_colour(format, cx)?;
                let legacy_colour = self.base.as_ref().is_some_and(|base| {
                    matches!(base, Job::Image(image) if image.colour.is_none() && image.colour() == colour)
                });
                let metadata = ImageMetadata {
                    exif: self.checked(IMAGE_EXIF),
                    gps: self.checked(IMAGE_GPS),
                    xmp: self.checked(IMAGE_XMP),
                    thumbnail: self.checked(IMAGE_THUMBNAIL),
                };
                let legacy_metadata = self.base.as_ref().and_then(|base| match base {
                    Job::Image(image)
                        if image.metadata.is_none()
                            && image.format == format
                            && image.metadata() == metadata =>
                    {
                        Some(image.keep_metadata)
                    }
                    _ => None,
                });
                ensure!(
                    legacy_metadata.is_some()
                        || metadata == ImageMetadata::default()
                        || tools.image_metadata_available(),
                    "Install vipsedit with libvips to keep selected metadata"
                );
                if format == Format::Tiff && legacy_metadata.is_none() {
                    ensure!(
                        tools.tiff_exif_available()
                            || !(metadata.exif || metadata.gps || metadata.thumbnail),
                        "Install exiv2 to keep EXIF, location or the thumbnail in TIFF"
                    );
                }
                let legacy = self.base.as_ref().and_then(|base| {
                    if let Job::Image(image) = base
                        && geometry == image.geometry()
                        && image.geometry.is_none()
                    {
                        return Some(image.longest_edge);
                    }
                    None
                });
                let lossless = self.image_lossless(format, cx);
                let encoding = self.read_image_encoding(format, lossless, cx);
                ensure!(
                    format != Format::Jpeg
                        || encoding.chroma != xx_convert::Chroma::Cs422
                        || tools.jpeg_422_available(),
                    "Install ImageMagick to write 4:2:2 JPEG"
                );
                Ok(Job::Image(ImageJob {
                    format,
                    quality: self.value("Quality", cx),
                    effort: self.image_effort(format, cx),
                    lossless,
                    encoding,
                    longest_edge: legacy.flatten(),
                    geometry: legacy.is_none().then_some(geometry),
                    colour: (!legacy_colour).then_some(colour),
                    keep_metadata: legacy_metadata.unwrap_or(false),
                    metadata: legacy_metadata.is_none().then_some(metadata),
                    trash_originals: self.checked(TRASH_ORIGINALS),
                    output,
                }))
            }
            Kind::Video => {
                let (codec, device) = self
                    .codecs
                    .get(self.choice("Video codec", cx))
                    .cloned()
                    .context("Install ffmpeg to convert video, then restart xxplorer")?;
                let container = Container::ALL[self.choice("Container", cx)];
                ensure!(
                    codec.accepts(container),
                    "Choose a video codec compatible with {}",
                    container.label()
                );
                let range = self.read_video_range(cx)?;
                let (rate, passes) = self.read_video_rate(codec, cx)?;
                let fps = self.read_video_fps(codec, cx)?;
                let mut video = VideoJob {
                    codec,
                    container,
                    rate,
                    passes,
                    effort: self.value("Encoder preset", cx),
                    fps,
                    faststart: container.quicktime() && self.checked("Web optimized"),
                    device,
                    output,
                    ..VideoJob::default()
                };
                video.set_range(range);
                self.attach_video_dimensions(&mut video, cx)?;
                if codec != Codec::Copy {
                    video.filters = self.read_video_filters(cx)?;
                    video.filters.validate(
                        tools,
                        codec,
                        container,
                        self.media.first().unwrap_or(&Media::default()),
                    )?;
                    self.attach_encoder_options(&mut video, cx)?;
                    self.attach_extra_options(&mut video, cx)?;
                }
                self.attach_audio(&mut video, cx);
                self.attach_video_subtitles(&mut video)?;
                self.attach_video_metadata(&mut video, cx)?;
                video.validate_audio(tools, self.media.first().map_or(&[], |m| &m.audio))?;
                Ok(Job::video(video))
            }
        }
    }

    fn row(
        &self,
        key: &'static str,
        element: impl IntoElement,
        cx: &gpui::App,
    ) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .w(px(135.))
                    .flex_none()
                    .text_color(palette(cx).text_muted)
                    .child(key),
            )
            .child(div().flex_1().min_w_0().child(element))
    }
    fn pick_row(&self, key: &'static str, cx: &gpui::App) -> impl IntoElement {
        self.row(key, self.fields.picks[key].clone(), cx)
    }
    fn labeled_text(&self, key: &'static str, cx: &gpui::App) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(palette(cx).text_muted)
                    .child(key),
            )
            .child(self.fields.texts[key].clone())
    }

    fn text_row(&self, key: &'static str, cx: &gpui::App) -> impl IntoElement {
        self.row(key, self.fields.texts[key].clone(), cx)
    }
    fn slide_row(&self, key: &'static str, cx: &gpui::App) -> impl IntoElement {
        self.row(
            key,
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(div().flex_1().child(self.fields.sliders[key].clone()))
                .child(
                    div()
                        .w(px(35.))
                        .text_right()
                        .text_color(palette(cx).text)
                        .child(self.value(key, cx).to_string()),
                ),
            cx,
        )
    }
    fn check(&self, key: &'static str) -> Entity<Checkbox> {
        self.fields.toggles[key].1.clone()
    }

    fn thumb(&self, index: usize, width: f32, height: f32, cx: &gpui::App) -> impl IntoElement {
        let p = palette(cx);
        let source = &self.sources[index];
        div()
            .w(px(width))
            .h(px(height))
            .flex_none()
            .overflow_hidden()
            .rounded(p.corner(4.))
            .bg(p.muted)
            .flex()
            .items_center()
            .justify_center()
            .when_some(crate::thumbnails::get(source, width, cx), |d, image| {
                d.child(img(image).size_full().object_fit(ObjectFit::Contain))
            })
    }

    fn source_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let source = &self.sources[self.current];
        let m = self.media.get(self.current).cloned().unwrap_or_default();
        let file_type = source
            .path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_uppercase();
        let size = xx_core::format_size(source.size);
        let mut chips = vec![
            file_type,
            m.bitrate_kbps.map_or(size.clone(), |kbps| {
                let rate = if kbps >= 1000 {
                    format!("{:.1} Mb/s", f64::from(kbps) / 1000.)
                } else {
                    format!("{kbps} kb/s")
                };
                format!("{size} · {rate}")
            }),
        ];
        if let Some((w, h)) = m.dimensions {
            chips.insert(0, format!("{w} × {h}"));
        }
        if let Some(duration) = m.duration_ms {
            chips.push(xx_core::media::format_duration(duration));
        }
        if let Some(codec) = m.codec.as_deref() {
            let name = match codec {
                "h264" => "H.264".into(),
                "hevc" => "HEVC".into(),
                _ => codec.to_ascii_uppercase(),
            };
            let label = match m.profile.as_deref() {
                Some(profile) if m.ten_bit && !profile.contains("10") => {
                    format!("{name} {profile} · 10-bit")
                }
                Some(profile) => format!("{name} {profile}"),
                None if m.ten_bit => format!("{name} · 10-bit"),
                None => name,
            };
            chips.push(label);
        }
        if let Some(fps) = m.frame_rate {
            chips.push(format!("{fps:.2} fps"));
        }
        if let Some(first) = m.audio.first() {
            let mut details = Vec::new();
            if let Some(codec) = &first.codec {
                details.push(codec.to_ascii_uppercase());
            }
            if let Some(rate) = first.sample_rate {
                let khz = if rate % 1000 == 0 {
                    (rate / 1000).to_string()
                } else {
                    format!("{:.1}", f64::from(rate) / 1000.)
                };
                details.push(format!("{khz} kHz"));
            }
            if let Some(channels) = first.channels {
                details.push(match channels {
                    1 => "Mono".into(),
                    2 => "Stereo".into(),
                    6 => "5.1".into(),
                    _ => format!("{channels} ch"),
                });
            }
            let other = m.audio.len() - 1;
            if other > 0 {
                details.push(format!(
                    "+{other} {}",
                    if other == 1 { "track" } else { "tracks" }
                ));
            }
            if !details.is_empty() {
                chips.push(details.join(" · "));
            }
        }
        let capture_details = [
            m.facts.taken.map(|timestamp| {
                format!(
                    "Taken {}",
                    timestamp
                        .to_zoned(jiff::tz::TimeZone::system())
                        .strftime("%d %b %Y %H:%M")
                )
            }),
            m.facts.camera(),
            m.facts.location_label(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let mut strip = div().flex().items_center().gap(px(6.));
        if self.kind == Kind::Video {
            let preview = self.scrub_preview();
            strip = strip.child(
                div()
                    .relative()
                    .flex_none()
                    .when(preview.is_none(), |d| d.child(self.thumb(0, 150., 84., cx)))
                    .when_some(preview, |d, (frame, _)| {
                        d.child(
                            div()
                                .w(px(150.))
                                .h(px(84.))
                                .rounded(p.corner(4.))
                                .overflow_hidden()
                                .bg(p.muted)
                                .child(
                                    img(frame.to_path_buf())
                                        .size_full()
                                        .object_fit(ObjectFit::Contain),
                                ),
                        )
                    })
                    .when_some(
                        preview.map(|(_, at)| at).or(m.duration_ms),
                        |thumb, duration| {
                            thumb.child(
                                div()
                                    .absolute()
                                    .right(px(4.))
                                    .bottom(px(4.))
                                    .rounded(p.corner(3.))
                                    .bg(p.surface)
                                    .text_color(p.text)
                                    .text_size(px(10.))
                                    .px(px(4.))
                                    .child(if preview.is_some() {
                                        time(duration)
                                    } else {
                                        xx_core::media::format_duration(duration)
                                    }),
                            )
                        },
                    ),
            );
        } else {
            for idx in 0..self.sources.len().min(4) {
                let index = (self.current / 4) * 4 + idx;
                let Some(entry) = self.sources.get(index) else {
                    break;
                };
                strip = strip.child(
                    div()
                        .id(("convert-source", index))
                        .role(Role::Button)
                        .aria_label(entry.display_name.clone())
                        .rounded(p.corner(4.))
                        .border_1()
                        .border_color(if index == self.current {
                            p.selection_ring
                        } else {
                            p.border
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.current = index;
                            cx.notify();
                        }))
                        .child(self.thumb(index, 60., 44., cx)),
                );
            }
            if self.sources.len() > 4 {
                let count = self.sources.len();
                strip = strip.child(Button::new("Next").id(85101).size(Size::Small).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.current = (this.current + 1) % count;
                        cx.notify();
                    }),
                ));
            }
        }
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(12.))
            .child(strip)
            .child(
                div()
                    .flex_1()
                    .min_w(px(200.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(source.display_name.clone()),
                    )
                    .child(
                        div().text_color(p.text_muted).truncate().child(
                            source
                                .path
                                .parent()
                                .unwrap_or(Path::new(""))
                                .to_string_lossy()
                                .into_owned(),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .children(chips.into_iter().filter(|s| !s.is_empty()).map(|label| {
                                div()
                                    .rounded(p.corner(4.))
                                    .bg(p.surface)
                                    .px(px(6.))
                                    .text_size(px(11.))
                                    .child(label)
                            }))
                            .when_some(m.hdr, |chips, hdr| {
                                chips.child(
                                    div()
                                        .rounded(p.corner(4.))
                                        .bg(p.surface)
                                        .px(px(6.))
                                        .text_size(px(11.))
                                        .text_color(p.warning)
                                        .child(format!("HDR · {hdr}")),
                                )
                            }),
                    )
                    .when(!capture_details.is_empty(), |d| {
                        d.child(
                            div()
                                .text_color(p.text_muted)
                                .text_size(px(11.))
                                .child(capture_details),
                        )
                    }),
            )
            .when(self.kind == Kind::Images, |d| {
                d.child(div().text_color(p.text_muted).child(format!(
                    "{} in all",
                    xx_core::format_size(self.sources.iter().map(|s| s.size).sum())
                )))
            })
    }

    fn settings(&self, copy: bool, cx: &Context<Self>) -> AnyElement {
        let p = palette(cx);
        let panel = div().flex().flex_col().gap(px(10.)).min_w_0().flex_1();
        match self.tabs.read(cx).value().unwrap_or("Format") {
            "Format" => panel.child(self.render_image_format(cx)),
            "Size & crop" => panel.child(self.render_image_geometry(cx)),
            "Colour" => panel.child(self.render_image_colour(cx)),
            "Metadata" if self.kind == Kind::Images => panel
                .child(self.check(IMAGE_EXIF))
                .child(self.check(IMAGE_GPS))
                .child(self.check(IMAGE_XMP))
                .child(self.check(IMAGE_THUMBNAIL))
                .child(self.check(self.mtime_label()))
                .child(div().text_size(px(11.)).text_color(p.text_muted)
                    .child("Unticked fields are stripped. Kept thumbnails are stored as JPEG previews in EXIF. The colour profile follows the Colour tab.")),
            "Metadata" => panel.child(self.render_video_metadata(cx)),
            "Subtitles" => panel.child(self.render_video_subtitles(cx)),
            "Audio" => panel.child(self.render_audio(cx)),
            "Filters" if copy => panel.child("Passthru preserves the stream without video filters."),
            "Filters" => panel.child(self.render_video_filters(cx)),
            "Dimensions" if copy => panel.child("Passthru keeps the source dimensions."),
            "Dimensions" => panel.child(self.render_video_dimensions(cx)),
            _ => panel.child(self.pick_row("Video codec", cx))
                .when(copy, |d| d.child(div().text_color(p.warning).child("Passthru disables quality, framerate, resizing and filters. Cuts may snap to keyframes."))
                    .child(self.render_video_sizes(cx)))
                .when(!copy, |d| d.child(div().flex().gap(px(22.))
                    .child(div().min_w_0().flex_1().flex().flex_col().gap(px(10.))
                        .child(self.pick_row("Framerate mode", cx))
                        .when(self.choice("Framerate mode", cx) != 0, |d| d.child(self.text_row("Framerate", cx)))
                        .child(self.render_encoder_speed(cx))
                        .child(self.render_encoder_options(cx))
                        .child(self.render_extra_options(cx)))
                    .child(div().min_w_0().flex_1().flex().flex_col().gap(px(10.))
                        .child(self.render_video_rate(cx))
                        .child(self.render_video_sizes(cx))))),
        }.into_any_element()
    }

    /// Makes the form differ from what it opened with, whichever tools are installed.
    #[cfg(test)]
    pub(crate) fn pretend_edited(&mut self, cx: &mut Context<Self>) {
        let mut job = xx_convert::image_preset(0);
        job.output.pattern = "as it was opened".into();
        self.opened = Some(Job::Image(job));
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn is_asking(&self) -> bool {
        self.asking
    }

    #[cfg(test)]
    pub(crate) fn is_ready(&self) -> bool {
        self.tools.is_some()
    }

    /// Whether closing now would lose something the user set: a change to the preset's settings,
    /// or a preset name being typed.
    fn has_unsaved_edits(&self, cx: &gpui::App) -> bool {
        let naming = !self.saving_preset
            && match &self.preset_edit {
                Some(EditPreset::Save(_)) => !self.preset_name.read(cx).text().trim().is_empty(),
                Some(EditPreset::Rename(name)) => self.preset_name.read(cx).text().trim() != name,
                Some(EditPreset::Delete(_)) | None => false,
            };
        naming || settings_changed(self.opened.as_ref(), self.job(cx).ok().as_ref())
    }

    /// Esc, or a click outside the dialog (CV-301). Returns whether it may close. With unsaved
    /// edits the footer asks instead, and doing the same again goes back to editing.
    pub(crate) fn may_dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        self.asking = !self.asking && self.has_unsaved_edits(cx);
        cx.notify();
        !self.asking && !self.has_unsaved_edits(cx)
    }

    fn accept(&mut self, cx: &mut Context<Self>) {
        if let Ok(job) = self.job(cx)
            && self.extra_options_ready(&job)
            && self.names_ready(&job)
            && !self.source_drops.busy()
            && !self.preset_import.active()
        {
            if let Some(preset) = self.selected_preset(cx) {
                presets::note(self.kind, preset.id.clone(), cx);
            }
            let paths = self
                .sources
                .iter()
                .map(|entry| entry.path.clone())
                .collect();
            cx.emit(Event::Queue {
                job: Box::new(job),
                paths,
            });
        }
    }
}

impl Render for Convert {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let width = (window.viewport_size().width - px(86.))
            .max(px(380.))
            .min(px(994.));
        let height = (window.viewport_size().height - px(150.)).max(px(200.));
        let count = self.sources.len();
        let copy = self
            .codecs
            .get(self.choice("Video codec", cx))
            .is_some_and(|(c, _)| *c == Codec::Copy);
        self.sync_video_crop(copy, cx);
        self.sync_video_filters(cx);
        self.sync_filmstrip(cx);
        self.sync_encoder_options(cx);
        self.sync_image_reference(cx);
        self.sync_image_gain(cx);
        let job = self.job(cx);
        let request = job.as_ref().ok().map(Job::name_plan_request);
        self.sync_name_plan(request.as_ref().and_then(|req| req.as_ref().ok()), cx);
        self.sync_extra_options(job.as_ref().ok(), cx);
        self.sync_extra_field_message(cx);
        let can_queue = !self.source_drops.busy()
            && !self.preset_import.active()
            && job
                .as_ref()
                .is_ok_and(|job| self.extra_options_ready(job) && self.names_ready(job));
        self.sync_video_sizes(
            match &job {
                Ok(current @ Job::Video(video)) if self.extra_options_ready(current) => Some(video),
                _ => None,
            },
            cx,
        );
        self.sync_image_batch(
            match &job {
                Ok(Job::Image(image)) => Some(image),
                _ => None,
            },
            cx,
        );
        self.sync_image_preview(
            match &job {
                Ok(Job::Image(image)) if !self.show_image_crop(cx) => Some(image.clone()),
                _ => None,
            },
            window.scale_factor(),
            cx,
        );
        if self.opened.is_none() {
            self.opened = job.as_ref().ok().cloned();
        }
        let ready = self.tools.is_some();
        let accept = Button::new(if self.kind == Kind::Images {
            format!(
                "Convert {count} {}",
                if count == 1 { "image" } else { "images" }
            )
        } else {
            "Convert".into()
        })
        .id(85106)
        .variant(Variant::Default)
        .disabled(!can_queue)
        .on_click(cx.listener(|this, _, _, cx| this.accept(cx)));
        let feedback = request.as_ref().map(|request| self.name_feedback(request));
        let name_pending = matches!(feedback, Some(Ok(None)));
        let name_error = feedback
            .as_ref()
            .and_then(|feedback| feedback.as_ref().err());
        let summary = if let Some(err) = name_error {
            err.clone()
        } else if name_pending {
            "Checking output names…".into()
        } else {
            match &job {
                Ok(Job::Image(job)) => format!(
                    "{} · {} · {count} selected",
                    job.format.label(),
                    if job.lossless {
                        "Lossless".into()
                    } else {
                        format!("Quality {}", job.quality)
                    }
                ),
                Ok(Job::Video(job)) => format!(
                    "{} · {} · {}",
                    job.container.label(),
                    job.codec.label(),
                    self.media
                        .first()
                        .filter(|_| !copy)
                        .and_then(|_| self.planned_video_size(job.geometry(), cx).ok())
                        .map_or("Original size".into(), |size| format!(
                            "{} × {}",
                            size.storage.0, size.storage.1
                        ))
                ),
                Err(err) => format!("{err:#}"),
            }
        };
        let content = div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.))
                    .pb(px(8.))
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(p.text_muted)
                            .truncate()
                            .child(if self.kind == Kind::Images {
                                format!("{count} selected")
                            } else {
                                self.sources[0].display_name.clone()
                            }),
                    )
                    .child(
                        if job
                            .as_ref()
                            .ok()
                            .is_some_and(|job| Some(job) != self.base.as_ref())
                        {
                            "Custom from"
                        } else {
                            "Preset"
                        },
                    )
                    .child(
                        div()
                            .w(px(if self.kind == Kind::Video { 280. } else { 233. }))
                            .child(self.preset.clone()),
                    )
                    .child(
                        Button::new("Save preset…")
                            .id(85107)
                            .variant(Variant::Ghost)
                            .disabled(!can_queue)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Ok(job) = this.job(cx) {
                                    this.edit_preset(EditPreset::Save(Box::new(job)), window, cx);
                                }
                            })),
                    )
                    .when(self.kind == Kind::Video, |d| {
                        d.child(
                            Button::new("Import presets…")
                                .id(85112)
                                .variant(Variant::Ghost)
                                .disabled(self.saving_preset || self.preset_edit.is_some() || self.preset_import.active())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.start_preset_import(window, cx);
                                })),
                        )
                    })
                    .when_some(
                        self.selected_preset(cx)
                            .and_then(|entry| entry.id.strip_prefix("named:"))
                            .map(str::to_owned),
                        |d, name| {
                            let delete = name.clone();
                            d.child(
                                Button::new("Rename")
                                    .id(85110)
                                    .variant(Variant::Ghost)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.edit_preset(
                                            EditPreset::Rename(name.clone()),
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("Delete")
                                    .id(85111)
                                    .variant(Variant::Ghost)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.edit_preset(
                                            EditPreset::Delete(delete.clone()),
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        },
                    )
                    .child(
                        Button::new("Close")
                            .id(85102)
                            .variant(Variant::Ghost)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
                    ),
            )
            .when_some(self.preset_edit.as_ref(), |d, edit| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .child(match edit {
                            EditPreset::Save(_) => "Preset name".to_string(),
                            EditPreset::Rename(_) => "Rename preset".to_string(),
                            EditPreset::Delete(name) => format!("Delete “{name}”?"),
                        })
                        .when(!matches!(edit, EditPreset::Delete(_)), |d| {
                            d.child(div().w(px(220.)).child(self.preset_name.clone()))
                        })
                        .child(
                            Button::new(if matches!(edit, EditPreset::Delete(_)) {
                                "Delete preset"
                            } else {
                                "Save"
                            })
                            .id(85108)
                            .disabled(self.saving_preset)
                            .on_click(cx.listener(|this, _, _, cx| this.save_preset(cx))),
                        )
                        .child(
                            Button::new("Cancel edit")
                                .id(85109)
                                .variant(Variant::Ghost)
                                .disabled(self.saving_preset)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.preset_edit = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when_some(self.preset_error.as_ref(), |d, error| {
                d.child(div().text_color(p.warning).child(error.clone()))
            })
            .when(self.preset_import.active(), |d| d.child(self.render_preset_import(cx)))
            .child(self.source_strip(cx))
            .when(ready && self.kind == Kind::Video, |d| {
                d.child(self.render_video_range(copy, cx))
            })
            .when(ready, |d| {
                d.child(div().bg(p.surface).child(self.tabs.clone()))
                    .child(
                        div()
                            .flex()
                            .gap(px(18.))
                            .min_h(px(145.))
                            .child(self.settings(copy, cx))
                            .when(self.kind == Kind::Images && width >= px(660.), |d| {
                                if self.show_image_crop(cx) {
                                    d.child(self.render_image_crop(cx))
                                } else {
                                    d.child(self.render_image_preview(window.scale_factor(), cx))
                                }
                            }),
                    )
                    .when(self.kind == Kind::Images && width < px(660.), |d| {
                        if self.show_image_crop(cx) {
                            d.child(self.render_image_crop(cx))
                        } else {
                            d.child(self.render_image_preview(window.scale_factor(), cx))
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_end()
                            .gap(px(10.))
                            .p(px(9.))
                            .bg(p.surface)
                            .child(if self.kind == Kind::Images {
                                div()
                                    .w(px(176.))
                                    .child("Save to")
                                    .child(self.fields.picks["Save to"].clone())
                            } else {
                                div()
                                    .w(px(115.))
                                    .child("Container")
                                    .child(self.fields.picks["Container"].clone())
                            })
                            .when(
                                self.kind == Kind::Images && self.choice("Save to", cx) == 1,
                                |d| {
                                    d.child(
                                        div().w(px(130.)).child(self.labeled_text("Subfolder", cx)),
                                    )
                                },
                            )
                            .when(
                                self.kind == Kind::Video || self.choice("Save to", cx) == 2,
                                |d| {
                                    d.child(
                                        div().w(px(186.)).child(self.labeled_text("Folder", cx)),
                                    )
                                    .when(self.kind == Kind::Images, |d| d.child(
                                        Button::new("Browse…")
                                            .id(85112)
                                            .variant(Variant::Ghost)
                                            .on_click(cx.listener(|this, _, _, cx| this.choose_destination_folder(cx))),
                                    ))
                                },
                            )
                            .child(div().w(px(162.)).child(self.labeled_text("File name", cx)))
                            .child(
                                div()
                                    .w(px(146.))
                                    .child("If a file exists")
                                    .child(self.fields.picks["If a file exists"].clone()),
                            )
                            .when(self.kind == Kind::Images, |d| {
                                d.child(self.check(TRASH_ORIGINALS))
                            })
                            .when(
                                self.kind == Kind::Video
                                    && Container::ALL[self.choice("Container", cx)].quicktime(),
                                |d| d.child(self.check("Web optimized")),
                            )
                            .child(div().w_full().min_w_0().text_size(px(11.)).text_color(p.text_muted).truncate().child(match &feedback {
                                Some(Ok(Some(name))) => format!("Planned name · {name}     Tokens  {{name}}  {{n}}  {{date}}  {{w}}x{{h}}"),
                                _ => "Tokens  {name}  {n}  {date}  {w}x{h}     Extension added automatically".into(),
                            })),
                    )
            })
            .when(ready && self.choice("If a file exists", cx) == 1, |d| {
                d.child(div().text_color(p.warning).text_size(px(12.)).child(
                    "Overwrite moves the previous versions to Trash. Use Undo to restore them.",
                ))
            });
        div()
            .id("convert-sheet")
            .w(width)
            .max_h(height)
            .flex()
            .flex_col()
            .gap(px(12.))
            .when(ready, |d| {
                d.on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                    if xx_sys::link_dnd::from_paths(paths.paths()).is_none() {
                        this.drop_sources(paths.0.iter().cloned().collect(), cx);
                    }
                    cx.stop_propagation();
                }))
                .on_drop(cx.listener(
                    |this, files: &crate::shell::DragFiles, _, cx| {
                        this.drop_sources(files.paths(), cx);
                        cx.stop_propagation();
                    },
                ))
            })
            .child(
                div()
                    .id("convert-content")
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(content),
            )
            .when(self.source_drops.visible(), |d| {
                d.child(self.render_source_drop(cx))
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(160.))
                            .text_color(
                                if self.asking || ready && (job.is_err() || name_error.is_some()) {
                                    p.warning
                                } else {
                                    p.text_muted
                                },
                            )
                            .child(if self.asking {
                                "Close and lose your changes to these settings?".into()
                            } else {
                                summary
                            }),
                    )
                    .when(self.asking, |d| {
                        d.child(Button::new("Keep editing").id(85113).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.asking = false;
                                cx.notify();
                            },
                        )))
                        .child(
                            Button::new("Discard changes")
                                .id(85114)
                                .variant(Variant::Destructive)
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
                        )
                    })
                    .when(!self.asking, |d| {
                        d.child(
                            Button::new("Cancel")
                                .id(85104)
                                .variant(Variant::Ghost)
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
                        )
                        .child(
                            Button::new("Add to queue")
                                .id(85105)
                                .disabled(!can_queue)
                                .on_click(cx.listener(|this, _, _, cx| this.accept(cx))),
                        )
                        .child(accept)
                    }),
            )
    }
}

/// Settings that can't be read (a field with a typo in it) were changed: the preset's could be.
fn settings_changed(opened: Option<&Job>, now: Option<&Job>) -> bool {
    opened.is_some() && opened != now
}

fn index_of<T: PartialEq, const N: usize>(items: [T; N], selected: T) -> usize {
    items
        .iter()
        .position(|item| *item == selected)
        .unwrap_or_default()
}

fn number(input: &str, min: u32, max: u32, label: &str) -> anyhow::Result<Option<u32>> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    let value = input
        .parse()
        .ok()
        .filter(|x| (min..=max).contains(x))
        .ok_or_else(|| anyhow::anyhow!("{label} must be {min}–{max}"))?;
    Ok(Some(value))
}

fn time(ms: u64) -> String {
    let s = ms / 1000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        s / 3600,
        s / 60 % 60,
        s % 60,
        ms % 1000
    )
}

fn parse_time(input: &str) -> Option<Option<u64>> {
    let input = input.trim();
    if input.is_empty() {
        return Some(None);
    }
    let (hours, remaining) = input.split_once(':')?;
    let (minutes, remaining) = remaining.split_once(':')?;
    let (seconds, millis) = remaining.split_once('.').unwrap_or((remaining, "0"));
    if [hours, minutes, seconds, millis]
        .into_iter()
        .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let (hours, minutes, seconds) = (
        hours.parse::<u64>().ok()?,
        minutes.parse::<u64>().ok()?,
        seconds.parse::<u64>().ok()?,
    );
    if minutes >= 60 || seconds >= 60 || millis.len() > 3 {
        return None;
    }
    let fraction = millis.parse::<u64>().ok()? * 10_u64.pow(3 - millis.len() as u32);
    Some(Some(
        hours
            .checked_mul(3_600_000)?
            .checked_add(minutes * 60_000 + seconds * 1000 + fraction)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_change_from_the_preset_is_an_edit() {
        let preset = Kind::Images.default_job();
        let other = Job::Image(xx_convert::image_preset(1));
        assert!(!settings_changed(Some(&preset), Some(&preset)));
        assert!(settings_changed(Some(&preset), Some(&other)));
        assert!(settings_changed(Some(&preset), None), "a typo");
        assert!(!settings_changed(None, None), "still opening");
        assert!(!settings_changed(None, Some(&preset)));
    }

    #[test]
    fn video_times_are_checked_and_round_trip() {
        assert_eq!(parse_time(""), Some(None));
        assert_eq!(parse_time("00:00:02.05"), Some(Some(2050)));
        assert_eq!(parse_time("00:60:00"), None);
        assert_eq!(parse_time("00:00:00.0001"), None);
        assert_eq!(parse_time(&time(12_303_456)), Some(Some(12_303_456)));
    }
}
