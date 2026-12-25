//! The Owner column on Windows (WIN-P04). An owner isn't in a folder's listing: each item is opened
//! for it, and the account's name may come from another computer. So they are read in the
//! background, and only while the column is shown or sorted on.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context};
use xx_core::{Column, SortKey, ViewMode};

use super::Shell;

impl Shell {
    fn wants_owners(&self) -> bool {
        (cfg!(windows) || cfg!(test))
            && (self.settings.sort.key == SortKey::Column(Column::Owner)
                || (self.settings.mode == ViewMode::List
                    && self.settings.columns.contains(&Column::Owner)))
    }

    /// Ask for the owners that aren't known yet, shown items first. They arrive every 100 ms.
    pub(super) fn load_owners(&mut self, cx: &mut Context<Self>) {
        if !self.wants_owners() || self.listing.loading {
            return;
        }
        let mut todo: Vec<PathBuf> = (self.listing.entries().iter())
            .filter(|e| e.owner_name.is_none())
            .map(|e| e.path.clone())
            .collect();
        let shown: std::collections::HashSet<PathBuf> = todo.iter().cloned().collect();
        self.listing.update_entries(|e| {
            if e.owner_name.is_none() && !shown.contains(&e.path) {
                todo.push(e.path.clone());
            }
            false
        });
        if todo.is_empty() {
            return;
        }
        // Another call starts over with what is still missing.
        self.owners_generation += 1;
        let asked = self.owners_generation;
        let generation = self.generation;
        let cancel = self.cancel.clone();
        let (tx, rx) = async_channel::bounded::<HashMap<PathBuf, Arc<str>>>(4);
        cx.background_spawn(async move {
            let (mut batch, mut sent) = (HashMap::new(), Instant::now());
            for path in todo {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let name = xx_sys::owner::name(&path);
                batch.insert(path, name);
                if sent.elapsed() > Duration::from_millis(100) {
                    sent = Instant::now();
                    if tx.send(std::mem::take(&mut batch)).await.is_err() {
                        return;
                    }
                }
            }
            let _ = tx.send(batch).await;
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(found) = rx.recv().await {
                let alive = this
                    .update(cx, |this, cx| {
                        if this.generation != generation || this.owners_generation != asked {
                            return false;
                        }
                        let resort = this.listing.sort().key == SortKey::Column(Column::Owner);
                        this.listing.update_entries(|e| match found.get(&e.path) {
                            Some(name) => {
                                e.owner_name = Some(name.clone());
                                resort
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
