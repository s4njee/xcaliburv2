use super::*;
use gpui::{Img, ObjectFit, StyledImage};

impl Launcher {
    pub(super) fn games_page(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let games = self.shown_games(cx);
        let selected = self.selected_game(&games);
        let count = games.len();
        let machines = games
            .iter()
            .map(|(machine, _)| machine.key())
            .collect::<std::collections::HashSet<_>>()
            .len();
        let cards = games
            .iter()
            .map(|&(machine, game)| {
                let key = machine.key().to_owned();
                let id = game.id.clone();
                let is_selected = selected.is_some_and(|(m, g)| m.key() == key && g.id == id);
                div()
                    .id(gpui::SharedString::from(format!("game-{key}-{id}")))
                    .role(gpui::Role::Button)
                    .aria_label(game.name.clone())
                    .aria_description(machine.name.clone())
                    .aria_selected(is_selected)
                    .focus_visible(move |d| d.bg(p.bg_control_active))
                    .focusable()
                    .tab_index(0)
                    .w(px(p.space_20 * 9.))
                    .flex_none()
                    .cursor_pointer()
                    .rounded(px(p.radius_card))
                    .overflow_hidden()
                    .border_1()
                    .border_color(if is_selected {
                        p.focus
                    } else {
                        p.border_default
                    })
                    .bg(p.bg_control)
                    .hover(|style| style.bg(p.bg_control_active))
                    .on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            this.games.selection = Some((key.clone(), id.clone()));
                            if event.click_count() > 1 {
                                this.start_game(window, cx);
                            }
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .relative()
                            .h(px(p.space_20 * 5.))
                            .bg(p.bg_elevated)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(p.text_muted)
                            .child(icon("gamepad", p.space_20, p))
                            .when_some(game.artwork_file.clone(), |d, path| d.child(cover(path))),
                    )
                    .child(
                        div()
                            .p(px(p.space_8))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(game.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_color(p.text_muted)
                                    .child(machine.name.clone()),
                            ),
                    )
            })
            .collect::<Vec<_>>();
        let empty = if self.games.loading() {
            "Looking for games…"
        } else if self.rows.iter().all(|machine| machine.saved.is_none()) {
            "Pair a machine to see its games."
        } else if !self.games.failed.is_empty() {
            "No games to show. Some machines could not be reached."
        } else {
            "No games found."
        };
        div()
            .id("games-page")
            .role(gpui::Role::List)
            .aria_label("Games")
            .tab_index(0)
            .track_focus(&self.rows_focus)
            .key_context("XxvRows")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("game-scroll")
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.games.scroll)
                    .flex()
                    .flex_wrap()
                    .content_start()
                    .gap(px(p.space_12))
                    .p(px(p.space_12))
                    .when(count == 0, |d| {
                        d.child(div().text_color(p.text_muted).child(empty))
                    })
                    .children(cards),
            )
            .when_some(selected, |d, (machine, game)| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(p.space_12))
                        .border_t_1()
                        .border_color(p.border_default)
                        .p(px(p.space_12))
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(game.name.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(p.text_muted)
                                        .child(format!("On {} · play mode", machine.name)),
                                ),
                        )
                        .child(action(
                            cx,
                            "play-game",
                            "Play",
                            bb::Button::Primary,
                            p,
                            |this, window, cx| this.start_game(window, cx),
                        )),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(p.space_8))
                    .px(px(p.space_12))
                    .h(px(p.h_row))
                    .border_t_1()
                    .border_color(p.border_default)
                    .text_color(p.text_muted)
                    .child(format!(
                        "{count} {} on {machines} {}",
                        if count == 1 { "game" } else { "games" },
                        if machines == 1 { "machine" } else { "machines" }
                    ))
                    .when(self.games.controller_active, |d| {
                        d.child("A Play     B Back     ☰ Menu")
                    }),
            )
    }

    pub(super) fn game_filters(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let filter = |active| {
            if active {
                bb::Button::Primary
            } else {
                bb::Button::Ghost
            }
        };
        div()
            .id("game-hosts")
            .max_w(px(p.space_20 * 20.))
            .min_w_0()
            .overflow_x_scroll()
            .flex()
            .items_center()
            .gap(px(p.space_4))
            .child(action(
                cx,
                "games-all",
                "All",
                filter(self.games.host.is_none()),
                p,
                |this, _, cx| {
                    this.games.host = None;
                    this.games.selection = None;
                    cx.notify();
                },
            ))
            .children(
                self.rows
                    .iter()
                    .filter(|machine| machine.saved.is_some())
                    .map(|machine| {
                        let key = machine.key().to_owned();
                        let active = self.games.host.as_deref() == Some(key.as_str());
                        div()
                            .id(gpui::SharedString::from(format!("game-host-{key}")))
                            .flex_none()
                            .child(
                                div()
                                    .id("game-host")
                                    .border_1()
                                    .border_color(p.border_control)
                                    .rounded(px(p.radius_control))
                                    .px(px(p.space_8))
                                    .py(px(p.space_4))
                                    .when(active, |d| d.bg(p.bg_control_selected))
                                    .hover(|d| d.bg(p.bg_control_active))
                                    .cursor_pointer()
                                    .role(gpui::Role::Button)
                                    .aria_label(machine.name.clone())
                                    .focusable()
                                    .tab_index(0)
                                    .child(machine.name.clone())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.games.host = Some(key.clone());
                                        this.games.selection = None;
                                        cx.notify();
                                    })),
                            )
                    }),
            )
    }
}

fn cover(path: PathBuf) -> Img {
    gpui::img(path)
        .absolute()
        .inset_0()
        .size_full()
        .object_fit(ObjectFit::Cover)
}
