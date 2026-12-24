//! The winit window: drawing, keyboard and mouse (XV-801, XV-802, XV-804, XV-901, XV-902, XV-904).
//!
//! Shortcuts use Ctrl+Alt+Shift so they never collide with the remote desktop: Q quits,
//! F toggles fullscreen, V toggles view-only, S shows the connection, M mutes, P changes mode,
//! T types the clipboard, I saves the last 30 seconds, Z changes the scaling,
//! U the sound output, 1 to 9 and 0 (all) the display, G toggles keyboard capture or releases either grab, and R toggles pointer capture.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Result;
use streetlight_client_core::{Client, InputEvent, MouseButton as Button, StreamInfo, now_us};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{
    DeviceEvent, DeviceId, ElementState, MouseButton, MouseScrollDelta, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, DeviceEvents};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Fullscreen, Window, WindowId};

use crate::DisplayChoice;
use crate::displays::{MonitorTile, TileGeometry};
use crate::gamepads::Gamepads;
use crate::grab::{Grab, Status as GrabStatus};
use crate::keyboard::HeldKeys;
use crate::menu::{self, Action, Change, SessionMenu};
use crate::overlay::{self, Overlay};
use crate::pointer::Pointer;
use crate::render::Renderer;
use crate::render::Scaling;
use crate::timing::{FrameTimes, Timing};
use crate::typing::{Offer, Typing};
use crate::{Ended, Link, LinkState, Mailbox, Options, Report, Wake};

pub(crate) struct App<'a> {
    link: Arc<Link>,
    /// The link's client and stream as of `generation`.
    client: Arc<Client>,
    info: StreamInfo,
    /// The host's pointer as last drawn: epoch, serial and shape.
    cursor_seen: Option<(u64, u32, Option<u32>)>,
    generation: u64,
    /// Set while the link is reconnecting: why it was lost.
    reconnecting: Option<String>,
    opts: Options,
    mailbox: Arc<Mailbox>,
    reports: mpsc::Receiver<Report>,
    muted: Arc<AtomicBool>,
    audio_buffer_ms: Arc<AtomicU16>,
    stop: &'a dyn Fn() -> bool,
    pub(crate) replay: Option<Arc<crate::capture::Tape>>,
    /// For threads that report back when they are done.
    pub(crate) later: Option<mpsc::Sender<Report>>,
    pub(crate) audio_device: Arc<std::sync::Mutex<Option<String>>>,
    scaling: Scaling,
    pub(crate) monitors: Vec<MonitorTile>,
    windows: Vec<Surface>,
    error: Option<anyhow::Error>,
    ended: Option<Ended>,
    view_only: bool,
    /// `opts.input_hold` as last seen, to say when it changes.
    holding: bool,
    /// The audio playout delay, once sound is playing.
    audio_delay_ms: Option<usize>,
    focused: Option<WindowId>,
    clipboard: Option<crate::clipboard::Clipboard>,
    overlay: Overlay,
    decoder: String,
    typing: Typing,
    drops: crate::drops::Drops,
    /// The clipboard's text on its way here, to type.
    to_type: Option<mpsc::Receiver<Option<String>>>,
    pointer: Pointer,
    keyboard_grab: Option<Grab>,
    grab_status: GrabStatus,
    #[cfg(target_os = "macos")]
    drag: crate::drag::Drag,
    gamepads: Option<Gamepads>,
    gamepads_unavailable: bool,
    menu: SessionMenu,
    modifiers: ModifiersState,
    held_keys: HeldKeys,
    held_buttons: Vec<Button>,
    started: Instant,
    presented: u64,
    decode_errors: u64,
    timing: Timing,
    last_stats: Instant,
    last_json: Instant,
}

struct Surface {
    window: Arc<Window>,
    renderer: Renderer,
    tile: Option<TileGeometry>,
}

impl Surface {
    fn draw(&mut self) -> bool {
        self.renderer.draw_scaled(self.window.scale_factor())
    }

    /// Window pixel to a position on the whole remote capture.
    fn to_stream(&self, x: f64, y: f64) -> Option<(u16, u16)> {
        let ((rx, ry, rw, rh), [left, top, across, down]) = self.renderer.placement()?;
        let (u, v) = ((x as f32 - rx) / rw, (y as f32 - ry) / rh);
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return None;
        }
        let (u, v) = (left + u * across, top + v * down);
        Some(self.tile.map_or_else(
            || ((u * 65535.0).round() as u16, (v * 65535.0).round() as u16),
            |tile| tile.pointer(u, v),
        ))
    }
}

impl<'a> App<'a> {
    pub(crate) fn new(
        link: Arc<Link>,
        opts: Options,
        mailbox: Arc<Mailbox>,
        reports: mpsc::Receiver<Report>,
        muted: Arc<AtomicBool>,
        audio_buffer_ms: Arc<AtomicU16>,
        stop: &'a dyn Fn() -> bool,
    ) -> Self {
        let mut pointer = Pointer::default();
        // A stream that tells where the pointer is also tells when a game takes it (P2.2).
        pointer.wanted = opts.presentation.relative_pointer && !link.info().cursor_metadata;
        let clipboard = opts
            .clipboard
            .then(crate::clipboard::Clipboard::start)
            .flatten();
        Self {
            client: link.client(),
            info: link.info(),
            cursor_seen: None,
            generation: link.generation(),
            reconnecting: None,
            link,
            view_only: opts.view_only,
            holding: false,
            audio_delay_ms: None,
            scaling: opts.scaling,
            opts,
            mailbox,
            reports,
            muted,
            audio_buffer_ms,
            stop,
            monitors: Vec::new(),
            windows: Vec::new(),
            error: None,
            ended: None,
            focused: None,
            clipboard,
            replay: None,
            later: None,
            audio_device: Arc::default(),
            overlay: Overlay::default(),
            decoder: String::new(),
            typing: Typing::default(),
            drops: Default::default(),
            to_type: None,
            pointer,
            keyboard_grab: None,
            grab_status: GrabStatus::Inactive,
            #[cfg(target_os = "macos")]
            drag: crate::drag::Drag::default(),
            gamepads: None,
            gamepads_unavailable: false,
            menu: SessionMenu::default(),
            modifiers: ModifiersState::empty(),
            held_keys: HeldKeys::default(),
            held_buttons: Vec::new(),
            started: Instant::now(),
            presented: 0,
            decode_errors: 0,
            timing: Timing::default(),
            last_stats: Instant::now(),
            last_json: Instant::now(),
        }
    }

    pub(crate) fn finish(mut self) -> Result<Ended> {
        self.release_all();
        self.release_gamepad();
        self.write_stats_json();
        if let Some(e) = self.error.take() {
            return Err(e);
        }
        Ok(self.ended.unwrap_or(Ended::Closed))
    }

    fn say(&self, text: &str) {
        if !self.opts.quiet {
            eprintln!("{text}");
        }
    }

    fn end(&mut self, event_loop: &ActiveEventLoop, why: Ended) {
        if let Some(clipboard) = &self.clipboard {
            clipboard.update(None);
        }
        self.release_keyboard_grab();
        if let Some(window) = self.focused_window() {
            self.pointer.release(&window);
        }
        if self.ended.is_none() {
            self.ended = Some(why);
        }
        event_loop.exit();
    }

    fn sync_clipboard(&self) {
        if let Some(clipboard) = &self.clipboard {
            let active = !self.windows.is_empty()
                && (self.focused.is_some() || self.opts.clipboard_background)
                && !self.opts.input_hold.load(Ordering::Relaxed)
                && matches!(self.link.state(), LinkState::Up);
            let epoch = u64::from_le_bytes(self.info.token[..8].try_into().unwrap());
            clipboard.update(active.then_some((&self.client, epoch)));
        }
    }

    fn input_allowed(&self) -> bool {
        !self.menu.open
            && !self.view_only
            && self.focused.is_some()
            && !self.opts.input_hold.load(Ordering::Relaxed)
    }

    fn send_key(&mut self, physical: u16, down: bool) {
        if self.input_allowed() {
            let remote = self.opts.keymap.get(&physical).copied().unwrap_or(physical);
            if let Some(code) = self.held_keys.update(physical, remote, down) {
                self.client.send_input(InputEvent::Key { code, down });
            }
        }
    }

    fn send(&mut self, event: InputEvent) {
        if !self.input_allowed() {
            return;
        }
        match event {
            InputEvent::MouseButton { button, down: true } => {
                if !self.held_buttons.contains(&button) {
                    self.held_buttons.push(button);
                }
            }
            InputEvent::MouseButton {
                button,
                down: false,
            } => {
                if !self.held_buttons.contains(&button) {
                    return;
                }
                self.held_buttons.retain(|b| *b != button);
            }
            _ => {}
        }
        self.client.send_input(event);
    }

    /// Lets go of every key and button held on the server (focus loss, view-only, closing).
    fn release_all(&mut self) {
        self.release_keyboard_grab();
        #[cfg(target_os = "macos")]
        self.drag.cancel_pending();
        self.release_keys();
        for button in std::mem::take(&mut self.held_buttons) {
            self.client.send_input(InputEvent::MouseButton {
                button,
                down: false,
            });
        }
    }

    fn release_keys(&mut self) {
        for code in self.held_keys.release_all() {
            self.client
                .send_input(InputEvent::Key { code, down: false });
        }
    }

    fn shortcut(&mut self, event_loop: &ActiveEventLoop, key: KeyCode) -> bool {
        let m = self.modifiers;
        if !(m.control_key() && m.alt_key() && m.shift_key()) {
            return false;
        }
        use DisplayChoice::{All, Number};
        let action = match key {
            KeyCode::KeyQ => Action::Quit,
            KeyCode::KeyO => {
                self.menu.toggle();
                self.show_menu();
                return true;
            }
            KeyCode::KeyF => Action::Fullscreen,
            KeyCode::KeyV => Action::ViewOnly,
            KeyCode::KeyS => Action::Connection,
            KeyCode::KeyT => Action::TypeClipboard,
            KeyCode::KeyI => Action::SaveReplay,
            KeyCode::KeyP => Action::Mode,
            KeyCode::KeyM => Action::Mute,
            KeyCode::KeyK => Action::Microphone,
            KeyCode::KeyZ => Action::Scaling,
            KeyCode::KeyU => Action::AudioDevice,
            KeyCode::KeyG => {
                self.toggle_grabs(event_loop);
                return true;
            }
            KeyCode::KeyR => {
                self.pointer.wanted = !self.pointer.wanted;
                self.sync_pointer();
                return true;
            }
            digit => {
                let choice = match digit {
                    KeyCode::Digit1 => Number(1),
                    KeyCode::Digit2 => Number(2),
                    KeyCode::Digit3 => Number(3),
                    KeyCode::Digit4 => Number(4),
                    KeyCode::Digit5 => Number(5),
                    KeyCode::Digit6 => Number(6),
                    KeyCode::Digit7 => Number(7),
                    KeyCode::Digit8 => Number(8),
                    KeyCode::Digit9 => Number(9),
                    KeyCode::Digit0 => All,
                    _ => return false,
                };
                self.choose_display(choice);
                return true;
            }
        };
        self.act(event_loop, action);
        true
    }

    fn choose_display(&mut self, choice: DisplayChoice) {
        if self.can_switch_display() {
            self.release_all();
            self.link.choose_display(choice);
        } else {
            self.overlay
                .say("this session cannot switch to another display");
        }
    }

    fn can_switch_display(&self) -> bool {
        self.monitors.is_empty() && self.client.supports_displays()
    }

    /// What the menu offers now, with the current settings.
    fn menu_rows(&self) -> Vec<(Action, String)> {
        let on = |on| if on { "on" } else { "off" };
        let single = self.monitors.is_empty();
        let mut rows = vec![(Action::Resume, "Resume".to_string())];
        let mut row = |shown, action, text: String| {
            if shown {
                rows.push((action, text));
            }
        };
        row(
            self.opts.other_presentation.is_some(),
            Action::Mode,
            format!("Mode: {}", self.opts.presentation.name),
        );
        row(
            self.can_switch_display(),
            Action::Display,
            format!("Display: {}", self.link.display()),
        );
        row(
            single,
            Action::Scaling,
            format!("Scaling: {}", self.scaling.name()),
        );
        row(
            self.opts.audio,
            Action::AudioDevice,
            format!(
                "Output: {}",
                self.audio_device
                    .lock()
                    .unwrap()
                    .as_deref()
                    .unwrap_or("default")
            ),
        );
        row(
            self.opts.audio,
            Action::Mute,
            format!("Sound: {}", on(!self.muted.load(Ordering::Relaxed))),
        );
        let microphone = self.link.microphone();
        row(
            microphone.is_some(),
            Action::Microphone,
            format!("Microphone: {}", on(microphone == Some(true))),
        );
        row(
            true,
            Action::ViewOnly,
            format!("View only: {}", on(self.view_only)),
        );
        row(single, Action::Fullscreen, "Fullscreen".into());
        row(true, Action::Connection, "Connection".into());
        row(
            !self.view_only,
            Action::TypeClipboard,
            "Type the clipboard".into(),
        );
        row(
            self.replay.is_some(),
            Action::SaveReplay,
            "Save the last 30 seconds".into(),
        );
        row(true, Action::Quit, "Disconnect".into());
        rows
    }

    /// Does what a shortcut or a line of the menu asks.
    fn act(&mut self, event_loop: &ActiveEventLoop, action: Action) {
        match action {
            Action::Resume => {}
            Action::Quit => self.end(event_loop, Ended::Closed),
            Action::Connection => self.overlay.toggle(),
            Action::TypeClipboard => self.type_clipboard(),
            Action::SaveReplay => self.save_replay(),
            Action::Mode => self.switch_mode(),
            Action::Display => self.choose_display(DisplayChoice::Next),
            Action::AudioDevice => self.next_audio_device(),
            Action::Scaling => {
                self.scaling = self.scaling.next();
                for surface in &mut self.windows {
                    surface.renderer.set_scaling(self.scaling);
                    surface.window.request_redraw();
                }
                self.overlay
                    .say(&format!("scaling: {}", self.scaling.name()));
            }
            Action::Fullscreen => {
                if self.monitors.is_empty()
                    && let Some(w) = self.focused_window()
                {
                    let next = if w.fullscreen().is_some() {
                        None
                    } else {
                        Some(Fullscreen::Borderless(None))
                    };
                    w.set_fullscreen(next);
                }
            }
            Action::ViewOnly => {
                self.release_all();
                self.view_only = !self.view_only;
                self.say(if self.view_only {
                    "view only: input is not sent"
                } else {
                    "input is sent again"
                });
                self.update_title();
            }
            Action::Microphone => match self.link.microphone() {
                Some(on) => self.link.set_microphone(!on),
                None => self
                    .overlay
                    .say("start xv with --mic to use the microphone"),
            },
            Action::Mute => {
                let muted = !self.muted.fetch_xor(true, Ordering::Relaxed);
                self.say(if muted { "muted" } else { "unmuted" });
            }
        }
    }

    /// Finding the devices can take a moment, so another thread does it.
    fn next_audio_device(&mut self) {
        let (Some(reports), true) = (self.later.clone(), self.opts.audio) else {
            return self.overlay.say("this session has no sound");
        };
        let device = self.audio_device.clone();
        std::thread::spawn(move || {
            let devices = crate::audio::output_devices();
            let mut device = device.lock().unwrap();
            *device = crate::audio::next_output(device.as_deref(), &devices);
            let name = device.as_deref().or(devices.first().map(String::as_str));
            let text = format!("sound on {}", name.unwrap_or("no device"));
            drop(device);
            let _ = reports.send(Report::Say(text));
        });
    }

    fn save_replay(&mut self) {
        let (Some(tape), Some(reports), Some(folder)) =
            (&self.replay, &self.later, &self.opts.replay_folder)
        else {
            return self
                .overlay
                .say("instant replay is off; start with --instant-replay");
        };
        let reports = reports.clone();
        tape.save(folder.clone(), move |text| {
            let _ = reports.send(Report::Say(text));
        });
    }

    /// Reads the clipboard off this thread, which a slow clipboard owner must not hold up.
    fn type_clipboard(&mut self) {
        if self.typing.cancel() {
            return self.overlay.say("typing stopped");
        }
        if !self.keyboard_grab_allowed() {
            return self.overlay.say("this session may not type");
        }
        if self.typing.confirm(Instant::now()) {
            self.overlay.clear_message();
            return self.release_keys();
        }
        // Ctrl, Alt and Shift are down for the shortcut; the text must not come with them.
        self.release_keys();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("xv-type-clipboard".into())
            .spawn(move || {
                use streetlight_proto::control::ClipboardContent;
                let text = match xv_clipboard::read(false) {
                    Ok(Some(ClipboardContent::Text(text))) => Some(text),
                    _ => None,
                };
                let _ = tx.send(text);
            });
        if spawned.is_ok() {
            self.to_type = Some(rx);
        }
    }

    fn poll_typing(&mut self, now: Instant) {
        let any_text = self.client.supports_text();
        if let Some(rx) = &self.to_type {
            let text = match rx.try_recv() {
                Ok(text) => Some(text),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(None),
            };
            if let Some(text) = text {
                self.to_type = None;
                match self.typing.offer(text.as_deref(), any_text, now) {
                    Offer::Started => {}
                    Offer::Say(words) => self.overlay.say(&words),
                }
            }
        }
        if self.typing.active() && !self.keyboard_grab_allowed() {
            self.typing.cancel();
            self.overlay.say("typing stopped");
        }
        for event in self.typing.poll(any_text, now) {
            self.client.send_input(event);
        }
    }

    fn update_overlay(&mut self, now: Instant) {
        // The lock behind the stats is short, but there is no need for it at every wake.
        let stats = self.client.stats();
        self.overlay.losses(stats.frames_lost);
        let change = self.overlay.update(now, now_us(), || overlay::Numbers {
            rtt_ms: stats.rtt_ms,
            fps: stats.fps,
            mbps: stats.mbps,
            lost: stats.frames_lost,
            stream: format!(
                "{:?} {}x{} AT {}",
                self.info.codec, self.info.width, self.info.height, self.info.fps
            ),
            decoder: self.decoder.clone(),
            path: self.link.path(),
            audio_ms: self.audio_delay_ms,
        });
        let Some(surface) = self.windows.first_mut() else {
            return;
        };
        match &change {
            overlay::Change::None => return,
            overlay::Change::Hide => surface.renderer.set_overlay(None),
            overlay::Change::Show(canvas) => surface.renderer.set_overlay(Some(canvas)),
        }
        surface.window.request_redraw();
    }

    fn switch_mode(&mut self) {
        let Some(next) = self.opts.other_presentation.take() else {
            return;
        };
        let started = Instant::now();
        let previous = std::mem::replace(&mut self.opts.presentation, next);
        self.opts.other_presentation = Some(previous);
        self.link.set_play(next.name == "play");
        self.audio_buffer_ms
            .store(next.audio_buffer_ms, Ordering::Relaxed);
        self.pointer.wanted = self.locks_pointer();
        self.sync_pointer();
        for surface in &mut self.windows {
            surface.renderer.set_immediate(next.immediate);
        }
        self.update_title();
        tracing::debug!(
            profile = next.name,
            elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
            "viewer profile changed"
        );
        self.say(&format!("viewer mode {}", next.name));
    }

    fn focused_window(&self) -> Option<Arc<Window>> {
        let id = self.focused?;
        self.windows
            .iter()
            .find(|surface| surface.window.id() == id)
            .map(|surface| surface.window.clone())
    }

    /// Whether the pointer starts out locked in this mode.
    fn locks_pointer(&self) -> bool {
        if self.info.cursor_metadata {
            self.pointer.hidden
        } else {
            self.opts.presentation.relative_pointer
        }
    }

    /// Draws the host's pointer and follows a game that takes it (P2.2). Desktop apps hide the
    /// pointer while someone types, so a plain window does not follow it.
    fn follow_pointer(&mut self) {
        if !self.info.cursor_metadata {
            return;
        }
        let cursor = self.client.cursor();
        let seen = (
            cursor.position.epoch,
            cursor.position.serial,
            cursor.bitmap.as_ref().map(|bitmap| bitmap.id),
        );
        if self.cursor_seen != Some(seen) {
            self.cursor_seen = Some(seen);
            for surface in &mut self.windows {
                surface.renderer.set_cursor(&cursor);
                surface.window.request_redraw();
            }
        }
        let playing = self.opts.presentation.name == "play"
            || self
                .focused_window()
                .is_some_and(|window| window.fullscreen().is_some());
        self.pointer
            .follow(playing && self.client.pointer_captured());
    }

    fn sync_pointer(&mut self) {
        if let Some(window) = self.focused_window() {
            let allowed = self.monitors.is_empty()
                && !self.menu.open
                && !self.view_only
                && self.reconnecting.is_none()
                && !self.opts.input_hold.load(Ordering::Relaxed)
                && self.client.permissions().is_none_or(|grant| grant.control);
            self.pointer.sync(&window, allowed);
        }
    }

    fn keyboard_grab_allowed(&self) -> bool {
        self.input_allowed()
            && self.reconnecting.is_none()
            && self.client.permissions().is_none_or(|p| p.control)
    }

    fn toggle_grabs(&mut self, event_loop: &ActiveEventLoop) {
        if self.keyboard_grab.is_some() || self.pointer.grabbed {
            self.release_keyboard_grab();
            self.pointer.wanted = false;
        } else if self.keyboard_grab_allowed()
            && let Some(window) = self.focused_window()
        {
            match Grab::new(window, self.mailbox.proxy.clone()) {
                Ok(grab) => {
                    self.keyboard_grab = Some(grab);
                    self.poll_keyboard_grab(event_loop);
                }
                Err(error) => self.say(&format!("could not capture keyboard shortcuts: {error:#}")),
            }
            self.pointer.wanted = self.locks_pointer();
        }
        self.sync_pointer();
    }

    fn release_keyboard_grab(&mut self) {
        if self.keyboard_grab.take().is_some() {
            self.release_keys();
            self.grab_status = GrabStatus::Inactive;
            self.update_title();
            tracing::debug!("keyboard shortcuts released");
        }
    }

    fn poll_keyboard_grab(&mut self, _event_loop: &ActiveEventLoop) {
        if !self.keyboard_grab_allowed() {
            self.release_keyboard_grab();
            return;
        }
        let Some(grab) = &mut self.keyboard_grab else {
            return;
        };
        match grab.poll() {
            Ok(GrabStatus::Inactive) => self.release_keyboard_grab(),
            Ok(status) if self.grab_status != status => {
                self.grab_status = status;
                self.update_title();
                tracing::debug!(?status, "keyboard shortcut capture changed");
            }
            Ok(_) => {}
            Err(error) => {
                self.release_keyboard_grab();
                self.say(&format!("keyboard shortcut capture ended: {error:#}"));
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(grab) = &mut self.keyboard_grab {
            for event in grab.take_keys() {
                self.modifiers = event.modifiers;
                let winit_key = xv_keymap::winit_table()
                    .iter()
                    .find_map(|&(key, evdev)| (evdev == event.physical).then_some(key));
                self.forward_key(_event_loop, winit_key, event.physical, event.down);
                if self.keyboard_grab.is_none() {
                    break;
                }
            }
        }
    }

    fn forward_key(
        &mut self,
        event_loop: &ActiveEventLoop,
        key: Option<KeyCode>,
        physical: u16,
        down: bool,
    ) {
        if self.menu.open {
            if down {
                use crate::MenuPress;
                let action = match key {
                    Some(KeyCode::ArrowUp) => MenuPress::Up,
                    Some(KeyCode::ArrowDown) => MenuPress::Down,
                    Some(KeyCode::Enter) => MenuPress::Accept,
                    Some(KeyCode::Escape) => MenuPress::Back,
                    _ => return,
                };
                let change = self.menu.press(action);
                self.apply_menu_change(event_loop, change);
            }
            return;
        }
        if down && key.is_some_and(|key| self.shortcut(event_loop, key)) {
            return;
        }
        let modifier = matches!(
            key,
            Some(
                KeyCode::ControlLeft
                    | KeyCode::ControlRight
                    | KeyCode::AltLeft
                    | KeyCode::AltRight
                    | KeyCode::ShiftLeft
                    | KeyCode::ShiftRight
            )
        );
        if down && !modifier && self.typing.cancel() {
            // This key would land in the middle of the text.
            return self.overlay.say("typing stopped");
        }
        if key == Some(KeyCode::Escape) {
            self.pointer.escape_since = (down && self.pointer.grabbed).then(Instant::now);
        }
        self.flush_pointer();
        self.send_key(physical, down);
    }

    fn flush_pointer(&mut self) {
        if let Some((dx, dy)) = self.pointer.take_motion() {
            self.send(InputEvent::MouseMove { dx, dy });
        }
    }

    fn release_gamepad(&mut self) {
        if let Some(gamepads) = self.gamepads.as_mut() {
            gamepads.forward(&self.client, &mut self.menu, false, self.opts.menu_shortcut);
            gamepads.suspend().for_each(drop);
        }
        self.menu.reset_input();
    }

    fn show_menu(&mut self) {
        if self.menu.open {
            self.release_all();
        }
        self.sync_pointer();
        let rows = self.menu_rows();
        self.menu
            .offer(rows.iter().map(|(action, _)| *action).collect());
        let image = self.menu.open.then(|| {
            if self.menu.rate_prompt {
                (menu::SIZE, menu::image(self.menu.selected == 1, true))
            } else {
                menu::panel(&rows, self.menu.selected)
            }
        });
        for surface in &mut self.windows {
            surface
                .renderer
                .set_menu(image.as_ref().map(|(size, image)| (*size, &image[..])));
            surface.window.request_redraw();
        }
    }

    fn apply_menu_change(&mut self, event_loop: &ActiveEventLoop, change: Change) {
        match change {
            Change::Quit => self.end(event_loop, Ended::Closed),
            Change::Redraw => self.show_menu(),
            Change::Do(action) => {
                // Closed first, so that an action finds the session as it is without the menu.
                self.show_menu();
                self.act(event_loop, action);
                if self.menu.open {
                    self.show_menu();
                }
            }
            Change::AnswerRate(accept) => {
                self.link.answer_lower_frame_rate(accept);
                self.show_menu();
            }
            Change::None => {}
        }
    }

    fn poll_gamepads(&mut self, event_loop: &ActiveEventLoop, now: Instant) -> Option<Instant> {
        if self.focused.is_none() {
            self.release_gamepad();
            return None;
        }
        let enabled = self.opts.presentation.gamepads
            && !self.view_only
            && self.reconnecting.is_none()
            && !self.opts.input_hold.load(Ordering::Relaxed)
            && self.client.permissions().is_some_and(|grant| grant.control)
            && self.client.supports_gamepad_grants();
        if self.gamepads.is_none() && !self.gamepads_unavailable {
            match Gamepads::new() {
                Ok(gamepads) => self.gamepads = Some(gamepads),
                Err(error) => {
                    self.gamepads_unavailable = true;
                    if self.opts.presentation.gamepads {
                        tracing::warn!(%error, "gamepads unavailable");
                    } else {
                        tracing::debug!(%error, "controller menu unavailable");
                    }
                }
            }
        }
        let gamepads = self.gamepads.as_mut()?;
        let shortcut = self.opts.menu_shortcut;
        let change = self.menu.update(gamepads.poll(now), now, shortcut);
        gamepads.forward(
            &self.client,
            &mut self.menu,
            enabled && change != Change::Quit,
            shortcut,
        );
        let deadline = gamepads.deadline();
        self.apply_menu_change(event_loop, change);
        Some(deadline)
    }

    /// Picks up a new connection, or notices the link is being re-established (BL-101).
    fn sync_link(&mut self) {
        let generation = self.link.generation();
        if generation != self.generation {
            self.release_gamepad();
            self.generation = generation;
            self.client = self.link.client();
            self.info = self.link.info();
            self.timing = Timing::default();
            self.overlay.reconnected();
            if self.reconnecting.take().is_some() {
                self.update_title();
            }
        }
        if let LinkState::Reconnecting(why) = self.link.state()
            && self.reconnecting.is_none()
        {
            // The server lets go of everything when the old session ends (XV-403).
            self.held_keys.clear();
            self.held_buttons.clear();
            self.release_keyboard_grab();
            #[cfg(target_os = "macos")]
            self.drag.cancel_pending();
            self.reconnecting = Some(why);
            self.update_title();
        }
    }

    fn update_title(&self) {
        for Surface { window: w, .. } in &self.windows {
            let suffix = if self.reconnecting.is_some() {
                " — reconnecting…"
            } else if self.view_only {
                " — view only"
            } else if self.holding {
                " — input paused: this computer is being controlled"
            } else if self.grab_status == GrabStatus::Active && self.focused == Some(w.id()) {
                " — keyboard captured"
            } else if self.keyboard_grab.is_some() && self.focused == Some(w.id()) {
                " — keyboard capture requested"
            } else {
                ""
            };
            w.set_title(&format!(
                "{} · {}{suffix}",
                self.opts.title, self.opts.presentation.name
            ));
        }
    }

    fn print_stats(&self) {
        let s = self.client.stats();
        eprintln!(
            "stats: {:.0} fps, {:.1} Mbit/s, rtt {:.1} ms, decode {:.1} ms, frames {} decoded {} shown {}, lost {} recovered {}, decode errors {}, audio underruns {} (delay {})",
            s.fps,
            s.mbps,
            s.rtt_ms,
            s.decode_ms,
            s.frames,
            s.frames_decoded,
            self.presented,
            s.frames_lost,
            s.frames_recovered,
            s.decode_errors,
            s.audio_underruns,
            self.audio_delay_ms
                .map_or("-".to_string(), |ms| format!("{ms} ms"))
        );
        if let Some(clock) = self.client.clock_report() {
            eprintln!(
                "one-way clock error bound {:.2} ms",
                clock.error_bound_us as f64 / 1000.0
            );
        }
        let timing = self.timing.report(now_us());
        if !timing.is_empty() {
            eprintln!(
                "viewer frame stages over 10 s (p50/p95/p99 in ms) {}",
                serde_json::Value::Object(timing)
            );
        }
    }

    fn write_stats_json(&self) {
        let Some(path) = &self.opts.stats_json else {
            return;
        };
        let stats = self.client.stats();
        let mut json = serde_json::to_value(&stats).unwrap_or_default();
        if let Some(map) = json.as_object_mut() {
            let clock = self.client.clock_report();
            if clock.is_none_or(|sample| !sample.usable_for_one_way()) {
                map.remove("network_latency_ms");
            }
            map.insert("one_way_clock".into(), serde_json::json!(clock));
            map.insert("frames_shown".into(), self.presented.into());
            map.insert(
                "seconds".into(),
                self.started.elapsed().as_secs_f64().into(),
            );
            map.insert("width".into(), self.info.width.into());
            map.insert("height".into(), self.info.height.into());
            map.insert("stream_fps".into(), self.info.fps.into());
            map.insert("viewer_mode".into(), self.opts.presentation.name.into());
            map.insert(
                "viewer_frame_timing_ms".into(),
                self.timing.report(now_us()).into(),
            );
            map.insert("viewer_frame_gaps".into(), self.timing.gaps(now_us()));
            if let Some(ms) = self.audio_delay_ms {
                map.insert("audio_delay_ms".into(), ms.into());
            }
        }
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, serde_json::to_vec_pretty(&json).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    /// Says something that happened in the background, and brings the menu up to date with it.
    fn tell(&mut self, text: &str) {
        self.say(text);
        self.overlay.say(text);
        if self.menu.open {
            self.show_menu();
        }
    }

    fn drain_reports(&mut self) {
        if let Some((text, progress)) = self.link.take_notice() {
            if progress {
                self.overlay.say(&text);
            } else {
                self.tell(&text);
            }
        }
        while let Ok(report) = self.reports.try_recv() {
            match report {
                Report::Decoder(d) => {
                    if !self.opts.quiet {
                        eprintln!("decoder: {d}");
                    }
                    self.decoder = d;
                }
                Report::Say(text) => self.tell(&text),
                Report::Decoded(us) => self.client.report_decode(us),
                Report::DecodeError(e) => {
                    self.decode_errors += 1;
                    self.client.report_decode_error();
                    tracing::warn!("decode error: {e}");
                }
                Report::Audio {
                    underruns,
                    errors,
                    delay_ms,
                } => {
                    self.audio_delay_ms = Some(delay_ms);
                    self.client.report_audio_stats(underruns, errors)
                }
            }
        }
    }

    fn open_surface(
        &self,
        event_loop: &ActiveEventLoop,
        size: PhysicalSize<u32>,
        tile: Option<&MonitorTile>,
    ) -> Result<Surface> {
        let fullscreen = if let Some(tile) = tile {
            anyhow::ensure!(
                event_loop.available_monitors().any(|m| m == tile.handle),
                "a viewer monitor was disconnected before streaming; reconnect to match the current layout"
            );
            Some(Fullscreen::Borderless(Some(tile.handle.clone())))
        } else {
            self.opts.fullscreen.then_some(Fullscreen::Borderless(None))
        };
        let attrs = Window::default_attributes()
            .with_title(&self.opts.title)
            .with_inner_size(size)
            .with_fullscreen(fullscreen);
        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|e| anyhow::anyhow!("cannot open the window: {e}"))?,
        );
        let mut renderer = Renderer::new(
            window.clone(),
            self.opts.presentation.immediate,
            self.opts.vsync,
            self.info.color,
            self.opts.tone_map,
        )
        .map_err(|e| e.context("cannot draw video"))?;
        let tile = tile.map(|tile| tile.geometry);
        renderer.set_scaling(self.scaling);
        if let Some(tile) = tile {
            renderer.set_crop(tile.uv());
        }
        tracing::info!("renderer: {}", renderer.description);
        Ok(Surface {
            window,
            renderer,
            tile,
        })
    }

    fn redraw(&mut self, index: usize) {
        self.flush_pointer();
        if self.menu.open {
            self.windows[index].draw();
            return;
        }
        let Some(frame) = self.mailbox.take() else {
            self.windows[index].draw();
            return;
        };
        let upload_started = now_us();
        for surface in &mut self.windows {
            surface.renderer.upload(&frame.picture);
        }
        let uploaded = now_us();
        let mut shown = false;
        for surface in &mut self.windows {
            shown |= surface.draw();
        }
        if shown {
            self.presented += 1;
            let submitted = now_us();
            let p = frame.picture;
            self.client
                .report_presentation(p.decoded_us, p.capture_us, submitted);
            let times = FrameTimes {
                received: frame.received_us,
                decode_started: frame.decode_started_us,
                decoded: p.decoded_us,
                upload_started,
                uploaded,
                submitted,
                context: frame.context,
            };
            let capture_to_present_us = self
                .client
                .clock_report()
                .filter(|clock| clock.usable_for_one_way())
                .and_then(|_| submitted.checked_sub(self.client.host_to_local_us(p.capture_us)));
            self.link.frame_shown(crate::session::Shown {
                times,
                capture_to_present_us,
            });
            let stall = self.timing.record(times);
            self.overlay.frame(
                submitted,
                submitted.saturating_sub(times.received),
                capture_to_present_us,
                stall,
            );
        }
    }

    #[cfg(target_os = "macos")]
    fn claim_drag(&mut self, index: usize) {
        let window = &self.windows[index].window;
        if self.focused == Some(window.id())
            && !self.view_only
            && !self.pointer.grabbed
            && self.held_buttons.contains(&Button::Left)
            && window.fullscreen().is_none()
        {
            self.drag.begin_claim(
                window.id(),
                self.client.clone(),
                u64::from_le_bytes(self.info.token[..8].try_into().unwrap()),
                self.opts.quiet,
            );
        }
    }
}

fn button(b: MouseButton) -> Option<Button> {
    Some(match b {
        MouseButton::Left => Button::Left,
        MouseButton::Right => Button::Right,
        MouseButton::Middle => Button::Middle,
        MouseButton::Back => Button::Back,
        MouseButton::Forward => Button::Forward,
        MouseButton::Other(_) => return None,
    })
}

impl ApplicationHandler<Wake> for App<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.windows.is_empty() {
            return;
        }
        event_loop.listen_device_events(DeviceEvents::WhenFocused);
        // Start at the stream's size, but no larger than 90% of the screen.
        let mut size = PhysicalSize::new(self.info.width, self.info.height);
        if !self.opts.fit_to_stream
            && let Some(m) = event_loop.primary_monitor()
        {
            let (mw, mh) = (m.size().width as f64 * 0.9, m.size().height as f64 * 0.9);
            let scale = (mw / size.width as f64)
                .min(mh / size.height as f64)
                .min(1.0);
            size = PhysicalSize::new(
                (size.width as f64 * scale) as u32,
                (size.height as f64 * scale) as u32,
            );
        }
        let windows = if self.monitors.is_empty() {
            self.open_surface(event_loop, size, None)
                .map(|surface| vec![surface])
        } else {
            self.monitors
                .iter()
                .map(|tile| self.open_surface(event_loop, tile.handle.size(), Some(tile)))
                .collect()
        };
        match windows {
            Ok(windows) => self.windows = windows,
            Err(e) => {
                self.error = Some(e);
                return event_loop.exit();
            }
        }
        self.update_title();
        self.started = Instant::now();
    }

    fn user_event(&mut self, _: &ActiveEventLoop, _: Wake) {
        if !self.menu.open
            && let Some(surface) = self.windows.first()
        {
            surface.window.request_redraw();
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if self.pointer.grabbed
            && let DeviceEvent::MouseMotion { delta } = event
        {
            let now = Instant::now();
            if self
                .pointer
                .deadline
                .is_some_and(|deadline| now >= deadline)
            {
                self.flush_pointer();
            }
            if let Some((dx, dy)) = self.pointer.motion(delta, now) {
                self.send(InputEvent::MouseMove { dx, dy });
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(index) = self
            .windows
            .iter()
            .position(|surface| surface.window.id() == id)
        else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => self.end(event_loop, Ended::Closed),
            WindowEvent::Resized(size) => {
                let surface = &mut self.windows[index];
                surface.renderer.resize(size.width, size.height);
                surface.window.request_redraw();
            }
            WindowEvent::RedrawRequested => self.redraw(index),
            WindowEvent::DroppedFile(path) => self.drops.send(&self.link, path),
            WindowEvent::Focused(focused) => {
                if focused {
                    if self.focused.is_some_and(|previous| previous != id) {
                        self.release_all();
                    }
                    self.focused = Some(id);
                } else if self.focused == Some(id) {
                    self.pointer.release(&self.windows[index].window);
                    self.focused = None;
                    self.modifiers = ModifiersState::empty();
                    self.release_all();
                }
                self.sync_pointer();
                self.sync_clipboard();
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else {
                    return;
                };
                if event.repeat {
                    return; // the server's desktop repeats keys itself
                }
                if let Some(evdev) = xv_keymap::winit_to_evdev(code) {
                    self.forward_key(
                        event_loop,
                        Some(code),
                        evdev,
                        event.state == ElementState::Pressed,
                    );
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if !self.pointer.grabbed
                    && let Some((x, y)) = self.windows[index].to_stream(position.x, position.y)
                {
                    self.send(InputEvent::MouseAbs { x, y });
                }
                #[cfg(target_os = "macos")]
                {
                    let size = self.windows[index].window.inner_size();
                    if position.x < 0.0
                        || position.y < 0.0
                        || position.x >= f64::from(size.width)
                        || position.y >= f64::from(size.height)
                    {
                        self.claim_drag(index);
                    }
                }
            }
            #[cfg(target_os = "macos")]
            WindowEvent::CursorLeft { .. } => self.claim_drag(index),
            #[cfg(target_os = "macos")]
            WindowEvent::CursorEntered { .. } if self.held_buttons.contains(&Button::Left) => {
                self.drag.cancel_pending()
            }
            WindowEvent::MouseInput {
                state, button: b, ..
            } => {
                if let Some(b) = button(b) {
                    self.flush_pointer();
                    self.send(InputEvent::MouseButton {
                        button: b,
                        down: state == ElementState::Pressed,
                    });
                    #[cfg(target_os = "macos")]
                    if b == Button::Left {
                        if state == ElementState::Pressed
                            && self.held_buttons.contains(&Button::Left)
                            && self.windows[index].window.fullscreen().is_none()
                        {
                            self.drag.press(id);
                        } else {
                            self.drag.cancel_pending();
                        }
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                // winit: positive y scrolls up, positive x scrolls left. Wire: 120 per notch, up and right positive.
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => ((-x * 120.0) as i32, (y * 120.0) as i32),
                    MouseScrollDelta::PixelDelta(p) => ((-p.x * 6.0) as i32, (p.y * 6.0) as i32),
                };
                if dx != 0 || dy != 0 {
                    self.flush_pointer();
                    self.send(InputEvent::Scroll { dx, dy });
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.sync_link();
        if self
            .menu
            .sync_rate_prompt(self.link.lower_frame_rate_pending())
        {
            self.show_menu();
        }
        self.sync_clipboard();
        self.drain_reports();
        let hold = self.opts.input_hold.load(Ordering::Relaxed);
        if hold != self.holding {
            self.holding = hold;
            if hold {
                self.release_all();
            }
            if !self.view_only {
                self.say(if hold {
                    "input paused: this computer is being controlled from elsewhere, and sending \
                     input back would loop"
                } else {
                    "input resumed"
                });
            }
            self.update_title();
        }
        if self
            .pointer
            .escape_since
            .is_some_and(|since| since.elapsed() >= Duration::from_secs(1))
        {
            self.pointer.wanted = false;
        }
        self.follow_pointer();
        self.sync_pointer();
        self.poll_keyboard_grab(event_loop);
        #[cfg(target_os = "macos")]
        if let Some(window) = self.focused_window() {
            let client = &self.client;
            match self.drag.start_ready(&window, || {
                if let Some(code) = xv_keymap::winit_to_evdev(KeyCode::Escape) {
                    client.send_input(InputEvent::Key { code, down: true });
                    client.send_input(InputEvent::Key { code, down: false });
                }
                client.send_input(InputEvent::MouseButton {
                    button: Button::Left,
                    down: false,
                });
            }) {
                Ok(true) => self.held_buttons.retain(|button| *button != Button::Left),
                Ok(false) => {}
                Err(error) => self.say(&format!("could not start the local file drag: {error:#}")),
            }
        }
        if (self.stop)() {
            return self.end(event_loop, Ended::Stopped);
        }
        if let Some(reason) = self.link.ended() {
            return self.end(event_loop, Ended::Lost(reason));
        }
        if self.opts.frames.is_some_and(|n| self.presented >= n)
            || self
                .opts
                .duration
                .is_some_and(|d| self.started.elapsed() >= d)
        {
            return self.end(event_loop, Ended::Done);
        }
        if let Some(every) = self.opts.stats_every
            && self.last_stats.elapsed() >= every
        {
            self.last_stats = Instant::now();
            self.print_stats();
        }
        if self.last_json.elapsed() >= Duration::from_secs(5) {
            self.last_json = Instant::now();
            self.write_stats_json();
        }
        let now = Instant::now();
        if self
            .pointer
            .deadline
            .is_some_and(|deadline| now >= deadline)
        {
            self.flush_pointer();
        }
        self.poll_typing(now);
        self.update_overlay(now);
        // A pointer that moves over a still picture brings no frame with it.
        let next = now + Duration::from_millis(if self.info.cursor_metadata { 8 } else { 50 });
        let next = self
            .poll_gamepads(event_loop, now)
            .map_or(next, |deadline| next.min(deadline));
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            self.pointer
                .deadline
                .map_or(next, |deadline| next.min(deadline)),
        ));
    }
}
