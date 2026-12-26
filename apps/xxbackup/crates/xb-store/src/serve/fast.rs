//! Data on its way to a server over UDP (XS-5). The rest of the protocol stays on the connection.
//!
//! TCP and QUIC slow down with every lost packet, and over a long line it takes them long to recover.
//! `xs-blast` sends at a rate instead and repairs losses. The client asks for this with [`Op::Udp`]. The
//! server then listens on a port and makes a key for this one stream, which come back on the connection.
//! What goes over UDP are the frames of [`Op::Write`]. Their answers come on the connection.

use super::*;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::ops::RangeInclusive;
use xs_blast::{Key, ReceiveOptions, Receiver, SendOptions, Sender};

/// Changes with the wire format of `xs-blast`.
const FORMAT: u64 = 1;
/// How long a stream may be silent. Each end hears the other many times a second.
const SILENCE: Duration = Duration::from_secs(10);
/// How long the client tries the port. A firewall mostly gives no answer.
const PATIENCE: Duration = Duration::from_secs(5);
/// Megabits per second at the start. It grows within a second.
const FIRST_RATE: f64 = 50.0;

/// Listen on one of these ports. Gives the stream and what the client needs for it.
pub(super) fn listen(
    ports: Option<&RangeInclusive<u16>>,
    request: &mut Decoder<'_>,
) -> io::Result<(Receiver, Vec<u8>)> {
    let unsupported = |why: &str| io::Error::new(ErrorKind::Unsupported, why);
    let ports = ports.ok_or_else(|| unsupported("the server takes no data over UDP"))?;
    if request.var().map_err(bad)? != FORMAT {
        return Err(unsupported("the server uses another form of UDP streams"));
    }
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|error| io::Error::other(error.to_string()))?;
    let options = || ReceiveOptions {
        timeout: SILENCE,
        wait: Some(PATIENCE * 2),
        ..ReceiveOptions::default()
    };
    let mut last = ErrorKind::AddrInUse.into();
    for port in ports.clone() {
        // The first one hears both kinds of addresses, where the system has them.
        for any in [Ipv6Addr::UNSPECIFIED.into(), Ipv4Addr::UNSPECIFIED.into()] {
            match Receiver::bind(SocketAddr::new(any, port), &Key::new(key), options()) {
                Ok(receiver) => {
                    let mut answer = Encoder::new();
                    answer
                        .var(u64::from(receiver.local_addr().port()))
                        .raw(&key);
                    return Ok((receiver, answer.into_bytes()));
                }
                // Another client has it.
                Err(error) if error.kind() == ErrorKind::AddrInUse => {
                    last = error;
                    break;
                }
                Err(error) => last = error,
            }
        }
    }
    Err(last)
}

pub(super) fn request() -> Vec<u8> {
    let mut request = Encoder::new();
    request.var(FORMAT);
    request.into_bytes()
}

/// Begin the stream that the server has agreed to.
pub(super) fn connect(host: &str, answer: &[u8]) -> io::Result<Sender> {
    let mut answer = Decoder::new(answer);
    let port = u16::try_from(answer.var().map_err(bad)?)
        .map_err(|_| io::Error::new(ErrorKind::InvalidData, "the server names no port"))?;
    let key: [u8; 32] = answer.raw(32).map_err(bad)?.try_into().expect("32 bytes");
    let to = (host, port).to_socket_addrs()?.next();
    let to = to.ok_or_else(|| io::Error::new(ErrorKind::NotFound, "the server has no address"))?;
    let options = |timeout| SendOptions {
        rate_mbps: FIRST_RATE,
        timeout,
        ..SendOptions::default()
    };
    Sender::connect(to, &Key::new(key), options(PATIENCE)).map_err(|error| {
        if error.kind() == ErrorKind::TimedOut {
            io::Error::new(
                error.kind(),
                format!("UDP port {port} of {host} does not answer"),
            )
        } else {
            error
        }
    })
}
