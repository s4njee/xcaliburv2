//! Recursive search (plan §6.8, M7). Typing in the header's field still filters the folder;
//! Enter (or Ctrl+Shift+F) searches everything below it with `xx-search`'s query language.
//! Results stream into the list view with a Path column; Escape, an empty field or opening a
//! folder ends the search. The folder's own view settings are never changed by it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use gpui::{AppContext, Context};
use xx_core::{Column, Entry, ViewMode};
use xx_search::index::{Backend, Plan};

use super::{Shell, annotate};
use crate::Desktop;

/// What Recent shows (M7): files, or the folders they're in and folders apps recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Recents {
    Files,
    Locations,
}

impl Recents {
    /// How `Locations` names the view.
    pub(super) fn token(self) -> &'static str {
        match self {
            Recents::Files => "recent:files",
            Recents::Locations => "recent:locations",
        }
    }
}

/// What answers a search (plan §6.8, M8): a walk of the folder or a desktop index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum Source {
    /// Not decided yet (the indexes are looked up off the UI thread).
    #[default]
    Pending,
    /// A walk. With an index chosen in Settings, why it couldn't answer.
    Walk { why: Option<String> },
    /// Baloo or plocate, and when plocate's database was written.
    Index {
        backend: Backend,
        updated: Option<SystemTime>,
    },
}

/// What the search thread sends: how it searches, then results as they come.
enum Found {
    Source(Source),
    Batch(Vec<Entry>),
}

/// A running or finished search of the current folder, or a Recent view.
pub(super) struct SearchRun {
    /// The query, or a Recent view's token.
    pub text: String,
    pub recent: Option<Recents>,
    pub cancel: Arc<AtomicBool>,
    pub started: Instant,
    /// Set when the walk ends: what it saw and how long it took.
    pub finished: Option<(xx_search::Stats, Duration)>,
    pub source: Source,
}

impl Shell {
    pub(super) fn is_searching(&self) -> bool {
        self.searching.is_some()
    }

    /// Search below the current folder for `text`.
    pub(super) fn start_search(&mut self, text: &str, cx: &mut Context<Self>) {
        self.start_search_seeded(text, Vec::new(), false, cx);
    }

    /// Run the shown search again as a walk of the folder, when an index answered it.
    pub(super) fn search_live(&mut self, cx: &mut Context<Self>) {
        let Some(text) = self
            .searching
            .as_ref()
            .filter(|run| run.recent.is_none())
            .map(|run| run.text.clone())
        else {
            return;
        };
        self.start_search_seeded(&text, Vec::new(), true, cx);
    }

    /// Whether the shown search came from an index and can be run again live.
    pub(super) fn search_from_index(&self) -> bool {
        self.searching
            .as_ref()
            .is_some_and(|run| matches!(run.source, Source::Index { .. }))
    }

    /// A tag's files (M7, plan §6.9): the ones xxplorer knows show at once, then a search of
    /// the home folder adds files tagged elsewhere (by Dolphin, say) and remembers them.
    pub(super) fn show_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        let home = xx_desktop::xdg::home();
        if self.location != home {
            self.navigate(home, cx);
        }
        let text = if tag.contains(char::is_whitespace) {
            format!("tag:\"{tag}\"")
        } else {
            format!("tag:{tag}")
        };
        self.search
            .update(cx, |field, cx| field.set_query(text.clone(), cx));
        let seed = crate::tags::known_paths(tag, cx);
        self.start_search_seeded(&text, seed, false, cx);
    }

    /// [`start_search`], first showing `seed` (paths checked against the query before they
    /// show; the walk skips them so nothing shows twice). `live` walks even when the setting
    /// would use a desktop index.
    fn start_search_seeded(
        &mut self,
        text: &str,
        seed: Vec<std::path::PathBuf>,
        live: bool,
        cx: &mut Context<Self>,
    ) {
        let text = text.trim();
        let query = match xx_search::Query::parse(text, &xx_search::now()) {
            Ok(query) if !query.is_empty() => query,
            Ok(_) => return,
            Err(error) => {
                self.status_notice(format!("{error:#}"), cx);
                return;
            }
        };
        if self.is_trash() {
            self.status_notice("Search doesn't look inside the Trash".into(), cx);
            return;
        }
        let (generation, cancel) = self.begin_run(text, None, cx);

        let root = self.location.clone();
        let options = xx_search::Options {
            hidden: self.show_hidden,
            ..xx_search::Options::default()
        };
        let setting = if live {
            xx_core::config::SearchIndex::Walk
        } else {
            crate::settings::general(cx).search_index
        };
        let mime = cx.try_global::<Desktop>().map(|d| d.mime.clone());
        let (tx, rx) = async_channel::unbounded::<Found>();
        let walk_cancel = cancel.clone();
        let tag = tag_of(&query);
        let walk = cx.background_spawn(async move {
            let plan = xx_search::index::plan(
                setting,
                &root,
                &query,
                &options,
                &xx_search::index::Indexes::detect(),
            );
            let _ = tx.send_blocking(Found::Source(match &plan {
                Plan::Walk { why } => Source::Walk { why: why.clone() },
                Plan::Index(run) => Source::Index {
                    backend: run.backend,
                    updated: run.updated,
                },
            }));
            // Known files first, if they still match.
            let mut probe = xx_search::FileProbe::new(options.content_limit);
            let seeded: std::collections::HashSet<std::path::PathBuf> = seed
                .into_iter()
                .filter(|path| {
                    let Ok(meta) = std::fs::symlink_metadata(path) else {
                        return false;
                    };
                    let candidate = xx_search::query::Candidate {
                        path,
                        name: path.file_name().unwrap_or_default(),
                        is_dir: meta.is_dir(),
                        is_symlink: meta.file_type().is_symlink(),
                        size: meta.len(),
                        modified: meta.modified().ok(),
                    };
                    query.matches(&candidate, &mut probe)
                })
                .collect();
            let first: Vec<Entry> = seeded
                .iter()
                .filter_map(|path| xx_core::fs::stat_entry(path))
                .map(|mut entry| {
                    annotate(&mut entry, mime.as_deref());
                    entry
                })
                .collect();
            if !first.is_empty() {
                let _ = tx.send_blocking(Found::Batch(first));
            }
            let found = std::sync::Mutex::new(Vec::new());
            let sink = |hits: Vec<xx_search::Hit>| {
                let hits: Vec<_> = hits
                    .into_iter()
                    .filter(|hit| !seeded.contains(&hit.path))
                    .collect();
                found
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .extend(hits.iter().map(|hit| hit.path.clone()));
                let batch: Vec<Entry> = hits
                    .iter()
                    .filter_map(|hit| xx_core::fs::stat_entry(&hit.path))
                    .map(|mut entry| {
                        annotate(&mut entry, mime.as_deref());
                        entry
                    })
                    .collect();
                let _ = tx.send_blocking(Found::Batch(batch));
            };
            let stats = match &plan {
                Plan::Index(run) => xx_search::index::search_index(
                    run,
                    &root,
                    &query,
                    &options,
                    &walk_cancel,
                    &sink,
                ),
                Plan::Walk { .. } => {
                    xx_search::search(&root, &query, &options, &walk_cancel, &sink)
                }
            };
            (stats, found.into_inner().unwrap_or_default())
        });
        cx.spawn(async move |this, cx| {
            while let Ok(found) = rx.recv().await {
                let current = this
                    .update(cx, |this, cx| {
                        if this.generation != generation {
                            return false;
                        }
                        match found {
                            Found::Source(source) => {
                                if let Some(run) = &mut this.searching {
                                    run.source = source;
                                }
                            }
                            Found::Batch(batch) => this.listing.add_batch(batch),
                        }
                        this.publish(cx);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !current {
                    return;
                }
            }
            let result = walk.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.listing.loading = false;
                let (result, found) = result;
                match result {
                    Ok(stats) => {
                        if let Some(run) = &mut this.searching {
                            run.finished = Some((stats, run.started.elapsed()));
                        }
                        // A tag search teaches the store where that tag is.
                        if let Some(tag) = &tag {
                            crate::tags::learn(&found, tag, cx);
                        }
                    }
                    Err(error) => this.status_notice(format!("Search failed · {error:#}"), cx),
                }
                this.publish(cx);
                cx.notify();
            });
        })
        .detach();
        self.publish(cx);
        cx.notify();
    }

    /// Stop the folder listing (or an earlier search) and start a list of items from many
    /// folders in the same pane: a list view with their paths. The changed view is kept in
    /// memory only (`save_settings` doesn't write while searching).
    fn begin_run(
        &mut self,
        text: &str,
        recent: Option<Recents>,
        cx: &mut Context<Self>,
    ) -> (u64, Arc<AtomicBool>) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(run) = self.searching.take() {
            run.cancel.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.generation += 1;
        crate::thumbnails::forget_pending(cx);
        self.notice = None;
        self.listing.clear();
        self.listing.set_filter("");
        self.pending_updates.clear();
        self.pending_select.clear();
        self.listing.loading = true;
        if let Some(watcher) = &mut self.watcher {
            watcher.set_dirs(std::iter::empty());
        }
        if self.settings.mode != ViewMode::List {
            self.settings.mode = ViewMode::List;
        }
        if !self.settings.columns.contains(&Column::Path) {
            self.settings.columns.insert(0, Column::Path);
        }
        self.searching = Some(SearchRun {
            text: text.to_owned(),
            recent,
            cancel: cancel.clone(),
            started: Instant::now(),
            finished: None,
            source: Source::Pending,
        });
        (self.generation, cancel)
    }

    /// Recent files or locations (plan §5 "Recents"): what desktop apps recorded, newest use
    /// first. The view starts at home, so Path reads "Documents/2026".
    pub(super) fn show_recent(&mut self, kind: Recents, cx: &mut Context<Self>) {
        let home = xx_desktop::xdg::home();
        if self.location != home {
            self.navigate(home.clone(), cx);
        }
        self.search
            .update(cx, |field, cx| field.set_query(String::new(), cx));
        let (generation, _) = self.begin_run(kind.token(), Some(kind), cx);
        // Newest use first: the last-use time goes in the Accessed column.
        if !self.settings.columns.contains(&Column::Accessed) {
            self.settings.columns.insert(1, Column::Accessed);
        }
        self.settings.sort = xx_core::SortSpec {
            key: xx_core::SortKey::Column(Column::Accessed),
            descending: true,
            folders_first: false,
            ..self.settings.sort
        };
        self.listing.set_sort(self.settings.sort);
        let mime = cx.try_global::<Desktop>().map(|d| d.mime.clone());
        let load = cx.background_spawn(async move {
            let all = xx_desktop::recent::all(&xx_desktop::xdg::data_home());
            let list = match kind {
                Recents::Files => xx_desktop::recent::files(&all, 200),
                Recents::Locations => xx_desktop::recent::folders(&all, &home, 100),
            };
            list.into_iter()
                .filter_map(|recent| {
                    let mut entry = xx_core::fs::stat_entry(&recent.path)?;
                    entry.accessed = Some(recent.used);
                    annotate(&mut entry, mime.as_deref());
                    Some(entry)
                })
                .collect::<Vec<Entry>>()
        });
        cx.spawn(async move |this, cx| {
            let entries = load.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.listing.add_batch(entries);
                this.listing.loading = false;
                if let Some(run) = &mut this.searching {
                    run.finished = Some((xx_search::Stats::default(), run.started.elapsed()));
                }
                this.publish(cx);
                cx.notify();
            });
        })
        .detach();
        self.publish(cx);
        cx.notify();
    }

    /// S20 `typing = "search"`: once typing in the field pauses, search below the folder.
    pub(super) fn schedule_typed_search(&mut self, text: String, cx: &mut Context<Self>) {
        self.typed_search += 1;
        if crate::settings::general(cx).typing != xx_core::config::Typing::Search
            || text.trim().is_empty()
        {
            return;
        }
        let ticket = self.typed_search;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(600))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.typed_search == ticket && !this.is_searching() {
                    this.start_search(&text, cx);
                }
            });
        })
        .detach();
    }

    /// Stop searching and show the folder again, with its own view settings.
    pub(super) fn end_search(&mut self, cx: &mut Context<Self>) {
        if self.searching.is_some() {
            self.load(self.location.clone(), Vec::new(), cx);
        }
    }

    /// The status bar's text while searching.
    pub(super) fn search_status(&self) -> Option<String> {
        let run = self.searching.as_ref()?;
        let n = self.listing.len();
        if let Some(kind) = run.recent {
            let what = match kind {
                Recents::Files => "recent files",
                Recents::Locations => "recent locations",
            };
            return Some(if run.finished.is_none() {
                format!("Loading {what}…")
            } else {
                format!("{n} {what}")
            });
        }
        let found = format!("{n} found");
        let index = match &run.source {
            Source::Index { backend, updated } => Some(match updated {
                Some(time) => format!(
                    "{} index, updated {}",
                    backend.label(),
                    crate::diskusage::ago(*time)
                ),
                None => format!("{} index", backend.label()),
            }),
            _ => None,
        };
        Some(match run.finished {
            None => match &run.source {
                Source::Index { backend, .. } => {
                    format!("Asking {} for “{}”… {found}", backend.label(), run.text)
                }
                _ => format!("Searching for “{}”… {found}", run.text),
            },
            Some((stats, _)) if stats.cancelled => format!("Search stopped · {found}"),
            Some((_, took)) if index.is_some() => format!(
                "{found} for “{}” · from the {} · {}",
                run.text,
                index.unwrap_or_default(),
                seconds(took)
            ),
            Some((stats, took)) => {
                let mut text = format!(
                    "{found} for “{}” · {} looked at in {}",
                    run.text,
                    stats.visited,
                    seconds(took)
                );
                if stats.errors > 0 {
                    text.push_str(&format!(" · {} unreadable", stats.errors));
                }
                if let Source::Walk { why: Some(why) } = &run.source {
                    text.push_str(&format!(" · searched live: {why}"));
                }
                text
            }
        })
    }
}

fn seconds(took: Duration) -> String {
    let secs = took.as_secs_f64();
    if secs < 10. {
        format!("{secs:.1} s")
    } else {
        format!("{secs:.0} s")
    }
}

/// The tag a query looks for, when it is a plain tag search (`tag:NAME` alone).
fn tag_of(query: &xx_search::Query) -> Option<String> {
    match query.terms.as_slice() {
        [term] if !term.negated => match &term.test {
            xx_search::query::Test::Tag(tag) => Some(tag.clone()),
            _ => None,
        },
        _ => None,
    }
}
