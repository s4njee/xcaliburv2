//! What another protocol over xs's frames relies on (the crate's documentation): the bytes stay as
//! they are, and neither protocol is taken for the other.

use xs_wire::frame::{read_frame_with_kind_limit, read_frame_with_limit, FrameError};
use xs_wire::{read_frame, write_frame, ClientHello, DecodeError, Decoder, Encoder, ServerHello, MAGIC};

const NAME: &[u8] = b"example";
const HELLO: u8 = 1;
const ASK: u8 = 2;
const ANSWER: u8 = 3;

fn hello(version: u64) -> Vec<u8> {
    let mut e = Encoder::new();
    e.str(NAME).var(version);
    e.into_bytes()
}

fn read_hello(payload: &[u8]) -> Result<u64, DecodeError> {
    let mut d = Decoder::new(payload);
    if d.str()? != NAME {
        return Err(DecodeError::Invalid("another protocol".into()));
    }
    d.var()
}

#[test]
fn the_bytes_stay_as_they_are() {
    let mut e = Encoder::new();
    e.byte(7).var(0).var(127).var(128).var(300).var(u64::MAX).svar(0).svar(-1).svar(1).svar(i64::MIN).str("naïve").str("");
    let mut wire = Vec::new();
    write_frame(&mut wire, 200, &e.bytes).unwrap();
    let mut expected = vec![43, 0, 0, 0, 200, 7, 0, 0x7f, 0x80, 1, 0xac, 2];
    expected.extend([0xff; 9]);
    expected.extend([1, 0, 1, 2]);
    expected.extend([0xff; 9]);
    expected.extend([1, 6]);
    expected.extend("naïve".as_bytes());
    expected.push(0);
    expected[0] = (expected.len() - 5) as u8;
    assert_eq!(wire, expected);

    let frame = read_frame(&mut wire.as_slice()).unwrap().unwrap();
    assert_eq!(frame.kind, 200);
    let mut d = Decoder::new(&frame.payload);
    assert_eq!(d.byte().unwrap(), 7);
    for value in [0, 127, 128, 300, u64::MAX] {
        assert_eq!(d.var().unwrap(), value);
    }
    for value in [0, -1, 1, i64::MIN] {
        assert_eq!(d.svar().unwrap(), value);
    }
    assert_eq!((d.text().unwrap().as_str(), d.str().unwrap()), ("naïve", &b""[..]));
    assert!(d.is_empty());
}

#[test]
fn two_ends_of_another_protocol_talk() {
    use std::os::unix::net::UnixStream;
    let (mut client, mut server) = UnixStream::pair().unwrap();
    let serving = std::thread::spawn(move || {
        let first = read_frame_with_limit(&mut server, 1024).unwrap().unwrap();
        assert_eq!((first.kind, read_hello(&first.payload).unwrap()), (HELLO, 1));
        write_frame(&mut server, HELLO, &hello(1)).unwrap();
        while let Some(ask) = read_frame_with_limit(&mut server, 1024).unwrap() {
            assert_eq!(ask.kind, ASK);
            let mut d = Decoder::new(&ask.payload);
            let (number, text) = (d.var().unwrap(), d.str().unwrap());
            let mut e = Encoder::new();
            e.var(number).str(text.to_ascii_uppercase());
            write_frame(&mut server, ANSWER, &e.bytes).unwrap();
        }
    });
    write_frame(&mut client, HELLO, &hello(1)).unwrap();
    let first = read_frame(&mut client).unwrap().unwrap();
    assert_eq!((first.kind, read_hello(&first.payload).unwrap()), (HELLO, 1));
    for (number, text) in [(1u64, "one"), (300, "two")] {
        let mut e = Encoder::new();
        e.var(number).str(text);
        write_frame(&mut client, ASK, &e.bytes).unwrap();
        let answer = read_frame(&mut client).unwrap().unwrap();
        let mut d = Decoder::new(&answer.payload);
        assert_eq!((answer.kind, d.var().unwrap()), (ANSWER, number));
        assert_eq!(d.str().unwrap(), text.to_uppercase().as_bytes());
    }
    drop(client);
    serving.join().unwrap();
}

#[test]
fn neither_protocol_is_taken_for_the_other() {
    for version in [1, 3, 4] {
        assert!(matches!(ClientHello::decode(&hello(version)), Err(DecodeError::Invalid(_))));
        assert!(matches!(ServerHello::decode(&hello(version)), Err(DecodeError::Invalid(_))));
    }
    let mut xs = MAGIC.to_vec();
    xs.extend([4, 0, 0, 0]);
    assert!(read_hello(&xs).is_err());
}

#[test]
fn a_reader_sets_how_much_it_accepts() {
    let mut wire = Vec::new();
    write_frame(&mut wire, ASK, &[0; 100]).unwrap();
    assert!(matches!(read_frame_with_limit(&mut wire.as_slice(), 99), Err(FrameError::Oversized(100))));
    let limit = |kind| if kind == ASK { 100 } else { 0 };
    assert_eq!(read_frame_with_kind_limit(&mut wire.as_slice(), limit).unwrap().unwrap().payload.len(), 100);
}
