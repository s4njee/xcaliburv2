//! XS-5: large objects go to a server over UDP.

mod common;

use common::{conformance, large_objects};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, UdpSocket};
use std::ops::RangeInclusive;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use xb_store::serve::{Connection, ServeOptions, serve};
use xb_store::{ServeStore, Store, open_address};
use xs_wire::codec::{Decoder, Encoder};
use xs_wire::frame::{read_frame_with_limit, write_frame};

const DONE: u8 = 3;

/// Stands between the client and the UDP port of the server.
#[derive(Default)]
struct Relay {
    bytes: AtomicU64,
    /// Lose every such datagram.
    lose: u64,
    /// Let no more than this many bytes through on each port.
    most: Option<u64>,
    ports: AtomicU64,
}

impl Relay {
    /// Gives a port that leads to `server`.
    fn open(self: &Arc<Self>, server: u16) -> u16 {
        self.ports.fetch_add(1, Ordering::Relaxed);
        let here = UdpSocket::bind("127.0.0.1:0").unwrap();
        here.set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let port = here.local_addr().unwrap().port();
        let server = SocketAddr::from(([127, 0, 0, 1], server));
        let relay = Arc::clone(self);
        thread::spawn(move || {
            let (mut client, mut count, mut through) = (None, 0, 0);
            let mut buffer = [0; 2048];
            while let Ok((length, from)) = here.recv_from(&mut buffer) {
                count += 1;
                if relay.lose > 0 && count % relay.lose == 0 {
                    continue;
                }
                through += length as u64;
                if relay.most.is_some_and(|most| through > most) {
                    continue;
                }
                let to = if from == server {
                    client
                } else {
                    client = Some(from);
                    relay.bytes.fetch_add(length as u64, Ordering::Relaxed);
                    Some(server)
                };
                if let Some(to) = to {
                    let _ = here.send_to(&buffer[..length], to);
                }
            }
        });
        port
    }

    /// Pass on what the server says, but name the port of the relay.
    fn answers(self: &Arc<Self>, mut from: UnixStream) -> UnixStream {
        let (here, mut there) = UnixStream::pair().unwrap();
        let relay = Arc::clone(self);
        thread::spawn(move || {
            while let Ok(Some(mut frame)) = read_frame_with_limit(&mut from, 4 << 20) {
                let mut content = Decoder::new(&frame.payload);
                let (number, port) = (content.var(), content.var());
                // Only this answer has a number, a port and a key.
                if let (DONE, Ok(number), Ok(port)) = (frame.kind, number, port)
                    && content.rest().len() == 32
                {
                    let key = &frame.payload[frame.payload.len() - 32..];
                    let mut answer = Encoder::new();
                    let port = relay.open(port as u16);
                    answer.var(number).var(port.into()).raw(key);
                    frame.payload = answer.into_bytes();
                }
                if write_frame(&mut there, frame.kind, &frame.payload).is_err() {
                    break;
                }
            }
            let _ = there.shutdown(Shutdown::Both);
        });
        here
    }
}

/// Counts what goes over the connection.
struct Counted(UnixStream, Arc<AtomicU64>);

impl Write for Counted {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let written = self.0.write(data)?;
        self.1.fetch_add(written as u64, Ordering::Relaxed);
        Ok(written)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// Ports that were free a moment ago.
fn free_ports() -> RangeInclusive<u16> {
    let port = UdpSocket::bind("[::]:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    port..=port.saturating_add(9)
}

struct Lab {
    folder: tempfile::TempDir,
    relay: Arc<Relay>,
    store: ServeStore,
    connection_bytes: Arc<AtomicU64>,
    connections: Arc<AtomicU64>,
}

fn lab(relay: Relay, host: &'static str, udp_ports: Option<RangeInclusive<u16>>) -> Lab {
    let folder = tempfile::tempdir().unwrap();
    let relay = Arc::new(relay);
    let (connection_bytes, connections) =
        (Arc::<AtomicU64>::default(), Arc::<AtomicU64>::default());
    let options = ServeOptions {
        udp_ports,
        ..ServeOptions::default()
    };
    let store = ServeStore::with_connection(folder.path().to_str().unwrap(), {
        let (relay, bytes) = (Arc::clone(&relay), Arc::clone(&connection_bytes));
        let connections = Arc::clone(&connections);
        move || {
            connections.fetch_add(1, Ordering::Relaxed);
            let (here, there) = UnixStream::pair().unwrap();
            let options = options.clone();
            thread::spawn(move || {
                let _ = serve(&there, there.try_clone().unwrap(), &options);
                let _ = there.shutdown(Shutdown::Both);
            });
            Ok(Connection {
                input: Box::new(relay.answers(here.try_clone().unwrap())),
                output: Box::new(Counted(here, Arc::clone(&bytes))),
                process: None,
            })
        }
    })
    .with_udp(move || host.to_owned());
    Lab {
        folder,
        relay,
        store,
        connection_bytes,
        connections,
    }
}

fn noise(seed: u8, size: usize) -> Vec<u8> {
    let mut data = vec![0; size];
    blake3::Hasher::new()
        .update(&[seed])
        .finalize_xof()
        .fill(&mut data);
    data
}

/// Several large objects at a time, as a backup does it.
fn store_and_read(lab: &Lab) {
    thread::scope(|scope| {
        for seed in 0..4 {
            scope.spawn(move || {
                let data = noise(seed, (9 << 20) + 17);
                let name = format!("snapshots/large-{seed}");
                lab.store.put_once(&name, &mut data.as_slice()).unwrap();
            });
        }
    });
    for seed in 0..4 {
        let mut back = Vec::new();
        let mut object = lab.store.open(&format!("snapshots/large-{seed}")).unwrap();
        object.read_to_end(&mut back).unwrap();
        assert!(back == noise(seed, (9 << 20) + 17));
    }
}

const ALL: u64 = 4 * (9 << 20);

#[test]
fn a_backend_with_udp_conforms() {
    let lab = lab(Relay::default(), "127.0.0.1", Some(free_ports()));
    conformance(&lab.store);
    large_objects(&lab.store);
}

#[test]
fn large_objects_go_over_udp_and_the_rest_does_not() {
    let lab = lab(Relay::default(), "127.0.0.1", Some(free_ports()));
    store_and_read(&lab);
    assert!(lab.relay.bytes.load(Ordering::Relaxed) > ALL);
    assert!(lab.connection_bytes.load(Ordering::Relaxed) < 100_000);
    assert_eq!(lab.connections.load(Ordering::Relaxed), 1);
    let begun = Instant::now();
    drop(lab.store);
    assert!(
        begun.elapsed() < Duration::from_secs(3),
        "the end took {:?}",
        begun.elapsed()
    );
}

#[test]
fn lost_datagrams_are_made_up_for() {
    let relay = Relay {
        // xs-blast takes more than 2 % for a full line and slows down.
        lose: 200,
        ..Relay::default()
    };
    let lab = lab(relay, "127.0.0.1", Some(free_ports()));
    store_and_read(&lab);
    assert!(lab.relay.bytes.load(Ordering::Relaxed) > ALL);
    assert_eq!(lab.connections.load(Ordering::Relaxed), 1);
}

#[test]
fn a_stream_that_breaks_off_is_begun_again_and_then_given_up() {
    let relay = Relay {
        most: Some(5 << 20),
        ..Relay::default()
    };
    let lab = lab(relay, "127.0.0.1", Some(free_ports()));
    store_and_read(&lab);
    assert_eq!(lab.relay.ports.load(Ordering::Relaxed), 3);
    assert_eq!(lab.connections.load(Ordering::Relaxed), 4);
    // Nothing is left of the attempts.
    let left = std::fs::read_dir(lab.folder.path()).unwrap();
    let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, ["snapshots"], "{left:?}");
}

#[test]
fn without_a_way_for_udp_all_goes_over_the_connection() {
    // A firewall gives no answer. This address is for documents, and nobody has it.
    let closed = lab(Relay::default(), "192.0.2.1", Some(free_ports()));
    store_and_read(&closed);
    assert_eq!(closed.connections.load(Ordering::Relaxed), 1);
    assert!(closed.connection_bytes.load(Ordering::Relaxed) > ALL);

    let old = lab(Relay::default(), "127.0.0.1", None);
    store_and_read(&old);
    assert_eq!(old.connections.load(Ordering::Relaxed), 1);

    // Another client has the only port.
    let taken = UdpSocket::bind("[::]:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let busy = lab(Relay::default(), "127.0.0.1", Some(port..=port));
    store_and_read(&busy);
    assert_eq!(busy.connections.load(Ordering::Relaxed), 1);
}

#[test]
fn an_address_asks_for_udp() {
    assert!(open_address("ssh+udp://nas/srv/repo").is_ok());
    for bad in [
        "sftp+udp://nas/srv/repo",
        "ssh+udp://nas",
        "s3+udp://bucket/x",
    ] {
        assert!(open_address(bad).is_err(), "{bad}");
    }
}
