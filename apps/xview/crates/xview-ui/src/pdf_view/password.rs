use gpui::{KeyDownEvent, Role};
use zeroize::{Zeroize, Zeroizing};

use super::*;

gpui::actions!(xview_pdf_password, [Unlock, Cancel]);

pub(super) struct Password {
    pub visible: bool,
    pub activate: bool,
    focus: FocusHandle,
    value: Zeroizing<String>,
    replace: bool,
}

impl Password {
    pub fn new(cx: &mut Context<PdfReader>) -> Self {
        Self {
            visible: false,
            activate: false,
            focus: cx.focus_handle(),
            value: Zeroizing::new(String::new()),
            replace: false,
        }
    }
    pub fn clear(&mut self) {
        self.value.zeroize();
        self.replace = false;
    }
}

impl PdfReader {
    pub(super) fn unlock(&mut self, cx: &mut Context<Self>) {
        if !self.password.visible || self.loading {
            return;
        }
        let Some(worker) = &self.worker else { return };
        let password = std::mem::take(&mut *self.password.value);
        self.password.replace = false;
        let request = worker.request(Request::Open {
            password: Some(password),
        });
        self.await_open(request, true, cx);
    }

    pub(super) fn cancel_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.worker = None;
        self.open_generation = self.open_generation.wrapping_add(1);
        self.password.clear();
        self.password.visible = false;
        self.password.activate = false;
        self.loading = false;
        self.message = Some("Opening cancelled".into());
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn password_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let state = &mut self.password;
        match (key.modifiers.control, key.key.as_str()) {
            (_, "enter") => {
                self.unlock(cx);
            }
            (_, "escape") => {
                self.cancel_open(window, cx);
            }
            (true, "a") => state.replace = true,
            (true, "v") => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    insert(state, &Zeroizing::new(text));
                }
            }
            (_, "backspace" | "delete") if state.replace => state.clear(),
            (_, "backspace") => {
                if let Some(ch) = state.value.chars().next_back() {
                    // Truncate through a separate zeroized buffer so removed bytes aren't retained.
                    let prefix =
                        Zeroizing::new(state.value[..state.value.len() - ch.len_utf8()].to_owned());
                    state.clear();
                    state.value = prefix;
                }
            }
            (false, _) if !key.modifiers.alt && !key.modifiers.platform => {
                if let Some(chars) = &key.key_char {
                    insert(state, chars);
                }
            }
            _ => {}
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn password_controls(
        &mut self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.password.activate {
            self.password.activate = false;
            self.password.focus.focus(window, cx);
        }
        let visible = self.password.value.chars().count().min(30);
        let text = if visible == 0 {
            "Password".into()
        } else {
            "•".repeat(visible)
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .items_center()
            .child(
                div()
                    .id("pdf-password")
                    .role(Role::PasswordInput)
                    .aria_label("PDF password")
                    .track_focus(&self.password.focus)
                    .tab_index(0)
                    .px_3()
                    .h(px(32.))
                    .w(px(260.))
                    .flex()
                    .items_center()
                    .rounded_sm()
                    .border_1()
                    .border_color(if self.password.focus.is_focused(window) {
                        p.focus
                    } else {
                        p.border_default
                    })
                    .bg(if self.password.replace {
                        p.bg_control_selected
                    } else {
                        p.bg_control
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.password.focus.focus(window, cx)),
                    )
                    .on_key_down(
                        cx.listener(|this, event, window, cx| this.password_key(event, window, cx)),
                    )
                    .child(text),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button("Unlock", Unlock, p))
                    .child(button("Cancel", Cancel, p)),
            )
            .into_any_element()
    }
}

fn insert(state: &mut Password, value: &str) {
    if value.contains('\0') || value.chars().any(char::is_control) {
        return;
    }
    if state.replace {
        state.clear();
    }
    if state.value.len() + value.len() <= 4096 {
        state.value.push_str(value);
    }
}
