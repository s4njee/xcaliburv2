//! `--metrics=[ADDRESS:]PORT` (FEAT-F20): while the copy runs, `http://ADDRESS:PORT/metrics` says
//! how far it is, in the text format that Prometheus reads.
//!
//! Only this computer can ask unless an address is given. The page has counts, and no name of a
//! file, folder or host. It is all that is served, to one connection at a time, each with a time
//! limit.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// `9100`, `0.0.0.0:9100` or `[::1]:9100`. A host name is not looked up.
pub(crate) fn parse(value: &str) -> Result<SocketAddr, String> {
    if let Ok(port) = value.parse::<u16>() {
        return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }
    value.parse().map_err(|_| format!("--metrics needs a port, or an address and a port such as 127.0.0.1:9100: {value}"))
}

/// Listen on `address`, and answer until the program ends.
pub(crate) fn serve(address: SocketAddr) -> io::Result<SocketAddr> {
    let listener = TcpListener::bind(address)?;
    let bound = listener.local_addr()?;
    let answer = crate::context::wrap(move || {
        for connection in listener.incoming() {
            match connection {
                Ok(connection) => {
                    let _ = respond(connection);
                }
                // Out of file descriptors, say: not again at once.
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    });
    std::thread::Builder::new().name("metrics".into()).spawn(answer)?;
    Ok(bound)
}

fn respond(mut connection: TcpStream) -> io::Result<()> {
    let until = Instant::now() + Duration::from_secs(2);
    connection.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut request = Vec::new();
    let mut part = [0; 1024];
    while !request.windows(4).any(|end| end == b"\r\n\r\n") {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || request.len() > 16 << 10 {
            return Ok(());
        }
        connection.set_read_timeout(Some(left))?;
        let count = connection.read(&mut part)?;
        if count == 0 {
            return Ok(());
        }
        request.extend_from_slice(&part[..count]);
    }
    let line = request.split(|&byte| byte == b'\r').next().unwrap_or_default();
    let mut words = line.split(|&byte| byte == b' ');
    let (method, path) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    let path = path.split(|&byte| byte == b'?').next().unwrap_or_default();
    let (status, body) = match (method, path) {
        (b"GET" | b"HEAD", b"/metrics") => ("200 OK", page()),
        (b"GET" | b"HEAD", _) => ("404 Not Found", "The page is /metrics.\n".into()),
        _ => ("405 Method Not Allowed", String::new()),
    };
    let mut answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; version=0.0.4; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    if method == b"GET" {
        answer.push_str(&body);
    }
    connection.write_all(answer.as_bytes())
}

fn page() -> String {
    let mut out = String::new();
    for (name, kind, help, value) in crate::progress::metrics() {
        out.push_str(&format!("# HELP xs_{name} {help}\n# TYPE xs_{name} {kind}\nxs_{name} {value}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_alone_is_for_this_computer_only() {
        assert_eq!(parse("9100").unwrap(), "127.0.0.1:9100".parse().unwrap());
        assert_eq!(parse("0.0.0.0:9100").unwrap(), "0.0.0.0:9100".parse().unwrap());
        assert_eq!(parse("[::1]:80").unwrap(), "[::1]:80".parse().unwrap());
        for wrong in ["", "x", "70000", "example.org:80", "127.0.0.1"] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_page_is_served_and_nothing_else_is() {
        let address = serve(parse("0").unwrap()).unwrap();
        let ask = |request: &str| {
            let mut connection = TcpStream::connect(address).unwrap();
            connection.write_all(request.as_bytes()).unwrap();
            let mut answer = String::new();
            // One that is refused unread may end with a reset.
            let _ = connection.read_to_string(&mut answer);
            answer
        };
        let page = ask("GET /metrics HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
        assert!(page.contains("# TYPE xs_copied_bytes gauge\nxs_copied_bytes "), "{page}");
        assert!(!ask("HEAD /metrics HTTP/1.1\r\n\r\n").contains("xs_"));
        assert!(ask("GET /etc/passwd HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 404"));
        assert!(ask("POST /metrics HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 405"));
        assert_eq!(ask(&"x".repeat(20 << 10)), "");
    }
}
