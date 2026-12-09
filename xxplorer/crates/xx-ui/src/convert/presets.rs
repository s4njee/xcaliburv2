use std::path::PathBuf;
use std::sync::Mutex;

use gpui::{App, Global};
use xx_convert::{Job, Presets, Tools};

use super::Kind;

#[derive(Default)]
pub(super) struct Catalog(pub Presets);
impl Global for Catalog {}

struct Capabilities(&'static Tools);
impl Global for Capabilities {}

#[derive(Clone)]
pub(crate) struct Entry {
    pub id: String,
    pub label: String,
    pub group: Option<String>,
    pub job: Job,
    pub available: bool,
}

impl Entry {
    pub(crate) fn menu_label(&self) -> String {
        self.group
            .as_deref()
            .and_then(|group| group.strip_prefix("Hardware · "))
            .map_or_else(
                || self.label.clone(),
                |gpu| format!("{} · {gpu}", self.label),
            )
    }
}

pub(super) fn path() -> PathBuf {
    xx_desktop::xdg::config_home().join("xxplorer/convert-presets.toml")
}

pub(crate) fn init(cx: &mut App) {
    let detect = cx.background_executor().spawn(async { Tools::cached() });
    cx.spawn(async move |cx| {
        let tools = detect.await;
        cx.update(|cx| cx.set_global(Capabilities(tools)));
    })
    .detach();
    let read = cx
        .background_executor()
        .spawn(async { Presets::load(&path()) });
    cx.spawn(async move |cx| match read.await {
        Ok(book) => cx.update(|cx| {
            if !cx.has_global::<Catalog>() {
                cx.set_global(Catalog(book));
            }
        }),
        Err(error) => tracing::warn!("{error:#}"),
    })
    .detach();
}

pub(super) fn entries(kind: Kind, book: &Presets, tools: Option<&Tools>) -> Vec<Entry> {
    let available = |job: &Job| match job {
        Job::Image(image) => tools.is_none_or(|tools| tools.image_available(image.format)),
        Job::Video(video) => tools.is_some_and(|tools| video.preset_available(tools)),
    };
    let mut entries: Vec<_> = match kind {
        Kind::Images => xx_convert::IMAGE_PRESETS
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let job = Job::Image(xx_convert::image_preset(i));
                Entry {
                    id: format!("builtin:{i}"),
                    label: label.to_string(),
                    group: None,
                    available: available(&job),
                    job,
                }
            })
            .collect(),
        Kind::Video => tools
            .into_iter()
            .flat_map(xx_convert::video_presets)
            .map(|preset| {
                let job = Job::video(preset.settings);
                Entry {
                    id: preset.id,
                    label: preset.label,
                    group: Some(preset.group),
                    available: available(&job),
                    job,
                }
            })
            .collect(),
    };
    entries.extend(
        book.named
            .iter()
            .filter(|p| kind.matches(&p.settings))
            .map(|p| Entry {
                id: format!("named:{}", p.name),
                label: p.name.clone(),
                group: Some("Saved presets".into()),
                job: p.settings.clone(),
                available: available(&p.settings),
            }),
    );
    entries
}

pub(super) fn edit(
    change: impl FnOnce(&mut Presets) -> anyhow::Result<()>,
) -> anyhow::Result<Presets> {
    static WRITER: Mutex<()> = Mutex::new(());
    let _lock = WRITER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let path = path();
    let previous = Presets::load(&path)?;
    let mut after = previous.clone();
    change(&mut after)?;
    if after != previous {
        after.save(&path)?;
    }
    Ok(after)
}

fn with_catalog<T>(cx: &App, read: impl FnOnce(&Presets, Option<&Tools>) -> T) -> T {
    let blank = Presets::default();
    let book = cx
        .try_global::<Catalog>()
        .map_or(&blank, |catalog| &catalog.0);
    read(book, cx.try_global::<Capabilities>().map(|tools| tools.0))
}

pub(crate) fn lookup(kind: Kind, id: &str, cx: &App) -> Option<Entry> {
    with_catalog(cx, |book, tools| entries(kind, book, tools))
        .into_iter()
        .find(|entry| entry.id == id && entry.available)
}

pub(crate) fn quick(kind: Kind, cx: &App) -> Vec<Entry> {
    with_catalog(cx, |book, tools| recent(kind, book, tools))
}

fn recent(kind: Kind, book: &Presets, tools: Option<&Tools>) -> Vec<Entry> {
    let entries = entries(kind, book, tools);
    let recent = if kind == Kind::Images {
        &book.recent_images
    } else {
        &book.recent_video
    };
    let mut quick: Vec<Entry> = Vec::new();
    for entry in recent
        .iter()
        .filter_map(|id| entries.iter().find(|entry| entry.id == *id))
        // Hardware remains opt-in even in the menu fallback. A hardware preset
        // used explicitly still appears in recents.
        .chain(
            entries
                .iter()
                .filter(|entry| !entry.id.starts_with("hardware:")),
        )
        .filter(|entry| entry.available)
    {
        if !quick.iter().any(|item| item.id == entry.id) {
            quick.push(entry.clone());
        }
        if quick.len() == 3 {
            break;
        }
    }
    quick
}

pub(crate) fn note(kind: Kind, id: String, cx: &mut App) {
    let save = cx.background_executor().spawn(async move {
        edit(|book| {
            book.note(kind == Kind::Images, id);
            Ok(())
        })
    });
    cx.spawn(async move |cx| match save.await {
        Ok(book) => cx.update(|cx| cx.set_global(Catalog(book))),
        Err(error) => tracing::warn!("{error:#}"),
    })
    .detach();
}
