//! The portable client exchanges Unix byte paths and typed replies over a stream.

use std::io;
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use xs_browse::{
    Client, Entry, Failure, Kind, Refused, Replace, DATA, END, ENTRY, ERROR, HELLO, MAX_READ, MAX_REQUEST, READ, RENAME, STAT,
    VERSION,
};
use xs_wire::frame::{read_frame_with_limit, write_frame};
use xs_wire::{Decoder, Encoder};

const NAME: &[u8] = b"caf\xe9 \xff";
const FILE: &[u8] = b"/fixture/caf\xe9 \xff";
const PAYLOAD: &[u8] = b"remote content";

#[test]
fn client_preserves_byte_paths_and_the_servers_no_replace_refusal() -> io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let stream = TcpStream::connect(listener.local_addr()?)?;
    let (peer, _) = listener.accept()?;
    peer.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let server = thread::spawn(move || -> io::Result<()> {
        let mut peer = peer;
        let hello = read_frame_with_limit(&mut peer, MAX_REQUEST).unwrap().unwrap();
        assert_eq!(hello.kind, HELLO);
        let mut hello = Decoder::new(&hello.payload);
        assert_eq!(hello.var().unwrap(), VERSION);
        assert_eq!(hello.text().unwrap(), "xs-browse");
        let mut reply = Encoder::new();
        reply.var(VERSION).var(MAX_READ).str(b"/fixture").str("fixture").byte(1);
        write_frame(&mut peer, HELLO, &reply.into_bytes())?;

        let stat = read_frame_with_limit(&mut peer, MAX_REQUEST).unwrap().unwrap();
        assert_eq!(stat.kind, STAT);
        let mut stat = Decoder::new(&stat.payload);
        let id = stat.var().unwrap();
        assert_eq!(stat.str().unwrap(), FILE);
        assert_eq!(stat.byte().unwrap(), 0);
        assert!(stat.is_empty());
        let mut reply = Encoder::new();
        reply.var(id);
        Entry {
            name: NAME.to_vec(),
            kind: Kind::File,
            mode: 0o100644,
            size: PAYLOAD.len() as u64,
            blocks: 8,
            mtime: 0,
            mtime_nsec: 0,
            ctime: 0,
            ino: 1,
            nlink: 1,
            uid: 1000,
            gid: 1000,
            link: Vec::new(),
        }
        .put(&mut reply);
        write_frame(&mut peer, ENTRY, &reply.into_bytes())?;

        let read = read_frame_with_limit(&mut peer, MAX_REQUEST).unwrap().unwrap();
        assert_eq!(read.kind, READ);
        let mut read = Decoder::new(&read.payload);
        let id = read.var().unwrap();
        assert_eq!(read.str().unwrap(), FILE);
        assert_eq!((read.var().unwrap(), read.var().unwrap()), (0, PAYLOAD.len() as u64));
        assert!(read.is_empty());
        let mut reply = Encoder::new();
        reply.var(id).var(0).raw(PAYLOAD);
        write_frame(&mut peer, DATA, &reply.into_bytes())?;
        let mut reply = Encoder::new();
        reply.var(id);
        write_frame(&mut peer, END, &reply.into_bytes())?;

        let rename = read_frame_with_limit(&mut peer, MAX_REQUEST).unwrap().unwrap();
        assert_eq!(rename.kind, RENAME);
        let mut rename = Decoder::new(&rename.payload);
        let id = rename.var().unwrap();
        assert_eq!(rename.str().unwrap(), FILE);
        assert_eq!(rename.str().unwrap(), b"/fixture/taken");
        assert_eq!(rename.byte().unwrap(), Replace::No as u8);
        assert!(rename.is_empty());
        let mut reply = Encoder::new();
        reply.var(id).var(Failure::Exists.code()).str("destination already exists");
        write_frame(&mut peer, ERROR, &reply.into_bytes())
    });

    let client = Client::over(stream.try_clone()?, stream, "loopback fixture")?;
    assert_eq!(client.home(), b"/fixture");
    assert!(client.writes());
    assert_eq!(client.stat(FILE, false)?.name, NAME);
    assert_eq!(client.read(FILE, 0, PAYLOAD.len() as u64)?, PAYLOAD);
    let error = client.rename(FILE, b"/fixture/taken", Replace::No).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(Refused::failure(&error), Some(Failure::Exists));
    assert!(error.to_string().contains("destination already exists"));
    server.join().expect("fixture server")
}
