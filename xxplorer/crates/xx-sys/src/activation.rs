//! xdg-activation tokens requested on a side Wayland connection (spikes/activation/RESULTS.md):
//! GPUI has no public API for a token to hand to an arbitrary child process.

use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle, globals::GlobalListContents};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};

struct State(Option<String>);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_activation_v1::XdgActivationV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &xdg_activation_v1::XdgActivationV1,
        _: xdg_activation_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        e: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = e {
            s.0 = Some(token);
        }
    }
}

/// A token for launching `app_id`, or `None` off Wayland / without xdg-activation.
pub fn request_token(app_id: &str) -> Option<String> {
    std::env::var_os("WAYLAND_DISPLAY")?;
    let conn = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = wayland_client::globals::registry_queue_init::<State>(&conn).ok()?;
    let qh = queue.handle();
    let activation: xdg_activation_v1::XdgActivationV1 = globals.bind(&qh, 1..=1, ()).ok()?;
    let token = activation.get_activation_token(&qh, ());
    token.set_app_id(app_id.to_string());
    token.commit();
    let mut state = State(None);
    for _ in 0..50 {
        if state.0.is_some() {
            break;
        }
        queue.blocking_dispatch(&mut state).ok()?;
    }
    token.destroy();
    state.0
}
