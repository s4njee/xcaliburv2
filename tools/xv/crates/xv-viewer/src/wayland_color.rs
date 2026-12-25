use anyhow::Result;
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry::WlRegistry, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::color_management::v1::client::{
    wp_color_management_surface_feedback_v1::WpColorManagementSurfaceFeedbackV1,
    wp_color_manager_v1::{TransferFunction, WpColorManagerV1},
    wp_image_description_info_v1::{self, WpImageDescriptionInfoV1},
    wp_image_description_v1::{self, WpImageDescriptionV1},
};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use winit::window::Window;

/// The compositor's preferred encoding for this window. A Vulkan surface can
/// offer a PQ format even when the window is on an SDR display.
pub(crate) fn prefers_hdr(window: &Window) -> Result<Option<bool>> {
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(handle)) = (
        window.display_handle()?.as_raw(),
        window.window_handle()?.as_raw(),
    ) else {
        return Ok(None);
    };
    // The display and surface remain owned by the borrowed winit window.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }?;
    let surface = WlSurface::from_id(&connection, id)?;
    let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
    let qh = queue.handle();
    let Ok(manager) = globals.bind::<WpColorManagerV1, _, _>(&qh, 1..=1, ()) else {
        return Ok(None);
    };
    let feedback = manager.get_surface_feedback(&surface, &qh, ());
    let description = feedback.get_preferred(&qh, ());
    let mut state = State::default();
    queue.roundtrip(&mut state)?;
    if state.ready {
        description.get_information(&qh, ());
        queue.roundtrip(&mut state)?;
    }
    description.destroy();
    feedback.destroy();
    manager.destroy();
    connection.flush()?;

    let peak = state.target_peak.or(state.signal_peak);
    let hdr = peak
        .zip(state.reference_white)
        .map(|(peak, white)| peak > white)
        .or(state.hdr_transfer);
    tracing::debug!(?hdr, ?peak, reference_white = ?state.reference_white, "Wayland preferred display range");
    Ok(hdr)
}

#[derive(Default)]
struct State {
    ready: bool,
    hdr_transfer: Option<bool>,
    signal_peak: Option<u32>,
    target_peak: Option<u32>,
    reference_white: Option<u32>,
}

delegate_noop!(State: ignore XdgActivationV1);
delegate_noop!(State: ignore WpColorManagerV1);
delegate_noop!(State: ignore WpColorManagementSurfaceFeedbackV1);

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

impl Dispatch<WpImageDescriptionV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &WpImageDescriptionV1,
        event: wp_image_description_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.ready = matches!(event, wp_image_description_v1::Event::Ready { .. });
    }
}

impl Dispatch<WpImageDescriptionInfoV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &WpImageDescriptionInfoV1,
        event: wp_image_description_info_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wp_image_description_info_v1::Event;
        match event {
            Event::TfNamed {
                tf: WEnum::Value(tf),
            } => {
                state.hdr_transfer = Some(matches!(
                    tf,
                    TransferFunction::St2084Pq | TransferFunction::Hlg
                ));
            }
            Event::Luminances {
                max_lum,
                reference_lum,
                ..
            } => {
                state.signal_peak = Some(max_lum);
                state.reference_white = Some(reference_lum);
            }
            Event::TargetLuminance { max_lum, .. } => state.target_peak = Some(max_lum),
            _ => {}
        }
    }
}

/// Transfers a launcher-supplied xdg-activation token to this session's surface.
pub(crate) fn activate(window: &Window, token: String) -> Result<bool> {
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(handle)) = (
        window.display_handle()?.as_raw(),
        window.window_handle()?.as_raw(),
    ) else {
        return Ok(false);
    };
    // The borrowed window owns both handles until the request has been sent.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }?;
    let surface = WlSurface::from_id(&connection, id)?;
    let (globals, queue) = registry_queue_init::<State>(&connection)?;
    let Ok(activation) = globals.bind::<XdgActivationV1, _, _>(&queue.handle(), 1..=1, ()) else {
        return Ok(false);
    };
    activation.activate(token, &surface);
    activation.destroy();
    connection.flush()?;
    Ok(true)
}
