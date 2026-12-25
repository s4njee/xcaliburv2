//! Layout and input for the xxv controls painted over the xv window.

use std::time::{Duration, Instant};

use streetlight_client_core::now_us;
use winit::event::{ElementState, MouseButton};
use winit::event_loop::ActiveEventLoop;

use crate::menu::{Action, Change};
use crate::render::{Chrome, Rect, Scaling, fit};
use crate::session_theme::{Bar, BarAction, BarModel, Connection, Region};
use crate::{Ended, MenuPress};

use super::{App, GrabStatus};

const EDGE_DWELL: Duration = Duration::from_millis(250);
const HINT_DWELL: Duration = Duration::from_millis(550);
const PANEL_UPDATE: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(super) struct State {
    pub pinned: bool,
    pub menu_dirty: bool,
    cursor: Option<(f32, f32)>,
    edge: Option<Instant>,
    bar: Option<BarKey>,
    buttons: Vec<Region>,
    bar_rect: Option<Rect>,
    fullscreen: bool,
    reconnect: Option<u64>,
    disconnect: Option<Region>,
    menu: Option<MenuGeometry>,
    hint: Option<(&'static str, Instant)>,
    hint_drawn: bool,
    route: String,
    route_checked: Option<Instant>,
    panel_drawn: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BarKey {
    size: (u32, u32),
    scale: u64,
    visible: bool,
    fullscreen: bool,
    captured: bool,
    can_capture: bool,
    view_only: bool,
    can_clipboard: bool,
    clipboard_on: bool,
    clipboard_kind: Option<xv_ctl::viewer::ClipboardKind>,
    can_send_files: bool,
    muted: bool,
    play: bool,
    scaling: Scaling,
    has_displays: bool,
    displays: crate::DisplayButtons,
    panel: bool,
    reconnect: bool,
}

struct MenuGeometry {
    rect: Rect,
    proportion: f32,
    header: f32,
    row: f32,
    count: usize,
}

impl MenuGeometry {
    fn row_at(&self, point: (f32, f32)) -> Option<usize> {
        if !contains(self.rect, point) {
            return None;
        }
        let from_rows = (point.1 - self.rect.1) / self.proportion - self.header;
        let row = (from_rows / self.row) as usize;
        (from_rows >= 0. && row < self.count).then_some(row)
    }
}

impl App<'_> {
    pub(super) fn update_chrome(&mut self, now: Instant) {
        let can_send_files = self.can_send_files()
            && self
                .control
                .as_ref()
                .is_some_and(|control| control.attached);
        let can_clipboard = self.can_share_clipboard();
        let clipboard_kind = self.clipboard_kind();
        let (Some(theme), Some(surface)) = (&self.session_theme, self.windows.first_mut()) else {
            return;
        };
        let size = surface.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let window = (size.width, size.height);
        let scale = surface.window.scale_factor();
        let fullscreen = surface.window.fullscreen().is_some();
        if self.chrome.fullscreen != fullscreen {
            self.chrome.fullscreen = fullscreen;
            self.chrome.pinned = false;
            self.chrome.edge = None;
        }
        let bar_height = theme.bar_height(scale).min(size.height);
        let margin = theme.margin(scale);
        let captured = self.grab_status == GrabStatus::Active;
        let cursor_y = self.chrome.cursor.map(|(_, y)| y);
        if fullscreen && !captured && !self.pointer.grabbed {
            if cursor_y.is_some_and(|y| y < (2. * scale) as f32) {
                self.chrome.edge.get_or_insert(now);
            } else if self
                .chrome
                .edge
                .is_some_and(|since| now.duration_since(since) < EDGE_DWELL)
                || cursor_y.is_none_or(|y| y >= (bar_height + margin) as f32)
            {
                self.chrome.edge = None;
            }
        } else {
            self.chrome.edge = None;
        }
        let reconnect = self.reconnecting.is_some();
        let visible = !fullscreen
            || self.chrome.pinned
            || self.menu.open
            || reconnect
            || self
                .chrome
                .edge
                .is_some_and(|since| now.duration_since(since) >= EDGE_DWELL);
        let panel = self.overlay.panel && !reconnect && !self.menu.open;
        let permission = self.client.permissions();
        let can_capture = self.focused.is_some()
            && !self.view_only
            && !reconnect
            && !self.holding
            && permission.is_none_or(|p| p.control);
        let key = BarKey {
            size: window,
            scale: scale.to_bits(),
            visible,
            fullscreen,
            captured,
            can_capture,
            view_only: self.view_only,
            can_clipboard,
            clipboard_on: can_clipboard && self.clipboard.is_some(),
            clipboard_kind,
            can_send_files,
            muted: self.muted.load(std::sync::atomic::Ordering::Relaxed),
            play: self.opts.presentation.name == "play",
            scaling: self.scaling,
            has_displays: self.monitors.is_empty() && self.client.supports_displays(),
            displays: self.link.display_buttons(),
            panel,
            reconnect,
        };
        let host = self
            .opts
            .title
            .strip_prefix("xv — ")
            .unwrap_or(&self.opts.title);
        let mut stats = None;
        let mut route_changed = false;
        if visible
            && self
                .chrome
                .route_checked
                .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(1))
        {
            let reading = self.client.stats();
            let route = route_label(&self.link.path(), reading.rtt_ms);
            route_changed = route != self.chrome.route;
            self.chrome.route = route;
            self.chrome.route_checked = Some(now);
            stats = Some(reading);
        }
        let bar_changed = self.chrome.bar != Some(key);
        let mut redraw = false;
        if bar_changed || route_changed {
            self.chrome.bar = Some(key);
            let renderer = &mut surface.renderer;
            renderer.set_top_inset(if fullscreen { 0 } else { bar_height });
            let width = if fullscreen {
                size.width
                    .saturating_sub(2 * margin)
                    .min((1010. * scale) as u32)
                    .max(1)
            } else {
                size.width
            };
            let left = ((size.width - width) / 2) as f32;
            let top = if fullscreen {
                margin.min(size.height.saturating_sub(bar_height)) as f32
            } else {
                0.
            };
            let rect = (left, top, width as f32, bar_height as f32);
            if visible {
                let model = BarModel {
                    title: host,
                    route: &self.chrome.route,
                    captured,
                    can_capture,
                    view_only: key.view_only,
                    can_clipboard: key.can_clipboard,
                    clipboard_on: key.clipboard_on,
                    clipboard_kind: key.clipboard_kind,
                    can_send_files: key.can_send_files,
                    muted: key.muted,
                    audio: self.opts.audio,
                    play: key.play,
                    has_mode: self.opts.other_presentation.is_some(),
                    scaling: self.scaling,
                    has_displays: key.has_displays,
                    displays: key.displays,
                    connection: panel,
                    fullscreen,
                };
                let Bar { image, mut buttons } = theme.bar(width, scale, &model);
                for button in &mut buttons {
                    button.rect.0 += left;
                    button.rect.1 += top;
                }
                self.chrome.buttons = buttons;
                self.chrome.bar_rect = Some(rect);
                renderer.set_chrome(Chrome::Bar, Some((&image, rect)));
            } else {
                self.chrome.buttons.clear();
                self.chrome.bar_rect = None;
                let indicator =
                    (captured && theme.capture_indicator()).then(|| theme.capture_line());
                renderer.set_chrome(
                    Chrome::Bar,
                    indicator
                        .as_ref()
                        .map(|line| (line, (0., 0., size.width as f32, 2.))),
                );
            }
            redraw = true;
        }

        let elapsed = self
            .reconnecting
            .map(|since| now.saturating_duration_since(since).as_secs());
        if elapsed != self.chrome.reconnect || elapsed.is_some() && bar_changed {
            self.chrome.reconnect = elapsed;
            for surface in &mut self.windows {
                surface.renderer.set_dimmed(reconnect);
                surface.window.request_redraw();
            }
            let surface = &mut self.windows[0];
            self.chrome.disconnect = None;
            if let Some(elapsed) = elapsed {
                let (image, mut button) = theme.reconnect(scale, host, elapsed);
                let rect = centred(image.size, window);
                button.rect = mapped(button.rect, rect, rect.2 / image.size.0 as f32);
                self.chrome.disconnect = Some(button);
                surface
                    .renderer
                    .set_chrome(Chrome::Reconnect, Some((&image, rect)));
            } else {
                surface.renderer.set_chrome(Chrome::Reconnect, None);
            }
            redraw = true;
        }

        let surface = &mut self.windows[0];
        if panel
            && (bar_changed
                || self
                    .chrome
                    .panel_drawn
                    .is_none_or(|last| now.duration_since(last) >= PANEL_UPDATE))
        {
            self.chrome.panel_drawn = Some(now);
            let stats = stats.unwrap_or_else(|| self.client.stats());
            let video = format!(
                "{:?}, {}-bit, {}",
                self.info.codec,
                self.info.color.bit_depth(),
                if self.decoder.is_empty() {
                    "–"
                } else {
                    &self.decoder
                }
            );
            let model = Connection {
                rows: [
                    (
                        "Picture",
                        format!(
                            "{} × {}, {:.0} fps",
                            self.info.width, self.info.height, stats.fps
                        ),
                    ),
                    ("Video", video),
                    ("Bitrate", format!("{:.1} Mbit/s", stats.mbps)),
                    ("Round trip", format!("{:.1} ms", stats.rtt_ms)),
                    ("Decode", format!("{:.1} ms", stats.decode_ms)),
                    (
                        "Drawing",
                        self.timing
                            .drawing_ms()
                            .map_or("–".into(), |ms| format!("{ms:.1} ms")),
                    ),
                    ("Repaired", format!("{} frames", stats.frames_recovered)),
                    ("Lost", format!("{} frames", stats.frames_lost)),
                    ("Route", self.chrome.route.clone()),
                ],
                graph: &self.overlay.samples(now_us()),
            };
            let image = theme.connection(scale, &model);
            let rect = at_right(
                image.size,
                window,
                margin,
                if visible { bar_height + margin } else { margin },
            );
            surface
                .renderer
                .set_chrome(Chrome::Connection, Some((&image, rect)));
            // An active stream will present the updated texture with its next decoded frame.
            // Request a separate presentation only when the picture is idle.
            redraw |= !self
                .timing
                .presented_since(now_us().saturating_sub(250_000));
        } else if !panel && self.chrome.panel_drawn.take().is_some() {
            surface.renderer.set_chrome(Chrome::Connection, None);
            redraw = true;
        }
        if redraw {
            surface.window.request_redraw();
        }
        if self.chrome.menu_dirty || bar_changed && self.menu.open {
            self.redraw_chrome_menu(window, scale, margin, bar_height);
        }
        self.update_chrome_hint(now, window, scale, margin, bar_height);
    }

    fn redraw_chrome_menu(&mut self, window: (u32, u32), scale: f64, margin: u32, bar_height: u32) {
        self.chrome.menu_dirty = false;
        let theme = self.session_theme.as_ref().unwrap();
        let rows = self.menu_rows();
        let surface = &mut self.windows[0];
        if self.menu.open {
            let image = theme.menu(
                &rows,
                self.menu.selected,
                self.menu.rate_prompt,
                scale,
                &self.opts.shortcuts,
            );
            let right = self
                .chrome
                .bar_rect
                .map_or(window.0, |(x, _, w, _)| (x + w) as u32);
            let top = self
                .chrome
                .bar_rect
                .map_or(bar_height, |(_, y, _, h)| (y + h) as u32)
                + margin;
            let rect = if self.menu.rate_prompt {
                centred(image.size, window)
            } else {
                at_right(image.size, (right, window.1), margin, top)
            };
            let (header, row) = theme.menu_rows_geometry(scale);
            self.chrome.menu = Some(MenuGeometry {
                rect,
                proportion: rect.2 / image.size.0 as f32,
                header,
                row,
                count: if self.menu.rate_prompt { 2 } else { rows.len() },
            });
            surface
                .renderer
                .set_chrome(Chrome::Menu, Some((&image, rect)));
        } else {
            self.chrome.menu = None;
            surface.renderer.set_chrome(Chrome::Menu, None);
        }
        surface.window.request_redraw();
    }

    fn update_chrome_hint(
        &mut self,
        now: Instant,
        window: (u32, u32),
        scale: f64,
        margin: u32,
        bar_height: u32,
    ) {
        let Some(theme) = &self.session_theme else {
            return;
        };
        let button = self
            .chrome
            .cursor
            .filter(|_| !self.menu.open && self.reconnecting.is_none())
            .and_then(|point| {
                self.chrome
                    .buttons
                    .iter()
                    .find(|region| region.contains(point))
            });
        if button.map(|region| region.hint) != self.chrome.hint.map(|(hint, _)| hint) {
            self.chrome.hint = button.map(|region| (region.hint, now));
            if self.chrome.hint_drawn {
                self.chrome.hint_drawn = false;
                self.windows[0].renderer.set_chrome(Chrome::Hint, None);
                self.windows[0].window.request_redraw();
            }
        }
        if !self.chrome.hint_drawn
            && let Some((hint, started)) = self.chrome.hint
            && now.duration_since(started) >= HINT_DWELL
            && let Some(button) = button
        {
            use xv_ctl::shortcuts::Shortcut;
            let shortcut = match button.action {
                BarAction::Menu => Some(Shortcut::Menu),
                BarAction::Scale(_) => Some(Shortcut::Scaling),
                BarAction::Capture => Some(Shortcut::CaptureKeys),
                BarAction::Session(action) => action.shortcut(),
                BarAction::Display(_) => None,
            };
            let hint = shortcut.map_or_else(
                || hint.to_owned(),
                |action| {
                    format!(
                        "{hint} · Ctrl+Alt+Shift+{}",
                        self.opts.shortcuts.key(action)
                    )
                },
            );
            let image = theme.hint(&hint, scale);
            let top = if self.chrome.fullscreen {
                bar_height + 2 * margin
            } else {
                bar_height + margin
            };
            let (w, h) = scaled_to(image.size, (window.0, window.1.saturating_sub(top)));
            let x = button.rect.0.min((window.0 as f32 - w).max(0.));
            let y = top.min(window.1.saturating_sub(1)) as f32;
            self.windows[0]
                .renderer
                .set_chrome(Chrome::Hint, Some((&image, (x, y, w, h))));
            self.chrome.hint_drawn = true;
            self.windows[0].window.request_redraw();
        }
    }

    pub(super) fn chrome_cursor(&mut self, point: Option<(f32, f32)>) -> bool {
        self.chrome.cursor = point;
        if self.menu.open
            && let Some(row) = point.and_then(|point| self.chrome.menu.as_ref()?.row_at(point))
            && self.menu.selected != row
        {
            self.menu.selected = row;
            self.chrome.menu_dirty = true;
        }
        self.over_chrome()
    }

    pub(super) fn over_chrome(&self) -> bool {
        self.session_theme.is_some()
            && (self.menu.open
                || self.reconnecting.is_some()
                || self.chrome.cursor.is_some_and(|point| {
                    self.chrome.bar_rect.is_some_and(|bar| contains(bar, point))
                }))
    }

    pub(super) fn chrome_click(
        &mut self,
        event_loop: &ActiveEventLoop,
        state: ElementState,
        button: MouseButton,
    ) -> bool {
        if !self.over_chrome() {
            return false;
        }
        if state == ElementState::Released {
            // A remote drag may end over the bar.
            return super::button(button).is_none_or(|button| !self.held_buttons.contains(&button));
        }
        if button != MouseButton::Left {
            return true;
        }
        let Some(point) = self.chrome.cursor else {
            return true;
        };
        if self.reconnecting.is_some() {
            if self
                .chrome
                .disconnect
                .is_some_and(|hit| hit.contains(point))
            {
                self.end(event_loop, Ended::Closed);
            }
        } else if self.menu.open {
            let change = if let Some(row) = self
                .chrome
                .menu
                .as_ref()
                .and_then(|menu| menu.row_at(point))
            {
                self.menu.selected = row;
                self.menu.press(MenuPress::Accept)
            } else {
                self.menu.press(MenuPress::Back)
            };
            if change == Change::None {
                self.chrome.menu_dirty = true;
            }
            self.apply_menu_change(event_loop, change);
        } else if let Some(button) = self
            .chrome
            .buttons
            .iter()
            .find(|region| region.contains(point))
        {
            match button.action {
                BarAction::Menu => {
                    self.menu.toggle();
                    self.show_menu();
                }
                BarAction::Capture => self.act(event_loop, Action::CaptureKeys),
                BarAction::Scale(scaling) => self.set_scaling(scaling),
                BarAction::Display(display) => self.choose_display(display),
                BarAction::Session(action) => self.act(event_loop, action),
            }
        }
        true
    }
}

fn route_label(path: &str, rtt: f32) -> String {
    let lower = path.to_ascii_lowercase();
    let route = if lower.contains("wired") {
        "Wired"
    } else if lower.contains("wi-fi") || lower.contains("wifi") {
        "Wi-Fi"
    } else if lower.contains("iroh") || lower.contains("relay") {
        "Relay"
    } else if lower.contains("loopback") {
        "Loopback"
    } else if lower.contains("ssh") || lower.contains("tunnel") {
        "Tunnel"
    } else {
        "Direct"
    };
    format!("{route}, {rtt:.1} ms")
}

fn contains((x, y, w, h): Rect, point: (f32, f32)) -> bool {
    point.0 >= x && point.0 < x + w && point.1 >= y && point.1 < y + h
}

fn scaled_to(image: (u32, u32), window: (u32, u32)) -> (f32, f32) {
    let (_, _, w, h) = fit(image, window);
    let w = w.min(image.0 as f32).max(1.);
    let h = h.min(image.1 as f32).max(1.);
    (w, h)
}

fn centred(image: (u32, u32), window: (u32, u32)) -> Rect {
    let (w, h) = scaled_to(image, window);
    ((window.0 as f32 - w) / 2., (window.1 as f32 - h) / 2., w, h)
}

fn at_right(image: (u32, u32), window: (u32, u32), margin: u32, top: u32) -> Rect {
    let (w, h) = scaled_to(
        image,
        (
            window.0.saturating_sub(2 * margin),
            window.1.saturating_sub(top + margin),
        ),
    );
    (
        (window.0.saturating_sub(margin) as f32 - w).max(0.),
        top.min(window.1.saturating_sub(1)) as f32,
        w,
        h,
    )
}

fn mapped((x, y, w, h): Rect, origin: Rect, scale: f32) -> Rect {
    (
        origin.0 + x * scale,
        origin.1 + y * scale,
        w * scale,
        h * scale,
    )
}
