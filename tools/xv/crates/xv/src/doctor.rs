//! `xv doctor [HOST]`: what works here, and why a connection to HOST is slow or failing
//! (XV-404, BL-104).
//!
//! The network checks come first, because they are what "slow" or "no route to host" hides:
//! a wired link with no carrier, a cable with no machine answering on it, a firewall, macOS Local
//! Network privacy, or Wi-Fi jitter. Each problem comes with what to do about it.

use std::net::{IpAddr, SocketAddr};
use std::process::Command;
use std::time::Duration;

use anyhow::Result;
use serde::Serialize;

use crate::config::Paths;
use crate::exit::{Code, fail};
use crate::hosts::{Hosts, short_fingerprint};
use crate::iface::{self, Kind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Info,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    /// "this computer" or "path to HOST".
    pub area: String,
    pub level: Level,
    pub what: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    /// A diagnostic suitable for sharing. Only a source-code literal may be supplied here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shareable: Option<&'static str>,
}

#[derive(Default)]
struct Report {
    checks: Vec<Check>,
    area: String,
}

impl Report {
    fn add(
        &mut self,
        level: Level,
        what: impl Into<String>,
        fix: Option<String>,
        shareable: Option<&'static str>,
    ) {
        self.checks.push(Check {
            area: self.area.clone(),
            level,
            what: what.into(),
            fix,
            shareable,
        });
    }
    fn ok(&mut self, what: impl Into<String>) {
        self.add(Level::Ok, what, None, None);
    }
    fn info(&mut self, what: impl Into<String>) {
        self.add(Level::Info, what, None, None);
    }
    fn warn(&mut self, shareable: &'static str, what: impl Into<String>, fix: impl Into<String>) {
        self.add(Level::Warn, what, Some(fix.into()), Some(shareable));
    }
    fn bad(&mut self, shareable: &'static str, what: impl Into<String>, fix: impl Into<String>) {
        self.add(Level::Fail, what, Some(fix.into()), Some(shareable));
    }
}

pub struct Options {
    pub host: Option<String>,
    pub json: bool,
    /// Skip the two-second test stream.
    pub no_stream: bool,
    /// Open System Settings at each missing permission (macOS).
    pub fix: bool,
    pub render_node: Option<String>,
}

pub fn run(paths: &Paths, opts: &Options) -> Result<()> {
    let mut report = Report {
        area: "this computer".into(),
        ..Default::default()
    };
    this_computer(paths, &mut report);
    for decoder in xv_viewer::decode::hardware_decoders() {
        list_profiles(&mut report, "decode", &decoder.name, &decoder.profiles);
    }
    #[cfg(target_os = "linux")]
    let kms = xv_viewer::kms::decode_profiles();
    #[cfg(not(target_os = "linux"))]
    let kms = &[];
    if !kms.is_empty() {
        list_profiles(
            &mut report,
            "decode",
            "Raspberry Pi V4L2 Request (KMS)",
            kms,
        );
    }
    if xv_viewer::decode::hardware_decoders().is_empty() && kms.is_empty() {
        report.info("No usable hardware video decoder detected");
    }
    #[cfg(all(target_os = "linux", feature = "linux-server"))]
    {
        let node = opts.render_node.as_deref().unwrap_or("/dev/dri/renderD128");
        match xv_server::platform::hardware_encode_profiles(node) {
            Ok(profiles) => list_profiles(
                &mut report,
                "encode",
                &format!("VA-API on {node}"),
                &profiles,
            ),
            Err(error) => report.info(format!("VA-API encoder probe on {node} failed ({error:#})")),
        }
    }
    #[cfg(target_os = "macos")]
    list_profiles(
        &mut report,
        "encode",
        "VideoToolbox",
        &xv_server::platform::hardware_encode_profiles(),
    );
    #[cfg(target_os = "linux")]
    linux_gamepad_access(&mut report);
    #[cfg(target_os = "macos")]
    grants(&mut report, opts.fix);
    #[cfg(windows)]
    windows_backend(paths, &mut report);
    let mut unreachable = false;
    if let Some(host) = &opts.host {
        report.area = format!("path to {host}");
        unreachable = !path_to(paths, host, opts, &mut report);
    }
    print(&report.checks, opts.json);
    let failed = report.checks.iter().any(|c| c.level == Level::Fail);
    match (unreachable, failed) {
        (true, _) => Err(fail(
            Code::Unreachable,
            format!(
                "{} cannot be reached; see above",
                opts.host.as_deref().unwrap_or("")
            ),
        )),
        (false, true) => Err(fail(Code::Usage, "doctor found problems; see above")),
        _ => Ok(()),
    }
}

fn list_profiles(
    report: &mut Report,
    direction: &str,
    api: &str,
    profiles: &[streetlight_proto::video_caps::VideoProfile],
) {
    for profile in profiles {
        report.info(format!(
            "Hardware {direction} with {api}: {} {}-bit",
            profile.name(),
            profile.bit_depth()
        ));
    }
}

#[cfg(windows)]
fn windows_backend(paths: &Paths, report: &mut Report) {
    match xv_server::platform::gamepad_driver() {
        Ok(()) => report.ok("ViGEmBus is available for virtual Xbox 360 controllers"),
        Err(error) => report.warn(
            "Virtual controllers are unavailable. Check the Windows gamepad driver.",
            format!("Windows virtual Xbox controllers are unavailable ({error:#})"),
            "if ViGEmBus is absent, run xv server --install-gamepad-driver in a Windows terminal, then restart xv server",
        ),
    }
    match xv_server::platform::displays() {
        Ok(displays) if displays.is_empty() => report.warn(
            "No desktop displays were found. Run xv from a desktop session with an active display.",
            "DXGI reports no displays attached to the desktop",
            "run xv doctor from an interactive Windows session with an active display",
        ),
        Ok(displays) => {
            for display in displays {
                report.info(format!(
                    "DXGI output {} ({}×{}) on {}, HDR {}",
                    display.info.name,
                    display.info.width,
                    display.info.height,
                    display.adapter,
                    if display.hdr_enabled {
                        "enabled"
                    } else {
                        "off"
                    },
                ));
            }
        }
        Err(error) => report.warn(
            "Display enumeration failed. Check the graphics driver.",
            format!("DXGI output enumeration failed ({error})"),
            "run xv doctor from the Windows desktop and check the graphics driver",
        ),
    }
    let status = match xv_ctl::call(&paths.server_dir(), &xv_ctl::Request::Status) {
        Ok(xv_ctl::Reply::Status(status)) => Some(status),
        _ => None,
    };
    windows_input(report, status.as_ref());
    if let Some(status) = status
        && let Some(encoder) = status.encoder
    {
        report.ok(format!("Windows server encoder {encoder}"));
        for profile in status.hardware_encode_profiles {
            report.info(format!(
                "Hardware encode with the Windows server: {profile}"
            ));
        }
        return;
    }
    match xv_server::platform::probe_encoder() {
        Ok((summary, profiles)) => {
            report.ok(summary);
            list_profiles(report, "encode", "Windows FFmpeg encoders", &profiles);
        }
        Err(error) => report.warn(
            "Video encoder detection failed. Check the graphics driver and available encoders.",
            format!("Windows encoder probe failed ({error:#})"),
            "check the graphics driver and available video encoders in the FFmpeg build",
        ),
    }
}

#[cfg(windows)]
fn windows_input(report: &mut Report, status: Option<&xv_ctl::ServerStatus>) {
    let fix = "use a window at the server's integrity level or restart with xv server --elevated to allow control of administrator windows";
    if let Some(window) = status.and_then(|status| status.last_blocked_input_window.as_deref()) {
        report.warn(
            "Windows blocked remote input to an elevated window. Check the integrity level of xv and the window.",
            format!("Windows last blocked remote input to the elevated window {window:?}"),
            fix,
        );
        return;
    }
    let foreground = status
        .and_then(|status| status.input_integrity)
        .map_or_else(xv_server::platform::current_input_integrity, Ok)
        .and_then(xv_server::platform::blocked_foreground_window);
    match foreground {
        Ok(Some(window)) => report.warn(
            "Windows will block remote input to the elevated foreground window.",
            format!("Windows blocks input to the elevated foreground window {window:?}"),
            fix,
        ),
        Ok(None) => {}
        Err(error) => report.info(format!(
            "Windows input integrity check was inconclusive ({error:#})"
        )),
    }
}

#[cfg(target_os = "linux")]
fn linux_gamepad_access(report: &mut Report) {
    for (path, purpose, module) in [
        ("/dev/uinput", "virtual Xbox controllers", "uinput"),
        ("/dev/uhid", "virtual HID controllers", "uhid"),
    ] {
        let access = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path);
        match access {
            Ok(_) => report.ok(format!("{path} is readable and writable for {purpose}")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                report.warn(
                    "A controller device is missing. Check the host kernel modules.",
                    format!("{path} is missing for {purpose}"),
                    format!("load the {module} kernel module on the server"),
                );
            }
            Err(error) => {
                report.warn(
                    "A controller device cannot be opened. Check the server account’s device permissions.",
                    format!("{path} cannot be opened for {purpose} ({error})"),
                    "grant read/write access to the account running xv server through the server's device policy",
                );
            }
        }
    }
}

fn print(checks: &[Check], json: bool) {
    if json {
        println!("{}", serde_json::json!({ "checks": checks }));
        return;
    }
    let mut area = "";
    for c in checks {
        if c.area != area {
            area = &c.area;
            println!("{area}");
        }
        let mark = match c.level {
            Level::Ok => "ok  ",
            Level::Info => "    ",
            Level::Warn => "warn",
            Level::Fail => "FAIL",
        };
        println!("  {mark} {}", c.what);
        if let Some(fix) = &c.fix {
            println!("         fix: {fix}");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// This computer

fn this_computer(paths: &Paths, r: &mut Report) {
    r.info(format!(
        "{}, {} {}, xv {}, server backend {}",
        crate::this_computer(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        env!("CARGO_PKG_VERSION"),
        xv_server::BACKEND
    ));
    let links = links();
    // Wired ports with no link and no address are most likely unused: one line for all of them.
    // One with an address was meant to be used, so it gets its own warning.
    let unused: Vec<&str> = links
        .iter()
        .filter(|l| l.kind == Kind::Wired && l.up == Some(false) && l.addrs.is_empty())
        .map(|l| l.name.as_str())
        .collect();
    if links.is_empty() {
        r.bad(
            "No network interfaces are available. Connect to a network.",
            "no network interfaces besides loopback",
            "connect to a network",
        );
    }
    for l in links.iter().filter(|l| !unused.contains(&l.name.as_str())) {
        let addrs = if l.addrs.is_empty() {
            "no address".to_string()
        } else {
            l.addrs
                .iter()
                .map(IpAddr::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let speed = l
            .speed_mbps
            .map(|s| {
                if s >= 1000 {
                    format!(" {} Gbit/s", s / 1000)
                } else {
                    format!(" {s} Mbit/s")
                }
            })
            .unwrap_or_default();
        let what = |state: &str| format!("{}  {}, {state}, {addrs}", l.name, l.kind.name());
        match (l.up, l.addrs.iter().any(|a| a.is_ipv4())) {
            (Some(false), _) if l.kind == Kind::Wired => r.warn(
                "A wired port has no link. Check the cable and the other end.",
                what("no link"),
                "it has an address, so it was meant to be used: check the cable and the other end",
            ),
            (Some(false), _) => r.info(what("down")),
            (_, false) if l.kind == Kind::Wired => r.warn(
                "A wired link has no IPv4 address. Check DHCP or the static network settings.",
                what(&format!("link up{speed}")),
                "the link is up but has no IPv4 address: is DHCP running on it, or does it need a \
                 static address in the same subnet as the other end?",
            ),
            _ => r.ok(what(&format!("link up{speed}"))),
        }
    }
    if !unused.is_empty() {
        r.info(format!("wired ports with no link: {}", unused.join(", ")));
    }
    match xv_ctl::call(&paths.server_dir(), &xv_ctl::Request::Status) {
        Ok(xv_ctl::Reply::Status(s)) => r.ok(format!(
            "xv server \"{}\" is running here on UDP {} and {} ({})",
            s.name,
            s.port,
            s.media_port,
            short_fingerprint(&s.fingerprint)
        )),
        _ => r.info("no xv server is running here for this user"),
    }
}

/// macOS privacy permissions, as System Settings names them (BL-106).
#[cfg(target_os = "macos")]
fn grants(r: &mut Report, fix: bool) {
    for g in xv_server::platform::grants() {
        if g.granted {
            r.ok(format!("{}: allowed, {}", g.name, g.why));
            continue;
        }
        let opened = fix
            && Command::new("open")
                .arg(g.pane)
                .status()
                .is_ok_and(|s| s.success());
        r.warn(
            "A macOS privacy grant is missing. Run xv doctor --fix locally to review it.",
            format!(
                "{}: not allowed for this program, which xv needs {}",
                g.name, g.why
            ),
            format!(
                "System Settings › Privacy & Security › {}: turn on xv.app, or the terminal app if \
                 you run `xv server` from one{}",
                g.name,
                if opened {
                    " (opened)"
                } else {
                    ". `xv doctor --fix` opens it"
                }
            ),
        );
    }
    r.info(
        "Local Network: macOS has no way to ask; if a LAN address says \"no route to host\" while ping \
         works, it is off (System Settings › Privacy & Security › Local Network)",
    );
}

/// A network interface as doctor shows it.
#[derive(Debug, Clone)]
struct Link {
    name: String,
    kind: Kind,
    /// None when the OS does not say.
    up: Option<bool>,
    speed_mbps: Option<u64>,
    addrs: Vec<IpAddr>,
}

/// Wired, Wi-Fi and tunnel interfaces; loopback and container or VM bridges are left out.
fn links() -> Vec<Link> {
    let addrs = if_addrs::get_if_addrs().unwrap_or_default();
    let addrs_of = |name: &str| -> Vec<IpAddr> {
        addrs
            .iter()
            .filter(|i| i.name == name)
            .map(|i| i.ip())
            .filter(|ip| match ip {
                IpAddr::V6(v6) => v6.segments()[0] & 0xffc0 != 0xfe80,
                IpAddr::V4(_) => true,
            })
            .collect()
    };
    let mut out: Vec<Link> = os_links()
        .into_iter()
        .filter(|(name, ..)| {
            !matches!(iface::kind_of(name), Kind::Virtual | Kind::Loopback)
                && !name.starts_with("lo")
        })
        .map(|(name, up, speed)| Link {
            kind: iface::kind_of(&name),
            addrs: addrs_of(&name),
            name,
            up,
            speed_mbps: speed,
        })
        // Unknown kinds and tunnels without an address are mostly OS plumbing (awdl, utun…).
        .filter(|l| !matches!(l.kind, Kind::Unknown | Kind::Tunnel) || !l.addrs.is_empty())
        .collect();
    out.sort_by_key(|l| (l.kind.rank(), l.name.clone()));
    out
}

/// (name, link up, speed in Mbit/s) for every interface the OS lists.
#[cfg(target_os = "linux")]
fn os_links() -> Vec<(String, Option<bool>, Option<u64>)> {
    let Ok(dir) = std::fs::read_dir("/sys/class/net") else {
        return Vec::new();
    };
    let read = |name: &str, file: &str| {
        std::fs::read_to_string(format!("/sys/class/net/{name}/{file}"))
            .ok()
            .map(|s| s.trim().to_string())
    };
    dir.filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .map(|name| {
            // `carrier` cannot be read while the interface is administratively down.
            let up = Some(read(&name, "carrier").as_deref() == Some("1"));
            let speed = read(&name, "speed")
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|s| *s > 0)
                .map(|s| s as u64);
            (name, up, speed)
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn os_links() -> Vec<(String, Option<bool>, Option<u64>)> {
    let text = Command::new("ifconfig")
        .arg("-a")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let mut out: Vec<(String, Option<bool>, Option<u64>)> = Vec::new();
    for line in text.lines() {
        if !line.starts_with(['\t', ' ']) {
            if let Some((name, _)) = line.split_once(':') {
                out.push((name.to_string(), None, None));
            }
            continue;
        }
        let Some(last) = out.last_mut() else { continue };
        let line = line.trim();
        if let Some(status) = line.strip_prefix("status: ") {
            last.1 = Some(status == "active");
        } else if let Some(media) = line.strip_prefix("media: ") {
            // "autoselect (10Gbase-T <full-duplex,flow-control>)"
            last.2 = ["10G", "5000", "2500", "1000", "100base"]
                .iter()
                .zip([10_000, 5000, 2500, 1000, 100])
                .find(|(tag, _)| media.contains(*tag))
                .map(|(_, s)| s);
        }
    }
    out
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn os_links() -> Vec<(String, Option<bool>, Option<u64>)> {
    let mut names: Vec<String> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .map(|i| i.name)
        .collect();
    names.dedup();
    names.into_iter().map(|n| (n, None, None)).collect()
}

// ---------------------------------------------------------------------------------------------
// The path to a host

/// Checks every route to `host`; false if none reaches an xv server.
fn path_to(paths: &Paths, host: &str, opts: &Options, r: &mut Report) -> bool {
    let viewer_dir = paths.viewer_dir();
    let hosts = Hosts::load(&viewer_dir);
    let saved = hosts.find(host).ok().flatten().or_else(|| {
        crate::addr::is_ip(host)
            .then(|| hosts.at_address(&crate::addr::with_port(host, crate::cli::CONTROL_PORT)))
            .flatten()
    });
    let mut candidates: Vec<String> = Vec::new();
    let mut add = |a: &str| {
        let a = crate::addr::with_port(a, crate::cli::CONTROL_PORT);
        if !candidates.contains(&a) {
            candidates.push(a);
        }
    };
    match &saved {
        Some(s) => {
            r.info(format!(
                "saved host \"{}\" ({})",
                s.name,
                short_fingerprint(&s.fingerprint)
            ));
            s.known.iter().for_each(|a| add(a));
            for seen in crate::route::Routes::load(&viewer_dir).of(&s.fingerprint) {
                add(&seen.addr);
            }
        }
        None => r.info(format!(
            "\"{host}\" is not a saved host; checking it as typed"
        )),
    }
    if saved.is_none() || crate::addr::is_ip(host) {
        add(host);
    }
    // Every address the server announces, which may reach links this list has not seen.
    let fingerprint = saved.as_ref().map(|s| s.fingerprint.clone());
    let heard = announced(fingerprint.as_deref(), host);
    if heard.is_empty() {
        r.info(
            "mDNS: no announcement from it in 3 s (is mDNS off there, or does this network drop \
             multicast?), so only known addresses are checked",
        );
    } else {
        r.info(format!(
            "mDNS: it announces {}",
            heard
                .iter()
                .map(|(a, _)| a.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    for (addr, _) in heard {
        add(&addr);
    }

    // Resolve names; keep "name:port" if it does not resolve, to report it.
    let mut resolved: Vec<(String, Option<SocketAddr>)> = Vec::new();
    for c in &candidates {
        match std::net::ToSocketAddrs::to_socket_addrs(c.as_str()) {
            Ok(list) => {
                let list: Vec<SocketAddr> = list.collect();
                if list.is_empty() {
                    resolved.push((c.clone(), None));
                }
                for a in list {
                    if !resolved.iter().any(|(_, x)| *x == Some(a)) {
                        resolved.push((a.to_string(), Some(a)));
                    }
                }
            }
            Err(_) => resolved.push((c.clone(), None)),
        }
    }
    for (text, addr) in &resolved {
        if addr.is_none() {
            r.bad(
                "A host name could not be resolved. Check the spelling or use its address.",
                format!("{text}: the name does not resolve"),
                "check the spelling, or use the address; `xv list` shows servers announced here",
            );
        }
    }
    let addrs: Vec<String> = resolved
        .iter()
        .filter(|(_, a)| a.is_some())
        .map(|(t, _)| t.clone())
        .collect();
    if addrs.is_empty() {
        r.bad(
            "There was no address to try. Check discovery or add the host by address.",
            "no address to try",
            "connect once with `xv HOST` using its address, or start `xv server` there with mDNS on",
        );
        return false;
    }

    let answers = xv_viewer::core::probe(
        &addrs,
        &viewer_dir,
        Duration::from_secs(3),
        Duration::from_secs(3),
    )
    .unwrap_or_default();
    let mut best: Option<(String, SocketAddr, Duration)> = None;
    for (text, addr) in resolved.iter().filter_map(|(t, a)| a.map(|a| (t, a))) {
        let via = iface::towards(addr);
        let via_text = via.as_ref().map_or("no route".to_string(), |i| {
            format!("via {} ({})", i.name, i.kind.name())
        });
        match answers.iter().find(|(a, _)| a == text).map(|(_, r)| r) {
            Some(Ok(p)) => {
                let same = fingerprint
                    .as_deref()
                    .is_none_or(|fp| fp.eq_ignore_ascii_case(&p.fingerprint));
                if same {
                    r.ok(format!(
                        "{text} {via_text}: xv answers in {:.1} ms",
                        p.rtt.as_secs_f64() * 1000.0
                    ));
                    if best.as_ref().is_none_or(|(_, _, rtt)| p.rtt < *rtt) {
                        best = Some((text.clone(), addr, p.rtt));
                    }
                } else {
                    r.bad(
                        "A different host identity answered. Compare fingerprints before pairing again.",
                        format!(
                            "{text} {via_text}: a different xv server answers ({})",
                            short_fingerprint(&p.fingerprint)
                        ),
                        "the host moved and something else has this address, or it was reinstalled: \
                         compare `xv server status` there before `xv hosts forget`",
                    );
                }
            }
            failure => {
                let error = match failure {
                    Some(Err(e)) => e.clone(),
                    _ => "no answer".into(),
                };
                explain_silence(text, addr, &via_text, &error, r);
            }
        }
    }
    let Some((text, addr, _)) = best else {
        return false;
    };
    if iface::towards(addr).is_some_and(|i| i.kind == Kind::Wifi) {
        let idle: Vec<String> = links()
            .into_iter()
            .filter(|l| l.kind == Kind::Wired && l.up == Some(false))
            .map(|l| l.name)
            .collect();
        if !idle.is_empty() {
            r.warn(
                "The route uses Wi-Fi and a wired port has no link. Check the cable.",
                format!("{host} is reached over Wi-Fi, and wired ports {} have no link", idle.join(", ")),
                "if a cable should connect them, check it; xv prefers a wired route when there is one",
            );
        }
    }

    // Latency and jitter over 5 s.
    match ping(addr.ip(), 10, 0.5) {
        Some(p) if p.received > 0 => {
            let lost = p.transmitted - p.received;
            let line = format!(
                "{} over 5 s: {:.1} ms average, {:.1} ms jitter, {lost} of {} lost",
                addr.ip(),
                p.avg_ms,
                p.jitter_ms,
                p.transmitted
            );
            if lost > 0 || p.jitter_ms > 10.0 || p.avg_ms > 30.0 {
                let wifi = iface::towards(addr).is_some_and(|i| i.kind == Kind::Wifi);
                r.warn(
                    "The route showed high latency, jitter, or loss. Check for a faster route.",
                    line,
                    if wifi {
                        "this Wi-Fi path will stutter and crackle: use a wired link if there is one \
                         (`xv HOST --via IFACE`), or move closer to the access point"
                    } else {
                        "this path is slow or lossy for a remote desktop; look for a faster route"
                    },
                );
            } else {
                r.ok(line);
            }
        }
        _ => r.info(format!(
            "{} does not answer ping, so jitter was not measured",
            addr.ip()
        )),
    }

    // Media: control can work while the media port is blocked.
    if opts.no_stream {
        return true;
    }
    match (
        &saved,
        crate::view::trial_stream(paths, &text, fingerprint.as_deref()),
    ) {
        (None, _) => r.info("not paired yet, so no test stream; pair with `xv HOST` first"),
        (_, Ok(t)) if t.frames > 0 => r.ok(format!(
            "a 2-second test stream from {text}: {} frames, {:.1} Mbit/s, {} lost",
            t.frames, t.mbps, t.lost
        )),
        (_, Ok(_)) => r.bad(
            "The server accepted a stream but video did not arrive. Check the viewer’s firewall.",
            format!("{text} accepted a stream but no video arrived in 2 s"),
            "UDP from the server's media port (control port + 1, normally 47811) is blocked: check \
             this computer's firewall, and that nothing between rewrites UDP",
        ),
        (_, Err(e)) => r.warn(
            "The test stream failed to start. Check the viewer’s connection error.",
            format!("the test stream did not start: {e:#}"),
            "see the message; `xv HOST` shows the same error",
        ),
    }
    true
}

/// Why `addr` did not answer xv, judged from ping and the error.
fn explain_silence(text: &str, addr: SocketAddr, via: &str, error: &str, r: &mut Report) {
    let lower = error.to_ascii_lowercase();
    let local_network_denied = cfg!(target_os = "macos")
        && (lower.contains("no route to host") || lower.contains("host is unreachable"));
    let p = ping(addr.ip(), 3, 0.2);
    let answers_ping = p.as_ref().is_some_and(|p| p.received > 0);
    if local_network_denied && answers_ping {
        r.bad(
            "macOS Local Network access appears blocked. Review Local Network permissions.",
            format!("{text} {via}: macOS refuses to send to it (\"{error}\")"),
            "Local Network privacy blocks this program: System Settings › Privacy & Security › \
             Local Network, then turn on xv (or the terminal app running it)",
        );
    } else if answers_ping {
        r.bad(
            "The host answers ping but xv does not answer. Check sharing and the firewall.",
            format!(
                "{text} {via}: the computer answers ping, but xv does not answer on UDP {}",
                addr.port()
            ),
            format!(
                "is `xv server` running there? If it is, allow UDP {} and {} in its firewall",
                addr.port(),
                addr.port().saturating_add(1)
            ),
        );
    } else if p.as_ref().is_some_and(|p| p.unreachable) {
        r.bad(
            "There was no reply on the local link. Check the cable and subnet.",
            format!("{text} {via}: nothing answers at this address on the link (no ARP reply)"),
            "the link is up but no machine has this address on it: check the cable goes to the right \
             computer, and that both ends have addresses in the same subnet",
        );
    } else if p.is_some() {
        r.bad(
            "There was no reply to xv or ping. Check whether the host is awake and reachable.",
            format!("{text} {via}: no answer to xv or to ping"),
            "the computer may be asleep, off, or on another network; or a firewall drops everything",
        );
    } else {
        r.bad(
            "The server did not reply. Check sharing and the firewall.",
            format!("{text} {via}: no answer ({error})"),
            "is `xv server` running there, and is UDP open to it?",
        );
    }
}

/// Addresses announced over mDNS for `fingerprint`, or under the name `host` when there is no
/// fingerprint, with the fingerprint each announced.
fn announced(fingerprint: Option<&str>, host: &str) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    for d in
        xv_viewer::core::discovery::browse_service(crate::cli::MDNS_SERVICE, Duration::from_secs(3))
    {
        let fp = d.txt.get("fp").cloned();
        let ours = match fingerprint {
            Some(want) => fp.as_deref().is_some_and(|f| f.eq_ignore_ascii_case(want)),
            None => d.name.eq_ignore_ascii_case(host),
        };
        let Ok(at) = d.addr.parse::<SocketAddr>() else {
            continue;
        };
        if !ours {
            continue;
        }
        let listed = d
            .txt
            .get("addrs")
            .map(|s| {
                s.split(',')
                    .filter_map(|a| a.trim().parse::<IpAddr>().ok())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for ip in std::iter::once(at.ip()).chain(listed) {
            let link_local = matches!(ip, IpAddr::V6(v6) if v6.segments()[0] & 0xffc0 == 0xfe80);
            let addr = SocketAddr::new(ip, at.port()).to_string();
            if !link_local && !out.iter().any(|(a, _)| *a == addr) {
                out.push((addr, fp.clone()));
            }
        }
    }
    out
}

#[derive(Debug, Default, PartialEq)]
struct Ping {
    transmitted: u32,
    received: u32,
    avg_ms: f64,
    jitter_ms: f64,
    /// "Destination Host Unreachable" or "Host is down": nothing answered ARP.
    unreachable: bool,
}

/// The system's ping, `count` packets `interval` seconds apart. None if it could not run.
fn ping(ip: IpAddr, count: u32, interval: f64) -> Option<Ping> {
    let mut cmd = Command::new(if ip.is_ipv6() && cfg!(target_os = "macos") {
        "ping6"
    } else {
        "ping"
    });
    if ip.is_ipv6() && cfg!(target_os = "linux") {
        cmd.arg("-6");
    }
    cmd.args(["-c", &count.to_string(), "-i", &interval.to_string()]);
    if cfg!(target_os = "linux") {
        cmd.args(["-W", "1"]);
    }
    let out = cmd.arg(ip.to_string()).output().ok()?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Some(parse_ping(&text))
}

fn parse_ping(text: &str) -> Ping {
    let mut p = Ping {
        unreachable: text.contains("Destination Host Unreachable")
            || text.contains("Host is down")
            || text.contains("No route to host"),
        ..Default::default()
    };
    for line in text.lines() {
        if line.contains("packets transmitted") {
            let numbers: Vec<u32> = line
                .split([',', ' '])
                .filter_map(|w| w.parse().ok())
                .collect();
            if let [sent, got, ..] = numbers[..] {
                p.transmitted = sent;
                p.received = got;
            }
        } else if line.contains("min/avg/max")
            && let Some((_, values)) = line.split_once('=')
        {
            let v: Vec<f64> = values
                .trim()
                .trim_end_matches(" ms")
                .split('/')
                .filter_map(|x| x.trim().parse().ok())
                .collect();
            if v.len() == 4 {
                p.avg_ms = v[1];
                p.jitter_ms = v[3];
            }
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_input_report_names_the_last_blocked_window() {
        let status = xv_ctl::ServerStatus {
            name: "test server".into(),
            pid: 7,
            version: "0".into(),
            port: 47810,
            media_port: 47811,
            fingerprint: String::new(),
            pending: None,
            viewer: Some("test viewer".into()),
            stream: None,
            encoder: None,
            hardware_encode_profiles: Vec::new(),
            input_integrity: Some(0x2000),
            last_blocked_input_window: Some("Administrator test window".into()),
            devices: 1,
            input_ms_ago: None,
            own_viewer: false,
            paused_until: None,
            curtain_available: false,
            viewers_control: false,
            watchers: Vec::new(),
            lock_on_leave: None,
        };
        let mut report = Report::default();
        windows_input(&mut report, Some(&status));
        let check = &report.checks[0];
        assert_eq!(check.level, Level::Warn);
        assert!(check.what.contains("Windows last blocked remote input"));
        assert!(check.what.contains("Administrator test window"));
        assert!(check.fix.as_ref().unwrap().contains("xv server --elevated"));
    }

    #[test]
    fn reads_linux_and_macos_ping() {
        let linux = "PING 192.168.1.84 (192.168.1.84) 56(84) bytes of data.\n\n--- 192.168.1.84 ping statistics ---\n5 packets transmitted, 5 received, 0% packet loss, time 4005ms\nrtt min/avg/max/mdev = 15.281/39.148/74.633/19.595 ms\n";
        let p = parse_ping(linux);
        assert_eq!((p.transmitted, p.received), (5, 5));
        assert_eq!((p.avg_ms, p.jitter_ms), (39.148, 19.595));
        let dead = "From 192.168.2.2 icmp_seq=1 Destination Host Unreachable\n\n--- 192.168.2.1 ping statistics ---\n4 packets transmitted, 0 received, +3 errors, 100% packet loss, time 3065ms\npipe 4\n";
        let p = parse_ping(dead);
        assert!(p.unreachable && p.received == 0 && p.transmitted == 4);
        let mac = "--- 192.168.2.2 ping statistics ---\n2 packets transmitted, 0 packets received, 100.0% packet loss\nping: sendto: Host is down\n";
        let p = parse_ping(mac);
        assert!(p.unreachable && p.transmitted == 2 && p.received == 0);
        let mac_ok = "3 packets transmitted, 3 packets received, 0.0% packet loss\nround-trip min/avg/max/stddev = 0.312/0.401/0.502/0.078 ms\n";
        let p = parse_ping(mac_ok);
        assert_eq!((p.received, p.avg_ms, p.jitter_ms), (3, 0.401, 0.078));
    }
}
