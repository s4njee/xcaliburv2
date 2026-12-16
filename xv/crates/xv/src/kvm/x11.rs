use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use streetlight_proto::control::{InputEvent, MouseButton};
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xinput::{self, ConnectionExt as _, XIEventMask};
use x11rb::protocol::xproto::{ConnectionExt as _, EventMask, GrabMode, GrabStatus, Window};
use x11rb::{
    CURRENT_TIME, NONE, connection::Connection, protocol::Event, rust_connection::RustConnection,
};

use super::{Link, integer_delta};

pub(super) fn capture(link: &mut Link, host: &str, quiet: bool) -> Result<()> {
    let (connection, index) =
        x11rb::connect(None).context("could not connect to the local X11 desktop")?;
    // Use a separate X client for XI2 motion, so it remains a root listener while the core
    // pointer grab delivers buttons and keys to our other connection.
    let (raw, _) = x11rb::connect(None)?;
    let root = connection.setup().roots[index].root;
    let bounds = connection.get_geometry(root)?.reply()?;
    ensure!(
        bounds.width > 3 && bounds.height > 1,
        "X11 has no usable screen edge"
    );
    let version = raw.xinput_xi_query_version(2, 1)?.reply()?;
    ensure!(
        (version.major_version, version.minor_version) >= (2, 1),
        "XInput 2.1 is required for edge capture"
    );
    connection.xfixes_query_version(4, 0)?.reply()?;
    raw.xinput_xi_select_events(
        root,
        &[xinput::EventMask {
            deviceid: u8::from(xinput::Device::ALL_MASTER) as u16,
            mask: vec![XIEventMask::RAW_MOTION],
        }],
    )?
    .check()?;
    raw.flush()?;
    if !quiet {
        eprintln!(
            "Push past the right edge to control {host}. Ctrl+Alt+Shift+Esc brings the pointer back."
        );
    }
    let mut grab = None;
    let mut motion = (0.0, 0.0);
    let mut last_check = Instant::now();
    while !crate::signal::stopping() {
        if last_check.elapsed() >= Duration::from_millis(100) {
            last_check = Instant::now();
            if let Some(reason) = link.client.stopped_reason() {
                bail!("{reason}");
            }
            if !link
                .client
                .permissions()
                .is_some_and(|grant| grant.view && grant.control)
            {
                bail!("the host revoked input-only control");
            }
        }
        let event = match connection.poll_for_event()? {
            Some(event) => Some(event),
            None => raw.poll_for_event()?,
        };
        let Some(event) = event else {
            let mut fds = [&connection, &raw].map(|socket| libc::pollfd {
                fd: socket.stream().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
            unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 50) };
            continue;
        };
        match event {
            Event::XinputRawMotion(event) => {
                let (x, y) = axes(&event);
                if grab.is_some() {
                    let dx = integer_delta(&mut motion.0, x);
                    let dy = integer_delta(&mut motion.1, y);
                    if dx != 0 || dy != 0 {
                        link.send(InputEvent::MouseMove { dx, dy });
                    }
                } else if x > 0.0 {
                    let position = connection.query_pointer(root)?.reply()?;
                    if i32::from(position.root_x) >= i32::from(bounds.width) - 1 {
                        grab = Some(Grab::start(
                            &connection,
                            root,
                            position.root_x,
                            position.root_y,
                        )?);
                        motion = (0.0, 0.0);
                        let position =
                            i32::from(position.root_y).clamp(0, i32::from(bounds.height) - 1);
                        let y = ((position * i32::from(u16::MAX)) / (i32::from(bounds.height) - 1))
                            as u16;
                        link.enter(y)?;
                    }
                }
            }
            Event::KeyPress(event) if grab.is_some() && event.detail >= 8 => {
                if link.send(InputEvent::Key {
                    code: u16::from(event.detail) - 8,
                    down: true,
                }) {
                    grab.take();
                }
            }
            Event::KeyRelease(event) if grab.is_some() && event.detail >= 8 => {
                link.send(InputEvent::Key {
                    code: u16::from(event.detail) - 8,
                    down: false,
                });
            }
            Event::ButtonPress(event) if grab.is_some() => {
                if let Some(event) = button(event.detail, true) {
                    link.send(event);
                }
            }
            Event::ButtonRelease(event) if grab.is_some() => {
                if let Some(event) = button(event.detail, false) {
                    link.send(event);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn axes(event: &xinput::RawMotionEvent) -> (f32, f32) {
    let mask = event.valuator_mask.first().copied().unwrap_or(0);
    let mut values = event.axisvalues_raw.iter();
    let mut axis = |flag| {
        if mask & flag != 0 {
            values.next().map_or(0.0, |fp| {
                fp.integral as f32 + fp.frac as f32 / 4_294_967_296.0
            })
        } else {
            0.0
        }
    };
    (axis(1), axis(2))
}

fn button(detail: u8, down: bool) -> Option<InputEvent> {
    let button = match detail {
        1 => MouseButton::Left,
        2 => MouseButton::Middle,
        3 => MouseButton::Right,
        4 if down => return Some(InputEvent::Scroll { dx: 0, dy: 120 }),
        5 if down => return Some(InputEvent::Scroll { dx: 0, dy: -120 }),
        6 if down => return Some(InputEvent::Scroll { dx: -120, dy: 0 }),
        7 if down => return Some(InputEvent::Scroll { dx: 120, dy: 0 }),
        8 => MouseButton::Back,
        9 => MouseButton::Forward,
        _ => return None,
    };
    Some(InputEvent::MouseButton { button, down })
}

struct Grab<'a> {
    connection: &'a RustConnection,
    root: Window,
    x: i16,
    y: i16,
}

impl<'a> Grab<'a> {
    fn start(connection: &'a RustConnection, root: Window, x: i16, y: i16) -> Result<Self> {
        let pointer = connection
            .grab_pointer(
                false,
                root,
                EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                NONE,
                NONE,
                CURRENT_TIME,
            )?
            .reply()?;
        ensure!(
            pointer.status == GrabStatus::SUCCESS,
            "X11 could not grab the local pointer"
        );
        let grab = Self {
            connection,
            root,
            x: x.saturating_sub(3),
            y,
        };
        let keyboard = connection
            .grab_keyboard(false, root, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)?
            .reply()?;
        ensure!(
            keyboard.status == GrabStatus::SUCCESS,
            "X11 could not grab the local keyboard"
        );
        connection.xfixes_hide_cursor(root)?.check()?;
        Ok(grab)
    }
}

impl Drop for Grab<'_> {
    fn drop(&mut self) {
        let _ = self
            .connection
            .warp_pointer(NONE, self.root, 0, 0, 0, 0, self.x, self.y);
        let _ = self.connection.xfixes_show_cursor(self.root);
        let _ = self.connection.ungrab_keyboard(CURRENT_TIME);
        let _ = self.connection.ungrab_pointer(CURRENT_TIME);
        let _ = self.connection.flush();
    }
}
