use std::num::NonZeroU32;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use ashpd::desktop::{
    Session,
    input_capture::{
        Activated, ActivatedBarrier, Barrier, Capabilities, InputCapture, ReleaseOptions,
    },
};
use futures_util::StreamExt;
use reis::{
    ei,
    event::{DeviceCapability, EiEvent},
};
use streetlight_proto::control::{InputEvent, MouseButton};

use super::{Link, integer_delta};

#[derive(Clone, Copy)]
struct Edge {
    x: i32,
    y: i32,
    bottom: i32,
}

impl Edge {
    fn entry(self, position: f32) -> (u16, (f64, f64)) {
        let y = position.clamp(self.y as f32, self.bottom as f32);
        let fraction =
            (f64::from(y) - f64::from(self.y)) / (f64::from(self.bottom) - f64::from(self.y));
        (
            (fraction * f64::from(u16::MAX)).round() as u16,
            (f64::from(self.x - 3), f64::from(y)),
        )
    }
}

pub(super) fn capture(link: &mut Link, host: &str, quiet: bool) -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let portal = InputCapture::new()
                .await
                .context("could not open the Wayland InputCapture portal")?;
            let capabilities = Capabilities::Keyboard | Capabilities::Pointer;
            let session = if portal.version() >= 2 {
                let session = portal.create_session2(Default::default()).await?;
                let result = async {
                    let response = portal
                        .start(
                            &session,
                            None,
                            ashpd::desktop::input_capture::StartOptions::default()
                                .set_capabilities(capabilities),
                        )
                        .await?
                        .response()?;
                    ensure!(
                        response.capabilities().contains(capabilities),
                        "the compositor did not grant keyboard and pointer capture"
                    );
                    anyhow::Ok(())
                }
                .await;
                if let Err(error) = result {
                    let _ = session.close().await;
                    return Err(error);
                }
                session
            } else {
                let (session, granted) = portal
                    .create_session(
                        None,
                        ashpd::desktop::input_capture::CreateSessionOptions::default()
                            .set_capabilities(capabilities),
                    )
                    .await?;
                if !granted.contains(capabilities) {
                    let _ = session.close().await;
                    bail!("the compositor did not grant keyboard and pointer capture");
                }
                session
            };
            let result = relay(&portal, &session, link, host, quiet).await;
            link.leave();
            let _ = tokio::time::timeout(Duration::from_secs(2), session.close()).await;
            result
        })
}

async fn relay(
    portal: &InputCapture,
    session: &Session<InputCapture>,
    link: &mut Link,
    host: &str,
    quiet: bool,
) -> Result<()> {
    let zones = portal
        .zones(session, Default::default())
        .await?
        .response()?;
    let mut edges: Vec<_> = zones
        .regions()
        .iter()
        .filter_map(|zone| {
            (zone.width() > 3 && zone.height() > 1).then_some(())?;
            Some(Edge {
                x: zone
                    .x_offset()
                    .checked_add(i32::try_from(zone.width()).ok()?)?,
                y: zone.y_offset(),
                bottom: zone
                    .y_offset()
                    .checked_add(i32::try_from(zone.height() - 1).ok()?)?,
            })
        })
        .collect();
    let right = edges
        .iter()
        .map(|edge| edge.x)
        .max()
        .context("the compositor has no usable screen edge")?;
    edges.retain(|edge| edge.x == right);
    let barriers: Vec<_> = edges
        .iter()
        .enumerate()
        .map(|(index, edge)| {
            Barrier::new(
                NonZeroU32::new(index as u32 + 1).unwrap(),
                (edge.x, edge.y, edge.x, edge.bottom),
            )
        })
        .collect();
    let reply = portal
        .set_pointer_barriers(session, &barriers, zones.zone_set(), Default::default())
        .await?
        .response()?;
    ensure!(
        reply.failed_barriers().is_empty(),
        "the compositor refused the right-edge pointer barrier"
    );

    let fd = portal.connect_to_eis(session, Default::default()).await?;
    let context = ei::Context::new(UnixStream::from(fd))?;
    let (_connection, mut input) = context
        .handshake_tokio("xv kvm", ei::handshake::ContextType::Receiver)
        .await?;

    // Session serializes to the same D-Bus object path carried by the portal's signals.
    let session_path = serde_json::to_value(session)?;
    let own_signal = |path: &str| session_path.as_str() == Some(path);
    let mut activated = portal.receive_activated().await?;
    let mut deactivated = portal.receive_deactivated().await?;
    let mut disabled = portal.receive_disabled().await?;
    let mut zones_changed = portal.receive_zones_changed().await?;
    let mut closed = session.receive_closed().await?;
    portal.enable(session, Default::default()).await?;
    if !quiet {
        eprintln!(
            "Push past the right edge to control {host}. Ctrl+Alt+Shift+Esc brings the pointer back."
        );
    }
    let mut activation = None;
    let mut previous_release = None;
    let mut motion = Motion::default();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            biased;
            signal = activated.next() => {
                let signal = signal.context("the compositor closed input capture")?;
                if !own_signal(signal.session_handle().as_str()) { continue; }
                let (edge, y) = locate_edge(&edges, &signal).context("input capture did not identify the screen edge")?;
                let (remote_y, position) = edge.entry(y);
                motion = Motion::default();
                link.enter(remote_y)?;
                activation = Some((signal.activation_id(), position));
            }
            signal = deactivated.next() => {
                let signal = signal.context("the compositor closed input capture")?;
                if !own_signal(signal.session_handle().as_str()) { continue; }
                if previous_release.take().is_some_and(|id| id == signal.activation_id()) { continue; }
                link.leave();
                activation = None;
            }
            signal = disabled.next() => {
                let signal = signal.context("the compositor closed input capture")?;
                if own_signal(signal.session_handle().as_str()) { bail!("the compositor disabled KVM input capture"); }
            }
            signal = zones_changed.next() => {
                let signal = signal.context("the compositor closed input capture")?;
                if own_signal(signal.session_handle().as_str()) { bail!("the local display layout changed. Restart xv kvm to use the new edge"); }
            }
            _ = closed.next() => bail!("the compositor closed KVM input capture"),
            _ = tick.tick() => {
                if crate::signal::stopping() { return Ok(()); }
                if let Some(reason) = link.client.stopped_reason() { bail!("{reason}"); }
                if !link.client.permissions().is_some_and(|grant| grant.view && grant.control) {
                    bail!("the host revoked input-only control");
                }
            }
            event = input.next() => {
                let event = event.context("the compositor closed the input connection")??;
                if let EiEvent::SeatAdded(seat) = &event {
                    seat.seat.bind_capabilities(DeviceCapability::Pointer | DeviceCapability::Keyboard
                        | DeviceCapability::Button | DeviceCapability::Scroll);
                    context.flush()?;
                }
                if matches!(&event, EiEvent::Disconnected(_)) { bail!("the compositor disconnected input capture"); }
                if link.active && let Some(event) = motion.translate(event)
                    && link.send(event) && let Some((id, position)) = activation.take()
                {
                    previous_release = Some(id);
                    let options = ReleaseOptions::default().set_activation_id(id).set_cursor_position(position);
                    tokio::time::timeout(Duration::from_secs(2), portal.release(session, options)).await??;
                }
            }
        }
    }
}

fn locate_edge(edges: &[Edge], signal: &Activated) -> Option<(Edge, f32)> {
    let cursor = signal
        .cursor_position()
        .map(|(_, y)| y)
        .filter(|y| y.is_finite());
    let edge = if let Some(ActivatedBarrier::Barrier(id)) = signal.barrier_id() {
        *edges.get(id.get() as usize - 1)?
    } else if let Some(y) = cursor {
        *edges
            .iter()
            .find(|edge| y >= edge.y as f32 && y <= edge.bottom as f32)?
    } else {
        *edges.first()?
    };
    Some((
        edge,
        cursor.unwrap_or((edge.y as f32 + edge.bottom as f32) / 2.0),
    ))
}

#[derive(Default)]
struct Motion {
    dx: f32,
    dy: f32,
    scroll_x: f32,
    scroll_y: f32,
}

impl Motion {
    fn translate(&mut self, event: EiEvent) -> Option<InputEvent> {
        match event {
            EiEvent::PointerMotion(event) => {
                let dx = integer_delta(&mut self.dx, event.dx);
                let dy = integer_delta(&mut self.dy, event.dy);
                (dx != 0 || dy != 0).then_some(InputEvent::MouseMove { dx, dy })
            }
            EiEvent::KeyboardKey(event) => Some(InputEvent::Key {
                code: event.key.try_into().ok()?,
                down: event.state == ei::keyboard::KeyState::Press,
            }),
            EiEvent::Button(event) => {
                let button = match event.button {
                    0x110 => MouseButton::Left,
                    0x111 => MouseButton::Right,
                    0x112 => MouseButton::Middle,
                    0x113 => MouseButton::Back,
                    0x114 => MouseButton::Forward,
                    _ => return None,
                };
                Some(InputEvent::MouseButton {
                    button,
                    down: event.state == ei::button::ButtonState::Press,
                })
            }
            EiEvent::ScrollDiscrete(event) => Some(InputEvent::Scroll {
                dx: event.discrete_dx,
                dy: event.discrete_dy.saturating_neg(),
            }),
            EiEvent::ScrollDelta(event) => {
                let dx = integer_delta(&mut self.scroll_x, event.dx * 12.0);
                let dy = integer_delta(&mut self.scroll_y, -event.dy * 12.0);
                (dx != 0 || dy != 0).then_some(InputEvent::Scroll { dx, dy })
            }
            _ => None,
        }
    }
}
