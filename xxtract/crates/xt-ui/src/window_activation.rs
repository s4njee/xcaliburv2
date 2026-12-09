//! Apply a forwarded xdg-activation token to the existing GPUI Wayland
//! surface. Token protocol reference: xxplorer crates/xx-sys/src/activation.rs
//! @ c53afb29f2a7d11389812b5275e2858875dc9576.

use gpui::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_surface::WlSurface},
};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

struct Activation;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Activation {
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

impl Dispatch<XdgActivationV1, ()> for Activation {
    fn event(
        _: &mut Self,
        _: &XdgActivationV1,
        _: <XdgActivationV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

pub(crate) fn raise(window: &Window, token: Option<&str>) {
    if token.and_then(|token| activate(window, token)).is_some() {
        tracing::trace!(target: "xxtract::activation", "submitted forwarded Wayland activation token");
    } else {
        window.activate_window();
    }
}

fn activate(window: &Window, token: &str) -> Option<()> {
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) = (
        HasDisplayHandle::display_handle(window).ok()?.as_raw(),
        HasWindowHandle::window_handle(window).ok()?.as_raw(),
    ) else {
        return None;
    };
    // SAFETY: both live libwayland pointers are borrowed from the same GPUI
    // window on the UI thread. The guest backend and borrowed surface never
    // escape this function. Dropping the guest does not own either pointer.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()) }
        .ok()?;
    let conn = Connection::from_backend(backend);
    let target = WlSurface::from_id(&conn, id).ok()?;
    let (globals, queue) = registry_queue_init::<Activation>(&conn).ok()?;
    let result = globals
        .bind::<XdgActivationV1, _, _>(&queue.handle(), 1..=1, ())
        .ok()
        .and_then(|activation| {
            activation.activate(token.to_owned(), &target);
            activation.destroy();
            conn.flush().ok()
        });
    let _ = conn.backend().destroy_object(&globals.registry().id());
    result
}
