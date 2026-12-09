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
use xv_viewer::core::{
    Client, ClientCaps, ConnectOptions, DisplayTarget, KeyframeRequester, MediaSink, StreamRequest,
};
use xv_viewer::{Link, LinkState};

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
    pub viewer_dir: PathBuf,
    pub caps: ClientCaps,
    pub request: StreamRequest,
    pub display: Option<DisplayTarget>,
    pub view_only: bool,
    pub quiet: bool,
}

impl Plan {
    fn say(&self, text: String) {
        if !self.quiet {
            eprintln!("{text}");
        }
    }
}

/// Watches `link` until `done` is set, reconnecting it when it dies. `address` is the one in use.
pub fn supervise<S: MediaSink>(
    link: &Link,
    plan: &Plan,
    make_sink: &dyn Fn(KeyframeRequester) -> S,
    mut address: String,
    done: &AtomicBool,
) {
    let mut watch = Watch::new(&address);
    while !done.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
        let client = link.client();
        let Some(why) = watch.dead(&client, &address, plan) else {
            continue;
        };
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
            match attempt(plan, &address, make_sink) {
                Ok((client, info, chosen)) => {
                    // The server may have changed what this device may do, for example when
                    // Accessibility was allowed on a Mac (BL-106).
                    let mode = match client.permissions() {
                        _ if plan.view_only => "view only",
                        Some(p) if p.control => "with control",
                        _ => "view only: the server has not allowed control",
                    };
                    let old = link.replace(Arc::new(client), info);
                    // Dropping a client joins its threads; not on this one.
                    std::thread::spawn(move || {
                        old.disconnect();
                        drop(old);
                    });
                    plan.say(format!(
                        "reconnected to {} in {:.1} s ({}, {}), {mode}",
                        plan.label,
                        started.elapsed().as_secs_f64(),
                        chosen.addr,
                        chosen.describe()
                    ));
                    address = chosen.addr;
                    watch = Watch::new(&address);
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

/// How the supervisor tells a dead connection from a quiet one.
struct Watch {
    local_ip: Option<IpAddr>,
    packets: u64,
    last_media: Instant,
    last_probe: Instant,
}

impl Watch {
    fn new(address: &str) -> Self {
        let local_ip = address
            .parse::<SocketAddr>()
            .ok()
            .and_then(crate::iface::local_ip_towards);
        Self {
            local_ip,
            packets: 0,
            last_media: Instant::now(),
            last_probe: Instant::now(),
        }
    }

    /// Why the connection is dead, if it is.
    fn dead(&mut self, client: &Client, address: &str, plan: &Plan) -> Option<String> {
        if let Some(reason) = client.stopped_reason() {
            return Some(reason);
        }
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
            &[address.to_string()],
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
) -> Result<(Client, xv_viewer::core::StreamInfo, route::Route), Attempt> {
    let mut known = vec![address.to_string()];
    known.extend(plan.known.iter().cloned());
    let chosen = match route::find(
        &plan.fingerprint,
        &known,
        &plan.viewer_dir,
        plan.via.as_ref(),
        true,
    ) {
        route::Found::Routes(mut routes) => routes.remove(0),
        route::Found::Others(_) => {
            return Err(Attempt::Retry(
                "only other servers answer where it was".into(),
            ));
        }
        route::Found::Nothing(_) => return Err(Attempt::Retry("no answer anywhere".into())),
    };
    let connected = (|| -> Result<_> {
        let (client, welcome) = Client::connect_pinned(
            ConnectOptions {
                host: chosen.addr.clone(),
                client_name: crate::this_computer(),
                data_dir: plan.viewer_dir.clone(),
                caps: plan.caps.clone(),
            },
            Some(&plan.fingerprint),
        )?;
        if !welcome.paired {
            client.disconnect();
            bail!("not paired");
        }
        let request = client.compatible_request(plan.request.clone(), &plan.caps);
        let info = client.start_display(
            request,
            plan.display.clone(),
            make_sink(client.keyframe_requester()),
        )?;
        client.set_local_input_enabled(!plan.view_only);
        Ok((client, info))
    })();
    match connected {
        Ok((client, info)) => {
            let _ = route::Routes::load(&plan.viewer_dir).remember(&plan.fingerprint, &chosen, &[]);
            Ok((client, info, chosen))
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
