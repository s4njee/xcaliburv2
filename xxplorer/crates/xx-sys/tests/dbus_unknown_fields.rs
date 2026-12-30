#![cfg(unix)]

//! A message whose header has a field or a flag that zbus doesn't know must be read, not end the
//! connection (RUSTSEC-2026-0724), and one of an unknown type must be passed over
//! (RUSTSEC-2026-0740).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

struct Echo;

#[zbus::interface(name = "org.xxplorer.Echo")]
impl Echo {
    fn ping(&self) -> u32 {
        7
    }
}

/// A call of `Ping` as it goes over the wire, with `extra` as header fields among the known ones.
fn ping(serial: u32, flags: u8, extra: &[&[u8]]) -> Vec<u8> {
    let mut fields = Vec::new();
    let mut add = |field: &[u8]| {
        fields.resize(fields.len().next_multiple_of(8), 0);
        fields.extend_from_slice(field);
    };
    let named = |code: u8, kind: u8, value: &str| {
        let mut field = vec![code, 1, kind, 0];
        field.extend(u32::try_from(value.len()).unwrap().to_le_bytes());
        field.extend(value.as_bytes());
        field.push(0);
        field
    };
    add(&named(1, b'o', "/echo"));
    for field in extra {
        add(field);
    }
    add(&named(2, b's', "org.xxplorer.Echo"));
    add(&named(3, b's', "Ping"));

    let mut message = vec![b'l', 1, flags, 1];
    message.extend(0u32.to_le_bytes());
    message.extend(serial.to_le_bytes());
    message.extend(u32::try_from(fields.len()).unwrap().to_le_bytes());
    message.extend(&fields);
    message.resize(message.len().next_multiple_of(8), 0);
    message
}

fn line(stream: &mut UnixStream) -> String {
    let mut line = Vec::new();
    let mut byte = [0];
    while !line.ends_with(b"\r\n") {
        stream.read_exact(&mut byte).unwrap();
        line.push(byte[0]);
    }
    String::from_utf8(line).unwrap()
}

/// The service on one end of a socket pair, and the other end, signed in.
fn service() -> (zbus::blocking::Connection, UnixStream) {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let service = std::thread::spawn(move || {
        zbus::blocking::connection::Builder::async_io_unix_stream(theirs)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at("/echo", Echo)
            .unwrap()
            .build()
            .unwrap()
    });
    let mut ours = ours;
    ours.set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    let uid: String = rustix::process::getuid()
        .as_raw()
        .to_string()
        .bytes()
        .map(|digit| format!("{digit:02x}"))
        .collect();
    ours.write_all(format!("\0AUTH EXTERNAL {uid}\r\n").as_bytes())
        .unwrap();
    assert!(line(&mut ours).starts_with("OK "));
    ours.write_all(b"BEGIN\r\n").unwrap();
    (service.join().unwrap(), ours)
}

/// The type of the next message: 2 is a reply, 3 an error.
fn answer(stream: &mut UnixStream) -> std::io::Result<u8> {
    let mut start = [0; 16];
    stream.read_exact(&mut start)?;
    let word = |at: usize| u32::from_le_bytes(start[at..at + 4].try_into().unwrap()) as usize;
    let mut rest = vec![0; word(12).next_multiple_of(8) + word(4)];
    stream.read_exact(&mut rest)?;
    Ok(start[1])
}

#[test]
fn unknown_header_fields_and_flags_are_ignored() {
    let fields: &[(&str, &[u8])] = &[
        ("a byte", &[10, 1, b'y', 0, 5]),
        ("a string", &[200, 1, b's', 0, 2, 0, 0, 0, b'h', b'i', 0]),
        ("a signature", &[10, 1, b'g', 0, 1, b'u', 0]),
        // The message brings no file descriptors.
        ("a file descriptor", &[10, 1, b'h', 0, 3, 0, 0, 0]),
        // 8-byte values: padding after the length, which doesn't count it.
        (
            "an array",
            &[
                255, 2, b'a', b't', 0, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8,
            ],
        ),
        (
            "a dictionary",
            &[
                10, 5, b'a', b'{', b's', b'v', b'}', 0, 13, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, b'k',
                0, 1, b'y', 0, 0, 0, 0, 9,
            ],
        ),
        (
            "a structure in a variant",
            &[
                10, 1, b'v', 0, 4, b'(', b'y', b'u', b')', 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0,
                0, 0,
            ],
        ),
    ];
    let (_service, mut stream) = service();
    let mut serial = 0;
    let mut check = |what: &str, flags: u8, extra: &[&[u8]]| {
        serial += 1;
        stream.write_all(&ping(serial, flags, extra)).unwrap();
        assert_eq!(answer(&mut stream).ok(), Some(2), "{what}");
    };
    check("no unknown field", 0, &[]);
    for (what, field) in fields {
        check(what, 0, &[field]);
    }
    let all: Vec<&[u8]> = fields.iter().map(|(_, field)| *field).collect();
    check("all of them", 0, &all);
    check("a flag", 0x80, &[]);
}

#[test]
fn messages_of_unknown_types_are_ignored() {
    let (_service, mut stream) = service();
    let mut unknown = ping(1, 0, &[]);
    unknown[1] = 9;
    stream.write_all(&unknown).unwrap();
    stream.write_all(&ping(2, 0, &[])).unwrap();
    assert_eq!(answer(&mut stream).ok(), Some(2));
}

/// What isn't valid still ends the connection: it isn't taken for an unknown field.
#[test]
fn broken_header_fields_are_still_refused() {
    let mut deep = vec![10];
    for _ in 0..200 {
        deep.extend([1, b'v', 0]);
    }
    deep.extend([1, b'y', 0, 1]);
    let fields: &[(&str, &[u8])] = &[
        ("code 0", &[0, 1, b'y', 0, 5]),
        (
            "a length past the end",
            &[10, 1, b's', 0, 255, 255, 255, 127],
        ),
        ("no type", &[10, 0, 0, 0]),
        ("too many variants in each other", &deep),
    ];
    for (what, field) in fields {
        let (service, mut stream) = service();
        stream.write_all(&ping(1, 0, &[field])).unwrap();
        let (done, closed) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            zbus::block_on(service.inner().closed());
            let _ = done.send(());
        });
        let closed = closed.recv_timeout(Duration::from_secs(60));
        assert!(closed.is_ok(), "{what}");
    }
}
