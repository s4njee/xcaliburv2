//! M0 fractional-scaling check helper: set the scale of every output of a *wlroots* compositor
//! through wlr-output-management. Used against a nested `labwc` so the owner's KWin display is
//! never touched: `WAYLAND_DISPLAY=<nested> spike-set-scale 1.5 [WIDTH HEIGHT]`.

use wayland_client::protocol::wl_registry;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, event_created_child, globals::GlobalListContents,
};
use wayland_protocols_wlr::output_management::v1::client::{
    zwlr_output_configuration_head_v1 as cfg_head, zwlr_output_configuration_v1 as cfg,
    zwlr_output_head_v1 as head, zwlr_output_manager_v1 as mgr, zwlr_output_mode_v1 as mode,
};

#[derive(Default)]
struct State {
    heads: Vec<head::ZwlrOutputHeadV1>,
    serial: Option<u32>,
    result: Option<&'static str>,
}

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
impl Dispatch<mgr::ZwlrOutputManagerV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &mgr::ZwlrOutputManagerV1,
        e: mgr::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            mgr::Event::Head { head } => s.heads.push(head),
            mgr::Event::Done { serial } => s.serial = Some(serial),
            _ => {}
        }
    }
    event_created_child!(State, mgr::ZwlrOutputManagerV1, [mgr::EVT_HEAD_OPCODE => (head::ZwlrOutputHeadV1, ())]);
}
impl Dispatch<head::ZwlrOutputHeadV1, ()> for State {
    fn event(
        _: &mut Self,
        h: &head::ZwlrOutputHeadV1,
        e: head::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            head::Event::Name { name } => println!("head {}: {name}", h.id()),
            head::Event::Scale { scale } => println!("head {}: current scale {scale}", h.id()),
            _ => {}
        }
    }
    event_created_child!(State, head::ZwlrOutputHeadV1, [head::EVT_MODE_OPCODE => (mode::ZwlrOutputModeV1, ())]);
}
impl Dispatch<mode::ZwlrOutputModeV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &mode::ZwlrOutputModeV1,
        _: mode::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<cfg::ZwlrOutputConfigurationV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &cfg::ZwlrOutputConfigurationV1,
        e: cfg::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        s.result = Some(match e {
            cfg::Event::Succeeded => "succeeded",
            cfg::Event::Failed => "failed",
            cfg::Event::Cancelled => "cancelled",
            _ => return,
        });
    }
}
impl Dispatch<cfg_head::ZwlrOutputConfigurationHeadV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &cfg_head::ZwlrOutputConfigurationHeadV1,
        _: cfg_head::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

pub(super) fn main() -> anyhow::Result<()> {
    let scale: f64 = std::env::args()
        .nth(1)
        .expect("spike-set-scale SCALE")
        .parse()?;
    let size: (Option<i32>, Option<i32>) = (
        std::env::args().nth(2).and_then(|v| v.parse().ok()),
        std::env::args().nth(3).and_then(|v| v.parse().ok()),
    );
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = wayland_client::globals::registry_queue_init::<State>(&conn)?;
    let qh = queue.handle();
    let manager: mgr::ZwlrOutputManagerV1 = globals.bind(&qh, 1..=4, ())?;
    let mut state = State::default();
    while state.serial.is_none() {
        queue.blocking_dispatch(&mut state)?;
    }
    let config = manager.create_configuration(state.serial.unwrap(), &qh, ());
    for h in &state.heads {
        let ch = config.enable_head(h, &qh, ());
        ch.set_scale(scale);
        if let (Some(w), Some(hgt)) = (size.0, size.1) {
            ch.set_custom_mode(w, hgt, 0);
        }
    }
    config.apply();
    while state.result.is_none() {
        queue.blocking_dispatch(&mut state)?;
    }
    println!("apply scale {scale}: {}", state.result.unwrap());
    Ok(())
}
