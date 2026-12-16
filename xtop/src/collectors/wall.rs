//! What the machine draws at the wall, from powermon, which polls the smart plug this machine is
//! plugged into. Only powermon's own API is read; the plug is never asked.

use std::{
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::Deserialize;

use crate::model::Wall;

/// powermon's own default, for a config file without `listen`.
const LISTEN: &str = "127.0.0.1:8115";
const EVERY: Duration = Duration::from_secs(2);
const PATIENCE: Duration = Duration::from_secs(2);
/// The plug is asked every few seconds. An older reading says nothing about now.
const FRESH: Duration = Duration::from_secs(30);

/// Reads powermon in a thread of its own, so that waiting for it holds up no sample.
#[derive(Default)]
pub struct WallMeter(Arc<Mutex<Option<Wall>>>);

impl WallMeter {
    /// Does nothing on a machine where powermon is not set up.
    pub fn start() -> Self {
        let meter = Self::default();
        if let Some(address) = config_file().and_then(|path| address(&path)) {
            let latest = Arc::downgrade(&meter.0);
            let _ = thread::Builder::new().name("wall".into()).spawn(move || {
                // Until the meter is dropped.
                while latest.strong_count() > 0 {
                    let reading = read(address);
                    let Some(latest) = latest.upgrade() else {
                        return;
                    };
                    *latest.lock().unwrap_or_else(PoisonError::into_inner) = reading;
                    drop(latest);
                    thread::sleep(EVERY);
                }
            });
        }
        meter
    }

    pub fn latest(&self) -> Option<Wall> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn config_file() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(path) = set("POWERMON_CONFIG") {
        return Some(path.into());
    }
    let folder = set("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(set("HOME")?).join(".config")))?;
    Some(folder.join("powermon/config.yaml"))
}

/// Where powermon answers, by its config file.
fn address(config: &Path) -> Option<SocketAddr> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Config {
        listen: Option<String>,
    }
    let config = std::fs::read_to_string(config).ok()?;
    let config: Option<Config> = serde_yaml_ng::from_str(&config).ok()?;
    let listen = config.unwrap_or_default().listen;
    let listen = listen.as_deref().unwrap_or(LISTEN);
    let (host, port) = listen.rsplit_once(':')?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let ip = match host {
        "" | "localhost" => IpAddr::V4(Ipv4Addr::LOCALHOST),
        host => match host.parse().ok()? {
            IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            ip => ip,
        },
    };
    Some(SocketAddr::new(ip, port.parse().ok()?))
}

fn read(address: SocketAddr) -> Option<Wall> {
    let answer = get(address).ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    parse(&answer, now)
}

/// HTTP/1.0, so that the answer comes in one piece and ends with the connection.
fn get(address: SocketAddr) -> io::Result<String> {
    let mut stream = TcpStream::connect_timeout(&address, PATIENCE)?;
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    // In one piece: a server may answer and close once it has read the first line.
    let request =
        format!("GET /api/live HTTP/1.0\r\nHost: {address}\r\nAccept: application/json\r\n\r\n");
    stream.write_all(request.as_bytes())?;
    let mut answer = String::new();
    stream.take(64 << 10).read_to_string(&mut answer)?;
    Ok(answer)
}

fn parse(answer: &str, now: Duration) -> Option<Wall> {
    #[derive(Deserialize)]
    struct Live {
        latest: Option<Latest>,
    }
    #[derive(Deserialize)]
    struct Latest {
        /// Unix time in milliseconds.
        ts: u64,
        w: f64,
        today_wh: Option<f64>,
        month_wh: Option<f64>,
    }
    let (head, body) = answer.split_once("\r\n\r\n")?;
    if head.split_whitespace().nth(1) != Some("200") {
        return None;
    }
    let latest = serde_json::from_str::<Live>(body).ok()?.latest?;
    let age = now.saturating_sub(Duration::from_millis(latest.ts));
    (age < FRESH && latest.w >= 0.0).then_some(Wall {
        watts: latest.w,
        today_wh: latest.today_wh,
        month_wh: latest.month_wh,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = r#"{"status":{"state":"online"},"latest":{"ts":1000000,"w":505.4,"today_wh":4061.6,"month_wh":92779.4}}"#;

    #[test]
    fn only_a_fresh_reading_counts() {
        let answer = format!("HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{BODY}");
        let wall = parse(&answer, Duration::from_secs(1004)).unwrap();
        assert_eq!((wall.watts, wall.today_wh), (505.4, Some(4061.6)));
        assert_eq!(parse(&answer, Duration::from_secs(1031)), None);
        for answer in [
            "",
            "HTTP/1.0 200 OK\r\n\r\n{}",
            "HTTP/1.0 200 OK\r\n\r\n{\"latest\":null}",
            "HTTP/1.0 200 OK\r\n\r\n<html>",
            "HTTP/1.0 404 Not Found\r\n\r\n{\"latest\":{\"ts\":1000000,\"w\":1}}",
        ] {
            assert_eq!(parse(answer, Duration::from_secs(1000)), None, "{answer}");
        }
    }

    #[test]
    fn powermon_is_found_by_its_config_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.yaml");
        assert_eq!(address(&path), None);
        for (config, expected) in [
            ("", Some("127.0.0.1:8115")),
            ("poll_interval: 2s", Some("127.0.0.1:8115")),
            ("listen: 127.0.0.1:9000", Some("127.0.0.1:9000")),
            ("listen: :9000", Some("127.0.0.1:9000")),
            ("listen: 0.0.0.0:9000", Some("127.0.0.1:9000")),
            ("listen: '[::]:9000'", Some("[::1]:9000")),
            ("listen: 192.0.2.1:9000", Some("192.0.2.1:9000")),
            ("listen: nonsense", None),
        ] {
            std::fs::write(&path, config).unwrap();
            let expected = expected.map(|address| address.parse().unwrap());
            assert_eq!(address(&path), expected, "{config}");
        }
    }

    #[test]
    fn it_is_asked_over_http() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 512];
            let size = stream.read(&mut request).unwrap();
            stream.write_all(b"HTTP/1.0 200 OK\r\n\r\nbody").unwrap();
            String::from_utf8_lossy(&request[..size]).into_owned()
        });
        assert!(get(address).unwrap().ends_with("\r\n\r\nbody"));
        let request = server.join().unwrap();
        assert!(request.starts_with("GET /api/live HTTP/1.0\r\n"));
        // Nobody there any more.
        assert_eq!(read(address), None);
    }
}
