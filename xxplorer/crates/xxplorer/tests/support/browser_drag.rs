//! The loopback upload endpoint for the Windows browser drag test.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const PAGE: &str = include_str!("../fixtures/browser-drag.html");

pub struct Upload {
    pub name: String,
    pub effect: String,
    pub bytes: Vec<u8>,
}

pub struct Site {
    pub url: String,
    pub uploads: Receiver<Upload>,
    stop: Sender<()>,
    server: Option<JoinHandle<()>>,
}

impl Site {
    pub fn start() -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let url = format!("http://{}/", listener.local_addr()?);
        let (sent, uploads) = mpsc::channel();
        let (stop, stopped) = mpsc::channel();
        let server = thread::spawn(move || {
            loop {
                if !matches!(
                    stopped.recv_timeout(Duration::from_millis(10)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    return;
                }
                match listener.accept() {
                    Ok((stream, _)) => match request(stream) {
                        Ok(Some(upload)) => {
                            let _ = sent.send(upload);
                        }
                        Ok(None) => {}
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::WouldBlock
                                    | io::ErrorKind::TimedOut
                                    | io::ErrorKind::ConnectionAborted
                                    | io::ErrorKind::ConnectionReset
                            ) => {}
                        Err(error) => eprintln!("Browser fixture request: {error}"),
                    },
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => panic!("Browser fixture listener: {error}"),
                }
            }
        });
        Ok(Self {
            url,
            uploads,
            stop,
            server: Some(server),
        })
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

fn request(mut stream: TcpStream) -> io::Result<Option<Upload>> {
    stream.set_read_timeout(Some(Duration::from_millis(800)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut read = BufReader::new(&mut stream);
    let mut line = String::new();
    read.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next(), parts.next());
    let mut length = 0;
    let mut header = String::new();
    loop {
        header.clear();
        if read.read_line(&mut header)? == 0 || header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().map_err(io::Error::other)?;
        }
    }
    if method == Some("GET") && path == Some("/") {
        respond(&mut stream, "200 OK", "text/html; charset=utf-8", PAGE)?;
    } else if method == Some("POST")
        && let Some(query) = path.and_then(|path| path.strip_prefix("/upload?"))
    {
        if length > 1024 * 1024 {
            return Err(io::Error::other("Browser fixture upload exceeds 1 MiB"));
        }
        let mut bytes = vec![0; length];
        read.read_exact(&mut bytes)?;
        let params: std::collections::HashMap<_, _> =
            url::form_urlencoded::parse(query.as_bytes()).collect();
        let required = |key| {
            params.get(key).map(ToString::to_string).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Missing upload query parameter")
            })
        };
        let upload = Upload {
            name: required("name")?,
            effect: required("effect")?,
            bytes,
        };
        respond(&mut stream, "200 OK", "text/plain", "OK")?;
        return Ok(Some(upload));
    } else {
        respond(&mut stream, "404 Not Found", "text/plain", "")?;
    }
    Ok(None)
}

fn respond(stream: &mut TcpStream, status: &str, media: &str, body: &str) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: {media}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}
