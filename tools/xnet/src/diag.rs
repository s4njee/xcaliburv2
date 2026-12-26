//! What limits a link: adapters, path MTU, Wi-Fi signal, loss and retransmits, CPU saturation
//! and offloads. Linux reads these from procfs/sysfs and, for offloads, `ethtool -k`. Every
//! reading is optional: a missing source is listed as an unavailable check, never as zero.

use std::net::{IpAddr, TcpStream};

use serde::{Deserialize, Serialize};

use crate::schedule::ScheduleInfo;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AdapterInfo {
    pub interface: String,
    pub speed_mbps: Option<u32>,
    pub duplex: Option<String>,
    pub mtu: Option<u32>,
    pub operstate: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WifiInfo {
    pub wireless: bool,
    pub signal_dbm: Option<f64>,
    pub quality_percent: Option<f64>,
    pub noise_dbm: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OffloadFeature {
    pub name: String,
    pub enabled: bool,
    pub fixed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Offloads {
    pub interface: String,
    pub features: Vec<OffloadFeature>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CoreSnapshot {
    pub total: u64,
    pub idle: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CpuSnapshot {
    pub total: u64,
    pub idle: u64,
    pub cores: Vec<CoreSnapshot>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NetCounters {
    pub interface: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_packets: u64,
    pub tx_packets: u64,
    pub rx_dropped: u64,
    pub tx_dropped: u64,
    pub rx_errors: u64,
    pub tx_errors: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TcpCounters {
    pub out_segments: u64,
    pub in_segments: u64,
    pub retransmitted_segments: u64,
}

/// A point-in-time reading of one machine's path to the other end.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HostSnapshot {
    pub schedule: Option<ScheduleInfo>,
    pub adapter: Option<AdapterInfo>,
    pub wifi: Option<WifiInfo>,
    pub cpu: Option<CpuSnapshot>,
    pub process_cpu_ticks: Option<u64>,
    pub process_cpu_hz: Option<u64>,
    pub net: Option<NetCounters>,
    pub tcp: Option<TcpCounters>,
    pub offloads: Option<Offloads>,
    pub path_mtu: Option<u32>,
    pub unavailable: Vec<String>,
}

/// Take a diagnostic snapshot. `target` picks the outgoing interface; `stream` (the control
/// connection) is used for the path MTU estimate.
pub fn snapshot(target: Option<IpAddr>, stream: Option<&TcpStream>) -> HostSnapshot {
    #[cfg(target_os = "linux")]
    {
        linux::snapshot(target, stream)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (target, stream);
        HostSnapshot {
            schedule: crate::schedule::current(),
            unavailable: vec![
                "adapter speed and duplex (Linux only)".into(),
                "path MTU (Linux only)".into(),
                "Wi-Fi signal (Linux only)".into(),
                "loss and retransmits (Linux only)".into(),
                "CPU saturation (Linux only)".into(),
                "offloads (Linux only)".into(),
            ],
            ..HostSnapshot::default()
        }
    }
}

/// The process's user+system CPU ticks from `/proc/self/stat`, or `None` if unavailable.
pub fn process_cpu_ticks() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
        parse_proc_self_cpu(&stat)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

pub fn process_cpu_hz() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        #[allow(unsafe_code)]
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        (hz > 0).then_some(hz as u64)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// CPU busy percentages from two snapshots: `(machine_busy_percent, busiest_core_percent)`.
pub fn cpu_usage(before: &CpuSnapshot, after: &CpuSnapshot) -> (Option<f64>, Option<f64>) {
    let percent = |old_total: u64, old_idle: u64, new_total: u64, new_idle: u64| -> Option<f64> {
        let total = new_total.checked_sub(old_total)?;
        if total == 0 {
            return None;
        }
        let idle = new_idle.saturating_sub(old_idle).min(total);
        Some((total - idle) as f64 * 100.0 / total as f64)
    };
    let overall = percent(before.total, before.idle, after.total, after.idle);
    let busiest = before
        .cores
        .iter()
        .zip(&after.cores)
        .filter_map(|(a, b)| percent(a.total, a.idle, b.total, b.idle))
        .fold(None::<f64>, |max, value| {
            Some(max.map_or(value, |m| m.max(value)))
        });
    (overall, busiest)
}

/// Process CPU percentage over `seconds` from two tick counts.
pub fn process_cpu_percent(before: u64, after: u64, hz: u64, seconds: f64) -> Option<f64> {
    if hz == 0 || seconds <= 0.0 {
        return None;
    }
    let ticks = after.checked_sub(before)?;
    Some(ticks as f64 / hz as f64 / seconds * 100.0)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn push_unavailable(snapshot: &mut HostSnapshot, missing: bool, what: &str) {
    if missing {
        snapshot.unavailable.push(what.to_string());
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod linux {
    use super::*;
    use std::ffi::CStr;
    use std::fs;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpStream};
    use std::path::Path;
    use std::process::Command;

    pub fn snapshot(target: Option<IpAddr>, stream: Option<&TcpStream>) -> HostSnapshot {
        let mut out = HostSnapshot {
            schedule: crate::schedule::current(),
            process_cpu_ticks: super::process_cpu_ticks(),
            process_cpu_hz: super::process_cpu_hz(),
            ..HostSnapshot::default()
        };
        if out.schedule.is_none() {
            out.unavailable.push("scheduling class".into());
        }
        let interface = target
            .and_then(route_interface_for)
            .or_else(default_interface);
        if let Some(interface) = &interface {
            let adapter = read_adapter(interface);
            push_unavailable(&mut out, adapter.speed_mbps.is_none(), "adapter speed");
            push_unavailable(&mut out, adapter.duplex.is_none(), "adapter duplex");
            out.adapter = Some(adapter);
            out.wifi = read_wifi(interface);
            if out.wifi.is_none() {
                out.unavailable.push("Wi-Fi signal".into());
            }
            out.net = read_net_counters(interface);
            if out.net.is_none() {
                out.unavailable.push("interface loss counters".into());
            }
            out.offloads = read_offloads(interface);
            if out.offloads.is_none() {
                out.unavailable
                    .push("offloads (ethtool not available or failed)".into());
            }
        } else {
            out.unavailable.extend([
                "adapter speed and duplex (no network interface found)".into(),
                "Wi-Fi signal (no network interface found)".into(),
                "loss and retransmits (no network interface found)".into(),
                "offloads (no network interface found)".into(),
            ]);
        }
        out.cpu = read_cpu();
        if out.cpu.is_none() {
            out.unavailable.push("CPU saturation".into());
        }
        out.tcp = read_tcp_counters();
        if out.tcp.is_none() {
            out.unavailable.push("TCP retransmits".into());
        }
        if let Some(stream) = stream {
            out.path_mtu = path_mtu_of_stream(stream);
        }
        if out.path_mtu.is_none() {
            out.unavailable.push("path MTU".into());
        }
        out.unavailable.sort();
        out.unavailable.dedup();
        out
    }

    fn read_trimmed(path: impl AsRef<Path>) -> Option<String> {
        fs::read_to_string(path).ok().map(|s| s.trim().to_string())
    }

    pub fn read_adapter(interface: &str) -> AdapterInfo {
        let base = Path::new("/sys/class/net").join(interface);
        let speed = read_trimmed(base.join("speed"))
            .and_then(|value| value.parse::<i64>().ok())
            .filter(|speed| *speed > 0)
            .map(|speed| speed as u32);
        let duplex = read_trimmed(base.join("duplex")).and_then(|value| {
            let lower = value.to_ascii_lowercase();
            (lower == "full" || lower == "half").then_some(lower)
        });
        let mtu = read_trimmed(base.join("mtu")).and_then(|value| value.parse::<u32>().ok());
        let operstate = read_trimmed(base.join("operstate"));
        let (speed, duplex) = if speed.is_none() || duplex.is_none() {
            let (ethtool_speed, ethtool_duplex) = ethtool_link(interface);
            (speed.or(ethtool_speed), duplex.or(ethtool_duplex))
        } else {
            (speed, duplex)
        };
        AdapterInfo {
            interface: interface.to_string(),
            speed_mbps: speed,
            duplex,
            mtu,
            operstate,
        }
    }

    fn ethtool_link(interface: &str) -> (Option<u32>, Option<String>) {
        let Ok(output) = Command::new("ethtool").arg(interface).output() else {
            return (None, None);
        };
        if !output.status.success() {
            return (None, None);
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut speed = None;
        let mut duplex = None;
        for line in text.lines() {
            let line = line.trim();
            if let Some(value) = line.strip_prefix("Speed:") {
                let value = value.trim();
                let digits: String = value.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(mbps) = digits.parse::<u32>() {
                    speed = Some(mbps);
                }
            } else if let Some(value) = line.strip_prefix("Duplex:") {
                let lower = value.trim().to_ascii_lowercase();
                if lower == "full" || lower == "half" {
                    duplex = Some(lower);
                }
            }
        }
        (speed, duplex)
    }

    /// The interface carrying traffic to `target`, via a connected UDP socket and `getifaddrs`.
    pub fn route_interface_for(target: IpAddr) -> Option<String> {
        let local = local_ip_for(target)?;
        interface_for_ip(local)
    }

    #[allow(unsafe_code)]
    fn local_ip_for(target: IpAddr) -> Option<IpAddr> {
        use std::mem::{size_of, zeroed};
        let (family, sockaddr) = match target {
            IpAddr::V4(ip) => {
                let mut addr: libc::sockaddr_in = unsafe { zeroed() };
                addr.sin_family = libc::AF_INET as libc::sa_family_t;
                addr.sin_port = 1u16.to_be();
                addr.sin_addr = libc::in_addr {
                    s_addr: u32::from_ne_bytes(ip.octets()),
                };
                (libc::AF_INET, Addr::V4(addr))
            }
            IpAddr::V6(ip) => {
                let mut addr: libc::sockaddr_in6 = unsafe { zeroed() };
                addr.sin6_family = libc::AF_INET6 as libc::sa_family_t;
                addr.sin6_port = 1u16.to_be();
                addr.sin6_addr = libc::in6_addr {
                    s6_addr: ip.octets(),
                };
                (libc::AF_INET6, Addr::V6(addr))
            }
        };
        unsafe {
            let fd = libc::socket(family, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
            if fd < 0 {
                return None;
            }
            let (ptr, len) = match &sockaddr {
                Addr::V4(a) => (
                    a as *const _ as *const libc::sockaddr,
                    size_of::<libc::sockaddr_in>(),
                ),
                Addr::V6(a) => (
                    a as *const _ as *const libc::sockaddr,
                    size_of::<libc::sockaddr_in6>(),
                ),
            };
            let connected = libc::connect(fd, ptr, len as libc::socklen_t);
            if connected != 0 {
                libc::close(fd);
                return None;
            }
            let mut storage: libc::sockaddr_storage = zeroed();
            let mut storage_len = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
            let ok = libc::getsockname(
                fd,
                &mut storage as *mut _ as *mut libc::sockaddr,
                &mut storage_len,
            );
            libc::close(fd);
            if ok != 0 {
                return None;
            }
            match i32::from(storage.ss_family) {
                libc::AF_INET => {
                    let addr = &*(&storage as *const _ as *const libc::sockaddr_in);
                    Some(IpAddr::V4(Ipv4Addr::from(
                        addr.sin_addr.s_addr.to_ne_bytes(),
                    )))
                }
                libc::AF_INET6 => {
                    let addr = &*(&storage as *const _ as *const libc::sockaddr_in6);
                    Some(IpAddr::V6(Ipv6Addr::from(addr.sin6_addr.s6_addr)))
                }
                _ => None,
            }
        }
    }

    enum Addr {
        V4(libc::sockaddr_in),
        V6(libc::sockaddr_in6),
    }

    #[allow(unsafe_code)]
    fn interface_for_ip(local: IpAddr) -> Option<String> {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if unsafe { libc::getifaddrs(&mut head) } != 0 {
            return None;
        }
        let mut found = None;
        let mut current = head;
        while !current.is_null() {
            unsafe {
                let ifa = &*current;
                if !ifa.ifa_addr.is_null() {
                    let family = i32::from((*ifa.ifa_addr).sa_family);
                    let address = match family {
                        libc::AF_INET => {
                            let addr = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                            Some(IpAddr::V4(Ipv4Addr::from(
                                addr.sin_addr.s_addr.to_ne_bytes(),
                            )))
                        }
                        libc::AF_INET6 => {
                            let addr = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                            Some(IpAddr::V6(Ipv6Addr::from(addr.sin6_addr.s6_addr)))
                        }
                        _ => None,
                    };
                    if address.map(|a| a.to_canonical()) == Some(local.to_canonical())
                        && !ifa.ifa_name.is_null()
                    {
                        found = Some(CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned());
                        break;
                    }
                }
                current = ifa.ifa_next;
            }
        }
        unsafe { libc::freeifaddrs(head) };
        found
    }

    pub fn default_interface() -> Option<String> {
        if let Ok(text) = fs::read_to_string("/proc/net/route")
            && let Some(interface) = parse_default_route(&text)
        {
            return Some(interface);
        }
        let mut names: Vec<String> = fs::read_dir("/sys/class/net")
            .ok()?
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name().to_string_lossy().into_owned();
                (name != "lo").then_some(name)
            })
            .collect();
        names.sort();
        names.into_iter().next()
    }

    pub fn parse_default_route(text: &str) -> Option<String> {
        let mut best: Option<(u32, String)> = None;
        for line in text.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 8 || fields[1] != "00000000" {
                continue;
            }
            let flags = u32::from_str_radix(fields[3], 16).unwrap_or(0);
            if flags & 0x1 == 0 {
                continue;
            }
            let metric = fields[6].parse::<u32>().unwrap_or(u32::MAX);
            if best.as_ref().is_none_or(|(m, _)| metric < *m) {
                best = Some((metric, fields[0].to_string()));
            }
        }
        best.map(|(_, interface)| interface)
    }

    #[allow(unsafe_code)]
    pub fn path_mtu_of_stream(stream: &TcpStream) -> Option<u32> {
        use std::os::fd::AsRawFd;
        let (level, option) = match stream.local_addr().ok()?.ip() {
            IpAddr::V4(_) => (libc::IPPROTO_IP, libc::IP_MTU),
            IpAddr::V6(_) => (libc::IPPROTO_IPV6, libc::IPV6_MTU),
        };
        let mut value: libc::c_int = 0;
        let mut length = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        let ok = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                level,
                option,
                &mut value as *mut _ as *mut libc::c_void,
                &mut length,
            )
        };
        (ok == 0 && value > 0).then_some(value as u32)
    }

    pub fn read_cpu() -> Option<CpuSnapshot> {
        let text = fs::read_to_string("/proc/stat").ok()?;
        parse_proc_stat(&text)
    }

    pub fn parse_proc_stat(text: &str) -> Option<CpuSnapshot> {
        let mut total_cpu = None;
        let mut cores = Vec::new();
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            let Some(label) = fields.next() else { continue };
            if !label.starts_with("cpu") {
                if !label.is_empty() {
                    break;
                }
                continue;
            }
            let numbers: Vec<u64> = fields.filter_map(|f| f.parse().ok()).collect();
            if numbers.len() < 4 {
                continue;
            }
            let total: u64 = numbers.iter().take(8).sum();
            let idle: u64 = numbers[3] + numbers.get(4).copied().unwrap_or(0);
            let core = CoreSnapshot { total, idle };
            if label == "cpu" {
                total_cpu = Some(core);
            } else if label[3..].chars().all(|c| c.is_ascii_digit()) {
                cores.push(core);
            }
        }
        let total_cpu = total_cpu?;
        Some(CpuSnapshot {
            total: total_cpu.total,
            idle: total_cpu.idle,
            cores,
        })
    }

    pub fn read_net_counters(interface: &str) -> Option<NetCounters> {
        let text = fs::read_to_string("/proc/net/dev").ok()?;
        parse_net_dev_counters(&text, interface)
    }

    pub fn parse_net_dev_counters(text: &str, interface: &str) -> Option<NetCounters> {
        for line in text.lines() {
            let Some((name, data)) = line.rsplit_once(':') else {
                continue;
            };
            if name.trim() != interface {
                continue;
            }
            let fields: Vec<u64> = data
                .split_whitespace()
                .filter_map(|f| f.parse().ok())
                .collect();
            if fields.len() < 12 {
                return None;
            }
            return Some(NetCounters {
                interface: interface.to_string(),
                rx_bytes: fields[0],
                rx_packets: fields[1],
                rx_errors: fields[2],
                rx_dropped: fields[3],
                tx_bytes: fields[8],
                tx_packets: fields[9],
                tx_errors: fields[10],
                tx_dropped: fields[11],
            });
        }
        None
    }

    pub fn read_tcp_counters() -> Option<TcpCounters> {
        let text = fs::read_to_string("/proc/net/snmp").ok()?;
        parse_proc_net_snmp(&text)
    }

    pub fn parse_proc_net_snmp(text: &str) -> Option<TcpCounters> {
        let mut names: Vec<String> = Vec::new();
        let mut values: Vec<i64> = Vec::new();
        for line in text.lines() {
            let Some(rest) = line.strip_prefix("Tcp:") else {
                continue;
            };
            let fields: Vec<&str> = rest.split_whitespace().collect();
            if fields.is_empty() {
                continue;
            }
            if fields[0].parse::<i64>().is_ok() {
                values = fields.iter().filter_map(|f| f.parse().ok()).collect();
            } else {
                names = fields.iter().map(|s| (*s).to_string()).collect();
            }
        }
        let field = |name: &str| -> Option<u64> {
            let index = names.iter().position(|n| n == name)?;
            let value = *values.get(index)?;
            (value >= 0).then_some(value as u64)
        };
        Some(TcpCounters {
            out_segments: field("OutSegs")?,
            in_segments: field("InSegs")?,
            retransmitted_segments: field("RetransSegs")?,
        })
    }

    pub fn read_wifi(interface: &str) -> Option<WifiInfo> {
        let wireless_dir = Path::new("/sys/class/net").join(interface).join("wireless");
        let text = fs::read_to_string("/proc/net/wireless").ok();
        if let Some(info) = text
            .as_deref()
            .and_then(|text| parse_wireless(text, interface))
        {
            return Some(info);
        }
        // A wired interface (or a missing wireless table) is not an unavailable reading; it is
        // simply not Wi-Fi. An interface with a wireless sysfs directory but no readable signal
        // is reported as wireless with missing values, which the report lists as unavailable.
        let interface_exists = Path::new("/sys/class/net").join(interface).exists();
        if wireless_dir.exists() {
            Some(WifiInfo {
                wireless: true,
                signal_dbm: None,
                quality_percent: None,
                noise_dbm: None,
            })
        } else if text.is_some() || interface_exists {
            Some(WifiInfo {
                wireless: false,
                signal_dbm: None,
                quality_percent: None,
                noise_dbm: None,
            })
        } else {
            None
        }
    }

    pub fn parse_wireless(text: &str, interface: &str) -> Option<WifiInfo> {
        for line in text.lines() {
            let Some((name, rest)) = line.split_once(':') else {
                continue;
            };
            if name.trim() != interface {
                continue;
            }
            let fields: Vec<&str> = rest.split_whitespace().collect();
            if fields.len() < 4 {
                return Some(WifiInfo {
                    wireless: true,
                    signal_dbm: None,
                    quality_percent: None,
                    noise_dbm: None,
                });
            }
            let parse = |s: &str| s.trim_end_matches('.').parse::<f64>().ok();
            let quality = parse(fields[1]);
            let signal = parse(fields[2]);
            let noise = parse(fields[3]).filter(|n| *n != 0.0);
            return Some(WifiInfo {
                wireless: true,
                signal_dbm: signal,
                quality_percent: quality.map(|q| q.clamp(0.0, 100.0)),
                noise_dbm: noise,
            });
        }
        None
    }

    pub fn read_offloads(interface: &str) -> Option<Offloads> {
        let output = Command::new("ethtool")
            .args(["-k", interface])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let features = parse_ethtool_offloads(&text);
        (!features.is_empty()).then(|| Offloads {
            interface: interface.to_string(),
            features,
        })
    }

    pub fn parse_ethtool_offloads(text: &str) -> Vec<OffloadFeature> {
        let mut out = Vec::new();
        for line in text.lines() {
            let Some((name, rest)) = line.split_once(':') else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() || name.contains(' ') {
                continue;
            }
            let tokens: Vec<&str> = rest.split_whitespace().collect();
            let enabled = match tokens.first().copied() {
                Some("on") => true,
                Some("off") => false,
                _ => continue,
            };
            if !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                continue;
            }
            let fixed = tokens.contains(&"[fixed]");
            out.push(OffloadFeature {
                name: name.to_string(),
                enabled,
                fixed,
            });
        }
        out
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_self_cpu(stat: &str) -> Option<u64> {
    let close = stat.rfind(')')?;
    let fields: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    Some(utime.saturating_add(stime))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_cpu_and_process_percentages() {
        let before = CpuSnapshot {
            total: 1000,
            idle: 800,
            cores: vec![
                CoreSnapshot {
                    total: 500,
                    idle: 400,
                },
                CoreSnapshot {
                    total: 500,
                    idle: 400,
                },
            ],
        };
        let after = CpuSnapshot {
            total: 1100,
            idle: 820,
            cores: vec![
                CoreSnapshot {
                    total: 560,
                    idle: 400,
                },
                CoreSnapshot {
                    total: 540,
                    idle: 420,
                },
            ],
        };
        let (overall, busiest) = cpu_usage(&before, &after);
        assert!((overall.unwrap() - 80.0).abs() < 1e-9);
        assert!((busiest.unwrap() - 100.0).abs() < 1e-9);
        assert_eq!(process_cpu_percent(100, 150, 100, 2.0), Some(25.0));
        assert_eq!(process_cpu_percent(100, 90, 100, 2.0), None);
        assert_eq!(
            parse_proc_self_cpu("1 (x) S 1 2 3 4 5 6 7 8 9 10 25 10 0"),
            Some(35)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn parses_linux_diagnostic_sources() {
        use super::linux::*;
        let stat = "cpu  100 20 30 400 10 5 5 0 0 0\ncpu0 50 10 15 200 5 2 3 0 0 0\ncpu1 50 10 15 200 5 3 2 0 0 0\nintr 1\n";
        let cpu = parse_proc_stat(stat).unwrap();
        assert_eq!(cpu.total, 570);
        assert_eq!(cpu.idle, 410);
        assert_eq!(cpu.cores.len(), 2);
        assert_eq!(cpu.cores[0].total, 285);

        let route = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\neth0\t00000000\t0100A8C0\t0003\t0\t0\t100\t00000000\nwlan0\t00000000\t0100A8C0\t0003\t0\t0\t600\t00000000\n";
        assert_eq!(parse_default_route(route).as_deref(), Some("eth0"));

        let net = "Inter-| Receive | Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes packets errs drop\n  eth0: 1000 10 1 2 0 0 0 0 2000 20 3 4 0 0 0 0\n";
        let counters = parse_net_dev_counters(net, "eth0").unwrap();
        assert_eq!(counters.rx_bytes, 1000);
        assert_eq!(counters.rx_dropped, 2);
        assert_eq!(counters.tx_bytes, 2000);
        assert_eq!(counters.tx_errors, 3);
        assert_eq!(counters.tx_dropped, 4);

        let snmp = "Tcp: RtoAlgorithm RtoMin RtoMax MaxConn ActiveOpens PassiveOpens AttemptFails EstabResets CurrEstab InSegs OutSegs RetransSegs InErrs OutRsts InCsumErrors\nTcp: 1 200 120000 -1 10 20 0 0 5 1000 2000 7 1 0 0\n";
        let tcp = parse_proc_net_snmp(snmp).unwrap();
        assert_eq!(tcp.in_segments, 1000);
        assert_eq!(tcp.out_segments, 2000);
        assert_eq!(tcp.retransmitted_segments, 7);

        let wireless = "Inter-| sta-|   Quality        |   Discarded packets               | Missed | WE\n face | tus | link level noise |  nwid  crypt   frag  retry   misc | beacon | 22\n wlan0: 0000   70.  -50.   0. 0 0 0 0 0 0\n";
        let wifi = parse_wireless(wireless, "wlan0").unwrap();
        assert!(wifi.wireless);
        assert_eq!(wifi.signal_dbm, Some(-50.0));
        assert_eq!(wifi.quality_percent, Some(70.0));
        assert_eq!(wifi.noise_dbm, None);

        let ethtool = "Features for eth0:\nrx-checksumming: on\n tx-checksumming: on\ntcp-segmentation-offload: off [fixed]\ngeneric-receive-offload: on\n";
        let features = parse_ethtool_offloads(ethtool);
        let gso = features
            .iter()
            .find(|f| f.name == "tcp-segmentation-offload")
            .unwrap();
        assert!(!gso.enabled && gso.fixed);
        assert_eq!(features.len(), 4);
    }
}
