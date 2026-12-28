use std::collections::{HashMap, HashSet, VecDeque};

use super::{Context, Launcher, Machine, Page, SessionOptions, Window};
use xxv_core::games::{self, Catalog, ControllerEvent, Game};

#[derive(Default)]
pub(super) struct Library {
    catalogs: HashMap<String, Catalog>,
    queue: VecDeque<Machine>,
    fetching: HashSet<String>,
    pub failed: HashSet<String>,
    pub host: Option<String>,
    pub selection: Option<(String, String)>,
    pub controller_active: bool,
    pub scroll: gpui::ScrollHandle,
}

impl Library {
    pub fn loading(&self) -> bool {
        !self.queue.is_empty() || !self.fetching.is_empty()
    }
}

impl Launcher {
    pub(super) fn refresh_games(&mut self, cx: &mut Context<Self>) {
        self.games
            .catalogs
            .retain(|key, _| self.rows.iter().any(|machine| machine.key() == key));
        self.games.queue = self
            .rows
            .iter()
            .filter(|machine| {
                machine.saved.is_some() && !self.games.fetching.contains(machine.key())
            })
            .cloned()
            .collect();
        self.games.failed.clear();
        self.fetch_games(cx);
        cx.notify();
    }

    fn fetch_games(&mut self, cx: &mut Context<Self>) {
        while self.games.fetching.len() < 4
            && let Some(machine) = self.games.queue.pop_front()
        {
            let key = machine.key().to_owned();
            let target = machine.target().to_owned();
            self.games.fetching.insert(key.clone());
            self.background(
                cx,
                move || games::catalog(&target),
                move |this, result, cx| {
                    this.games.fetching.remove(&key);
                    match result {
                        Ok(catalog) => {
                            this.games.catalogs.insert(key, catalog);
                        }
                        Err(_) => {
                            this.games.failed.insert(key);
                        }
                    }
                    this.fetch_games(cx);
                    cx.notify();
                },
            );
        }
    }

    pub(super) fn shown_games(&self, cx: &gpui::App) -> Vec<(&Machine, &Game)> {
        let query = self.game_search.read(cx).text().trim().to_lowercase();
        self.rows
            .iter()
            .filter(|machine| {
                self.games
                    .host
                    .as_deref()
                    .is_none_or(|key| key == machine.key())
            })
            .filter_map(|machine| {
                let saved = machine.saved.as_ref()?;
                let list = self
                    .games
                    .catalogs
                    .get(machine.key())
                    .map_or(&saved.apps, |catalog| &catalog.games);
                Some((machine, list))
            })
            .flat_map(|(machine, games)| {
                games
                    .iter()
                    .filter(|game| game.id != "desktop")
                    .map(move |game| (machine, game))
            })
            .filter(|(machine, game)| {
                query.is_empty()
                    || game.name.to_lowercase().contains(&query)
                    || machine.name.to_lowercase().contains(&query)
            })
            .collect()
    }

    pub(super) fn selected_game<'a>(
        &self,
        games: &[(&'a Machine, &'a Game)],
    ) -> Option<(&'a Machine, &'a Game)> {
        self.games
            .selection
            .as_ref()
            .and_then(|(key, id)| {
                games
                    .iter()
                    .copied()
                    .find(|(machine, game)| machine.key() == key && game.id == *id)
            })
            .or_else(|| games.first().copied())
    }

    pub(super) fn game_columns(&self, window: &Window, cx: &gpui::App) -> isize {
        let p = blackbird::theme::palette(cx);
        let width = window.viewport_size().width
            - gpui::px(if self.sidebar_visible {
                self.layout.sidebar
            } else {
                0.
            });
        (f32::from(width) / (p.space_20 * 9. + p.space_12))
            .floor()
            .max(1.) as isize
    }

    pub(super) fn step_game(&mut self, delta: isize, cx: &mut Context<Self>) {
        let games = self.shown_games(cx);
        if let Some((key, game)) = self.selected_game(&games) {
            let current = games
                .iter()
                .position(|(machine, entry)| machine.key() == key.key() && entry.id == game.id)
                .unwrap_or(0);
            let index = current.saturating_add_signed(delta).min(games.len() - 1);
            self.games.selection =
                Some((games[index].0.key().to_owned(), games[index].1.id.clone()));
            self.games.scroll.scroll_to_item(index);
            cx.notify();
        }
    }

    pub(super) fn sync_controller(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            self.controller.take();
            self.games.controller_active = false;
            cx.notify();
            return;
        }
        if self.controller.is_some() {
            return;
        }
        let Ok(events) = games::controller() else {
            return;
        };
        self.controller = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.updates.recv().await {
                if cx
                    .update(|window, cx| {
                        this.update(cx, |this, cx| {
                            if window.is_window_active() {
                                this.controller_event(event, window, cx);
                            }
                        })
                    })
                    .ok()
                    .and_then(Result::ok)
                    .is_none()
                {
                    break;
                }
            }
        }));
    }

    fn controller_event(
        &mut self,
        event: ControllerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use ControllerEvent::*;
        match event {
            Connected | Disconnected => {
                self.games.controller_active = matches!(event, Connected);
                cx.notify();
                return;
            }
            _ => {}
        }
        if self.dialog.is_some() {
            if matches!(event, Back) {
                window.dispatch_action(Box::new(super::Dismiss), cx);
            }
            return;
        }
        if let Some((menu, _)) = &self.menu
            && menu.read(cx).is_open()
        {
            use mkit::context_menu as menu;
            let action: Box<dyn gpui::Action> = match event {
                Up => Box::new(menu::MovePrevious),
                Down => Box::new(menu::MoveNext),
                Accept => Box::new(menu::Activate),
                Back | Menu => Box::new(menu::Dismiss),
                _ => return,
            };
            window.dispatch_action(action, cx);
            return;
        }
        match event {
            Menu => {
                use mkit::context_menu::MenuItem;
                let p = blackbird::theme::palette(cx);
                let edge = gpui::point(
                    window.viewport_size().width - gpui::px(p.space_20 * 10.),
                    gpui::px(p.h_toolbar),
                );
                self.show_menu(
                    vec![
                        MenuItem::new("machines", "Machines"),
                        MenuItem::new("games", "Games"),
                        MenuItem::new("settings", "Settings"),
                    ],
                    edge,
                    window,
                    cx,
                );
            }
            Up | Down if self.page == Page::Games => {
                let columns = self.game_columns(window, cx);
                self.step_game(
                    if matches!(event, Up) {
                        -columns
                    } else {
                        columns
                    },
                    cx,
                );
            }
            Left | Right if self.page == Page::Games => {
                self.step_game(if matches!(event, Left) { -1 } else { 1 }, cx)
            }
            Accept if self.page == Page::Games => self.start_game(window, cx),
            Back if self.page == Page::Games => self.follow_page(Page::All, window, cx),
            Up | Down if matches!(self.page, Page::All | Page::Nearby) => {
                window.dispatch_action(
                    if matches!(event, Up) {
                        Box::new(super::PreviousMachine)
                    } else {
                        Box::new(super::NextMachine)
                    },
                    cx,
                );
            }
            Accept if matches!(self.page, Page::All | Page::Nearby) => {
                window.dispatch_action(Box::new(super::Submit), cx)
            }
            _ => {}
        }
    }

    pub(super) fn start_game(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.page != Page::Games || self.dialog.is_some() {
            return;
        }
        let selected = self
            .selected_game(&self.shown_games(cx))
            .map(|(machine, game)| (machine.clone(), game.id.clone()));
        if let Some((machine, app)) = selected {
            self.begin_session(
                machine,
                SessionOptions {
                    app: Some(app),
                    ..Default::default()
                },
                window,
                cx,
            );
        }
    }
}
