//! Recursive search (plan §6.8, M7). Typing in the header's field still filters the folder;
//! Enter (or Ctrl+Shift+F) searches everything below it with `xx-search`'s query language.
//! Results stream into the list view with a Path column; Escape, an empty field or opening a
//! folder ends the search. The folder's own view settings are never changed by it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use gpui::{AppContext, Context};
use mkit::context_menu::MenuItem;
use xx_core::config::{SearchHidden, SearchIn};
use xx_core::{Column, Entry, ViewMode};
use xx_search::index::{Backend, Plan};

use super::{Shell, annotate};
use crate::Desktop;

/// What Recent shows (M7): files, or the folders they're in and folders apps recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Recents {
    Files,
    Locations,
    /// A library (V18): not recent, but many folders in one list just the same.
    Library,
}

impl Recents {
    /// How `Locations` names the view.
    pub(super) fn token(self) -> &'static str {
        match self {
            Recents::Files => "recent:files",
            Recents::Locations => "recent:locations",
            Recents::Library => "library",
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
    /// An index, when plocate's database was written, and what it may miss now.
    Index {
        backend: Backend,
        updated: Option<SystemTime>,
        note: Option<String>,
    },
}

/// Where a search looks (MAC-X2): below the folder, or on the whole Mac with Spotlight, which
/// is the home folder on Linux. The last one picked holds for the next search, as in Finder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SearchScope {
    Folder,
    Mac,
}

/// What was picked for this pane's searches in their menu, over the settings (S35).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Picks {
    contents: Option<bool>,
    archives: Option<bool>,
    hidden: Option<SearchHidden>,
    /// Pass over the names in Settings.
    exclude: Option<bool>,
}

/// What a search runs.
enum Job {
    /// A typed query, planned by the setting: an index or a walk of each of `roots`.
    Typed {
        setting: xx_core::config::SearchIndex,
        /// Several for a library (V18).
        roots: Vec<std::path::PathBuf>,
        /// This Mac: Spotlight or nothing.
        mac_wide: bool,
    },
    /// A Smart Folder's Spotlight query, in each of its folders (`/` for the whole Mac).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Raw {
        raw: String,
        roots: Vec<std::path::PathBuf>,
    },
}

/// A Smart Folder on screen (MAC-X3): its name, and what of its query our language can't say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Smart {
    pub name: String,
    pub left_out: Vec<String>,
}

/// What the search thread sends: how it searches, then results as they come.
enum Found {
    Source(Source),
    Batch(Vec<Entry>),
    /// Archives in the next batch, and what matched in them.
    Inside(Vec<(std::path::PathBuf, xx_search::Inside)>),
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
    /// What was found in the archives among the results (S35).
    pub inside: std::collections::HashMap<std::path::PathBuf, xx_search::Inside>,
    /// The Smart Folder being shown, if it is one.
    pub smart: Option<Smart>,
}

/// What a pane's searches look in and for (S35): the settings, unless their menu says otherwise.
impl Shell {
    fn scope(&self, cx: &gpui::App) -> SearchScope {
        self.search_scope
            .unwrap_or_else(|| match crate::settings::general(cx).search_in {
                SearchIn::Here => SearchScope::Folder,
                SearchIn::Everywhere => SearchScope::Mac,
            })
    }

    fn searches_contents(&self, cx: &gpui::App) -> bool {
        (self.search_picks.contents).unwrap_or(crate::settings::general(cx).search_contents)
    }

    /// Names inside archives too (S35). Spotlight, which looks on This Mac, doesn't know them.
    fn searches_archives(&self, cx: &gpui::App) -> bool {
        (self.search_picks.archives).unwrap_or(crate::settings::general(cx).search_archives)
    }

    /// Whether a search here looks through a library's folders.
    pub(super) fn searches_library(&self, cx: &gpui::App) -> bool {
        self.library.is_some() && self.scope(cx) == SearchScope::Folder
    }

    fn can_search_archives(&self, cx: &gpui::App) -> bool {
        !crate::words::MAC || self.scope(cx) == SearchScope::Folder
    }

    /// What was found in the archive at `path`, if that is why it is a result.
    pub(super) fn found_inside(&self, path: &std::path::Path) -> Option<&xx_search::Inside> {
        self.searching.as_ref()?.inside.get(path)
    }

    fn hidden_choice(&self, cx: &gpui::App) -> SearchHidden {
        (self.search_picks.hidden).unwrap_or(crate::settings::general(cx).search_hidden)
    }

    fn searches_hidden(&self, cx: &gpui::App) -> bool {
        match self.hidden_choice(cx) {
            SearchHidden::FollowView => self.show_hidden,
            SearchHidden::Include => true,
            SearchHidden::Exclude => false,
        }
    }

    fn search_excludes(&self, cx: &gpui::App) -> Vec<String> {
        if self.search_picks.exclude == Some(false) {
            return Vec::new();
        }
        crate::settings::general(cx).search_exclude
    }

    /// The folder a search is saved with: `/` for This Mac.
    pub(super) fn saved_search_folder(&self, cx: &gpui::App) -> std::path::PathBuf {
        // V12: where `in:` looks, or the saved search would look somewhere else.
        if let Some(folder) = (self.searching.as_ref())
            .and_then(|run| xx_search::Query::parse(&run.text, &xx_search::now()).ok())
            .and_then(|query| query.below().map(std::path::Path::to_path_buf))
        {
            return folder;
        }
        match self.scope(cx) {
            SearchScope::Folder => self.location.clone(),
            SearchScope::Mac if crate::words::MAC => std::path::PathBuf::from("/"),
            SearchScope::Mac => xx_desktop::xdg::home(),
        }
    }

    pub(super) fn search_options_menu(&self, cx: &gpui::App) -> Vec<MenuItem> {
        let item = |id: &str, label: &str, on: bool| {
            MenuItem::new(format!("search-option:{id}"), label.to_owned()).checked(on)
        };
        let mut items = Vec::new();
        // The Mac's bar over the results has these two.
        if !crate::words::MAC {
            let scope = self.scope(cx);
            items.push(item("here", "This folder", scope == SearchScope::Folder));
            items.push(item("everywhere", "Home folder", scope == SearchScope::Mac));
            items.push(MenuItem::separator());
        }
        items.push(item(
            "contents",
            "Look inside files too",
            self.searches_contents(cx),
        ));
        let archives = self.can_search_archives(cx);
        let on = archives && self.searches_archives(cx);
        items.push(item("archives", "Look inside archives too", on).disabled(!archives));
        items.push(MenuItem::separator());
        let hidden = self.hidden_choice(cx);
        for (choice, label) in [
            (
                SearchHidden::FollowView,
                "Hidden items as the folder shows them",
            ),
            (SearchHidden::Include, "Include hidden items"),
            (SearchHidden::Exclude, "Leave out hidden items"),
        ] {
            let id = format!("hidden:{}", choice.token());
            items.push(item(&id, label, hidden == choice));
        }
        let names = crate::settings::general(cx).search_exclude;
        if !names.is_empty() {
            items.push(MenuItem::separator());
            let shown = names.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
            let more = if names.len() > 3 { "…" } else { "" };
            items.push(item(
                "exclude",
                &format!("Pass over {shown}{more}"),
                self.search_picks.exclude != Some(false),
            ));
        }
        items
    }

    /// A pick from the options menu: it holds for this pane, and the search runs again.
    pub(super) fn pick_search_option(&mut self, pick: &str, cx: &mut Context<Self>) {
        let contents = !self.searches_contents(cx);
        let archives = !self.searches_archives(cx);
        match pick {
            "here" => return self.set_search_scope(SearchScope::Folder, cx),
            "everywhere" => return self.set_search_scope(SearchScope::Mac, cx),
            "contents" => self.search_picks.contents = Some(contents),
            "archives" => self.search_picks.archives = Some(archives),
            "exclude" => {
                let on = self.search_picks.exclude != Some(false);
                self.search_picks.exclude = Some(!on);
            }
            _ => {
                let hidden = pick.strip_prefix("hidden:");
                self.search_picks.hidden = hidden.and_then(SearchHidden::from_token);
            }
        }
        self.search_again(cx);
    }

    fn set_search_scope(&mut self, scope: SearchScope, cx: &mut Context<Self>) {
        if self.scope(cx) != scope {
            self.search_scope = Some(scope);
            self.search_again(cx);
        }
    }

    fn search_again(&mut self, cx: &mut Context<Self>) {
        let run = self.searching.as_ref().filter(|run| run.recent.is_none());
        if let Some(text) = run.map(|run| run.text.clone()) {
            self.start_search(&text, cx);
        }
    }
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
    pub(super) fn search_from_index(&self, cx: &gpui::App) -> bool {
        self.searching.as_ref().is_some_and(|run| {
            matches!(run.source, Source::Index { .. })
                && run.smart.is_none()
                && self.scope(cx) == SearchScope::Folder
        })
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
        self.library = None;
        let seed = crate::tags::known_paths(tag, cx);
        self.of_tag = true;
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
        let contents = self.searches_contents(cx);
        let query = match xx_search::Query::parse_with(text, &xx_search::now(), contents) {
            Ok(query) if !query.is_empty() => query,
            Ok(_) => return,
            Err(error) => {
                self.status_notice(format!("{error:#}"), cx);
                return;
            }
        };
        // This Mac (MAC-X2): Spotlight, on every volume it indexes.
        let wide = self.scope(cx) == SearchScope::Mac;
        let mac_wide = crate::words::MAC && wide;
        if live && mac_wide {
            self.status_notice("This Mac is searched with Spotlight".into(), cx);
            return;
        }
        let setting = if live {
            xx_core::config::SearchIndex::Walk
        } else if mac_wide {
            xx_core::config::SearchIndex::Spotlight
        } else {
            crate::settings::general(cx).search_index
        };
        let roots = if mac_wide {
            vec![std::path::PathBuf::from("/")]
        } else if wide {
            vec![xx_desktop::xdg::home()]
        } else if let Some(folder) = query.below() {
            // `in:` with a path looks there, wherever this folder is.
            vec![folder.to_path_buf()]
        } else {
            (self.library_roots()).unwrap_or_else(|| vec![self.location.clone()])
        };
        self.run_search(
            text,
            query,
            Job::Typed {
                setting,
                roots,
                mac_wide,
            },
            seed,
            None,
            cx,
        );
    }

    /// Run a search: typed, or a Smart Folder's own Spotlight query. Results stream into the
    /// list; the status bar says what answered.
    fn run_search(
        &mut self,
        text: &str,
        query: xx_search::Query,
        job: Job,
        seed: Vec<std::path::PathBuf>,
        smart: Option<Smart>,
        cx: &mut Context<Self>,
    ) {
        #[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
        let of_tag = std::mem::take(&mut self.of_tag);
        if self.is_trash() {
            self.status_notice(
                crate::words::bin("Search doesn't look inside the Trash"),
                cx,
            );
            return;
        }
        let (generation, cancel) = self.begin_run(text, None, cx);
        if let Some(run) = &mut self.searching {
            run.smart = smart;
        }
        let options = xx_search::Options {
            // Spotlight doesn't know every hidden file, so This Mac is searched without them.
            hidden: self.searches_hidden(cx) && !matches!(job, Job::Typed { mac_wide: true, .. }),
            exclude: xx_core::hidden::NameGlobs::new(&self.search_excludes(cx)),
            archives: (self.searches_archives(cx)
                && !matches!(job, Job::Typed { mac_wide: true, .. }))
            .then(|| xx_search::Archives {
                zip_charset: crate::settings::archives(cx).zip_encoding,
                ..xx_search::Archives::new(xx_ops::archive::is_extractable_name)
            }),
            ..xx_search::Options::default()
        };
        let mime = cx.try_global::<Desktop>().map(|d| d.mime.clone());
        let (tx, rx) = async_channel::unbounded::<Found>();
        let walk_cancel = cancel.clone();
        let tag = tag_of(&query);
        // Only from the sidebar: a search typed into the field is about the folder it is in.
        #[cfg(target_os = "macos")]
        let spotlight = tag.clone().filter(|_| of_tag);
        let walk = cx.background_spawn(async move {
            let indexes = xx_search::index::Indexes::detect();
            let (plans, mac_wide) = match job {
                Job::Typed {
                    setting,
                    roots,
                    mac_wide,
                } => {
                    let plans = (roots.into_iter())
                        .map(|root| {
                            let plan =
                                xx_search::index::plan(setting, &root, &query, &options, &indexes);
                            (root, plan)
                        })
                        .collect::<Vec<_>>();
                    (plans, mac_wide)
                }
                Job::Raw { raw, roots } => {
                    let plans = roots
                        .into_iter()
                        .map(|root| {
                            let real =
                                std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
                            let run = xx_search::index::spotlight_run(&raw, &real);
                            (root, Plan::Index(run))
                        })
                        .collect();
                    (plans, false)
                }
            };
            let source = match plans.first().map(|(_, plan)| plan) {
                Some(Plan::Walk { why }) => Source::Walk { why: why.clone() },
                Some(Plan::Index(run)) => Source::Index {
                    backend: run.backend,
                    updated: run.updated,
                    note: run.note.clone(),
                },
                None => Source::Walk { why: None },
            };
            let _ = tx.send_blocking(Found::Source(source));
            if mac_wide && let Some((_, Plan::Walk { why })) = plans.first() {
                let why = why.clone().unwrap_or_default();
                let error = anyhow::anyhow!("This Mac is searched with Spotlight, and {why}");
                return (Err(error), Vec::new());
            }
            // Known files first, if they still match.
            #[cfg(target_os = "macos")]
            let seed = {
                let mut seed = seed;
                // Spotlight knows where a tag is, on every drive it indexes.
                if let Some(tag) = &spotlight {
                    seed.extend(xx_sys::tags::files(Some(tag)));
                }
                seed
            };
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
                let inside: Vec<_> = hits
                    .iter()
                    .filter_map(|hit| Some((hit.path.clone(), hit.inside.clone()?)))
                    .collect();
                if !inside.is_empty() {
                    let _ = tx.send_blocking(Found::Inside(inside));
                }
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
            let mut total = xx_search::Stats::default();
            for (root, plan) in &plans {
                let stats = match plan {
                    Plan::Index(run) => {
                        let asked = xx_search::index::search_index(
                            run,
                            root,
                            &query,
                            &options,
                            &walk_cancel,
                            &sink,
                        );
                        // Windows may stop its index at any time.
                        match asked {
                            Err(error)
                                if run.backend == Backend::Windows
                                    && found.lock().is_ok_and(|found| found.is_empty()) =>
                            {
                                tracing::warn!("{error:#}");
                                let why = Some("Windows Search gave no answer".to_owned());
                                let _ = tx.send_blocking(Found::Source(Source::Walk { why }));
                                xx_search::search(root, &query, &options, &walk_cancel, &sink)
                            }
                            asked => asked,
                        }
                    }
                    Plan::Walk { .. } => {
                        xx_search::search(root, &query, &options, &walk_cancel, &sink)
                    }
                };
                match stats {
                    Ok(stats) => {
                        total.visited += stats.visited;
                        total.matched += stats.matched;
                        total.errors += stats.errors;
                        total.cancelled |= stats.cancelled;
                    }
                    Err(error) => return (Err(error), found.into_inner().unwrap_or_default()),
                }
            }
            (Ok(total), found.into_inner().unwrap_or_default())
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
                            Found::Inside(inside) => {
                                if let Some(run) = &mut this.searching {
                                    run.inside.extend(inside);
                                }
                            }
                            Found::Batch(batch) => {
                                crate::tags::see(&batch, cx);
                                this.listing.add_batch(batch);
                            }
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
                this.follow_cloud(cx);
                this.publish(cx);
                cx.notify();
            });
        })
        .detach();
        self.publish(cx);
        cx.notify();
    }

    /// Open a Smart Folder (MAC-X3): one xxplorer saved reruns its query as typed; one from
    /// Finder runs Spotlight's own query, so the results are Finder's, and the field shows as
    /// much of it as our language can say.
    #[cfg(target_os = "macos")]
    pub(super) fn open_smart_folder(&mut self, file: &std::path::Path, cx: &mut Context<Self>) {
        use xx_core::smart_folder::{Scope, read, translate};
        let folder = match read(file) {
            Ok(folder) => folder,
            Err(error) => {
                self.status_notice(format!("Couldn't read the Smart Folder · {error:#}"), cx);
                return;
            }
        };
        let home = xx_desktop::xdg::home();
        if let Some(ours) = folder.ours.clone() {
            let (root, scope) = match folder.scopes.as_slice() {
                [Scope::Folder(path)] => (path.clone(), SearchScope::Folder),
                [Scope::Home] => (home, SearchScope::Folder),
                _ => (home, SearchScope::Mac),
            };
            self.search_scope = Some(scope);
            if self.location != root {
                self.navigate(root, cx);
            }
            self.library = None;
            self.search
                .update(cx, |field, cx| field.set_query(ours.clone(), cx));
            self.start_search(&ours, cx);
            return;
        }
        let translation = translate(&folder.raw_query);
        let mut left_out = translation.left_out;
        let mut roots = Vec::new();
        for scope in &folder.scopes {
            match scope {
                Scope::Computer => roots.push(std::path::PathBuf::from("/")),
                Scope::Home => roots.push(home.clone()),
                Scope::Folder(path) => roots.push(path.clone()),
                Scope::Other(name) => left_out.push(format!("the scope {name}")),
            }
        }
        let place = match roots.as_slice() {
            [path] if path.as_os_str() != "/" && path.is_dir() => path.clone(),
            _ => home,
        };
        self.search_scope = Some(if roots.iter().any(|root| root.as_os_str() == "/") {
            SearchScope::Mac
        } else {
            SearchScope::Folder
        });
        if self.location != place {
            self.navigate(place, cx);
        }
        let raw = if folder.user_files_only {
            // Finder's "user files only": not the system's own.
            format!(
                "({}) && (kMDItemSupportFileType != \"MDSystemFile\")",
                folder.raw_query
            )
        } else {
            folder.raw_query.clone()
        };
        self.library = None;
        let shown = if translation.text.is_empty() {
            folder.name.clone()
        } else {
            translation.text.clone()
        };
        self.search.update(cx, |field, cx| {
            field.set_query(translation.text.clone(), cx)
        });
        let smart = Smart {
            name: folder.name.clone(),
            left_out,
        };
        let query = xx_search::Query::default();
        self.run_search(
            &shown,
            query,
            Job::Raw { raw, roots },
            Vec::new(),
            Some(smart),
            cx,
        );
    }

    /// Stop the folder listing (or an earlier search) and start a list of items from many
    /// folders in the same pane: a list view with their paths. The changed view is kept in
    /// memory only (`save_settings` doesn't write while searching).
    pub(super) fn begin_run(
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
        self.forget_cloud();
        self.listing.set_filter("");
        self.listing.clear_facets();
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
            inside: Default::default(),
            smart: None,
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
        self.library = None;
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
        let by_activity = crate::recents::by_activity(cx);
        let load = cx.background_spawn(async move {
            let all = crate::recents::all(by_activity);
            // Files on a share that isn't mounted stay listed: opening one mounts it (N15).
            let unmounted = |path: &std::path::Path| {
                crate::recents::unread(path) || super::network::unmounted_share(path).is_some()
            };
            let list = match kind {
                Recents::Files => xx_desktop::recent::files_or(&all, 200, unmounted),
                Recents::Locations => {
                    let all = crate::recents::readable(all);
                    xx_desktop::recent::folders(&all, &home, 100)
                }
                Recents::Library => Vec::new(),
            };
            list.into_iter()
                .filter_map(|recent| {
                    let mut entry = xx_core::fs::stat_entry(&recent.path).or_else(|| {
                        unmounted(&recent.path)
                            .then(|| Entry::new(recent.path.clone(), false, 0, None))
                    })?;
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
                this.follow_cloud(cx);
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
                if this.typed_search == ticket && !this.field_searches() {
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
                Recents::Library => return self.library_status(),
                Recents::Files => "recent files",
                Recents::Locations => "recent locations",
            };
            return Some(if run.finished.is_none() {
                format!("Loading {what}…")
            } else {
                format!("{n} {what}")
            });
        }
        let found = match &run.smart {
            Some(smart) => format!("“{}” · {n} found", smart.name),
            None => format!("{n} found"),
        };
        let left_out = run
            .smart
            .as_ref()
            .filter(|smart| !smart.left_out.is_empty())
            .map(|smart| format!(" · not shown as terms: {}", smart.left_out.join("; ")))
            .unwrap_or_default();
        let index = match &run.source {
            Source::Index {
                backend,
                updated,
                note,
            } => Some(match (updated, note) {
                (Some(time), _) => format!(
                    "{} index, updated {}",
                    backend.label(),
                    crate::diskusage::ago(*time)
                ),
                (None, Some(note)) => format!("{} index ({note})", backend.label()),
                (None, None) => format!("{} index", backend.label()),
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
            Some((_, took)) if run.smart.is_some() => format!(
                "{found} · from the {} · {}{left_out}",
                index.unwrap_or_default(),
                seconds(took)
            ),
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

/// A token menu's keys (the first is written) and its choices: the value, and its label.
type TokenGroup = (
    &'static [&'static str],
    &'static [(&'static str, &'static str)],
);

/// The token menus (MAC-X2): the keys a pick replaces, and the choices, `""` for any.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn token_group(key: &str) -> Option<TokenGroup> {
    Some(match key {
        "kind" => (
            &["kind", "type"],
            &[
                ("", "Any kind"),
                ("folder", "Folder"),
                ("document", "Document"),
                ("image", "Image"),
                ("video", "Movie"),
                ("audio", "Music"),
                ("archive", "Archive"),
                ("code", "Code"),
                ("diskimage", "Disk image"),
            ],
        ),
        "modified" => (
            &["modified", "date"],
            &[
                ("", "Any date"),
                ("today", "Today"),
                ("yesterday", "Yesterday"),
                ("this-week", "This week"),
                ("last-week", "Last week"),
                ("this-month", "This month"),
                ("this-year", "This year"),
                ("last-year", "Last year"),
            ],
        ),
        "tag" => (&["tag"], &[("", "Any tag")]),
        _ => return None,
    })
}

#[cfg(target_os = "macos")]
impl Shell {
    /// The bar over a search's results (MAC-X2), as Finder's: where it looks, This Mac or the
    /// folder, then menus for kind, tag and date, which write the same terms the field takes,
    /// and Save.
    pub(super) fn render_search_bar(
        &self,
        p: crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        use gpui::{InteractiveElement, IntoElement, ParentElement, Styled, div};
        use mkit::button::{Button, Size as ButtonSize, Variant};
        let run = self.searching.as_ref().filter(|run| run.recent.is_none())?;
        let px = crate::scale::px;
        let folder = self
            .location
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".into());
        let scope = |id: usize, label: String, which: SearchScope| {
            let on = self.scope(cx) == which;
            Button::new(label)
                .id(id)
                .size(ButtonSize::Small)
                .variant(if on {
                    Variant::Secondary
                } else {
                    Variant::Ghost
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_search_scope(which, cx)))
        };
        let menu = |id: usize, key: &'static str| {
            let (keys, choices) = token_group(key).unwrap_or((&[], &[]));
            let picked = xx_search::query::token(&run.text, keys);
            let label = match &picked {
                None => choices.first().map_or("Any", |(_, label)| label).to_owned(),
                Some(value) => choices
                    .iter()
                    .find(|(token, _)| token.eq_ignore_ascii_case(value))
                    .map_or_else(|| value.clone(), |(_, label)| (*label).to_owned()),
            };
            Button::new(format!("{label} ▾"))
                .id(id)
                .size(ButtonSize::Small)
                .variant(if picked.is_some() {
                    Variant::Secondary
                } else {
                    Variant::Outline
                })
                .on_click(
                    cx.listener(move |this, _, window, cx| this.open_token_menu(key, window, cx)),
                )
        };
        let can_save = run.smart.is_none();
        Some(
            div()
                .id("search-bar")
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(36.))
                .px(px(12.))
                .border_b_1()
                .border_color(p.border)
                .child(div().text_color(p.text_muted).child("Search:"))
                .child(scope(1, "This Mac".into(), SearchScope::Mac))
                .child(scope(2, format!("“{folder}”"), SearchScope::Folder))
                .child(div().flex_1())
                .child(menu(3, "kind"))
                .child(menu(4, "tag"))
                .child(menu(5, "modified"))
                .child(
                    Button::new("Options ▾")
                        .id(7)
                        .size(ButtonSize::Small)
                        .variant(Variant::Outline)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let at = window.mouse_position();
                            let items = this.search_options_menu(cx);
                            this.show_menu(items, Vec::new(), at, window, cx);
                        })),
                )
                .child(
                    Button::new("Save")
                        .id(6)
                        .size(ButtonSize::Small)
                        .variant(Variant::Outline)
                        .disabled(!can_save)
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(run) = &this.searching {
                                let folder = this.saved_search_folder(cx);
                                let query = run.text.clone();
                                this.prompt_save_search(folder, query, window, cx);
                            }
                        })),
                )
                .into_any_element(),
        )
    }

    fn open_token_menu(
        &mut self,
        key: &'static str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some((keys, choices)) = token_group(key) else {
            return;
        };
        let text = self
            .searching
            .as_ref()
            .map(|run| run.text.clone())
            .unwrap_or_default();
        let picked = xx_search::query::token(&text, keys).unwrap_or_default();
        let mut choices: Vec<(String, String)> = choices
            .iter()
            .map(|(token, label)| ((*token).to_owned(), (*label).to_owned()))
            .collect();
        if key == "tag" {
            choices.extend(
                crate::tags::list(cx)
                    .into_iter()
                    .map(|(name, _)| (name.clone(), name)),
            );
        }
        let items = choices
            .into_iter()
            .map(|(token, label)| {
                let on = token.eq_ignore_ascii_case(&picked);
                MenuItem::new(format!("search-token:{key}:{token}"), label).checked(on)
            })
            .collect();
        let at = window.mouse_position();
        self.show_menu(items, Vec::new(), at, window, cx);
    }

    /// A pick from a token menu: the query with that term, run again.
    pub(super) fn pick_search_token(&mut self, pick: &str, cx: &mut Context<Self>) {
        let Some((key, value)) = pick.split_once(':') else {
            return;
        };
        let Some((keys, _)) = token_group(key) else {
            return;
        };
        let text = self
            .searching
            .as_ref()
            .map(|run| run.text.clone())
            .unwrap_or_default();
        let text = xx_search::query::with_token(&text, keys, (!value.is_empty()).then_some(value));
        self.search
            .update(cx, |field, cx| field.set_query(text.clone(), cx));
        if text.trim().is_empty() {
            self.end_search(cx);
        } else {
            self.start_search(&text, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S35: a pane starts from the settings, and what its menu changes holds over them.
    #[gpui::test]
    fn the_options_menu_changes_the_defaults_for_the_pane(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            let mut prefs = crate::settings::general(cx);
            prefs.search_in = SearchIn::Everywhere;
            prefs.search_hidden = SearchHidden::Include;
            prefs.search_exclude = vec!["node_modules".into()];
            crate::settings::set_general(prefs, cx).detach();
        });
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path.clone(), cx));
        visual.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                assert_eq!(shell.scope(cx), SearchScope::Mac);
                assert!(shell.searches_hidden(cx) && !shell.searches_contents(cx));
                assert_eq!(shell.search_excludes(cx), ["node_modules"]);
                for pick in ["here", "contents", "hidden:exclude", "exclude"] {
                    shell.pick_search_option(pick, cx);
                }
                assert_eq!(shell.saved_search_folder(cx), path);
                assert!(!shell.searches_hidden(cx) && shell.searches_contents(cx));
                assert!(shell.search_excludes(cx).is_empty());
                shell.pick_search_option("exclude", cx);
                assert_eq!(shell.search_excludes(cx), ["node_modules"]);
                // The settings are as they were.
                assert!(!crate::settings::general(cx).search_contents);
            });
        });
    }
}
