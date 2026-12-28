//! macOS traffic sampling through the system's ordinary-user tools.
//!
//! macOS has no procfs and no `sock_diag`; the built-in `netstat -anv -p tcp` reports each
//! TCP socket's `rxbytes` and `txbytes` together with its owning process. `ps` supplies a
//! stable start time per PID (hashed from `lstart`), and `lsof -F pcnT` supplies complete IPv6
//! endpoints where `netstat`'s compact display abbreviates them. Everything runs as the
//! ordinary user; sockets whose owner the tools cannot see are counted as unreadable and their
//! bytes remain in the remainder row, like Linux processes of other users.

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use crate::InterfaceSample;
use crate::traffic::{
    Peer, ProcessRates, ProcessTraffic, TrafficRates, TrafficReport, delta, finish_report,
};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct SocketKey {
    pid: u32,
    start_time: u64,
    proto: String,
    local: String,
    foreign: String,
}

#[derive(Clone, Debug)]
struct SocketRow {
    pid: u32,
    start_time: u64,
    process: String,
    proto: String,
    local_key: String,
    foreign_key: String,
    peer: Option<IpAddr>,
    rx: u64,
    tx: u64,
}

pub struct TrafficSample {
    at: Instant,
    interfaces: InterfaceSample,
    sockets: BTreeMap<SocketKey, SocketRow>,
    unreadable_processes: usize,
}

impl TrafficSample {
    /// Read one snapshot of TCP sockets and interface counters using macOS system tools.
    pub fn read(proc_root: &Path) -> io::Result<Self> {
        let interfaces = InterfaceSample::read(proc_root)?;
        let netstat = command_output("netstat", &["-anv", "-p", "tcp"])
            .map_err(|error| io::Error::other(format!("netstat: {error}")))?;
        let ps = command_output("ps", &["-axo", "pid=,lstart=,comm="]).unwrap_or_default();
        let lsof = command_output("lsof", &["-nP", "-F", "pcnT", "-iTCP"]).unwrap_or_default();
        let processes = parse_ps(&ps);
        let endpoints = parse_lsof(&lsof);
        let (rows, unreadable_processes) = parse_netstat_tcp(&netstat, &processes, &endpoints);
        let at = Instant::now();
        let sockets = rows
            .into_iter()
            .map(|row| {
                let key = SocketKey {
                    pid: row.pid,
                    start_time: row.start_time,
                    proto: row.proto.clone(),
                    local: row.local_key.clone(),
                    foreign: row.foreign_key.clone(),
                };
                (key, row)
            })
            .collect();
        Ok(Self {
            at,
            interfaces,
            sockets,
            unreadable_processes,
        })
    }

    pub fn rates_since(&self, previous: &Self) -> TrafficReport {
        let elapsed = self.at.saturating_duration_since(previous.at).as_secs_f64();
        let mut processes: BTreeMap<(u32, u64), ProcessRates> = BTreeMap::new();
        let mut names: BTreeMap<(u32, u64), String> = BTreeMap::new();
        for (key, row) in &self.sockets {
            let id = (key.pid, key.start_time);
            names.entry(id).or_insert_with(|| row.process.clone());
            let old = previous.sockets.get(key);
            let rates = TrafficRates {
                download_bytes_per_second: delta(Some(row.rx), old.map(|o| o.rx), elapsed),
                upload_bytes_per_second: delta(Some(row.tx), old.map(|o| o.tx), elapsed),
            };
            let process = processes.entry(id).or_default();
            process.connections += 1;
            if let Some(peer) = row.peer {
                process.peers.insert(peer.to_canonical());
            }
            process.add(rates);
        }
        let processes: Vec<_> = processes
            .into_iter()
            .map(|(id, process)| ProcessTraffic {
                pid: id.0,
                start_time: id.1,
                process: names.remove(&id).unwrap_or_else(|| format!("pid {}", id.0)),
                rates: process.rates,
                partial: process.partial,
                connections: process.connections,
                peers: process
                    .peers
                    .into_iter()
                    .map(|address| Peer {
                        address,
                        name: None,
                    })
                    .collect(),
            })
            .collect();
        let interface_total = self.interfaces.totals_since(&previous.interfaces);
        finish_report(processes, interface_total, self.unreadable_processes)
    }
}

fn command_output(program: &str, args: &[&str]) -> io::Result<String> {
    let candidates: &[&str] = match program {
        "netstat" => &["/usr/sbin/netstat", "/usr/bin/netstat", "netstat"],
        "lsof" => &["/usr/sbin/lsof", "/usr/bin/lsof", "lsof"],
        "ps" => &["/bin/ps", "/usr/bin/ps", "ps"],
        _ => &[],
    };
    let mut last_error = None;
    for candidate in candidates {
        if candidate.starts_with('/') && !Path::new(candidate).exists() {
            continue;
        }
        match Command::new(candidate).args(args).output() {
            Ok(output) => {
                if output.status.success() || !output.stdout.is_empty() {
                    return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
                }
                last_error = Some(io::Error::other(format!(
                    "{candidate} exited with {}",
                    output.status
                )));
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, program)))
}

/// Parse `netstat -ibn` interface rows: one `<Link#>` row per interface, counters from the
/// right so the optional MAC address column does not shift the fields.
pub(crate) fn parse_netstat_ib(text: &str) -> BTreeMap<String, (u64, u64)> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 || !fields[2].starts_with("<Link") {
            continue;
        }
        let name = fields[0].trim_end_matches('*');
        if name.is_empty() || out.contains_key(name) {
            continue;
        }
        let n = fields.len();
        let rx = fields[n - 5].parse::<u64>();
        let tx = fields[n - 2].parse::<u64>();
        if let (Ok(rx), Ok(tx)) = (rx, tx) {
            out.insert(name.to_string(), (rx, tx));
        }
    }
    out
}

pub(crate) fn read_interface_counters() -> io::Result<BTreeMap<String, (u64, u64)>> {
    let text = command_output("netstat", &["-ibn"])
        .map_err(|error| io::Error::other(format!("netstat: {error}")))?;
    let counters = parse_netstat_ib(&text);
    if counters.is_empty() && text.trim().is_empty() {
        return Err(io::Error::other("netstat returned no interface rows"));
    }
    Ok(counters)
}

/// PID -> (stable hash of process start time, lstart text) from `ps -axo pid=,lstart=,comm=`.
fn parse_ps(text: &str) -> BTreeMap<u32, (u64, String)> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(pid) = fields.next().and_then(|v| v.parse::<u32>().ok()) else {
            continue;
        };
        let mut parts = Vec::new();
        for _ in 0..5 {
            let Some(token) = fields.next() else {
                break;
            };
            parts.push(token);
        }
        if parts.len() != 5 {
            continue;
        }
        let lstart = parts.join(" ");
        let hash = fnv1a(lstart.as_bytes()) | 1;
        out.insert(pid, (hash, lstart));
    }
    out
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// lsof endpoint: `192.0.2.1:443` or `[2001:db8::1]:443`.
fn parse_lsof_endpoint(text: &str) -> Option<SocketAddr> {
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (host, tail) = rest.split_once("]:")?;
        (host, tail)
    } else {
        text.rsplit_once(':')?
    };
    let port: u16 = port.parse().ok()?;
    let ip: IpAddr = host.parse().ok()?;
    Some(SocketAddr::new(ip.to_canonical(), port))
}

/// Full endpoints from `lsof -nP -F pcnT -iTCP`, keyed by `(pid, local port, remote port)`.
type EndpointMap = BTreeMap<(u32, u16, u16), (Option<SocketAddr>, Option<SocketAddr>)>;

fn parse_lsof(text: &str) -> EndpointMap {
    let mut map = EndpointMap::new();
    let mut pid: Option<u32> = None;
    let mut name: Option<String> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            pid = rest.trim().parse().ok();
            name = None;
        } else if let Some(rest) = line.strip_prefix('n') {
            name = Some(rest.to_string());
        } else if line.starts_with("TST=") {
            let Some(pid) = pid else { continue };
            let Some(name) = name.take() else { continue };
            let Some((local, peer)) = name.split_once("->") else {
                continue;
            };
            let Some(local) = parse_lsof_endpoint(local) else {
                continue;
            };
            let Some(peer) = parse_lsof_endpoint(peer) else {
                continue;
            };
            map.entry((pid, local.port(), peer.port()))
                .or_insert((Some(local), Some(peer)));
        }
    }
    map
}

fn parse_netstat_tcp(
    text: &str,
    processes: &BTreeMap<u32, (u64, String)>,
    endpoints: &EndpointMap,
) -> (Vec<SocketRow>, usize) {
    let mut rows = Vec::new();
    let mut unreadable = 0usize;
    for line in text.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 19 || !matches!(tokens[0], "tcp4" | "tcp6") {
            continue;
        }
        let state = tokens[5];
        if matches!(state, "LISTEN" | "TIME_WAIT" | "CLOSED") {
            continue;
        }
        let local_raw = tokens[3];
        let foreign_raw = tokens[4];
        if foreign_raw == "*.*" || foreign_raw == "*" {
            continue;
        }
        let (Ok(rx), Ok(tx)) = (tokens[6].parse::<u64>(), tokens[7].parse::<u64>()) else {
            continue;
        };
        // The fixed tail after the process column is: state options gencnt flags flags1
        // usecnt rtncnt fltrs (8 tokens). The process name itself may contain spaces.
        let tail = 8usize;
        if tokens.len() <= 10 + tail {
            unreadable += 1;
            continue;
        }
        let process_text = tokens[10..tokens.len() - tail].join(" ");
        let Some((name, pid_text)) = process_text.rsplit_once(':') else {
            unreadable += 1;
            continue;
        };
        let Ok(pid) = pid_text.parse::<u32>() else {
            unreadable += 1;
            continue;
        };
        if pid == 0 || name.trim().is_empty() || name.trim() == "-" {
            unreadable += 1;
            continue;
        }
        let (start_time, process_name) = match processes.get(&pid) {
            Some((start, _)) => (*start, name.trim().to_string()),
            None if processes.is_empty() => (0, name.trim().to_string()),
            // The process exited between the netstat and ps snapshots: leave it out.
            None => continue,
        };
        let local_port = netstat_endpoint_port(local_raw);
        let foreign_port = netstat_endpoint_port(foreign_raw);
        let (local_addr, peer_addr) = match (local_port, foreign_port) {
            (Some(lp), Some(fp)) => match endpoints.get(&(pid, lp, fp)) {
                Some((local, peer)) => (*local, *peer),
                None => (
                    parse_netstat_endpoint(local_raw, tokens[0] == "tcp6"),
                    parse_netstat_endpoint(foreign_raw, tokens[0] == "tcp6"),
                ),
            },
            _ => (None, None),
        };
        let local_key = local_addr.map_or_else(
            || local_raw.to_string(),
            |addr| addr.ip().to_canonical().to_string() + ":" + &addr.port().to_string(),
        );
        let foreign_key = peer_addr.map_or_else(
            || foreign_raw.to_string(),
            |addr| addr.ip().to_canonical().to_string() + ":" + &addr.port().to_string(),
        );
        let socket_row = SocketRow {
            pid,
            start_time,
            process: process_name,
            proto: tokens[0].to_string(),
            local_key,
            foreign_key,
            peer: peer_addr.map(|addr| addr.ip().to_canonical()),
            rx,
            tx,
        };
        rows.push(socket_row);
    }
    (rows, unreadable)
}

/// The port at the end of a `netstat` endpoint (`192.0.2.1.443` or `fe80::1:.443`).
fn netstat_endpoint_port(text: &str) -> Option<u16> {
    if let Some(rest) = text.strip_prefix('[') {
        let (_host, tail) = rest.split_once("]:")?;
        return tail.parse().ok();
    }
    let (_, port) = text.rsplit_once('.')?;
    port.parse().ok()
}

fn parse_netstat_endpoint(text: &str, v6: bool) -> Option<SocketAddr> {
    if text.starts_with('[') {
        return parse_lsof_endpoint(text);
    }
    let (host, port) = text.rsplit_once('.')?;
    let port: u16 = port.parse().ok()?;
    if v6 {
        let host = host.trim_end_matches(':');
        let ip: Ipv6Addr = host.parse().ok()?;
        Some(SocketAddr::V6(SocketAddrV6::new(ip, port, 0, 0)))
    } else {
        let ip: Ipv4Addr = host.parse().ok()?;
        Some(SocketAddr::V4(SocketAddrV4::new(ip, port)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_interface_rows_and_deduplicates_addresses() {
        let text = "\
Name       Mtu   Network       Address            Ipkts Ierrs     Ibytes    Opkts Oerrs     Obytes  Coll
lo0        16384 <Link#1>                      1000     0     5000     2000     1     9000     0
lo0        16384 127           localhost       1000     -     5000     2000     -     9000     -
en0        1500 <Link#2>     aa:bb:cc:dd:ee:ff    50     2     3000      60     3     4000     4
en0        1500 192.168.1.5   192.168.1.5         50     -     3000      60     -     4000     -
gif0*      1280 <Link#3>                          0     0        0       0     0        0     0
";
        let parsed = parse_netstat_ib(text);
        assert_eq!(parsed["lo0"], (5000, 9000));
        assert_eq!(parsed["en0"], (3000, 4000));
        assert_eq!(parsed["gif0"], (0, 0));
    }

    #[test]
    fn parses_netstat_sockets_with_spaces_truncated_ipv6_and_filters_listen() {
        let netstat = "\
Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)          rxbytes      txbytes  rhiwat  shiwat          process:pid    state  options           gencnt    flags   flags1 usecnt rtncnt fltrs
tcp4       0      0  192.168.1.5.40000      93.184.216.34.443      ESTABLISHED         1000         2000  131072  131072  Google Chrome Helper:4242  00102 00000000 0000000000000001 00000081 04000900      2      0 000000
tcp4       0      0  127.0.0.1.50000        127.0.0.1.50001        ESTABLISHED          500          600  131072  131072           xnet:77  00102 00000000 0000000000000002 00000081 04000900      2      0 000000
tcp4       0      0  127.0.0.1.50001        127.0.0.1.50000        ESTABLISHED          600          500  131072  131072           xnet:77  00102 00000000 0000000000000003 00000081 04000900      2      0 000000
tcp4       0      0  127.0.0.1.54342        *.*                    LISTEN                 0            0  131072  131072           claude:99  00100 00000000 0000000000000004 00000081 04000900      1      0 000000
tcp4       0      0  192.168.1.5.41000      93.184.216.34.443      TIME_WAIT            100          200  131072  131072           xnet:77  02131 00000000 0000000000000005 00000081 04000900      0      0 000000
tcp6       0      0  fe80::1111:2222:.51854 fe80::5555:6666:.22    ESTABLISHED     3000         4000  131072  131072              ssh:28698  00102 00000008 0000000000000006 00000081 04000900      2      0 000000
tcp4       0      0  10.0.0.2.42000          10.0.0.3.443           ESTABLISHED           10           20  131072  131072                 -:0  00102 00000000 0000000000000007 00000081 04000900      1      0 000000
";
        let mut processes = BTreeMap::new();
        processes.insert(4242, (111, "Mon Dec 15 10:00:00 2026".into()));
        processes.insert(77, (222, "Mon Dec 15 10:00:01 2026".into()));
        processes.insert(28698, (333, "Mon Dec 15 10:00:02 2026".into()));
        let lsof = "\
p28698
cssh
f5
n[fe80:b::1111:2222:3333:4444]:51854->[fe80:b::5555:6666:7777:8888]:22
TST=ESTABLISHED
";
        let endpoints = parse_lsof(lsof);
        let (rows, unreadable) = parse_netstat_tcp(netstat, &processes, &endpoints);
        // LISTEN and TIME_WAIT filtered, rows 1,2,3,6 kept; row 7 has no owner.
        assert_eq!(rows.len(), 4);
        assert_eq!(unreadable, 1);
        let chrome = rows.iter().find(|row| row.pid == 4242).unwrap();
        assert_eq!(chrome.process, "Google Chrome Helper");
        assert_eq!(chrome.peer, Some("93.184.216.34".parse().unwrap()));
        assert_eq!((chrome.rx, chrome.tx), (1000, 2000));
        let ssh = rows.iter().find(|row| row.pid == 28698).unwrap();
        assert_eq!(
            ssh.peer,
            Some("fe80:b::5555:6666:7777:8888".parse().unwrap())
        );
        let xnet_rows: Vec<_> = rows.iter().filter(|row| row.pid == 77).collect();
        assert_eq!(xnet_rows.len(), 2);
        assert_eq!(xnet_rows[0].local_key, "127.0.0.1:50000");
        assert_eq!(xnet_rows[0].foreign_key, "127.0.0.1:50001");
    }

    #[test]
    fn parses_process_start_times_and_lsof_endpoints() {
        let ps = "    1 Mon Nov 30 12:15:42 2026 /sbin/launchd\n 4242 Mon Dec 15 10:00:00 2026 /Applications/Google Chrome Helper\n";
        let map = parse_ps(ps);
        assert_eq!(map.len(), 2);
        assert_eq!(map[&4242].1, "Mon Dec 15 10:00:00 2026");
        assert_ne!(map[&1].0, map[&4242].0);
        assert_eq!(
            parse_lsof_endpoint("[fe80::1]:443"),
            Some("[fe80::1]:443".parse::<SocketAddr>().unwrap())
        );
        assert_eq!(
            parse_lsof_endpoint("192.0.2.1:80"),
            Some("192.0.2.1:80".parse::<SocketAddr>().unwrap())
        );
    }
}
