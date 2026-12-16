//! Use a local screen edge to focus an input-only desktop session.

use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::Result;
use streetlight_proto::control::InputEvent;
use xv_keymap::evdev::{
    KEY_ESC, KEY_LEFTALT, KEY_LEFTCTRL, KEY_LEFTSHIFT, KEY_RIGHTALT, KEY_RIGHTCTRL, KEY_RIGHTSHIFT,
};
use xv_viewer::core::Client;

use crate::config::{Config, Paths};
use crate::exit::{Code, fail};

mod clipboard;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "linux")]
mod x11;

pub fn run(
    paths: &Paths,
    config: &Config,
    host: &str,
    right_of: &str,
    clipboard: bool,
    quiet: bool,
) -> Result<()> {
    let local = crate::this_computer();
    let server_name = xv_ctl::call(&paths.server_dir(), &xv_ctl::Request::Status)
        .ok()
        .and_then(|result| match result {
            xv_ctl::Reply::Status(status) => Some(status.name),
            _ => None,
        });
    if !right_of.eq_ignore_ascii_case(&local)
        && !server_name
            .as_ref()
            .is_some_and(|name| right_of.eq_ignore_ascii_case(name))
    {
        return Err(fail(
            Code::Usage,
            format!("--right-of names this computer, {local:?}"),
        ));
    }
    platform(paths, config, host, clipboard, quiet)
}

#[cfg(target_os = "linux")]
fn platform(
    paths: &Paths,
    config: &Config,
    host: &str,
    clipboard: bool,
    quiet: bool,
) -> Result<()> {
    let (client, _connection, sync_clipboard) =
        crate::view::connect_input_only(paths, config, host)?;
    let epoch = client.start_input_only().map_err(|error| {
        let reason = error.to_string();
        if reason.contains("not allowed") || reason.contains("not granted") {
            fail(Code::PermissionDenied, reason)
        } else {
            fail(Code::Usage, reason)
        }
    })?;
    crate::signal::install();
    let client = Arc::new(client);
    let mut link = Link {
        client: client.clone(),
        active: false,
        keys: BTreeSet::new(),
        clipboard: (clipboard && sync_clipboard)
            .then(|| clipboard::Clipboard::start(client.clone(), epoch))
            .flatten(),
    };
    let result = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        wayland::capture(&mut link, host, quiet)
    } else {
        x11::capture(&mut link, host, quiet)
    };
    link.leave();
    drop(link);
    client.stop();
    client.disconnect();
    result
}

fn integer_delta(remainder: &mut f32, change: f32) -> i32 {
    if !change.is_finite() {
        return 0;
    }
    let sum = *remainder + change;
    let delta = sum as i32;
    *remainder = sum.fract();
    delta
}

#[cfg(not(target_os = "linux"))]
fn platform(_: &Paths, _: &Config, _: &str, _: bool, _: bool) -> Result<()> {
    Err(fail(
        Code::Usage,
        "local KVM edge capture requires Linux with the Wayland InputCapture portal or X11",
    ))
}

struct Link {
    client: Arc<Client>,
    active: bool,
    keys: BTreeSet<u16>,
    clipboard: Option<clipboard::Clipboard>,
}

impl Link {
    fn enter(&mut self, y: u16) -> Result<()> {
        self.client
            .arm_viewer_input()
            .then_some(())
            .ok_or_else(|| {
                fail(
                    Code::PermissionDenied,
                    "this device has no input-only control grant",
                )
            })?;
        self.active = true;
        self.keys.clear();
        self.client.send_input(InputEvent::MouseAbs { x: 128, y });
        if let Some(clipboard) = &self.clipboard {
            clipboard.handoff(true);
        }
        Ok(())
    }

    fn leave(&mut self) {
        if self.active {
            self.client.set_local_input_enabled(false);
            self.active = false;
            self.keys.clear();
            if let Some(clipboard) = &self.clipboard {
                clipboard.handoff(false);
            }
        }
    }

    /// Returns true when the local escape chord was consumed.
    fn send(&mut self, event: InputEvent) -> bool {
        if !self.active {
            return false;
        }
        if let InputEvent::Key { code, down } = event {
            if down {
                self.keys.insert(code);
            } else {
                self.keys.remove(&code);
            }
            let pressed = |left, right| self.keys.contains(&left) || self.keys.contains(&right);
            if down
                && code == KEY_ESC
                && pressed(KEY_LEFTCTRL, KEY_RIGHTCTRL)
                && pressed(KEY_LEFTALT, KEY_RIGHTALT)
                && pressed(KEY_LEFTSHIFT, KEY_RIGHTSHIFT)
            {
                self.leave();
                return true;
            }
        }
        self.client.send_input(event);
        false
    }
}
