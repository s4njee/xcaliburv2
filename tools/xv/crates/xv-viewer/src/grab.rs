//! Window-scoped keyboard shortcut capture.

use std::sync::Arc;

use anyhow::Result;
use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::Wake;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    #[cfg(target_os = "linux")]
    Pending,
    Active,
    Inactive,
}

#[cfg(target_os = "linux")]
pub(crate) use linux::Grab;
#[cfg(target_os = "macos")]
#[path = "grab_macos.rs"]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::Grab;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) struct Grab;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl Grab {
    pub fn new(_: Arc<Window>, _: EventLoopProxy<Wake>) -> Result<Self> {
        anyhow::bail!("keyboard shortcut capture is unavailable on this platform")
    }

    pub fn poll(&mut self) -> Result<Status> {
        Ok(Status::Inactive)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use anyhow::{Context, bail, ensure};
    use wayland_backend::client::{Backend, ObjectId};
    use wayland_client::{
        Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop,
        globals::{GlobalListContents, registry_queue_init},
        protocol::{wl_registry::WlRegistry, wl_seat::WlSeat, wl_surface::WlSurface},
    };
    use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
        zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as Manager,
        zwp_keyboard_shortcuts_inhibitor_v1::{
            Event, ZwpKeyboardShortcutsInhibitorV1 as Inhibitor,
        },
    };
    use winit::raw_window_handle::{
        HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
    };

    use super::*;

    #[allow(clippy::large_enum_variant)] // One lives at a time.
    pub(crate) enum Grab {
        Wayland(WaylandGrab),
        X11 { _capture: Box<X11Grab> },
    }

    impl Grab {
        pub fn new(window: Arc<Window>, _: EventLoopProxy<Wake>) -> Result<Self> {
            let display = window.display_handle()?.as_raw();
            let handle = window.window_handle()?.as_raw();
            match (display, handle) {
                (RawDisplayHandle::Wayland(d), RawWindowHandle::Wayland(w)) => {
                    // Both borrowed handles belong to the retained winit window and its live
                    // event loop. The foreign backend owns only the proxies it creates.
                    let connection = unsafe {
                        Connection::from_backend(Backend::from_foreign_display(
                            d.display.as_ptr().cast(),
                        ))
                    };
                    let id = unsafe {
                        ObjectId::from_ptr(WlSurface::interface(), w.surface.as_ptr().cast())
                    }?;
                    let surface = WlSurface::from_id(&connection, id)?;
                    Ok(Self::Wayland(WaylandGrab::new(
                        connection, &surface, window,
                    )?))
                }
                (RawDisplayHandle::Xlib(d), RawWindowHandle::Xlib(w)) => {
                    let display = d.display.context("the X11 window has no display")?.cast();
                    let xlib = x11_dl::xlib::Xlib::open().context("opening libX11")?;
                    // The Xlib connection and XID come from the same live, focused window.
                    let result = unsafe {
                        (xlib.XGrabKeyboard)(
                            display.as_ptr(),
                            w.window,
                            x11_dl::xlib::True,
                            x11_dl::xlib::GrabModeAsync,
                            x11_dl::xlib::GrabModeAsync,
                            x11_dl::xlib::CurrentTime,
                        )
                    };
                    ensure!(
                        result == x11_dl::xlib::GrabSuccess,
                        "X11 did not grant the keyboard grab ({result})"
                    );
                    Ok(Self::X11 {
                        _capture: Box::new(X11Grab {
                            display,
                            xlib,
                            _window: window,
                        }),
                    })
                }
                _ => bail!("the window system does not expose keyboard shortcut capture"),
            }
        }

        pub fn poll(&mut self) -> Result<Status> {
            match self {
                Self::Wayland(grab) => {
                    grab.queue.dispatch_pending(&mut grab.status)?;
                    Ok(grab.status)
                }
                Self::X11 { .. } => Ok(Status::Active),
            }
        }
    }

    pub(crate) struct WaylandGrab {
        connection: Connection,
        queue: EventQueue<Status>,
        status: Status,
        inhibitor: Inhibitor,
        manager: Manager,
        seat: WlSeat,
        registry: WlRegistry,
        _window: Arc<Window>,
    }

    impl WaylandGrab {
        fn new(connection: Connection, surface: &WlSurface, window: Arc<Window>) -> Result<Self> {
            let (globals, queue) = registry_queue_init(&connection)?;
            let qh = queue.handle();
            let registry = globals.registry().clone();
            // A seat is multi-instance, so bind the selected registry global directly.
            let manager: Manager = globals
                .bind(&qh, 1..=1, ())
                .context("the compositor does not support shortcut inhibition")?;
            let seat_global = globals
                .contents()
                .clone_list()
                .into_iter()
                .find(|g| g.interface == "wl_seat");
            let Some(seat_global) = seat_global else {
                manager.destroy();
                let _ = connection.flush();
                bail!("the compositor did not announce a keyboard seat");
            };
            let seat = registry.bind::<WlSeat, _, _>(
                seat_global.name,
                seat_global.version.min(5),
                &qh,
                (),
            );
            let inhibitor = manager.inhibit_shortcuts(surface, &seat, &qh, ());
            let grab = Self {
                connection,
                queue,
                status: Status::Pending,
                inhibitor,
                manager,
                seat,
                registry,
                _window: window,
            };
            grab.connection.flush()?;
            Ok(grab)
        }
    }

    impl Drop for WaylandGrab {
        fn drop(&mut self) {
            self.inhibitor.destroy();
            self.manager.destroy();
            if self.seat.version() >= 5 {
                self.seat.release();
            } else {
                let _ = self.connection.backend().destroy_object(&self.seat.id());
            }
            let _ = self
                .connection
                .backend()
                .destroy_object(&self.registry.id());
            let _ = self.connection.flush();
        }
    }

    impl Dispatch<WlRegistry, GlobalListContents> for Status {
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
    delegate_noop!(Status: ignore WlSeat);
    delegate_noop!(Status: ignore Manager);

    impl Dispatch<Inhibitor, ()> for Status {
        fn event(
            status: &mut Self,
            _: &Inhibitor,
            event: Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            *status = match event {
                Event::Active => Status::Active,
                Event::Inactive => Status::Inactive,
                _ => *status,
            };
        }
    }

    pub(crate) struct X11Grab {
        display: std::ptr::NonNull<x11_dl::xlib::Display>,
        xlib: x11_dl::xlib::Xlib,
        _window: Arc<Window>,
    }

    impl Drop for X11Grab {
        fn drop(&mut self) {
            // The retained window keeps the borrowed display live until this grab releases it.
            unsafe {
                (self.xlib.XUngrabKeyboard)(self.display.as_ptr(), x11_dl::xlib::CurrentTime);
                (self.xlib.XFlush)(self.display.as_ptr());
            }
        }
    }
}
