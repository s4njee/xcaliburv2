use anyhow::{Context, Result, ensure};
use streetlight_proto::display_layout::{DisplayLayout, LogicalRect, VirtualMonitor};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::monitor::MonitorHandle;
use winit::window::WindowId;

use crate::Wake;

pub(crate) struct MonitorTile {
    pub handle: MonitorHandle,
    pub geometry: TileGeometry,
}

#[derive(Clone, Copy)]
pub(crate) struct TileGeometry {
    rect: LogicalRect,
    bounds: LogicalRect,
}

impl TileGeometry {
    pub fn uv(self) -> [f32; 4] {
        let (w, h) = (self.bounds.width as f32, self.bounds.height as f32);
        [
            (self.rect.x - self.bounds.x) as f32 / w,
            (self.rect.y - self.bounds.y) as f32 / h,
            self.rect.width as f32 / w,
            self.rect.height as f32 / h,
        ]
    }

    pub fn pointer(self, u: f32, v: f32) -> (u16, u16) {
        let axis = |offset, size: u32, total: u32, sample| {
            let point = offset as f64 + f64::from(size.saturating_sub(1)) * f64::from(sample);
            (point * 65535.0 / f64::from(total.saturating_sub(1).max(1))).round() as u16
        };
        (
            axis(
                self.rect.x - self.bounds.x,
                self.rect.width,
                self.bounds.width,
                u,
            ),
            axis(
                self.rect.y - self.bounds.y,
                self.rect.height,
                self.bounds.height,
                v,
            ),
        )
    }
}

pub(crate) struct Probe(pub Option<Result<(DisplayLayout, Vec<MonitorTile>)>>);

impl ApplicationHandler<Wake> for Probe {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.0 = Some(probe(event_loop));
        event_loop.exit();
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}

fn probe(event_loop: &ActiveEventLoop) -> Result<(DisplayLayout, Vec<MonitorTile>)> {
    let handles: Vec<_> = event_loop.available_monitors().collect();
    ensure!(!handles.is_empty(), "no viewer monitors are available");
    #[cfg(target_os = "linux")]
    let wayland = {
        use winit::platform::wayland::ActiveEventLoopExtWayland;
        event_loop.is_wayland().then(wayland::outputs).transpose()?
    };
    #[cfg(target_os = "windows")]
    ensure!(
        handles
            .iter()
            .all(|m| m.scale_factor() == handles[0].scale_factor()),
        "matching Windows viewer monitors with different DPI scales is unavailable"
    );

    let monitors = handles
        .iter()
        .map(|monitor| {
            #[cfg(target_os = "linux")]
            if let Some(outputs) = &wayland {
                use winit::platform::wayland::MonitorHandleExtWayland;
                let info = outputs
                    .iter()
                    .find(|info| info.id == monitor.native_id())
                    .context("a viewer monitor changed while reading the layout")?;
                return wayland::geometry(info);
            }
            let size = monitor.size();
            let scale = monitor.scale_factor();
            let position = monitor.position().to_logical::<i32>(scale);
            Ok(VirtualMonitor {
                x: position.x,
                y: position.y,
                pixel_width: size.width,
                pixel_height: size.height,
                scale_120: (scale * 120.0).round() as u16,
            })
        })
        .collect::<Result<_>>()?;
    let layout = DisplayLayout { monitors };
    let bounds = layout
        .bounds()
        .context("the viewer's monitor geometry cannot be matched")?;
    let tiles = handles
        .into_iter()
        .zip(&layout.monitors)
        .map(|(handle, monitor)| {
            let rect = monitor.logical_rect().expect("validated layout");
            MonitorTile {
                handle,
                geometry: TileGeometry { rect, bounds },
            }
        })
        .collect();
    Ok((layout, tiles))
}

#[cfg(target_os = "linux")]
mod wayland {
    use super::*;
    use smithay_client_toolkit::{
        delegate_output, delegate_registry,
        output::{OutputHandler, OutputInfo, OutputState},
        registry::{ProvidesRegistryState, RegistryState},
        registry_handlers,
    };
    use wayland_client::{
        Connection, QueueHandle,
        globals::registry_queue_init,
        protocol::wl_output::{Transform, WlOutput},
    };

    struct State {
        registry: RegistryState,
        outputs: OutputState,
    }

    delegate_output!(State);
    delegate_registry!(State);

    impl OutputHandler for State {
        fn output_state(&mut self) -> &mut OutputState {
            &mut self.outputs
        }
        fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
        fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
        fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    }

    impl ProvidesRegistryState for State {
        fn registry(&mut self) -> &mut RegistryState {
            &mut self.registry
        }
        registry_handlers!(OutputState);
    }

    pub fn outputs() -> Result<Vec<OutputInfo>> {
        let connection = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init(&connection)?;
        let mut state = State {
            registry: RegistryState::new(&globals),
            outputs: OutputState::new(&globals, &queue.handle()),
        };
        queue.roundtrip(&mut state)?;
        Ok(state
            .outputs
            .outputs()
            .filter_map(|output| state.outputs.info(&output))
            .collect())
    }

    pub fn geometry(info: &OutputInfo) -> Result<VirtualMonitor> {
        let mode = info
            .modes
            .iter()
            .find(|mode| mode.current)
            .context("viewer monitor has no active mode")?;
        let (mut width, mut height) = mode.dimensions;
        if matches!(
            info.transform,
            Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
        ) {
            (width, height) = (height, width);
        }
        let (x, y) = info.logical_position.unwrap_or(info.location);
        let scale_120 = if let Some((w, h)) = info.logical_size.filter(|(w, h)| *w > 0 && *h > 0) {
            (f64::from(width + height) * 120.0 / f64::from(w + h)).round() as u16
        } else {
            (info.scale_factor * 120) as u16
        };
        let monitor = VirtualMonitor {
            x,
            y,
            pixel_width: u32::try_from(width)?,
            pixel_height: u32::try_from(height)?,
            scale_120,
        };
        if let Some((w, h)) = info.logical_size {
            ensure!(
                monitor
                    .logical_rect()
                    .is_some_and(|r| (r.width as i32, r.height as i32) == (w, h)),
                "cannot match the scale and logical size of viewer monitor {:?}",
                info.name
            );
        }
        Ok(monitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_share_a_picture_and_keep_their_pointer_on_the_correct_side_of_the_seam() {
        let bounds = LogicalRect {
            x: -100,
            y: -40,
            width: 200,
            height: 140,
        };
        let left = TileGeometry {
            bounds,
            rect: LogicalRect {
                x: -100,
                y: 0,
                width: 100,
                height: 100,
            },
        };
        let right = TileGeometry {
            bounds,
            rect: LogicalRect {
                x: 0,
                y: -40,
                width: 100,
                height: 100,
            },
        };
        assert_eq!(left.uv(), [0.0, 40.0 / 140.0, 0.5, 100.0 / 140.0]);
        assert_eq!(right.uv()[0], 0.5);
        let (last, ly) = left.pointer(1.0, 0.0);
        let (first, ry) = right.pointer(0.0, 40.0 / 99.0);
        assert!(last < 32768 && first >= 32768);
        assert_eq!(ly, ry);
    }
}
