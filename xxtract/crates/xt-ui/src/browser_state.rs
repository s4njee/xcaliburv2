//! Browser preferences. Filesystem and TOML work stay off the foreground.

use crate::browser::{Browser, TabState};
use gpui::{AppContext, Context, PathPromptOptions};
use std::{path::PathBuf, sync::mpsc, time::Duration};
use xt_core::state::{SavedState, SavedTab, Session, Settings, Store};

impl Browser {
    pub(crate) fn restore_state(&mut self, args: Vec<PathBuf>, cx: &mut Context<Self>) {
        if cfg!(test) {
            for path in args {
                self.open(path, cx);
            }
            return;
        }
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async {
                    Store::discover().map(|store| {
                        let (saved, problems) = store.load();
                        (store, saved, problems)
                    })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let mut reopen = Vec::new();
                if let Some((store, saved, problems)) = read {
                    if problems.is_empty() {
                        this.state_writer = Some(writer(store));
                    } else {
                        tracing::warn!(?problems, "could not load xxtract settings");
                        this.notice = Some(
                            "Some settings could not be loaded and will not be overwritten.".into(),
                        );
                    }
                    this.apply_settings(&saved.settings);
                    this.archive_views = saved.session.views;
                    this.recent = saved.recent;
                    this.favorites = saved.favorites;
                    if this.reopen && args.is_empty() && this.tabs.is_empty() {
                        reopen = saved.session.tabs.into_iter().map(|tab| tab.path).collect();
                    }
                }
                for path in reopen.into_iter().chain(args) {
                    this.open(path, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn apply_settings(&mut self, settings: &Settings) {
        self.folder_width = settings.folder_width;
        self.details_width = settings.details_width;
        self.show_folders = settings.show_folders;
        self.show_details = settings.show_details;
        self.col_widths = settings.column_widths;
        self.col_hidden = settings.hidden_columns;
        self.reopen = settings.reopen_tabs;
        self.default_view = settings.default_view;
        self.extract_preferences = settings.extract.clone();
        self.temp_limits = settings.temp;
        self.use_keyring = settings.use_keyring;
    }

    pub(crate) fn settings(&self) -> Settings {
        Settings {
            folder_width: self.folder_width,
            details_width: self.details_width,
            show_folders: self.show_folders,
            show_details: self.show_details,
            column_widths: self.col_widths,
            hidden_columns: self.col_hidden,
            reopen_tabs: self.reopen,
            default_view: self.default_view,
            extract: self.extract_preferences.clone(),
            temp: self.temp_limits,
            use_keyring: self.use_keyring,
        }
    }

    pub(crate) fn write_state(&self) {
        let Some(writer) = &self.state_writer else {
            return;
        };
        let saved = SavedState {
            settings: self.settings(),
            recent: self.recent.clone(),
            favorites: self.favorites.clone(),
            session: Session {
                views: self.archive_views.clone(),
                tabs: if self.reopen {
                    self.tabs
                        .iter()
                        .filter(|tab| matches!(tab.state, TabState::Ready(_) | TabState::Stream(_)))
                        .map(|tab| SavedTab {
                            path: tab.path.clone(),
                        })
                        .collect()
                } else {
                    Vec::new()
                },
            },
        };
        if writer.send(saved).is_err() {
            tracing::warn!("xxtract settings worker stopped");
        }
    }

    pub(crate) fn queue_state_save(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(180))
                .await;
            let _ = this.update(cx, |this, _| this.write_state());
        }));
    }

    pub(crate) fn add_favorite(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add favorite folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = pick.await else {
                return;
            };
            // The chooser should return only directories. Check off-thread.
            let folders = cx
                .background_spawn(async move {
                    paths.into_iter().filter(|p| p.is_dir()).collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                for path in folders {
                    this.favorites.add(path);
                }
                this.write_state();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn writer(store: Store) -> mpsc::Sender<SavedState> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(first) = receive.recv() {
            let latest = receive.try_iter().last().unwrap_or(first);
            if let Err(error) = store.save(&latest) {
                tracing::warn!(%error,"could not save xxtract settings");
            }
        }
    });
    send
}
