/// Ask the compositor to transfer focus from this launcher surface to a viewer.
pub fn token(window: &gpui::Window) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        wayland::token(window)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        None
    }
}

#[cfg(target_os = "linux")]
mod wayland {
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use wayland_backend::client::{Backend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_registry::WlRegistry, wl_surface::WlSurface};
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
    use wayland_protocols::xdg::activation::v1::client::{
        xdg_activation_token_v1::{self, XdgActivationTokenV1},
        xdg_activation_v1::XdgActivationV1,
    };

    pub(super) fn token(window: &gpui::Window) -> Option<String> {
        let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(handle)) = (
            window.display_handle().ok()?.as_raw(),
            HasWindowHandle::window_handle(window).ok()?.as_raw(),
        ) else {
            return None;
        };
        // The GPUI window keeps the display and surface alive until the round trip finishes.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }
                .ok()?;
        let surface = WlSurface::from_id(&connection, id).ok()?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection).ok()?;
        let qh = queue.handle();
        let activation: XdgActivationV1 = globals.bind(&qh, 1..=1, ()).ok()?;
        let request = activation.get_activation_token(&qh, ());
        request.set_surface(&surface);
        request.set_app_id(xxv_core::APP_ID.into());
        request.commit();
        let mut state = State(None);
        let result = queue.roundtrip(&mut state).ok().and(state.0);
        request.destroy();
        activation.destroy();
        let _ = connection.flush();
        result.filter(|token| !token.is_empty())
    }

    struct State(Option<String>);

    delegate_noop!(State: ignore XdgActivationV1);

    impl Dispatch<WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: wayland_client::protocol::wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<XdgActivationTokenV1, ()> for State {
        fn event(
            state: &mut Self,
            _: &XdgActivationTokenV1,
            event: xdg_activation_token_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_activation_token_v1::Event::Done { token } = event {
                state.0 = Some(token);
            }
        }
    }
}
