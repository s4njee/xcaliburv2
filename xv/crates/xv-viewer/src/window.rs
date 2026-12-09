//! The winit window: drawing, keyboard and mouse (XV-801, XV-802, XV-804, XV-901, XV-902, XV-904).
//!
//! Shortcuts use Ctrl+Alt+Shift so they never collide with the remote desktop: Q quits,
//! F toggles fullscreen, V toggles view-only, S prints stats, M mutes.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Result;
use streetlight_client_core::{Client, InputEvent, MouseButton as Button, StreamInfo};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Fullscreen, Window, WindowId};

use crate::render::Renderer;
use crate::{Ended, Link, LinkState, Mailbox, Options, Report, Wake};

pub(crate) struct App<'a> {
    link: Arc<Link>,
    /// The link's client and stream as of `generation`.
    client: Arc<Client>,
    info: StreamInfo,
    generation: u64,
    /// Set while the link is reconnecting: why it was lost.
    reconnecting: Option<String>,
    opts: Options,
    mailbox: Arc<Mailbox>,
    reports: mpsc::Receiver<Report>,
    muted: Arc<AtomicBool>,
    stop: &'a dyn Fn() -> bool,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    error: Option<anyhow::Error>,
    ended: Option<Ended>,
    view_only: bool,
    /// `opts.input_hold` as last seen, to say when it changes.
    holding: bool,
    /// The audio playout delay, once sound is playing.
    audio_delay_ms: Option<usize>,
    focused: bool,
    modifiers: ModifiersState,
    held_keys: BTreeSet<u16>,
    held_buttons: Vec<Button>,
    started: Instant,
    presented: u64,
    decode_errors: u64,
    last_stats: Instant,
    last_json: Instant,
}

impl<'a> App<'a> {
    pub(crate) fn new(
        link: Arc<Link>,
        opts: Options,
        mailbox: Arc<Mailbox>,
        reports: mpsc::Receiver<Report>,
        muted: Arc<AtomicBool>,
        stop: &'a dyn Fn() -> bool,
    ) -> Self {
        Self {
            client: link.client(),
            info: link.info(),
            generation: link.generation(),
            reconnecting: None,
            link,
            view_only: opts.view_only,
            holding: false,
            audio_delay_ms: None,
            opts,
            mailbox,
            reports,
            muted,
            stop,
            window: None,
            renderer: None,
            error: None,
            ended: None,
            focused: false,
            modifiers: ModifiersState::empty(),
            held_keys: BTreeSet::new(),
            held_buttons: Vec::new(),
            started: Instant::now(),
            presented: 0,
            decode_errors: 0,
            last_stats: Instant::now(),
            last_json: Instant::now(),
        }
    }

    pub(crate) fn finish(mut self) -> Result<Ended> {
        self.release_all();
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
        if self.ended.is_none() {
            self.ended = Some(why);
        }
        event_loop.exit();
    }

    fn send(&mut self, event: InputEvent) {
        if self.view_only || !self.focused || self.opts.input_hold.load(Ordering::Relaxed) {
            return;
        }
        match event {
            InputEvent::Key { code, down: true } => {
                self.held_keys.insert(code);
            }
            InputEvent::Key { code, down: false } => {
                if !self.held_keys.remove(&code) {
                    return; // never release what we did not press
                }
            }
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
        for code in std::mem::take(&mut self.held_keys) {
            self.client
                .send_input(InputEvent::Key { code, down: false });
        }
        for button in std::mem::take(&mut self.held_buttons) {
            self.client.send_input(InputEvent::MouseButton {
                button,
                down: false,
            });
        }
    }

    fn shortcut(&mut self, event_loop: &ActiveEventLoop, key: KeyCode) -> bool {
        let m = self.modifiers;
        if !(m.control_key() && m.alt_key() && m.shift_key()) {
            return false;
        }
        match key {
            KeyCode::KeyQ => self.end(event_loop, Ended::Closed),
            KeyCode::KeyF => {
                if let Some(w) = &self.window {
                    let next = if w.fullscreen().is_some() {
                        None
                    } else {
                        Some(Fullscreen::Borderless(None))
                    };
                    w.set_fullscreen(next);
                }
            }
            KeyCode::KeyV => {
                self.release_all();
                self.view_only = !self.view_only;
                self.say(if self.view_only {
                    "view only: input is not sent"
                } else {
                    "input is sent again"
                });
                self.update_title();
            }
            KeyCode::KeyS => self.print_stats(),
            KeyCode::KeyM => {
                let muted = !self.muted.fetch_xor(true, Ordering::Relaxed);
                self.say(if muted { "muted" } else { "unmuted" });
            }
            _ => return false,
        }
        true
    }

    /// Picks up a new connection, or notices the link is being re-established (BL-101).
    fn sync_link(&mut self) {
        let generation = self.link.generation();
        if generation != self.generation {
            self.generation = generation;
            self.client = self.link.client();
            self.info = self.link.info();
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
            self.reconnecting = Some(why);
            self.update_title();
        }
    }

    fn update_title(&self) {
        if let Some(w) = &self.window {
            let suffix = if self.reconnecting.is_some() {
                " — reconnecting…"
            } else if self.view_only {
                " — view only"
            } else if self.holding {
                " — input paused: this computer is being controlled"
            } else {
                ""
            };
            w.set_title(&format!("{}{suffix}", self.opts.title));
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
    }

    fn write_stats_json(&self) {
        let Some(path) = &self.opts.stats_json else {
            return;
        };
        let stats = self.client.stats();
        let mut json = serde_json::to_value(&stats).unwrap_or_default();
        if let Some(map) = json.as_object_mut() {
            map.insert("frames_shown".into(), self.presented.into());
            map.insert(
                "seconds".into(),
                self.started.elapsed().as_secs_f64().into(),
            );
            map.insert("width".into(), self.info.width.into());
            map.insert("height".into(), self.info.height.into());
            map.insert("stream_fps".into(), self.info.fps.into());
            if let Some(ms) = self.audio_delay_ms {
                map.insert("audio_delay_ms".into(), ms.into());
            }
        }
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, serde_json::to_vec_pretty(&json).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    fn drain_reports(&mut self) {
        while let Ok(report) = self.reports.try_recv() {
            match report {
                Report::Decoder(d) => {
                    if !self.opts.quiet {
                        eprintln!("decoder: {d}");
                    }
                }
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

    /// Window pixel → 0..=65535 across the picture, or `None` over the black bars.
    fn to_stream(&self, x: f64, y: f64) -> Option<(u16, u16)> {
        let (rx, ry, rw, rh) = self.renderer.as_ref()?.video_rect()?;
        let (u, v) = ((x as f32 - rx) / rw, (y as f32 - ry) / rh);
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return None;
        }
        Some(((u * 65535.0).round() as u16, (v * 65535.0).round() as u16))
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
        if self.window.is_some() {
            return;
        }
        // Start at the stream's size, but no larger than 90% of the screen.
        let mut size = PhysicalSize::new(self.info.width, self.info.height);
        if let Some(m) = event_loop.primary_monitor() {
            let (mw, mh) = (m.size().width as f64 * 0.9, m.size().height as f64 * 0.9);
            let scale = (mw / size.width as f64)
                .min(mh / size.height as f64)
                .min(1.0);
            size = PhysicalSize::new(
                (size.width as f64 * scale) as u32,
                (size.height as f64 * scale) as u32,
            );
        }
        let attrs = Window::default_attributes()
            .with_title(&self.opts.title)
            .with_inner_size(size);
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.error = Some(anyhow::anyhow!("cannot open the window: {e}"));
                return event_loop.exit();
            }
        };
        if self.opts.fullscreen {
            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        match Renderer::new(window.clone()) {
            Ok(r) => {
                tracing::info!("renderer: {}", r.description);
                self.renderer = Some(r);
            }
            Err(e) => {
                self.error = Some(e.context("cannot draw video"));
                return event_loop.exit();
            }
        }
        self.window = Some(window);
        self.update_title();
        self.started = Instant::now();
    }

    fn user_event(&mut self, _: &ActiveEventLoop, _: Wake) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.end(event_loop, Ended::Closed),
            WindowEvent::Resized(size) => {
                if let Some(r) = self.renderer.as_mut() {
                    r.resize(size.width, size.height);
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                let Some(r) = self.renderer.as_mut() else {
                    return;
                };
                let picture = self.mailbox.take();
                if let Some(p) = &picture {
                    r.upload(p);
                }
                if r.draw()
                    && let Some(p) = picture
                {
                    self.presented += 1;
                    let now = streetlight_client_core::now_us();
                    self.client.report_presentation(
                        p.decoded_us,
                        self.client.host_to_local_us(p.capture_us),
                        now,
                    );
                }
            }
            WindowEvent::Focused(focused) => {
                self.focused = focused;
                if !focused {
                    self.release_all();
                }
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else {
                    return;
                };
                let down = event.state == ElementState::Pressed;
                if down && self.shortcut(event_loop, code) {
                    return;
                }
                if event.repeat {
                    return; // the server's desktop repeats keys itself
                }
                if let Some(evdev) = xv_keymap::winit_to_evdev(code) {
                    self.send(InputEvent::Key { code: evdev, down });
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some((x, y)) = self.to_stream(position.x, position.y) {
                    self.send(InputEvent::MouseAbs { x, y });
                }
            }
            WindowEvent::MouseInput {
                state, button: b, ..
            } => {
                if let Some(b) = button(b) {
                    self.send(InputEvent::MouseButton {
                        button: b,
                        down: state == ElementState::Pressed,
                    });
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                // winit: positive y scrolls up, positive x scrolls left. Wire: 120 per notch, up and right positive.
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => ((-x * 120.0) as i32, (y * 120.0) as i32),
                    MouseScrollDelta::PixelDelta(p) => ((-p.x * 6.0) as i32, (p.y * 6.0) as i32),
                };
                if dx != 0 || dy != 0 {
                    self.send(InputEvent::Scroll { dx, dy });
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.sync_link();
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
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(50),
        ));
    }
}
