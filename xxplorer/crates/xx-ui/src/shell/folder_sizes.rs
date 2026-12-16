//! What folders show in the Size column and under their icons (settings S4): how many items
//! they hold, the size of what is inside, or nothing. Both are worked out in the background;
//! sizes are cached per folder (`xx_core::folder_size`), skip network drives unless previews of
//! network files are on, and stop when the folder is left.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};

use gpui::{AppContext, Context};
use xx_core::config::FolderSize;
use xx_core::folder_size::{cache, measurable};
use xx_core::{Column, SortKey};

use super::Shell;

impl Shell {
    fn sorted_by_size(&self) -> bool {
        self.settings.sort.key == SortKey::Column(Column::Size)
    }

    /// Measures the listed folders that have nothing for the setting yet.
    pub(super) fn measure_children(&mut self, cx: &mut Context<Self>) {
        let mode = self.settings.sort.folder_size;
        let mut dirs = Vec::new();
        self.listing.update_entries(|e| {
            let missing = match mode {
                FolderSize::Items => e.child_count.is_none(),
                FolderSize::Size => e.dir_size.is_none(),
                FolderSize::None => false,
            };
            if e.is_dir && missing {
                dirs.push(e.path.clone());
            }
            false
        });
        self.measure_folders(dirs, cx);
    }

    /// Measures `dirs` (new or changed folders) as the setting says.
    pub(super) fn measure_folders(&mut self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        match self.settings.sort.folder_size {
            FolderSize::Items => self.count_directories(dirs, cx),
            FolderSize::Size => self.size_directories(dirs, cx),
            FolderSize::None => {}
        }
    }

    /// The setting changed: drop what the other choice showed and measure again.
    pub(super) fn folder_size_changed(&mut self, cx: &mut Context<Self>) {
        let mode = self.settings.sort.folder_size;
        let by_size = self.sorted_by_size();
        self.listing.update_entries(|e| {
            if mode != FolderSize::Items {
                e.child_count = None;
            }
            if mode != FolderSize::Size {
                e.dir_size = None;
            }
            by_size && e.is_dir
        });
        self.measure_children(cx);
        cx.notify();
    }

    fn size_directories(&self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        if dirs.is_empty() {
            return;
        }
        let modified: HashMap<PathBuf, Option<SystemTime>> = self
            .listing
            .entries()
            .iter()
            .filter(|e| e.is_dir)
            .map(|e| (e.path.clone(), e.modified))
            .collect();
        let dirs: Vec<(PathBuf, Option<SystemTime>)> = dirs
            .into_iter()
            .map(|d| {
                let at = modified.get(&d).copied().flatten();
                (d, at)
            })
            .collect();
        let generation = self.generation;
        let cancel = self.cancel.clone();
        let network = crate::settings::previews(cx).remote;
        let (tx, rx) = async_channel::unbounded::<Vec<(PathBuf, u64)>>();
        cx.background_spawn(async move {
            let mut out = Vec::new();
            let mut last = Instant::now();
            for (dir, at) in dirs {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let bytes = match cache().get(&dir, at) {
                    Some(bytes) => bytes,
                    None => {
                        if !measurable(&dir, network) {
                            continue;
                        }
                        let total =
                            xx_du::total_size(std::slice::from_ref(&dir), 0, &cancel, |_| {});
                        // Left before it finished: a partial total is no size.
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        if total.unreadable > 0 && total.files == 0 && total.dirs == 0 {
                            continue;
                        }
                        cache().put(&dir, at, total.bytes);
                        total.bytes
                    }
                };
                out.push((dir, bytes));
                if last.elapsed() > Duration::from_millis(100) {
                    last = Instant::now();
                    if tx.send_blocking(std::mem::take(&mut out)).is_err() {
                        return;
                    }
                }
            }
            let _ = tx.send_blocking(out);
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(sizes) = rx.recv().await {
                let sizes: HashMap<PathBuf, u64> = sizes.into_iter().collect();
                let alive = this
                    .update(cx, |this, cx| {
                        if this.generation != generation
                            || this.settings.sort.folder_size != FolderSize::Size
                        {
                            return false;
                        }
                        let by_size = this.sorted_by_size();
                        this.listing.update_entries(|e| match sizes.get(&e.path) {
                            Some(&bytes) => {
                                e.dir_size = Some(bytes);
                                by_size
                            }
                            None => false,
                        });
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    return;
                }
            }
        })
        .detach();
    }
}
