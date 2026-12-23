//! Keeping a session through network changes and blips (BL-101, XV-1101).
//!
//! A supervisor thread watches the connection. It is dead when QUIC says it timed out or was
//! reset, when the local address it used disappears, or when no media has arrived for a second
//! and a quick handshake to the server gets no answer. Then the host is looked for again by its
//! identity on every route it may be on (BL-102), and a new connection takes over the same
//! window. The server hands a session to the same viewer's new connection at once, so the old
//! one need not time out first.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use streetlight_proto::control::DisplayList;
use xv_viewer::core::{
    Client, ClientCaps, ConnectOptions, DisplayTarget, KeyframeRequester, MediaSink, StreamInfo,
    StreamRequest, VideoProfile,
};
use xv_viewer::{DisplayChoice, Link, LinkState};

use crate::route;

/// Give up after this long without a connection.
const GIVE_UP: Duration = Duration::from_secs(60);
/// No media for this long makes the server suspect.
const STALL: Duration = Duration::from_secs(1);
const PROBE_TIMEOUT: Duration = Duration::from_millis(700);

/// Everything needed to connect again.
pub struct Plan {
    pub label: String,
    pub fingerprint: String,
    /// Addresses to try besides the one in use: typed, saved, remembered.
    pub known: Vec<String>,
    pub via: Option<route::Via>,
    pub remote: Option<crate::remote::PeerConfig>,
    pub viewer_dir: PathBuf,
    pub caps: ClientCaps,
    pub decoder_profiles: Vec<VideoProfile>,
    pub request: StreamRequest,
    pub display: Option<DisplayTarget>,
    pub curtain: Option<streetlight_proto::control::CurtainMode>,
    pub view_only: bool,
    pub quiet: bool,
    pub reconnect: bool,
}

impl Plan {
    fn say(&self, text: String) {
        if !self.quiet {
            eprintln!("{text}");
        }
    }
}

pub(crate) struct Connection {
    pub address: String,
    /// The route in words, for example "192.168.1.84:47810, via en0, Wi-Fi, 33 ms".
    pub path: String,
    pub tunnel: Option<crate::remote::Tunnel>,
}

impl Connection {
    pub fn off_lan(&self, client: &Client) -> bool {
        match &self.tunnel {
            Some(tunnel) => !tunnel.direct_address().is_some_and(crate::iface::on_lan),
            None => !crate::iface::on_lan(client.host_address()),
        }
    }

    pub fn prepare_video(&self, client: &Client, request: &mut StreamRequest) -> bool {
        let off_lan = self.off_lan(client);
        request.bitrate_kbps = crate::bandwidth::initial_ceiling(request.bitrate_kbps, off_lan);
        if self.tunnel.is_some() {
            crate::remote::fit_media_datagram(request);
        }
        off_lan
    }
}

/// Watches `link` until `done` is set, reconnecting it when it dies. `address` is the one in use.
pub(crate) fn supervise<S: MediaSink>(
    link: &Link,
    plan: &mut Plan,
    make_sink: &dyn Fn(KeyframeRequester) -> S,
    current: &mut Connection,
    done: &AtomicBool,
) {
    let mut watch = Watch::new(current);
    let can_resize = plan.request.app.as_deref().is_none_or(|id| id == "desktop")
        && !matches!(plan.display, Some(DisplayTarget::Match(_)));
    let mut off_lan = current.off_lan(&link.client());
    let mut next_watch = Instant::now();
    let mut next_sample = Instant::now();
    let mut bandwidth = crate::bandwidth::Monitor::new(
        plan.request.bitrate_kbps,
        link.info().fps,
        off_lan,
        can_resize,
    );
    while !done.load(Ordering::Relaxed) {
        let client = link.client();
        let now = Instant::now();
        if now >= next_sample {
            next_sample = now + Duration::from_secs(1);
            link.sample();
        }
        let why = if now >= next_watch {
            next_watch = now + Duration::from_millis(100);
            off_lan = current.off_lan(&client);
            if plan.reconnect {
                watch.dead(&client, current, plan)
            } else {
                client.stopped_reason()
            }
        } else {
            None
        };
        let Some(why) = why else {
            if let Some(choice) = link.take_display_choice() {
                link.notify(
                    match switch_display(plan, current, &client, link, make_sink, choice) {
                        Ok(name) => format!("showing display {name}"),
                        Err(error) => format!("could not switch displays: {error:#}"),
                    },
                );
                bandwidth = crate::bandwidth::Monitor::new(
                    plan.request.bitrate_kbps,
                    link.info().fps,
                    off_lan,
                    can_resize,
                );
                continue;
            }
            if let Some(action) = bandwidth.poll(&client, link, off_lan, |text| plan.say(text)) {
                let changed = resize_stream(
                    plan,
                    current,
                    &client,
                    link,
                    make_sink,
                    action.size,
                    action.kbps,
                );
                bandwidth.resize_finished(action, changed, client.stats());
            }
            let interval = if link.is_play() && client.supports_play_video_quality() {
                crate::bandwidth::PROBE_INTERVAL
            } else {
                Duration::from_millis(50)
            };
            std::thread::sleep(interval.saturating_sub(now.elapsed()));
            continue;
        };
        link.clear_frame_rate_prompt();
        if !plan.reconnect {
            link.set_state(LinkState::Down(why));
            return;
        }
        if let Some(reason) = client.stopped_reason()
            && !client.reconnectable()
        {
            // The server ended the stream, revoked this device, or another window took over.
            link.set_state(LinkState::Down(reason));
            return;
        }
        drop(client);
        link.set_state(LinkState::Reconnecting(why.clone()));
        plan.say(format!(
            "connection to {} lost ({why}); reconnecting…",
            plan.label
        ));
        let started = Instant::now();
        let mut wait = Duration::from_millis(250);
        loop {
            if done.load(Ordering::Relaxed) {
                return;
            }
            match attempt(plan, &current.address, make_sink) {
                Ok((client, info, connection, path)) => {
                    // The server may have changed what this device may do, for example when
                    // Accessibility was allowed on a Mac (BL-106).
                    let mode = match client.permissions() {
                        _ if plan.view_only => "view only",
                        Some(p) if p.control => "with control",
                        _ => "view only: the server has not allowed control",
                    };
                    let old = link.replace(Arc::new(client), info);
                    link.set_path(connection.path.clone());
                    let previous = std::mem::replace(current, connection);
                    // Dropping a client joins its threads; not on this one.
                    std::thread::spawn(move || {
                        old.disconnect();
                        drop(old);
                        drop(previous);
                    });
                    plan.say(format!(
                        "reconnected to {} in {:.1} s ({path}), {mode}",
                        plan.label,
                        started.elapsed().as_secs_f64(),
                    ));
                    watch = Watch::new(current);
                    off_lan = current.off_lan(&link.client());
                    next_watch = Instant::now();
                    bandwidth = crate::bandwidth::Monitor::new(
                        plan.request.bitrate_kbps,
                        link.info().fps,
                        off_lan,
                        can_resize,
                    );
                    break;
                }
                Err(Attempt::Fatal(why)) => {
                    link.set_state(LinkState::Down(why));
                    return;
                }
                Err(Attempt::Retry(why)) => {
                    if started.elapsed() >= GIVE_UP {
                        link.set_state(LinkState::Down(format!(
                            "could not reconnect to {} within {} s: {why}",
                            plan.label,
                            GIVE_UP.as_secs()
                        )));
                        return;
                    }
                    tracing::debug!("reconnect: {why}");
                    let until = Instant::now() + wait;
                    while Instant::now() < until && !done.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    wait = (wait * 2).min(Duration::from_secs(1));
                }
            }
        }
    }
}

/// Reuses the current desktop selection and transport. Roll back to the last
/// negotiated size if the selected encoder cannot start at the smaller size.
fn resize_stream<S: MediaSink>(
    plan: &Plan,
    connection: &Connection,
    client: &Arc<Client>,
    link: &Link,
    make_sink: &dyn Fn(KeyframeRequester) -> S,
    size: (u32, u32),
    kbps: u32,
) -> bool {
    let previous = link.info();
    if size == (previous.width, previous.height) {
        return true;
    }
    link.restarting();
    link.set_state(LinkState::Reconnecting(
        "adjusting the stream resolution".into(),
    ));
    let start = |size| {
        restart(
            plan,
            connection,
            client,
            make_sink,
            plan.display.clone(),
            (size, previous.fps, kbps),
        )
    };
    let (info, changed) = match start(size) {
        Ok(info) => {
            let changed = (info.width, info.height) != (previous.width, previous.height);
            (info, changed)
        }
        Err(error) => {
            plan.say(format!("could not change play resolution ({error:#})"));
            match start((previous.width, previous.height)) {
                Ok(info) => (info, false),
                Err(error) => {
                    plan.say(format!("could not restore play resolution ({error:#})"));
                    client.disconnect();
                    return false;
                }
            }
        }
    };
    if changed {
        plan.say(format!(
            "play resolution adjusted to {}×{} at {} fps",
            info.width, info.height, info.fps
        ));
    }
    link.replace(client.clone(), info);
    changed
}

/// Starts the stream again on the same connection.
fn restart<S: MediaSink>(
    plan: &Plan,
    connection: &Connection,
    client: &Client,
    make_sink: &dyn Fn(KeyframeRequester) -> S,
    display: Option<DisplayTarget>,
    ((width, height), fps, kbps): ((u32, u32), u32, u32),
) -> Result<StreamInfo> {
    let mut request = plan.request.clone();
    request.display.width = width;
    request.display.height = height;
    request.display.fps = fps;
    request.bitrate_kbps = kbps;
    let (mut request, profile) =
        crate::view::negotiate_request(client, request, &plan.caps, &plan.decoder_profiles)?;
    connection.prepare_video(client, &mut request);
    let info = client.start_session(
        request.clone(),
        display,
        plan.curtain,
        make_sink(client.keyframe_requester()),
    )?;
    crate::view::confirm_stream(&request, profile, &info)?;
    Ok(info)
}

/// Shows another display, or the same one again if that fails. Returns its name.
fn switch_display<S: MediaSink>(
    plan: &mut Plan,
    connection: &Connection,
    client: &Arc<Client>,
    link: &Link,
    make_sink: &dyn Fn(KeyframeRequester) -> S,
    choice: DisplayChoice,
) -> Result<String> {
    anyhow::ensure!(
        plan.curtain.is_none() && !matches!(plan.display, Some(DisplayTarget::Match(_))),
        "this session made its own displays"
    );
    let list = client.displays()?;
    let (target, name) = choose_display(&list, plan.display.as_ref(), choice)?;
    if list.selection(plan.display.as_ref()) == list.selection(Some(&target)) {
        return Ok(name);
    }
    link.restarting();
    link.set_state(LinkState::Reconnecting("switching displays".into()));
    let size = (plan.request.display.width, plan.request.display.height);
    let stream = (size, plan.request.display.fps, plan.request.bitrate_kbps);
    let start = |display| restart(plan, connection, client, make_sink, display, stream);
    match start(Some(target.clone())) {
        Ok(info) => {
            plan.display = Some(target);
            link.set_display(name.clone());
            link.replace(client.clone(), info);
            Ok(name)
        }
        Err(error) => {
            match start(plan.display.clone()) {
                Ok(info) => {
                    link.replace(client.clone(), info);
                }
                // The supervisor notices, and connects again.
                Err(_) => client.disconnect(),
            }
            Err(error)
        }
    }
}

/// The display to show for `choice`, and its name with its number.
fn choose_display(
    list: &DisplayList,
    current: Option<&DisplayTarget>,
    choice: DisplayChoice,
) -> Result<(DisplayTarget, String)> {
    let count = list.displays.len();
    let index = match choice {
        DisplayChoice::All => count,
        DisplayChoice::Number(number) => {
            anyhow::ensure!(
                (1..=count).contains(&number),
                "the server has {count} display{}",
                if count == 1 { "" } else { "s" }
            );
            number - 1
        }
        DisplayChoice::Next => {
            let shown = match current {
                Some(DisplayTarget::All) => None,
                current => list
                    .selection(current)
                    .and_then(|shown| shown.first().copied()),
            };
            let next = shown
                .and_then(|shown| list.displays.iter().position(|d| d.id == shown.id))
                .map_or(0, |at| at + 1);
            // After the last one come all of them together, where the server can do that.
            if next == count && !(list.all && count > 1) {
                0
            } else {
                next
            }
        }
    };
    match list.displays.get(index) {
        Some(display) => Ok((
            DisplayTarget::Display(display.id.clone()),
            format!("{} {}", index + 1, display.name),
        )),
        None if list.all && count > 0 => Ok((DisplayTarget::All, "all".into())),
        None => anyhow::bail!("the server cannot show all displays at once"),
    }
}

/// How the supervisor tells a dead connection from a quiet one.
struct Watch {
    local_ip: Option<IpAddr>,
    packets: u64,
    last_media: Instant,
    last_probe: Instant,
    path: Option<String>,
}

impl Watch {
    fn new(connection: &Connection) -> Self {
        let local_ip = connection
            .tunnel
            .is_none()
            .then(|| {
                connection
                    .address
                    .parse::<SocketAddr>()
                    .ok()
                    .and_then(crate::iface::local_ip_towards)
            })
            .flatten();
        Self {
            local_ip,
            packets: 0,
            last_media: Instant::now(),
            last_probe: Instant::now(),
            path: connection.tunnel.as_ref().map(crate::remote::Tunnel::path),
        }
    }

    /// Why the connection is dead, if it is.
    fn dead(&mut self, client: &Client, connection: &Connection, plan: &Plan) -> Option<String> {
        if let Some(reason) = client.stopped_reason() {
            return Some(reason);
        }
        if let Some(tunnel) = &connection.tunnel {
            if tunnel.closed() {
                return Some("iroh path closed".into());
            }
            let path = tunnel.path();
            if self.path.as_ref() != Some(&path) {
                plan.say(format!("path to {} changed ({path})", plan.label));
                self.path = Some(path);
            }
            // iroh manages path changes. An extra native probe would share this tunnel's UDP slot.
            return None;
        }
        let address = &connection.address;
        if let Some(ip) = self.local_ip
            && !crate::iface::present(ip)
        {
            return Some(format!("this computer's address {ip} went away"));
        }
        let packets = client.stats().packets;
        if packets != self.packets {
            self.packets = packets;
            self.last_media = Instant::now();
            return None;
        }
        // A still screen with no sound can be quiet for a while: ask the server, once a second.
        if self.last_media.elapsed() < STALL || self.last_probe.elapsed() < STALL {
            return None;
        }
        self.last_probe = Instant::now();
        let answered = xv_viewer::core::probe(
            std::slice::from_ref(address),
            &plan.viewer_dir,
            Duration::ZERO,
            PROBE_TIMEOUT,
        )
        .ok()
        .and_then(|list| list.into_iter().next())
        .is_some_and(|(_, r)| {
            r.is_ok_and(|p| p.fingerprint.eq_ignore_ascii_case(&plan.fingerprint))
        });
        (!answered).then(|| {
            format!(
                "no media for {:.1} s and no answer from {address}",
                self.last_media.elapsed().as_secs_f64()
            )
        })
    }
}

enum Attempt {
    /// Worth trying again.
    Retry(String),
    /// Trying again cannot help.
    Fatal(String),
}

fn attempt<S: MediaSink>(
    plan: &Plan,
    address: &str,
    make_sink: &dyn Fn(KeyframeRequester) -> S,
) -> Result<(Client, xv_viewer::core::StreamInfo, Connection, String), Attempt> {
    let mut known = vec![address.to_string()];
    known.extend(plan.known.iter().cloned());
    let (chosen, tunnel) = match route::find(
        &plan.fingerprint,
        &known,
        &plan.viewer_dir,
        plan.via.as_ref(),
        true,
    ) {
        route::Found::Routes(mut routes) => (Some(routes.remove(0)), None),
        _ if let Some(remote) = plan.remote.as_ref().filter(|_| plan.via.is_none()) => {
            let tunnel = crate::remote::Tunnel::connect(remote, &plan.viewer_dir)
                .map_err(|e| Attempt::Retry(format!("{e:#}")))?;
            (None, Some(tunnel))
        }
        route::Found::Others(_) => {
            return Err(Attempt::Retry(
                "only other servers answer where it was".into(),
            ));
        }
        route::Found::Nothing(_) => return Err(Attempt::Retry("no answer anywhere".into())),
    };
    let address = chosen
        .as_ref()
        .map_or_else(|| address.to_string(), |r| r.addr.clone());
    let path = match (&tunnel, &chosen) {
        (Some(tunnel), _) => tunnel.path(),
        (None, Some(chosen)) => format!("{}, {}", chosen.addr, chosen.describe()),
        (None, None) => unreachable!("route selection must supply a path"),
    };
    let connection = Connection {
        address,
        path: path.clone(),
        tunnel,
    };
    let connected = (|| -> Result<_> {
        let options = ConnectOptions {
            host: connection.address.clone(),
            client_name: crate::this_computer(),
            data_dir: plan.viewer_dir.clone(),
            caps: plan.caps.clone(),
        };
        let expected = Some(plan.fingerprint.as_str());
        let (client, welcome) = match &connection.tunnel {
            Some(tunnel) => tunnel.client(options, expected),
            None => Client::connect_pinned(options, expected),
        }?;
        if !welcome.paired {
            client.disconnect();
            bail!("not paired");
        }
        let (mut request, profile) = crate::view::negotiate_request(
            &client,
            plan.request.clone(),
            &plan.caps,
            &plan.decoder_profiles,
        )?;
        connection.prepare_video(&client, &mut request);
        let info = client.start_session(
            request,
            plan.display.clone(),
            plan.curtain,
            make_sink(client.keyframe_requester()),
        )?;
        if let Err(error) = crate::view::confirm_stream(&plan.request, profile, &info) {
            client.stop();
            client.disconnect();
            return Err(error);
        }
        client.set_local_input_enabled(!plan.view_only);
        Ok((client, info))
    })();
    match connected {
        Ok((client, info)) => {
            if let Some(chosen) = &chosen {
                let _ =
                    route::Routes::load(&plan.viewer_dir).remember(&plan.fingerprint, chosen, &[]);
            }
            Ok((client, info, connection, path))
        }
        Err(e) => {
            let text = format!("{e:#}");
            if text.contains("not paired") || text.contains("identity changed") {
                Err(Attempt::Fatal(format!(
                    "{} no longer accepts this computer: {text}",
                    plan.label
                )))
            } else {
                Err(Attempt::Retry(text))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use streetlight_proto::control::DisplayInfo;

    #[test]
    fn displays_are_chosen_by_number_or_in_turn() {
        let display = |id: &str| DisplayInfo {
            id: id.into(),
            name: format!("{id} name"),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            pixel_width: 1920,
            pixel_height: 1080,
            rotation: 0,
        };
        let mut list = DisplayList {
            displays: vec![display("a"), display("b")],
            default_id: Some("b".into()),
            all: true,
            max_width: 8192,
            max_height: 8192,
        };
        let on = |id: &str| Some(DisplayTarget::Display(id.into()));
        let name = |list: &DisplayList, current: Option<DisplayTarget>, choice| {
            choose_display(list, current.as_ref(), choice)
                .map(|(_, name)| name)
                .map_err(|error| error.to_string())
        };
        use DisplayChoice::*;
        assert_eq!(name(&list, on("a"), Next).unwrap(), "2 b name");
        // Without a choice the server shows its default one, here the last.
        assert_eq!(name(&list, None, Next).unwrap(), "all");
        assert_eq!(
            name(&list, Some(DisplayTarget::All), Next).unwrap(),
            "1 a name"
        );
        assert_eq!(name(&list, None, Number(1)).unwrap(), "1 a name");
        assert_eq!(
            name(&list, None, Number(3)).unwrap_err(),
            "the server has 2 displays"
        );
        list.all = false;
        assert_eq!(name(&list, on("b"), Next).unwrap(), "1 a name");
        assert!(name(&list, None, All).is_err());
    }
}
