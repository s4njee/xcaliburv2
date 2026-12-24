//! A byte-bounded LRU for decoded images (plan §6.3: "LRU of decoded textures bounded by
//! bytes, default 256 MB"). GPUI's default cache keeps every image for the life of the app,
//! which grows without bound while browsing a photo library.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    App, AppContext, Entity, Global, ImageCache, ImageCacheError, ImageCacheItem, RenderImage,
    Resource, Window,
};

/// Default budget for decoded image bytes (RGBA).
pub const DEFAULT_BUDGET: usize = 256 * 1024 * 1024;
/// Loads this recent are never evicted: they're what is being painted now.
const PROTECTED: u64 = 256;

struct Slot {
    item: ImageCacheItem,
    last: u64,
    bytes: usize,
}

pub struct LruImageCache {
    slots: HashMap<u64, Slot>,
    tick: u64,
    bytes: usize,
    budget: usize,
}

struct Shared(Entity<LruImageCache>);
impl Global for Shared {}

fn key(resource: &Resource) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    resource.hash(&mut h);
    h.finish()
}

fn image_bytes(image: &RenderImage) -> usize {
    let mut total = 0;
    let mut frame = 0;
    while let Some(bytes) = image.as_bytes(frame) {
        total += bytes.len();
        frame += 1;
    }
    total
}

impl LruImageCache {
    pub fn new(budget: usize, cx: &mut App) -> Entity<Self> {
        let e = cx.new(|_| Self {
            slots: HashMap::new(),
            tick: 0,
            bytes: 0,
            budget,
        });
        cx.observe_release(&e, |cache, cx| {
            for (_, slot) in cache.slots.drain() {
                if let Some(Ok(image)) = slot.item.get() {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        e
    }

    /// The app-wide cache all views draw images through.
    pub fn shared(cx: &mut App) -> Entity<Self> {
        if let Some(s) = cx.try_global::<Shared>() {
            return s.0.clone();
        }
        let e = Self::new(DEFAULT_BUDGET, cx);
        cx.set_global(Shared(e.clone()));
        e
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// The file at `path` is another picture now: read it again when it is next drawn.
    pub fn forget(&mut self, path: PathBuf, cx: &mut App) {
        if let Some(slot) = self.slots.remove(&key(&Resource::Path(path.into()))) {
            self.bytes -= slot.bytes;
            if let Some(Ok(image)) = slot.item.get() {
                cx.drop_image(image, None);
            }
        }
    }

    fn evict(&mut self, keep: u64, window: &mut Window, cx: &mut App) {
        while self.bytes > self.budget {
            let floor = self.tick.saturating_sub(PROTECTED);
            let Some((&victim, _)) = self
                .slots
                .iter()
                .filter(|(k, s)| **k != keep && s.bytes > 0 && s.last < floor)
                .min_by_key(|(_, s)| s.last)
            else {
                return; // everything left is in use
            };
            if let Some(slot) = self.slots.remove(&victim) {
                self.bytes -= slot.bytes;
                if let Some(Ok(image)) = slot.item.get() {
                    cx.drop_image(image, Some(window));
                }
            }
        }
    }
}

/// Something deferred is drawn after the window, and so outside its cache: put this around it.
pub fn within(cx: &mut App) -> gpui::ImageCacheElement {
    gpui::image_cache(LruImageCache::shared(cx))
}

impl ImageCache for LruImageCache {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        self.tick += 1;
        let k = key(resource);
        let tick = self.tick;
        let slot = self.slots.entry(k).or_insert_with(|| Slot {
            item: ImageCacheItem::new(resource, cx),
            last: tick,
            bytes: 0,
        });
        slot.last = tick;
        let result = slot.item.use_image(window);
        if slot.bytes == 0
            && let Some(Ok(image)) = &result
        {
            slot.bytes = image_bytes(image).max(1);
            self.bytes += slot.bytes;
            self.evict(k, window, cx);
        }
        result
    }
}
