//! Wake a remembered peer over its IPv4 LAN and wait for its pinned identity.

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use network_interface::{Addr, NetworkInterface, NetworkInterfaceConfig as _};
use streetlight_proto::control::{WakeRelayReply, WakeTarget};
use xv_viewer::core::{Client, ClientCaps, ConnectOptions, Welcome};

use crate::config::{Config, Paths};
use crate::exit::{Code, fail};
use crate::hosts::{Hosts, Saved};
use crate::iface::{self, Kind};
use crate::remote::{PeerConfig, Tunnel};
use crate::route::{self, Found, Via};

const PORT: u16 = 9;
const WAIT: Duration = Duration::from_secs(30);
const RESEND: Duration = Duration::from_secs(2);
const REMOTE_PROBE: Duration = Duration::from_secs(4);

pub fn local_targets() -> Vec<WakeTarget> {
    let mut targets = Vec::new();
    for interface in NetworkInterface::show().unwrap_or_default() {
        if interface.internal
            || matches!(
                iface::kind_of(&interface.name),
                Kind::Wifi | Kind::Tunnel | Kind::Virtual | Kind::Loopback
            )
        {
            continue;
        }
        let Some(mac) = interface.mac_addr.as_deref().and_then(parse_mac) else {
            continue;
        };
        for addr in interface.addr {
            if let Addr::V4(addr) = addr {
                let target = WakeTarget {
                    address: addr.ip,
                    mac,
                };
                if target.valid() && !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
    }
    targets.truncate(16);
    targets
}

fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let mut parts = text.split([':', '-']);
    let mut mac = [0; 6];
    for byte in &mut mac {
        let part = parts.next()?;
        if part.len() != 2 {
            return None;
        }
        *byte = u8::from_str_radix(part, 16).ok()?;
    }
    parts.next().is_none().then_some(mac)
}

fn magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut packet = [0xff; 102];
    for block in packet[6..].as_chunks_mut::<6>().0 {
        block.copy_from_slice(&mac);
    }
    packet
}

fn subnet_broadcast(local: Ipv4Addr, remote: Ipv4Addr, mask: Ipv4Addr) -> Option<Ipv4Addr> {
    let (local, remote, mask) = (u32::from(local), u32::from(remote), u32::from(mask));
    let host_bits = !mask;
    if host_bits <= 1
        || mask == 0
        || local == remote
        || local & mask != remote & mask
        || remote & host_bits == 0
        || remote & host_bits == host_bits
    {
        return None;
    }
    Some(Ipv4Addr::from(local | host_bits))
}

struct Sender {
    socket: UdpSocket,
    broadcast: SocketAddrV4,
    mac: [u8; 6],
}

fn senders(targets: &[WakeTarget], via: Option<&Via>) -> Result<Vec<Sender>> {
    let mut result = Vec::new();
    let mut endpoints = Vec::new();
    let mut socket_error = None;
    for interface in if_addrs::get_if_addrs()? {
        if interface.is_loopback()
            || interface.is_p2p()
            || matches!(
                iface::kind_of(&interface.name),
                Kind::Tunnel | Kind::Virtual
            )
        {
            continue;
        }
        if matches!(via, Some(Via::Interface(name)) if *name != interface.name) {
            continue;
        }
        let if_addrs::IfAddr::V4(address) = interface.addr else {
            continue;
        };
        for target in targets.iter().filter(|target| target.valid()) {
            if matches!(via, Some(Via::Address(addr)) if crate::addr::host_part(addr).parse::<Ipv4Addr>().is_ok_and(|ip| ip != target.address))
            {
                continue;
            }
            let Some(broadcast) = subnet_broadcast(address.ip, target.address, address.netmask)
            else {
                continue;
            };
            let broadcast = SocketAddrV4::new(broadcast, PORT);
            let key = (address.ip, broadcast, target.mac);
            if endpoints.contains(&key) {
                continue;
            }
            match (|| -> std::io::Result<_> {
                let socket = UdpSocket::bind(SocketAddrV4::new(address.ip, 0))?;
                socket.set_broadcast(true)?;
                Ok(socket)
            })() {
                Ok(socket) => {
                    endpoints.push(key);
                    result.push(Sender {
                        socket,
                        broadcast,
                        mac: target.mac,
                    });
                }
                Err(error) => socket_error = Some(error),
            }
        }
    }
    if result.is_empty()
        && let Some(error) = socket_error
    {
        return Err(error.into());
    }
    Ok(result)
}

fn send(senders: &[Sender]) -> Result<()> {
    let mut sent = false;
    let mut last_error = None;
    for sender in senders {
        match sender
            .socket
            .send_to(&magic_packet(sender.mac), sender.broadcast)
        {
            Ok(_) => sent = true,
            Err(error) => last_error = Some(error),
        }
    }
    if sent {
        Ok(())
    } else {
        Err(fail(
            Code::Unreachable,
            format!("could not send Wake-on-LAN: {}", last_error.unwrap()),
        ))
    }
}

/// A helper uses the same restricted sender as a viewer already on the LAN.
pub(crate) fn send_relay(targets: &[WakeTarget]) -> Result<bool, String> {
    let senders = senders(targets, None).map_err(|error| error.to_string())?;
    if senders.is_empty() {
        return Ok(false);
    }
    send(&senders).map_err(|error| error.to_string())?;
    Ok(true)
}

fn wake_client(
    saved: &Saved,
    address: String,
    dir: &Path,
    tunnel: Option<&Tunnel>,
) -> Result<(Client, Welcome)> {
    let opts = ConnectOptions {
        host: address,
        client_name: crate::this_computer(),
        data_dir: dir.to_path_buf(),
        caps: ClientCaps {
            codecs: vec![],
            max_width: 0,
            max_height: 0,
            max_fps: 0,
            cursor_metadata: false,
            audio_channels: 0,
            hdr: false,
        },
    };
    match tunnel {
        Some(tunnel) => tunnel.client(opts, Some(&saved.fingerprint)),
        None => Client::connect_pinned(opts, Some(&saved.fingerprint)),
    }
}

fn remote_profile(config: &Config, saved: &Saved) -> Option<PeerConfig> {
    config.viewer_profile(&saved.name, None).settings.remote
}

struct WakeRelay {
    name: String,
    client: Client,
    _tunnel: Option<Tunnel>,
}

fn request_relay(
    helper: &Saved,
    target: &Saved,
    config: &Config,
    viewer_dir: &Path,
) -> Result<Option<(WakeRelayReply, WakeRelay)>> {
    let native = match route::find_in(
        &helper.fingerprint,
        &helper.known,
        viewer_dir,
        None,
        true,
        Duration::from_millis(500),
    ) {
        Found::Routes(routes) => Some(routes[0].addr.clone()),
        _ => None,
    };
    let tunnel = if native.is_none() {
        let Some(remote) = remote_profile(config, helper) else {
            return Ok(None);
        };
        Some(Tunnel::connect_for_wake(&remote, Duration::from_secs(3))?)
    } else {
        None
    };
    let (client, welcome) = wake_client(
        helper,
        native.unwrap_or_else(|| helper.address.clone()),
        viewer_dir,
        tunnel.as_ref(),
    )?;
    if !welcome.paired {
        return Ok(None);
    }
    let reply = client.relay_wake(target.wake_targets.clone())?;
    Ok(reply.map(|reply| {
        (
            reply,
            WakeRelay {
                name: helper.name.clone(),
                client,
                _tunnel: tunnel,
            },
        )
    }))
}

fn relay_wake(saved: &Saved, paths: &Paths) -> Result<Option<WakeRelay>> {
    let viewer_dir = paths.viewer_dir();
    let helpers = Hosts::load(&viewer_dir).list();
    let config = Config::load(&paths.config_file())?;
    let mut denied = Vec::new();
    for helper in helpers
        .iter()
        .filter(|helper| helper.fingerprint != saved.fingerprint)
    {
        if crate::signal::stopping() {
            break;
        }
        match request_relay(helper, saved, &config, &viewer_dir) {
            Ok(Some((WakeRelayReply::Sent, relay))) => return Ok(Some(relay)),
            Ok(Some((WakeRelayReply::Denied, _))) => denied.push(helper.name.clone()),
            Ok(Some((outcome, _))) => {
                tracing::debug!(helper = %helper.name, ?outcome, "wake relay skipped")
            }
            Ok(None) => {}
            Err(error) => tracing::debug!(helper = %helper.name, %error, "wake relay unavailable"),
        }
    }
    if !denied.is_empty() {
        return Err(fail(
            Code::PermissionDenied,
            format!(
                "{} denied Wake-on-LAN. Grant this viewer wake permission on an awake server on {}'s LAN",
                denied.join(", "),
                saved.name,
            ),
        ));
    }
    Ok(None)
}

pub(crate) enum Woken {
    Native(Found),
    Remote(Tunnel),
}

fn through_relay(saved: &Saved, paths: &Paths, say: &dyn Fn(String)) -> Result<Option<WakeRelay>> {
    let helper = relay_wake(saved, paths)?;
    if let Some(helper) = &helper {
        say(format!(
            "sent Wake-on-LAN to {} through {}; waiting for its saved identity…",
            saved.name, helper.name,
        ));
    }
    Ok(helper)
}

/// Retry after the normal lookup timed out. A reply from a different certificate never triggers
/// launch, and Wake-on-LAN does not make an unpaired host trusted.
pub(crate) fn wait(
    paths: &Paths,
    saved: &Saved,
    known: &[String],
    via: Option<&Via>,
    remote: Option<&PeerConfig>,
    say: &dyn Fn(String),
    pipe: Option<&crate::session_pipe::Pipe>,
) -> Result<Option<Woken>> {
    if saved.wake_targets.is_empty() {
        return Err(fail(
            Code::Unreachable,
            format!("{} has no saved Wake-on-LAN address", saved.name),
        ));
    }
    let viewer_dir = paths.viewer_dir();
    let (senders, local) = match senders(&saved.wake_targets, via) {
        Ok(senders) => {
            let local = (!senders.is_empty()).then(|| send(&senders));
            (senders, local)
        }
        Err(error) => (Vec::new(), Some(Err(error))),
    };
    let mut candidates = known.to_vec();
    let port = saved
        .address
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse().ok())
        .unwrap_or(crate::cli::CONTROL_PORT);
    for target in saved.wake_targets.iter().filter(|target| target.valid()) {
        let address = SocketAddrV4::new(target.address, port).to_string();
        if !candidates.contains(&address) {
            candidates.push(address);
        }
    }
    let sent_local = matches!(local, Some(Ok(())));
    let mut helper = None;
    if sent_local {
        say(format!(
            "sent Wake-on-LAN to {}; waiting for its saved identity…",
            saved.name
        ));
    } else {
        if via.is_none() {
            helper = through_relay(saved, paths, say)?;
        }
        if helper.is_none() {
            local.transpose()?;
            return Ok(None);
        }
    }
    let mut tried_relay = via.is_some() || helper.is_some();
    let mut relay_error = None;
    let started = Instant::now();
    let mut deadline = started + WAIT;
    let mut last_send = started;
    let mut reported = None;
    while Instant::now() < deadline && !crate::signal::stopping() {
        if !tried_relay && last_send.elapsed() >= RESEND {
            tried_relay = true;
            match through_relay(saved, paths, say) {
                Ok(Some(relay)) => {
                    helper = Some(relay);
                    deadline = Instant::now() + WAIT;
                    last_send = Instant::now();
                }
                Ok(None) => {}
                Err(error) => relay_error = Some(error),
            }
        }
        let elapsed = started.elapsed().as_secs();
        if let Some(pipe) = pipe
            && reported != Some(elapsed)
        {
            pipe.emit(xv_ctl::viewer::Event::Waking {
                elapsed_seconds: elapsed,
                limit_seconds: deadline.duration_since(started).as_secs(),
            });
            reported = Some(elapsed);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        match route::find_in(
            &saved.fingerprint,
            &candidates,
            &viewer_dir,
            via,
            true,
            remaining.min(RESEND),
        ) {
            answer @ Found::Routes(_) => return Ok(Some(Woken::Native(answer))),
            answer @ Found::Others(_) if remote.is_none() => {
                return Ok(Some(Woken::Native(answer)));
            }
            _ => {}
        }
        if let Some(remote) = remote
            && via.is_none()
            && Instant::now() < deadline
            && let Ok(tunnel) = Tunnel::connect_for_wake(
                remote,
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(REMOTE_PROBE),
            )
        {
            return Ok(Some(Woken::Remote(tunnel)));
        }
        if last_send.elapsed() >= RESEND && Instant::now() < deadline {
            if let Some(helper) = &helper {
                match helper.client.relay_wake(saved.wake_targets.clone()) {
                    Ok(Some(WakeRelayReply::Sent)) => {}
                    Ok(outcome) => tracing::debug!(?outcome, "Wake-on-LAN relay repeat skipped"),
                    Err(error) => tracing::debug!(%error, "Wake-on-LAN relay repeat failed"),
                }
            } else if let Err(error) = send(&senders) {
                tracing::debug!(%error, "Wake-on-LAN repeat failed");
            }
            last_send = Instant::now();
        }
        std::thread::sleep(
            Duration::from_millis(150).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    Err(if crate::signal::stopping() {
        fail(Code::Usage, "Wake-on-LAN cancelled")
    } else if let Some(error) = relay_error {
        error
    } else {
        fail(
            Code::Unreachable,
            format!(
                "{} did not answer with its saved identity within 30 seconds of Wake-on-LAN",
                saved.name
            ),
        )
    })
}

pub fn run(paths: &Paths, config: &Config, name: &str, quiet: bool) -> Result<()> {
    let viewer_dir = paths.viewer_dir();
    let saved = Hosts::load(&viewer_dir).find(name)?.ok_or_else(|| {
        fail(
            Code::Usage,
            format!("no saved host is called {name:?} (see `xv hosts`)"),
        )
    })?;
    crate::signal::install();
    let say = |message: String| {
        if !quiet {
            eprintln!("{message}");
        }
    };
    let initial = route::find(&saved.fingerprint, &saved.known, &viewer_dir, None, true);
    let remote = remote_profile(config, &saved);
    let result = if matches!(initial, Found::Routes(_)) {
        Woken::Native(initial)
    } else if let Some(peer) = &remote
        && let Ok(tunnel) = Tunnel::connect(peer, &viewer_dir)
    {
        Woken::Remote(tunnel)
    } else if matches!(initial, Found::Nothing(_)) || remote.is_some() {
        wait(
            paths,
            &saved,
            &saved.known,
            None,
            remote.as_ref(),
            &say,
            None,
        )?
        .ok_or_else(|| {
            fail(
                Code::Unreachable,
                format!(
                    "no local IPv4 link or paired awake server can send Wake-on-LAN to {}",
                    saved.name,
                ),
            )
        })?
    } else {
        Woken::Native(initial)
    };
    match result {
        Woken::Native(Found::Routes(_)) => {}
        Woken::Remote(tunnel) => {
            let (client, _) =
                wake_client(&saved, saved.address.clone(), &viewer_dir, Some(&tunnel)).map_err(
                    |e| {
                        let code = if e
                            .downcast_ref::<xv_viewer::core::IdentityChanged>()
                            .is_some()
                        {
                            Code::IdentityChanged
                        } else {
                            Code::Unreachable
                        };
                        fail(
                            code,
                            format!(
                                "{} did not answer with its saved identity: {e:#}",
                                saved.name
                            ),
                        )
                    },
                )?;
            client.disconnect();
        }
        Woken::Native(_) => {
            return Err(fail(
                Code::IdentityChanged,
                format!("{} did not answer with its saved identity", saved.name),
            ));
        }
    }
    say(format!("{} is reachable", saved.name));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wakes_only_on_the_matching_ipv4_link_with_the_saved_mac() {
        let local = Ipv4Addr::new(192, 0, 2, 10);
        let remote = Ipv4Addr::new(192, 0, 2, 20);
        let mask = Ipv4Addr::new(255, 255, 255, 0);
        assert_eq!(
            subnet_broadcast(local, remote, mask),
            Some(Ipv4Addr::new(192, 0, 2, 255))
        );
        assert_eq!(
            subnet_broadcast(local, Ipv4Addr::new(198, 51, 100, 20), mask),
            None
        );
        let mac = parse_mac("02:11:22:33:44:55").unwrap();
        let packet = magic_packet(mac);
        assert_eq!(&packet[..6], &[255; 6]);
        assert_eq!(packet[6..], mac.repeat(16));
    }
}
