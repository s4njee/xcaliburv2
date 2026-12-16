//! Settings ▸ Keyboard (S37, M7): pick a preset and change any action's shortcut. Changes go
//! to `keymap.toml` and apply at once (the shortcuts sheet and command palette follow).

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, Subscription, Window, div,
    prelude::*,
};
use mkit::button::{Button, Size as ButtonSize, Variant};
use mkit::key_hint::{KeyChord, KeyHint};
use mkit::select::{OptionItem, Select, ValueChanged};
use xx_core::keymap::{Keymap, Preset};

use crate::scale::px;
use crate::theme::palette;

pub struct KeymapEditor {
    preset: Entity<Select>,
    /// The action waiting for its new key, if any.
    capturing: Option<&'static str>,
    capture_focus: FocusHandle,
    /// What the last change couldn't apply.
    problems: Vec<String>,
    _subs: Vec<Subscription>,
}

fn current(cx: &App) -> Keymap {
    cx.try_global::<crate::keymap::Current>()
        .map(|c| c.0.clone())
        .unwrap_or_else(|| Keymap::load(xx_core::keymap::default_file()))
}

/// The keys bound to `action` now (keystroke text), without repeats.
fn keys_of(action: &str, cx: &App) -> Vec<String> {
    let full = format!("xxplorer::{action}");
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let mut keys: Vec<String> = Vec::new();
    for binding in keymap.bindings().filter(|b| b.action().name() == full) {
        let text = binding
            .keystrokes()
            .iter()
            .map(|k| k.inner().unparse())
            .collect::<Vec<_>>()
            .join(" ");
        if !keys.contains(&text) {
            keys.push(text);
        }
    }
    keys
}

impl KeymapEditor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let map = current(cx);
        let options: Vec<OptionItem> = Preset::ALL
            .into_iter()
            .map(|p| OptionItem::new(p.token(), p.label()))
            .collect();
        let preset = cx.new(|_| {
            Select::new(
                "Keyboard preset",
                options,
                Some(map.preset.token().to_owned()),
            )
        });
        let sub = cx.subscribe(&preset, |this, _, event: &ValueChanged, cx| {
            let Some(preset) = event.0.as_deref().and_then(Preset::from_token) else {
                return;
            };
            let mut map = current(cx);
            map.preset = preset;
            this.save(map, cx);
        });
        Self {
            preset,
            capturing: None,
            capture_focus: cx.focus_handle(),
            problems: Vec::new(),
            _subs: vec![sub],
        }
    }

    fn save(&mut self, map: Keymap, cx: &mut Context<Self>) {
        self.problems.clear();
        if let Err(error) = map.save() {
            self.problems
                .push(format!("Couldn't save {}: {error}", map.file().display()));
        }
        self.problems.extend(crate::keymap::apply(map, cx));
        cx.notify();
    }

    fn capture(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(action) = self.capturing else {
            return;
        };
        let stroke = &event.keystroke;
        // A modifier on its own isn't a shortcut yet.
        if matches!(
            stroke.key.as_str(),
            "shift" | "control" | "alt" | "platform" | "super" | "function" | "capslock"
        ) {
            return;
        }
        cx.stop_propagation();
        self.capturing = None;
        let plain = !stroke.modifiers.modified();
        let mut map = current(cx);
        match stroke.key.as_str() {
            "escape" if plain => {
                cx.notify();
                return;
            }
            "backspace" if plain => map.set(action, Vec::new()),
            _ => map.set(action, vec![stroke.unparse()]),
        }
        self.save(map, cx);
    }
}

impl Focusable for KeymapEditor {
    fn focus_handle(&self, _: &App) -> gpui::FocusHandle {
        self.capture_focus.clone()
    }
}

impl Render for KeymapEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let map = current(cx);
        let rows: Vec<_> = crate::about::labelled_actions()
            .into_iter()
            .enumerate()
            .map(|(i, (action, label))| {
                let capturing = self.capturing == Some(action);
                let keys = keys_of(action, cx);
                let changed = map.overrides.contains_key(action);
                let hints: Vec<gpui::AnyElement> = if capturing {
                    vec![
                        div()
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child("Press a shortcut · Esc cancels · Backspace clears")
                            .into_any_element(),
                    ]
                } else if keys.is_empty() {
                    vec![
                        div()
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child("—")
                            .into_any_element(),
                    ]
                } else {
                    keys.iter()
                        .map(|k| match KeyChord::parse(k) {
                            Some(chord) => KeyHint::new(chord).into_any_element(),
                            None => div().child(k.clone()).into_any_element(),
                        })
                        .collect()
                };
                div()
                    .id(("keymap-row", i))
                    .debug_selector(move || format!("keymap-{action}"))
                    .h(px(36.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(4.))
                    .rounded(p.corner(4.))
                    .when(capturing, |d| d.bg(p.muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(label),
                    )
                    .child(div().flex().gap(px(4.)).children(hints))
                    .child(
                        Button::new("Change")
                            .id(i * 2)
                            .size(ButtonSize::Small)
                            .variant(Variant::Outline)
                            .on_activate({
                                let this = cx.weak_entity();
                                move |window, cx| {
                                    let _ = this.update(cx, |this, cx| {
                                        this.capturing = Some(action);
                                        window.focus(&this.capture_focus, cx);
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                    .when(changed, |d| {
                        d.child(
                            Button::new("Reset")
                                .id(i * 2 + 1)
                                .size(ButtonSize::Small)
                                .variant(Variant::Ghost)
                                .on_activate({
                                    let this = cx.weak_entity();
                                    move |_, cx| {
                                        let _ = this.update(cx, |this, cx| {
                                            let mut map = current(cx);
                                            map.reset(action);
                                            this.save(map, cx);
                                        });
                                    }
                                }),
                        )
                    })
            })
            .collect();
        div()
            .track_focus(&self.capture_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.capture(event, cx)))
            // As tall as the settings pane leaves it; the list scrolls.
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(div().w(px(120.)).flex_none().child("Preset"))
                    .child(div().flex_1().child(self.preset.clone())),
            )
            .children(self.problems.iter().map(|problem| {
                div()
                    .text_size(px(12.))
                    .text_color(p.danger)
                    .child(problem.clone())
            }))
            .child(
                div()
                    .id("keymap-actions")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(rows),
            )
    }
}
