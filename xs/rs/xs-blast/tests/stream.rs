//! Streams between two ends on this computer, some through a relay that loses, repeats and forges.
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, UdpSocket};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use xs_blast::{Key, ReceiveOptions, ReceiveStats, Receiver, SendOptions, Sender};

const T_DATA: u8 = 1;
const T_FEEDBACK: u8 = 2;
const T_STATE: u8 = 5;

fn here() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

fn noise(len: usize) -> Vec<u8> {
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn reading(mut r: Receiver) -> JoinHandle<std::io::Result<(Vec<u8>, ReceiveStats)>> {
    std::thread::spawn(move || {
        let mut all = Vec::new();
        r.read_to_end(&mut all)?;
        Ok((all, r.stats().unwrap().clone()))
    })
}

fn short() -> ReceiveOptions {
    ReceiveOptions { timeout: Duration::from_millis(500), ..Default::default() }
}

/// Stands between the ends. `judge` gets each datagram with its count from that side, and whether it
/// is the sender's, and says what to pass on. The relay lives as long as the test program.
fn relay(receiver: SocketAddr, mut judge: impl FnMut(&[u8], u64, bool) -> Vec<Vec<u8>> + Send + 'static) -> SocketAddr {
    let sock = UdpSocket::bind(here()).unwrap();
    let addr = sock.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut buffer = vec![0; 65536];
        let mut sender = None;
        let mut counts = [0u64; 2];
        while let Ok((n, from)) = sock.recv_from(&mut buffer) {
            let forward = from != receiver;
            if forward {
                sender = Some(from);
            }
            let to = if forward { receiver } else { sender.unwrap() };
            let count = &mut counts[forward as usize];
            *count += 1;
            for d in judge(&buffer[..n], *count, forward) {
                let _ = sock.send_to(&d, to);
            }
        }
    });
    addr
}

#[test]
fn a_stream_arrives_whole_and_a_key_serves_several() {
    let key = Key::random().unwrap();
    for len in [0, 1, 65_536, 65_537, 5_000_000] {
        let data = noise(len);
        let r = Receiver::bind(here(), &key, ReceiveOptions::default()).unwrap();
        let to = r.local_addr();
        let got = reading(r);
        let mut s = Sender::connect(to, &key, SendOptions::default()).unwrap();
        s.write_all(&data).unwrap();
        assert_eq!(s.finish().unwrap().bytes, len as u64);
        let (all, stats) = got.join().unwrap().unwrap();
        assert!(all == data, "{len} bytes");
        assert_eq!(stats.bytes, len as u64);
    }
}

#[test]
fn the_sender_stays_until_the_receiver_knows_the_end() {
    let key = Key::random().unwrap();
    let r = Receiver::bind(here(), &key, short()).unwrap();
    // The first 20 datagrams that tell of the end are lost. They are the only ones that do.
    let mut lost = 0;
    let to = relay(r.local_addr(), move |d, _, _| {
        let end = d[2] == T_STATE && d[24..32] != u64::MAX.to_le_bytes();
        if end && lost < 20 {
            lost += 1;
            return vec![];
        }
        vec![d.to_vec()]
    });
    let got = reading(r);
    let mut s = Sender::connect(to, &key, SendOptions::default()).unwrap();
    s.write_all(b"all of it").unwrap();
    s.flush().unwrap();
    // Delivered before the end is known.
    std::thread::sleep(Duration::from_millis(100));
    s.finish().unwrap();
    assert_eq!(got.join().unwrap().unwrap().0, b"all of it");
}

#[test]
fn a_fixed_rate_is_kept() {
    let key = Key::random().unwrap();
    let r = Receiver::bind(here(), &key, ReceiveOptions::default()).unwrap();
    let to = r.local_addr();
    let got = reading(r);
    let options = SendOptions { rate_mbps: 40.0, max_rate_mbps: 40.0, ..Default::default() };
    let mut s = Sender::connect(to, &key, options).unwrap();
    let begun = Instant::now();
    s.write_all(&noise(5_000_000)).unwrap();
    let sent = s.finish().unwrap();
    // 40 megabits at 40 a second. Only the lower bound is certain on a busy computer.
    assert!(begun.elapsed() > Duration::from_millis(900), "{:?}", begun.elapsed());
    assert!(sent.rate_mbps <= 40.001);
    assert_eq!(got.join().unwrap().unwrap().0.len(), 5_000_000);
}

#[test]
fn lost_and_repeated_datagrams_are_made_good() {
    let key = Key::random().unwrap();
    let r = Receiver::bind(here(), &key, ReceiveOptions::default()).unwrap();
    // One in ten lost, both ways, and one in seven repeated.
    let to = relay(r.local_addr(), |d, n, _| match n {
        n if n % 10 == 3 => vec![],
        n if n % 7 == 0 => vec![d.to_vec(), d.to_vec()],
        _ => vec![d.to_vec()],
    });
    let got = reading(r);
    let data = noise(3_000_000);
    let mut s = Sender::connect(to, &key, SendOptions::default()).unwrap();
    s.write_all(&data).unwrap();
    s.finish().unwrap();
    let (all, stats) = got.join().unwrap().unwrap();
    assert!(all == data);
    assert!(stats.rebuilt_chunks > 0);
}

#[test]
fn a_last_chunk_that_is_lost_entirely_is_sent_again() {
    let key = Key::random().unwrap();
    let r = Receiver::bind(here(), &key, ReceiveOptions::default()).unwrap();
    let mut lost = 0;
    let to = relay(r.local_addr(), move |d, _, _| {
        // The first datagrams of the only chunk: all of its source symbols.
        if d[2] == T_DATA && lost < 9 {
            lost += 1;
            return vec![];
        }
        vec![d.to_vec()]
    });
    let got = reading(r);
    let data = noise(9 * 1208 - 16);
    let mut s = Sender::connect(to, &key, SendOptions::default()).unwrap();
    s.write_all(&data).unwrap();
    s.finish().unwrap();
    assert!(got.join().unwrap().unwrap().0 == data);
}

#[test]
fn flushed_bytes_arrive_while_the_stream_stays_open_and_quiet() {
    let key = Key::random().unwrap();
    let mut r = Receiver::bind(here(), &key, short()).unwrap();
    let mut s = Sender::connect(r.local_addr(), &key, SendOptions::default()).unwrap();
    s.write_all(b"one").unwrap();
    s.flush().unwrap();
    let mut b = [0; 3];
    r.read_exact(&mut b).unwrap();
    assert_eq!(&b, b"one");
    // Longer than the receiver's timeout: a sender with nothing to say still shows it is there.
    std::thread::sleep(Duration::from_millis(1200));
    s.write_all(b"two").unwrap();
    let rest = reading(r);
    s.finish().unwrap();
    assert_eq!(rest.join().unwrap().unwrap().0, b"two");
}

#[test]
fn a_slow_reader_holds_the_sender_back() {
    let key = Key::random().unwrap();
    let mut r = Receiver::bind(here(), &key, ReceiveOptions { window: 16, ..Default::default() }).unwrap();
    let options = SendOptions { window: 16, rate_mbps: 2000.0, timeout: Duration::from_millis(1500), ..Default::default() };
    let mut s = Sender::connect(r.local_addr(), &key, options).unwrap();
    // More than the 256 chunks that may wait for the reader and the window together.
    let data = noise(24 << 20);
    let expected = data.clone();
    let sending = std::thread::spawn(move || {
        s.write_all(&data)?;
        s.finish()
    });
    // Longer than the sender's timeout: the receiver goes on reporting.
    std::thread::sleep(Duration::from_millis(3000));
    assert!(!sending.is_finished());
    let mut all = Vec::new();
    r.read_to_end(&mut all).unwrap();
    assert!(all == expected);
    sending.join().unwrap().unwrap();
}

#[test]
fn a_sender_that_goes_away_leaves_an_error_not_a_short_stream() {
    let key = Key::random().unwrap();
    let r = Receiver::bind(here(), &key, short()).unwrap();
    let mut s = Sender::connect(r.local_addr(), &key, SendOptions::default()).unwrap();
    let got = reading(r);
    s.write_all(&noise(200_000)).unwrap();
    s.flush().unwrap();
    drop(s);
    assert_eq!(got.join().unwrap().unwrap_err().kind(), ErrorKind::TimedOut);
}

#[test]
fn a_receiver_that_goes_away_or_has_another_key_is_reported() {
    let key = Key::random().unwrap();
    let options = SendOptions { timeout: Duration::from_millis(500), ..Default::default() };
    let r = Receiver::bind(here(), &key, ReceiveOptions::default()).unwrap();
    let to = r.local_addr();
    let refused = Sender::connect(to, &Key::random().unwrap(), options.clone()).err().unwrap();
    assert_eq!(refused.kind(), ErrorKind::TimedOut);

    // The stranger did not take the receiver's place for the one with the key.
    let mut s = Sender::connect(to, &key, options).unwrap();
    s.write_all(b"x").unwrap();
    s.flush().unwrap();
    drop(r);
    std::thread::sleep(Duration::from_millis(100));
    let _ = s.write_all(&noise(70_000));
    assert_eq!(s.finish().unwrap_err().kind(), ErrorKind::TimedOut);
}

#[test]
fn a_forged_end_or_report_is_not_believed() {
    let key = Key::random().unwrap();
    let r = Receiver::bind(here(), &key, ReceiveOptions::default()).unwrap();
    let to = relay(r.local_addr(), |d, n, _| {
        let mut all = vec![d.to_vec()];
        if n % 5 == 0 && matches!(d[2], T_STATE | T_FEEDBACK) {
            // "The stream has no chunks", and "everything has arrived".
            let mut forged = d.to_vec();
            let (at, value) = if d[2] == T_STATE { (24, 0u64) } else { (12, u64::MAX) };
            forged[at..at + 8].copy_from_slice(&value.to_le_bytes());
            all.insert(0, forged);
        }
        all
    });
    let got = reading(r);
    let data = noise(2_000_000);
    let mut s = Sender::connect(to, &key, SendOptions::default()).unwrap();
    s.write_all(&data).unwrap();
    s.finish().unwrap();
    assert!(got.join().unwrap().unwrap().0 == data);
}

#[test]
fn changed_data_is_an_error() {
    let key = Key::random().unwrap();
    let r = Receiver::bind(here(), &key, ReceiveOptions::default()).unwrap();
    let to = relay(r.local_addr(), |d, _, _| {
        let mut d = d.to_vec();
        if d[2] == T_DATA {
            *d.last_mut().unwrap() ^= 1;
        }
        vec![d]
    });
    let got = reading(r);
    let mut s = Sender::connect(to, &key, SendOptions { timeout: Duration::from_millis(500), ..Default::default() }).unwrap();
    s.write_all(&noise(9 * 1208 - 16)).unwrap();
    assert!(s.finish().is_err());
    assert_eq!(got.join().unwrap().unwrap_err().kind(), ErrorKind::InvalidData);
}

#[test]
fn a_recorded_stream_is_refused() {
    let key = Key::random().unwrap();
    let r = Receiver::bind(here(), &key, ReceiveOptions::default()).unwrap();
    let (tape, recorded) = std::sync::mpsc::channel();
    let to = relay(r.local_addr(), move |d, _, forward| {
        if forward {
            let _ = tape.send(d.to_vec());
        }
        vec![d.to_vec()]
    });
    let got = reading(r);
    let mut s = Sender::connect(to, &key, SendOptions::default()).unwrap();
    s.write_all(b"pay once").unwrap();
    s.finish().unwrap();
    assert_eq!(got.join().unwrap().unwrap().0, b"pay once");

    let options = ReceiveOptions { wait: Some(Duration::from_millis(500)), ..Default::default() };
    let r = Receiver::bind(here(), &key, options).unwrap();
    let replay = UdpSocket::bind(here()).unwrap();
    for d in recorded.try_iter() {
        replay.send_to(&d, r.local_addr()).unwrap();
    }
    assert_eq!(reading(r).join().unwrap().unwrap_err().kind(), ErrorKind::TimedOut);
}

#[test]
fn options_and_keys_that_cannot_work_are_refused() {
    let key = Key::random().unwrap();
    let ok = SendOptions::default();
    for bad in [
        SendOptions { rate_mbps: 0.0, ..ok.clone() },
        SendOptions { max_rate_mbps: f64::NAN, ..ok.clone() },
        SendOptions { symbol: 1201, ..ok.clone() },
        SendOptions { window: 0, ..ok.clone() },
        SendOptions { workers: 0, ..ok },
    ] {
        let error = Sender::connect(here(), &key, bad).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
    assert!(Key::from_hex(&"ab".repeat(32)).is_some());
    assert!(Key::from_hex(&"ab".repeat(31)).is_none());
    assert!(Key::from_hex(&"+1".repeat(32)).is_none());
    assert_eq!(format!("{key:?}"), "Key(..)");
}

/// The pauses that keep a stream at its rate must not look like a full line to it.
#[test]
fn a_slow_start_speeds_up() {
    let key = Key::random().unwrap();
    let mut receiver = Receiver::bind("127.0.0.1:0".parse().unwrap(), &key, ReceiveOptions::default()).unwrap();
    let to = receiver.local_addr();
    let reading = std::thread::spawn(move || {
        let mut all = Vec::new();
        receiver.read_to_end(&mut all).map(|_| all.len())
    });
    let options = SendOptions { rate_mbps: 20.0, max_rate_mbps: 200.0, ..SendOptions::default() };
    let mut sender = Sender::connect(to, &key, options).unwrap();
    sender.write_all(&vec![7; 16 << 20]).unwrap();
    let sent = sender.finish().unwrap();
    assert_eq!(reading.join().unwrap().unwrap(), 16 << 20);
    assert!(sent.rate_mbps > 40.0, "{sent:?}");
}
