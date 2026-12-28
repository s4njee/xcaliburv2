#![no_main]

use xs_wire::algorithms::ChecksumSuite;
use xs_wire::idmap;
use xs_wire::output::{OutputEvent, ProgressAck};
use xs_wire::resume::ResumePrefix;
use xs_wire::{ClientHello, Decoder, Encoder, ErrorRecord, Message, ServerHello};

// The payloads xs-wire reads by itself. What one decodes must encode to something that decodes
// to the same value.
libfuzzer_sys::fuzz_target!(|input: &[u8]| {
    let Some((header, bytes)) = input.split_first_chunk::<9>() else { return };
    let features = u64::from_le_bytes(header[..8].try_into().unwrap());
    let mut d = Decoder::new(bytes);
    match header[8] {
        0 => {
            if let Ok(hello) = ClientHello::decode(bytes) {
                assert_eq!(ClientHello::decode(&hello.encode()), Ok(hello));
            }
            if let Ok(hello) = ServerHello::decode(bytes) {
                assert_eq!(ServerHello::decode(&hello.encode()), Ok(hello));
            }
        }
        1 => {
            if let Ok(message) = Message::decode(bytes) {
                xs_wire::hello::server_version_in(&message.text);
                assert_eq!(Message::decode(&message.encode()), Ok(message));
            }
            if let Ok(Some(record)) = ErrorRecord::decode(bytes) {
                assert_eq!(ErrorRecord::decode(&record.encode()), Ok(Some(record)));
            }
        }
        2 => {
            for digests in [false, true] {
                if let Ok(event) = OutputEvent::decode_with(bytes, features, digests) {
                    let again = event.encode_with(features, digests);
                    assert_eq!(OutputEvent::decode_with(&again.payload, features, digests), Ok(event));
                }
            }
        }
        3 => {
            if let Ok(ack) = ProgressAck::decode(bytes, features) {
                assert_eq!(ProgressAck::decode(&ack.encode(features).payload, features), Ok(ack));
            }
        }
        4 => {
            let entries = idmap::decode(bytes);
            assert_eq!(idmap::decode(&idmap::encode(&entries).payload), entries);
        }
        5 => {
            let digest = ChecksumSuite::from_features(features).resume_prefix;
            if let Ok(prefix) = ResumePrefix::get(&mut d, digest) {
                let mut e = Encoder::new();
                prefix.put(&mut e, digest);
                assert_eq!(ResumePrefix::get(&mut Decoder::new(&e.bytes), digest), Ok(prefix));
            }
        }
        6 => {
            if let Ok(entry) = xs_browse::Entry::get(&mut d) {
                let mut e = Encoder::new();
                entry.put(&mut e);
                assert_eq!(xs_browse::Entry::get(&mut Decoder::new(&e.bytes)), Ok(entry));
            }
        }
        7 => {
            if let Ok(space) = xs_browse::Space::get(&mut d) {
                let mut e = Encoder::new();
                space.put(&mut e);
                assert_eq!(xs_browse::Space::get(&mut Decoder::new(&e.bytes)), Ok(space));
            }
        }
        _ => {
            let mut reader = bytes;
            while let Ok(Some(frame)) = xs_wire::read_frame(&mut reader) {
                assert!(frame.payload.len() <= bytes.len());
            }
        }
    }
});
