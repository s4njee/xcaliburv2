//! xsfs-server: serves named read-only exports to `xsfs.ko` over TLS 1.3.
//!
//!   xsfs-server --cert server.pem --key server.key --client-ca ca.pem \
//!               --export media=/srv/media [--listen 0.0.0.0:7470] [--stall read]

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use xsfs::proto;
use xsfs::server::{Export, Options, Server};

const USAGE: &str = "usage: xsfs-server --cert FILE --key FILE --client-ca FILE --export NAME=DIR... \
[--listen ADDR:PORT] [--max-io BYTES] [--stall OP]...";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xsfs-server: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut opts = Options::default();
    let (mut cert, mut key, mut client_ca) = (None, None, None);
    let mut listen = format!("0.0.0.0:{}", proto::PORT);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value\n{USAGE}"));
        match arg.as_str() {
            "--cert" => cert = Some(PathBuf::from(value()?)),
            "--key" => key = Some(PathBuf::from(value()?)),
            "--client-ca" => client_ca = Some(PathBuf::from(value()?)),
            "--listen" => listen = value()?,
            "--max-io" => opts.max_io = value()?.parse().map_err(|e| format!("--max-io: {e}"))?,
            "--export" => {
                let spec = value()?;
                let (name, dir) = spec.split_once('=').ok_or_else(|| format!("--export {spec}: want NAME=DIR"))?;
                if name.is_empty() || name.contains('/') {
                    return Err(format!("--export {spec}: an export name is one non-empty component"));
                }
                opts.exports.push(Export { name: name.to_owned(), root: PathBuf::from(dir) });
            }
            "--stall" => {
                let name = value()?;
                opts.stall.push(proto::op::by_name(&name).ok_or_else(|| format!("--stall {name}: no such operation"))?);
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => return Err(format!("unknown argument {arg}\n{USAGE}")),
        }
    }
    let (Some(cert), Some(key), Some(client_ca)) = (cert, key, client_ca) else {
        return Err(format!("--cert, --key and --client-ca are required\n{USAGE}"));
    };
    if opts.exports.is_empty() {
        return Err(format!("no --export given\n{USAGE}"));
    }
    let tls = xsfs::server_tls(&cert, &key, &client_ca).map_err(|e| e.to_string())?;
    let server = Arc::new(Server::new(opts).map_err(|e| e.to_string())?);
    let listener = TcpListener::bind(&listen).map_err(|e| format!("{listen}: {e}"))?;
    eprintln!("xsfs-server: listening on {listen}");
    for stream in listener.incoming() {
        let Ok(tcp) = stream else { continue };
        let (server, tls) = (server.clone(), tls.clone());
        std::thread::spawn(move || {
            let peer = tcp.peer_addr().map(|a| a.to_string()).unwrap_or_default();
            let _ = tcp.set_nodelay(true);
            let conn = match rustls::ServerConnection::new(tls) {
                Ok(conn) => conn,
                Err(e) => return eprintln!("xsfs-server: {peer}: {e}"),
            };
            let mut stream = rustls::StreamOwned::new(conn, tcp);
            while stream.conn.is_handshaking() {
                if let Err(e) = stream.conn.complete_io(&mut stream.sock) {
                    return eprintln!("xsfs-server: {peer}: TLS handshake failed: {e}");
                }
            }
            eprintln!("xsfs-server: {peer}: TLS 1.3 session, client certificate verified");
            match server.serve(&mut stream) {
                Ok(()) => eprintln!("xsfs-server: {peer}: closed"),
                Err(e) => eprintln!("xsfs-server: {peer}: {e}"),
            }
        });
    }
    Ok(())
}
