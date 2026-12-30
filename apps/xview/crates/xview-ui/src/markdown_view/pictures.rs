//! Pictures in a document. Each is decoded by the same separate process as a photo.
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use gpui::{Context, RenderImage, Task, Window};

use super::MarkdownReader;
use crate::{desktop, loader, picture};

/// Bitmaps kept in memory. The ones on screen stay even if they are larger.
const MAX_BYTES: usize = 192 << 20;

enum Bitmap {
    Loading,
    Ready(Arc<RenderImage>, usize),
    /// Freed because it was out of view.
    Dropped,
    Failed(String),
}

struct Entry {
    bitmap: Bitmap,
    size: Option<[f32; 2]>,
    revision: Option<desktop::Revision>,
    last_frame: u64,
}

/// What to draw for a picture.
pub(super) enum Shown {
    /// The size is known if it was on screen before.
    Loading(Option<[f32; 2]>),
    Ready(Arc<RenderImage>, [f32; 2]),
    Failed(String),
}

pub(super) struct Pictures {
    executable: PathBuf,
    loader: Option<mpsc::Sender<loader::Job>>,
    entries: HashMap<PathBuf, Entry>,
    frame: u64,
    cancelled: Arc<AtomicBool>,
}

impl Pictures {
    pub fn new(executable: PathBuf) -> Self {
        Self {
            executable,
            loader: None,
            entries: HashMap::new(),
            frame: 0,
            cancelled: Default::default(),
        }
    }

    pub fn begin_frame(&mut self) {
        self.frame += 1;
    }

    /// The pictures whose files are different now.
    pub fn changed(&self, cx: &Context<MarkdownReader>) -> Task<Vec<PathBuf>> {
        let known: Vec<_> = self
            .entries
            .iter()
            .map(|(path, entry)| (path.clone(), entry.revision))
            .collect();
        cx.background_executor().spawn(async move {
            known
                .into_iter()
                .filter(|(path, revision)| {
                    revision.is_none() || desktop::revision(path) != *revision
                })
                .map(|(path, _)| path)
                .collect()
        })
    }

    pub fn forget(&mut self, paths: &[PathBuf], window: &mut Window) {
        for path in paths {
            // One that is still loading reads the file as it is now.
            if self
                .entries
                .get(path)
                .is_some_and(|entry| !matches!(entry.bitmap, Bitmap::Loading))
                && let Some(entry) = self.entries.remove(path)
            {
                entry.release(window);
            }
        }
    }

    pub fn release(&mut self, window: &mut Window) {
        self.cancelled.store(true, Ordering::Relaxed);
        for (_, entry) in self.entries.drain() {
            entry.release(window);
        }
    }

    fn make_room(&mut self, window: &mut Window) {
        let size = |entry: &Entry| match entry.bitmap {
            Bitmap::Ready(_, bytes) => bytes,
            _ => 0,
        };
        let mut total: usize = self.entries.values().map(size).sum();
        while total > MAX_BYTES {
            let oldest = self
                .entries
                .values_mut()
                .filter(|entry| size(entry) > 0 && entry.last_frame + 1 < self.frame)
                .min_by_key(|entry| entry.last_frame);
            let Some(entry) = oldest else { return };
            total -= size(entry);
            if let Bitmap::Ready(image, _) = std::mem::replace(&mut entry.bitmap, Bitmap::Dropped) {
                let _ = window.drop_image(image);
            }
        }
    }
}

impl Entry {
    fn release(self, window: &mut Window) {
        if let Bitmap::Ready(image, _) = self.bitmap {
            let _ = window.drop_image(image);
        }
    }
}

impl MarkdownReader {
    /// The picture in `path` for `block`. The first call starts to load it.
    pub(super) fn picture(
        &mut self,
        path: PathBuf,
        block: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Shown {
        let frame = self.pictures.frame;
        let mut size = None;
        if let Some(entry) = self.pictures.entries.get_mut(&path) {
            entry.last_frame = frame;
            size = entry.size;
            match &entry.bitmap {
                Bitmap::Loading => return Shown::Loading(size),
                Bitmap::Failed(error) => return Shown::Failed(error.clone()),
                Bitmap::Ready(image, _) => {
                    return Shown::Ready(image.clone(), size.unwrap_or([1.; 2]));
                }
                Bitmap::Dropped => {}
            }
        }
        let bitmap = match self.load_picture(path.clone(), block, window, cx) {
            Ok(()) => Bitmap::Loading,
            Err(error) => Bitmap::Failed(error),
        };
        self.pictures.entries.insert(
            path,
            Entry {
                bitmap,
                size,
                revision: None,
                last_frame: frame,
            },
        );
        Shown::Loading(size)
    }

    fn load_picture(
        &mut self,
        path: PathBuf,
        block: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let pictures = &mut self.pictures;
        if pictures.loader.is_none() {
            let loader = loader::start(pictures.executable.clone());
            pictures.loader = Some(loader.map_err(|error| error.to_string())?);
        }
        let (result, updates) = async_channel::bounded(2);
        let cancelled = Arc::new(AtomicBool::new(false));
        let job = loader::Job {
            path: path.clone(),
            edit: Default::default(),
            view: 0,
            cancelled: cancelled.clone(),
            result,
        };
        let is_sent = pictures
            .loader
            .as_ref()
            .is_some_and(|l| l.send(job).is_ok());
        if !is_sent {
            return Err("Image loader stopped".into());
        }
        let released = pictures.cancelled.clone();
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            let file = path.clone();
            let revision = cx
                .background_executor()
                .spawn(async move { desktop::revision(&file) })
                .await;
            let update = updates.recv().await;
            // The overview has enough detail for a column of text.
            cancelled.store(true, Ordering::Relaxed);
            if released.load(Ordering::Relaxed) {
                return;
            }
            let _ = this.update_in(cx, |reader, window, cx| {
                let Some(entry) = reader.pictures.entries.get_mut(&path) else {
                    return;
                };
                entry.revision = revision;
                entry.bitmap = match update {
                    Ok(loader::Update::Overview(overview)) => {
                        let (width, height) = overview.dimensions;
                        entry.size = Some([width as f32, height as f32]);
                        let bytes = overview.bitmap.as_raw().len();
                        Bitmap::Ready(picture::render_image(overview.bitmap), bytes)
                    }
                    Ok(loader::Update::Finished(Err(_))) if entry.revision.is_none() => {
                        Bitmap::Failed("file not found".into())
                    }
                    Ok(loader::Update::Finished(Err(error))) => Bitmap::Failed(error),
                    _ => Bitmap::Failed("Image loader stopped".into()),
                };
                // Other blocks that show it are measured when they come into view.
                if generation == reader.generation {
                    reader.list.remeasure_items(block..block + 1);
                } else {
                    reader.list.remeasure();
                }
                reader.pictures.make_room(window);
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }
}
