//! Writes the fuzz targets' starting inputs under a corpus directory: both directions of real
//! transfers with different features and options, and one payload for each single decoder.
//! The inputs are made, not committed (AGENTS.md).

use std::fs;
use std::path::Path;

use xs_engine::fuzz::{header, option, record, session_features, HEADER};
use xs_wire::config::Config;
use xs_wire::consts::{feature, frame_type};
use xs_wire::output::{OutputEvent, ProgressAck};
use xs_wire::resume::ResumePrefix;
use xs_wire::{ClientHello, Encoder, ErrorRecord, Frame, Message, Options, Role, ServerHello};

fn main() {
    let corpus = std::env::args_os().nth(1).expect("usage: seeds CORPUS_DIRECTORY");
    let corpus = Path::new(&corpus);
    let save = |target: &str, name: &str, bytes: &[u8]| {
        let dir = corpus.join(target);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("seed-{name}")), bytes).unwrap();
    };

    // What an ordinary `xs -a` run has, then more and more of the rest.
    let all = session_features();
    let plain = feature::CORE | feature::ZSTD | feature::DIR_CHILDREN | feature::OUTPUT | feature::DIR_OUTPUT;
    let delta = plain | feature::DELTA | feature::DELTA_SEED | feature::RESUME;
    let attributes = plain | feature::HLINK | feature::ATIMES | feature::XATTRS | feature::XATTR_STREAM | feature::ACL_POSIX;
    // TOTALS is for a client between two hosts, and the selections need names to select.
    let everything = all & !(feature::PRUNE_EMPTY | feature::RELATIVE | feature::FILES_FROM | feature::TOTALS);
    let archive = option::PERMS | option::TIMES;
    let runs = [
        ("core", feature::CORE, archive),
        ("plain", plain, archive | option::LINKS),
        ("compressed", plain, archive | option::COMPRESS),
        ("delta", delta, archive | option::PARTIAL),
        ("delta-inplace", delta, archive | option::PARTIAL | option::INPLACE),
        ("append", delta, archive | option::PARTIAL | option::APPEND),
        ("attributes", attributes, archive | option::LINKS | option::OWNER | option::GROUP),
        ("checksum", plain, archive | option::CHECKSUM),
        ("dry-run", plain, archive | option::DRY_RUN),
        ("delete", plain, archive | option::DELETE | option::DELAY_UPDATES),
        ("prune", plain | feature::PRUNE_EMPTY, archive),
        ("everything", everything, archive | option::LINKS | option::OWNER | option::GROUP | option::COMPRESS),
    ];
    for (name, features, bits) in runs {
        let (code, from_sender, from_receiver) = record(features, bits);
        assert_eq!(code, 0, "the {name} transfer failed");
        println!("{name}: {} bytes to the receiver, {} to the sender", from_sender.len(), from_receiver.len());
        save("stream", name, &from_sender);
        save("receiver", name, &from_sender);
        save("sender", name, &from_receiver);
        if name == "plain" {
            // --dedup's question comes before the data that it is about.
            let mut question = Encoder::new();
            question.var(0).var(1).var(0).var(2);
            let mut stream = header(features, bits);
            let mut question = Some(Frame::new(frame_type::TWIN_REQUEST, question.into_bytes()));
            for frame in frames(&from_sender[HEADER..]) {
                if frame.kind == frame_type::DATA {
                    stream.extend(question.take().map(|question| question.to_bytes()).unwrap_or_default());
                }
                stream.extend(frame.to_bytes());
            }
            save("receiver", "dedup", &stream);
        }
        // The delta signatures of the run, for the decoder alone.
        for (index, frame) in frames(&from_receiver[HEADER..]).iter().enumerate() {
            if frame.kind == frame_type::DELTA_SIGNATURE {
                save("payload", &format!("delta-{name}-{index}"), &payload(features, 0, &frame.payload));
            }
        }
    }

    let configs = [
        Config::DeltaSeed(std::num::NonZeroU64::new(7).unwrap()),
        Config::Extended { word: 3, memory: None, age: None, block: None, maps: None, run: None, charset: None, rates: None },
        Config::Extended { word: 16 | 1 << 11 | 1 << 12 | 1 << 14, memory: Some(64 << 20), age: Some((-5, 7)), block: Some(4096), maps: Some((b"0-9:1,a*:b".to_vec(), Vec::new())), run: None, charset: None, rates: None },
        Config::Extended { word: 1 << 25, memory: None, age: None, block: None, maps: None, run: None, charset: Some(b"latin1".to_vec()), rates: None },
        Config::Extended { word: 3 << 26, memory: None, age: None, block: None, maps: None, run: None, charset: None, rates: Some((3600, b"08-18:5M,22:30-06:0,1M".to_vec())) },
        Config::Extended { word: 1 << 16, memory: None, age: None, block: None, maps: None, run: Some(b"1766500000 1f-2e copy".to_vec()), charset: None, rates: None },
        Config::Io { bwlimit: 1 << 20, timeout: 60 },
        Config::Compress { explicit_level: true, skip_compress: b"gz/zip/mp[34]".to_vec() },
        Config::Xattr(2),
        Config::Acl,
        Config::Chown { user: b"1000".to_vec(), group: b"20".to_vec() },
        Config::Sparse,
        Config::LinkDest { dirs: vec![b"../a".to_vec(), b"../b".to_vec()] },
        Config::Relative,
        Config::Filter { cvs: Some(true), rules: vec![b"P keep".to_vec(), b"- *.tmp".to_vec(), b":C".to_vec()] },
        Config::Delete,
        Config::Prune,
        Config::Output { attrs: true, unchanged: false, mkpath: true, delete_before: false },
        Config::DeleteGuard { share: Some(1000), unrelated: true },
    ];
    let mut options = Options::default();
    options.set_flag("recursive", true).set_flag("times", true).set_int("jobs", 4);
    let hello = ClientHello {
        version: 4,
        role: Role::Send,
        features: all & !feature::LAYOUT,
        options,
        rules: vec!["- *.tmp".into()],
        paths: vec!["src/".into()],
    };
    let mut every = header(u64::MAX, 0);
    for config in &configs {
        every.extend(config.encode().to_bytes());
    }
    save("configuration", "every", &every);
    let mut greeting = header(u64::MAX, 0);
    greeting.extend(Frame::new(frame_type::HELLO, hello.encode()).to_bytes());
    let mut layout = ClientHello { features: all | feature::LAYOUT, ..hello.clone() }.encode();
    let mut trailer = Encoder::new();
    trailer.str("tmp").str(".partial").var(32 | 1).str("old").str("~");
    layout.extend(trailer.into_bytes());
    greeting.extend(Frame::new(frame_type::HELLO, layout).to_bytes());
    save("configuration", "hello", &greeting);
    let mut names = header(u64::MAX, 0);
    names.extend(xs_wire::config::files_data(b"a\nb/c\n# d\n\0e").unwrap().to_bytes());
    names.extend(xs_wire::config::files_end(12).to_bytes());
    save("configuration", "files", &names);

    save("filters", "rules", b"- *.tmp\n+ /a/**/b[a-c]?\nP keep/\n: .rsync-filter\nH,/ x\n-! [[:digit:]!-]*\na/x/y/bb1.tmp");
    save("filters", "words", b"include *.c\nexclude /build/***\nhide,s *~\nclear\nprotect **/k\\*\nsrc/build/main.c");

    let mut xattrs = Encoder::new();
    xattrs.byte(1).var(2).str("user.a").str("one").str("user.b").str("");
    save("payload", "xattrs", &payload(feature::XATTRS, 1, &xattrs.into_bytes()));
    let mut acl = Encoder::new();
    acl.byte(1).var(0).var(5);
    for (tag, permissions, id) in [(1u64, 7u64, u32::MAX), (2, 5, 1000), (4, 5, u32::MAX), (16, 7, u32::MAX), (32, 4, u32::MAX)] {
        acl.var(tag).var(permissions).var(0).var(id.into()).str("");
    }
    acl.var(0);
    save("payload", "acl", &payload(feature::ACL_POSIX, 2, &acl.into_bytes()));
    let mut item = Encoder::new();
    item.str("a/b").byte(3).var(0o777).var(4).svar(1_700_000_000).str("target");
    save("payload", "listing", &payload(feature::LIST, 3, &item.into_bytes()));
    let mut offer = Encoder::new();
    offer.str("192.0.2.1").var(873).raw(&[7; 32]);
    save("payload", "offer", &payload(0, 4, &offer.into_bytes()));
    let mut request = Encoder::new();
    request.var(4).var(0);
    save("payload", "request", &payload(0, 4, &request.into_bytes()));
    let mut guard = Encoder::new();
    guard.str("another machine").str("/dest").var(1).var(2);
    save("payload", "destination", &payload(0, 5, &guard.into_bytes()));
    let mut index = Encoder::new();
    index.var(1).var(1).str("").var(1).var(2).svar(3).svar(4).var(1).str("file");
    index.var(0o100644).var(5).svar(6).svar(7).var(501).var(20).var(1).var(9).svar(10);
    save("payload", "index", &payload(0, 6, &index.into_bytes()));
    save("payload", "watch", &payload(0, 8, b"ca/b\0wc\0"));

    let wire = |which: u8, features: u64, bytes: &[u8]| {
        let mut out = features.to_le_bytes().to_vec();
        out.push(which);
        out.extend_from_slice(bytes);
        out
    };
    save("wire", "client-hello", &wire(0, 0, &hello.encode()));
    save("wire", "server-hello", &wire(0, 0, &ServerHello { version: 4, features: all }.encode()));
    save("wire", "message", &wire(1, 0, &Message { kind: 2, code: 2, text: xs_wire::hello::version_mismatch(9, 4) }.encode()));
    let record = ErrorRecord { code: 23, receiver: true, path: Some(b"a/b".to_vec()), errno: Some(13), text: "no".into() };
    save("wire", "record", &wire(1, 0, &record.encode()));
    let event = OutputEvent {
        code: b">f+++++++++".to_vec(),
        path: b"a".to_vec(),
        source: b"/src/a".to_vec(),
        kind: 1,
        size: 5,
        bytes: 5,
        digest: Some([7; 16]),
        ..OutputEvent::default()
    };
    save("wire", "output", &wire(2, feature::HLINK, &event.encode_with(feature::HLINK, true).payload));
    let acknowledged = feature::PROGRESS_ACK | feature::STAGE_METRICS;
    save("wire", "progress", &wire(3, acknowledged, &ProgressAck { bytes: 300, files: 2, writing_ns: 9, completed_bytes: 0 }.encode(acknowledged).payload));
    let ids = [xs_wire::idmap::Entry { kind: 0, id: 1000, name: b"alice".to_vec() }];
    save("wire", "ids", &wire(4, 0, &xs_wire::idmap::encode(&ids).payload));
    let mut prefix = Encoder::new();
    ResumePrefix { size: 4096, sum: [1, 2, 0, 0] }.put(&mut prefix, xs_wire::algorithms::FileDigest::Xxh3_128);
    save("wire", "prefix", &wire(5, 0, &prefix.into_bytes()));
    let mut entry = Encoder::new();
    let folder = std::env::temp_dir();
    xs_browse::server::stat(&folder, true).unwrap().put(&mut entry);
    save("wire", "browse-entry", &wire(6, 0, &entry.into_bytes()));
    let mut space = Encoder::new();
    xs_browse::server::statfs(&folder).unwrap().put(&mut space);
    save("wire", "browse-space", &wire(7, 0, &space.into_bytes()));
    save("wire", "frames", &wire(8, 0, &every[HEADER..]));
}

fn payload(features: u64, which: u8, bytes: &[u8]) -> Vec<u8> {
    let mut out = header(features, 0);
    out.push(which);
    out.extend_from_slice(bytes);
    out
}

fn frames(mut stream: &[u8]) -> Vec<Frame> {
    let mut frames = Vec::new();
    while let Ok(Some(frame)) = xs_wire::read_frame(&mut stream) {
        frames.push(frame);
    }
    frames
}
