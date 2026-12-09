//! Demand-driven archive thumbnails. A grid asks only for its visible rows.

use std::{collections::HashMap, io::Cursor, ops::Range, sync::Arc};

use gpui::{
    AnyElement, App, Bounds, Context, IntoElement, Pixels, Point, RenderImage,
    UniformListDecoration, WeakEntity, Window, div, prelude::*,
};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use xt_core::{
    browse::{ArchiveSession, EntryId, EntryRow},
    engine::{browse::EntryKind, cancel::CancelToken},
    state::ViewMode,
};

use crate::browser::{Browser, Tab};

const INPUT_LIMIT: usize = 32 * 1024 * 1024;
const PIXEL_BYTES_LIMIT: u64 = 96 * 1024 * 1024;
const CACHE_BUDGET: usize = 64 * 1024 * 1024;
const CACHE_ENTRIES: usize = 512;
const MAX_DEMAND: usize = 192;
const WORKERS: usize = 2;
const THUMB_EDGE: u32 = 192;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct Key {
    tab: u64,
    revision: u64,
    entry: EntryId,
}

impl Key {
    pub(crate) fn for_row(tab: &Tab, row: &EntryRow) -> Option<Self> {
        if row.kind != EntryKind::File
            || row.folder
            || row.unsafe_name.is_some()
            || row.encrypted == Some(true)
            || row.size > INPUT_LIMIT as u64
            || row.size == 0
            || !image_name(&row.name)
        {
            return None;
        }
        Some(Self {
            tab: tab.id,
            revision: tab.archive_revision,
            entry: row.entry?,
        })
    }
}

fn image_name(name: &str) -> bool {
    let Some((_, suffix)) = name.rsplit_once('.') else {
        return false;
    };
    [
        "png", "jpg", "jpeg", "jpe", "gif", "webp", "bmp", "tiff", "tif", "ico", "qoi", "pnm",
        "ppm", "pgm",
    ]
    .iter()
    .any(|hint| suffix.eq_ignore_ascii_case(hint))
}

// Adapted from xxplorer crates/xx-ui/src/image_lru.rs @ c53afb29f2a7d11389812b5275e2858875dc9576.
// Archive members are not GPUI resources. Own the decode jobs and charge both
// decoded pixels and unavailable results so even a bad image library is bounded.
#[derive(Default)]
pub(crate) struct Thumbnails {
    slots: HashMap<Key, Slot>,
    bytes: usize,
    tick: u64,
    desired: Vec<Key>,
    in_flight: HashMap<Key, CancelToken>,
}

struct Slot {
    image: Option<Arc<RenderImage>>,
    bytes: usize,
    last_used: u64,
}

impl Thumbnails {
    pub(crate) fn clear_demand(&mut self) {
        self.desired.clear();
        for token in self.in_flight.values() {
            token.cancel();
        }
    }

    pub(crate) fn image(&self, key: Key) -> Option<Arc<RenderImage>> {
        self.slots.get(&key)?.image.clone()
    }

    #[cfg(test)]
    pub(crate) fn cached(&self, key: Key) -> bool {
        self.slots.contains_key(&key)
    }

    fn set_demand(&mut self, desired: Vec<Key>) {
        if self.desired == desired {
            return;
        }
        self.tick += 1;
        for key in &desired {
            if let Some(slot) = self.slots.get_mut(key) {
                slot.last_used = self.tick;
            }
        }
        for (key, token) in &self.in_flight {
            if !desired.contains(key) {
                token.cancel();
            }
        }
        self.desired = desired;
    }

    fn complete(&mut self, key: Key, image: Option<Arc<RenderImage>>) -> Vec<Arc<RenderImage>> {
        let bytes = image
            .as_ref()
            .and_then(|image| image.as_bytes(0))
            .map_or(0, <[u8]>::len);
        let old = self.slots.insert(
            key,
            Slot {
                image,
                bytes,
                last_used: self.tick,
            },
        );
        self.bytes = self.bytes + bytes - old.as_ref().map_or(0, |slot| slot.bytes);
        let mut retired: Vec<_> = old.and_then(|slot| slot.image).into_iter().collect();
        while self.bytes > CACHE_BUDGET || self.slots.len() > CACHE_ENTRIES {
            // The maximum visible demand fits in the cache without eviction.
            let Some((&victim, _)) = self
                .slots
                .iter()
                .filter(|(key, _)| !self.desired.contains(key))
                .min_by_key(|(_, slot)| slot.last_used)
            else {
                break;
            };
            let slot = self
                .slots
                .remove(&victim)
                .expect("known thumbnail cache key");
            self.bytes -= slot.bytes;
            retired.extend(slot.image);
        }
        retired
    }
}

impl Drop for Thumbnails {
    fn drop(&mut self) {
        self.clear_demand();
    }
}

pub(crate) struct VisibleThumbnails {
    browser: WeakEntity<Browser>,
    tab: u64,
    epoch: u64,
    columns: usize,
}

impl VisibleThumbnails {
    pub(crate) fn new(browser: WeakEntity<Browser>, tab: &Tab) -> Self {
        Self {
            browser,
            tab: tab.id,
            epoch: tab.view_epoch,
            columns: tab.visual_columns,
        }
    }
}

impl UniformListDecoration for VisibleThumbnails {
    fn compute(
        &self,
        visible_rows: Range<usize>,
        _: Bounds<Pixels>,
        _: Point<Pixels>,
        _: Pixels,
        _: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        // Unlike the render_range callback this runs only for visible rows,
        // not for GPUI's sizing probe of the first row on every scroll frame.
        let browser = self.browser.clone();
        let tab = self.tab;
        let epoch = self.epoch;
        let visible = visible_rows.start * self.columns..visible_rows.end * self.columns;
        window.defer(cx, move |window, cx| {
            let _ = browser.update(cx, |browser, cx| {
                browser.thumbnail_demand(tab, epoch, visible, window, cx);
            });
        });
        div().into_any_element()
    }
}

impl Browser {
    fn thumbnail_demand(
        &mut self,
        id: u64,
        epoch: u64,
        visible: Range<usize>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab().filter(|tab| {
            tab.id == id && tab.view_epoch == epoch && tab.mode == ViewMode::Thumbnails
        }) else {
            return;
        };
        let range = visible.start.min(tab.view.rows.len())..visible.end.min(tab.view.rows.len());
        let desired = tab.view.rows[range]
            .iter()
            .filter_map(|row| Key::for_row(tab, row))
            .take(MAX_DEMAND)
            .collect();
        self.thumbnails.set_demand(desired);
        self.pump_thumbnails(window, cx);
    }

    fn pump_thumbnails(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.thumbnails.in_flight.len() >= WORKERS {
            return;
        }
        let Some(tab) = self.tab().filter(|tab| tab.mode == ViewMode::Thumbnails) else {
            return;
        };
        let Some(archive) = tab.session().cloned() else {
            return;
        };
        let tab_id = tab.id;
        let revision = tab.archive_revision;
        while self.thumbnails.in_flight.len() < WORKERS {
            let Some(key) = self.thumbnails.desired.iter().copied().find(|key| {
                key.tab == tab_id
                    && key.revision == revision
                    && !self.thumbnails.slots.contains_key(key)
                    && !self.thumbnails.in_flight.contains_key(key)
            }) else {
                break;
            };
            let token = CancelToken::new();
            self.thumbnails.in_flight.insert(key, token.clone());
            let archive = archive.clone();
            cx.spawn_in(window, async move |this, cx| {
                let worker_token = token.clone();
                let image = cx
                    .background_spawn(async move {
                        member_thumbnail(&archive, key.entry, &worker_token)
                    })
                    .await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.thumbnails.in_flight.remove(&key);
                    if !token.is_cancelled() {
                        let retired = this.thumbnails.complete(key, image);
                        for image in retired {
                            cx.drop_image(image, Some(window));
                        }
                        cx.notify();
                    }
                    this.pump_thumbnails(window, cx);
                });
            })
            .detach();
        }
    }
}

fn member_thumbnail(
    archive: &ArchiveSession,
    entry: EntryId,
    token: &CancelToken,
) -> Option<Arc<RenderImage>> {
    let bytes = archive
        .read_small_member(entry, INPUT_LIMIT, token)
        .ok()??;
    decode(&bytes, token)
}

fn decode(bytes: &[u8], token: &CancelToken) -> Option<Arc<RenderImage>> {
    if token.is_cancelled() {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(10_000);
    limits.max_image_height = Some(10_000);
    limits.max_alloc = Some(PIXEL_BYTES_LIMIT);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    if decoder.total_bytes() > PIXEL_BYTES_LIMIT || token.is_cancelled() {
        return None;
    }
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    if token.is_cancelled() {
        return None;
    }
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    let mut rgba = image.thumbnail(THUMB_EDGE, THUMB_EDGE).into_rgba8();
    // Ported from xxplorer crates/xx-ui/src/shell/rich_preview.rs @ c53afb29f2a7d11389812b5275e2858875dc9576.
    // GPUI uploads BGRA textures, whereas image decodes RGBA.
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    (!token.is_cancelled()).then(|| Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: usize) -> Key {
        Key {
            tab: 1,
            revision: 1,
            entry: EntryId(n as u32),
        }
    }

    #[test]
    fn thumbnail_cache_evicts_old_pixels_and_bounds_negative_entries() {
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(THUMB_EDGE, THUMB_EDGE),
        )]));
        let mut cache = Thumbnails::default();
        cache.complete(key(0), Some(image.clone()));
        let older = key(1);
        cache.complete(older, Some(image.clone()));
        let mut retired = 0;
        for n in 2..515 {
            cache.set_demand(vec![key(0), key(n)]);
            retired += cache.complete(key(n), Some(image.clone())).len();
        }
        assert!(cache.bytes <= CACHE_BUDGET);
        assert!(retired > 0);
        assert!(cache.image(key(0)).is_some());
        assert!(!cache.cached(older));

        let mut cache = Thumbnails::default();
        cache.complete(key(0), None);
        for n in 1..CACHE_ENTRIES + 5 {
            cache.set_demand(vec![key(0), key(n)]);
            cache.complete(key(n), None);
        }
        assert_eq!(cache.slots.len(), CACHE_ENTRIES);
        assert_eq!(cache.bytes, 0);
        assert!(cache.cached(key(0)));
        assert!(!cache.cached(key(1)));
    }

    #[test]
    fn leaving_the_view_cancels_unneeded_work() {
        let mut cache = Thumbnails::default();
        let prior = CancelToken::new();
        let current = CancelToken::new();
        cache.in_flight.insert(key(1), prior.clone());
        cache.in_flight.insert(key(2), current.clone());
        cache.set_demand(vec![key(2)]);
        assert!(prior.is_cancelled());
        assert!(!current.is_cancelled());
        cache.clear_demand();
        assert!(current.is_cancelled());
    }
}
