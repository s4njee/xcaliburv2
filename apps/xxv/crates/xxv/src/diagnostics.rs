use gpui::Window;
use xxv_core::diagnostics::{self, GraphicsAdapter, Journal, RouteKind};

pub fn local_adapter(window: Option<&Window>) -> Option<GraphicsAdapter> {
    if let Some(specs) = window.and_then(Window::gpu_specs) {
        return Some(GraphicsAdapter {
            name: specs.device_name,
            vendor_id: 0,
            device_id: 0,
        });
    }
    #[cfg(target_os = "macos")]
    {
        use objc2_metal::{MTLCreateSystemDefaultDevice, MTLDevice};
        MTLCreateSystemDefaultDevice().map(|device| GraphicsAdapter {
            name: device.name().to_string(),
            vendor_id: 0,
            device_id: 0,
        })
    }
    #[cfg(not(target_os = "macos"))]
    None
}

pub fn report(
    adapter: Option<&GraphicsAdapter>,
    route: RouteKind,
    launcher: &Journal,
    session: &Journal,
) -> String {
    diagnostics::report(env!("CARGO_PKG_VERSION"), adapter, route, launcher, session)
}
