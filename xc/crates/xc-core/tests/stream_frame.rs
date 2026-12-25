//! Compressing in frames, and reading from the middle.

use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::process::{Command, Stdio};
use xc_core::ErrorKind;
use xc_core::codec::Filter;
use xc_core::stream::frame::{
    FrameRecord, FrameSettings, FrameTable, FramedEncoder, SeekableDecoder,
};

const FRAME: usize = 10_000;

/// Text that compresses, but not to nothing.
fn sample(len: usize) -> Vec<u8> {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(b"some words ");
        out.extend_from_slice(&state.to_le_bytes()[..3]);
    }
    out.truncate(len);
    out
}

fn settings(filter: Filter, threads: usize) -> FrameSettings {
    let mut settings = FrameSettings::new(filter);
    settings.frame_size = Some(FRAME);
    settings.threads = Some(threads);
    settings
}

fn encode(input: &[u8], settings: FrameSettings) -> (Vec<u8>, FrameTable) {
    let mut encoder = FramedEncoder::new(Vec::new(), settings).unwrap();
    encoder.write_all(input).unwrap();
    encoder.finish().unwrap()
}

/// What the stock tool makes of `stream`. `None` when it isn't installed.
fn stock(filter: Filter, stream: &[u8]) -> Option<Vec<u8>> {
    let name = if filter == Filter::Zstd { "zstd" } else { "xz" };
    let mut child = Command::new(name)
        .arg("-dc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut input = child.stdin.take().unwrap();
    let stream = stream.to_vec();
    let feed = std::thread::spawn(move || input.write_all(&stream));
    let output = child.wait_with_output().unwrap();
    feed.join().unwrap().unwrap();
    assert!(output.status.success(), "{name} refused the stream");
    Some(output.stdout)
}

const FILTERS: [Filter; 2] = [Filter::Zstd, Filter::Xz];

#[test]
fn any_reader_takes_the_stream_and_threads_do_not_change_it() {
    for filter in FILTERS {
        for len in [0, 1, FRAME, FRAME + 1, 10 * FRAME + 5] {
            let input = sample(len);
            let (stream, table) = encode(&input, settings(filter, 1));
            let (again, same) = encode(&input, settings(filter, 7));
            assert!(stream == again && table == same, "{filter:?} {len}");
            let mut decoded = Vec::new();
            filter
                .reader(&stream[..])
                .unwrap()
                .read_to_end(&mut decoded)
                .unwrap();
            assert!(decoded == input, "{filter:?} {len}");
            if let Some(decoded) = stock(filter, &stream) {
                assert!(decoded == input, "{filter:?} {len}");
            }
        }
    }
}

#[test]
fn the_table_says_where_every_frame_is() {
    let input = sample(5 * FRAME + 17);
    for filter in FILTERS {
        let (stream, table) = encode(&input, settings(filter, 3));
        assert_eq!(table.uncompressed_size(), input.len() as u64);
        let sizes: Vec<_> = table
            .frames()
            .iter()
            .map(|frame| frame.uncompressed_size as usize)
            .collect();
        assert_eq!(sizes, [FRAME, FRAME, FRAME, FRAME, FRAME, 17]);
        // The one in the stream is the same, and so is one that was stored elsewhere.
        let read = FrameTable::read(&mut Cursor::new(&stream), filter).unwrap();
        assert_eq!(read.as_ref(), Some(&table), "{filter:?}");
        let json = serde_json::to_string(&table).unwrap();
        assert_eq!(serde_json::from_str::<FrameTable>(&json).unwrap(), table);
        if filter == Filter::Zstd {
            // Every frame stands alone.
            for frame in table.frames() {
                let range = frame.compressed();
                let alone = &stream[range.start as usize..range.end as usize];
                let range = frame.uncompressed();
                assert_eq!(
                    zstd::decode_all(alone).unwrap(),
                    input[range.start as usize..range.end as usize]
                );
            }
        }
    }
}

#[test]
fn frames_end_where_asked_and_have_their_own_level() {
    let input: String = (0..3000u32)
        .map(|n| format!("{} {}\n", n * n % 977, n * 31 % 1013))
        .collect();
    let input = input.as_bytes();
    for filter in FILTERS {
        let write = |threads| {
            let mut encoder = FramedEncoder::new(Vec::new(), settings(filter, threads)).unwrap();
            encoder.cut().unwrap();
            encoder.write_all(&input[..300]).unwrap();
            encoder.cut().unwrap();
            encoder.cut().unwrap();
            encoder.set_level(1).unwrap();
            encoder.write_all(&input[..FRAME]).unwrap();
            encoder.cut().unwrap();
            let high = if filter == Filter::Zstd { 19 } else { 9 };
            encoder.set_level(high).unwrap();
            encoder.write_all(&input[..FRAME]).unwrap();
            assert_eq!(encoder.uncompressed_bytes(), 300 + 2 * FRAME as u64);
            assert_eq!(
                encoder.set_level(99).unwrap_err().kind(),
                &ErrorKind::InvalidRequest
            );
            encoder.finish().unwrap()
        };
        let (stream, table) = write(1);
        assert!(write(6).0 == stream, "{filter:?}");
        let sizes: Vec<_> = table.frames().iter().map(|f| f.uncompressed_size).collect();
        assert_eq!(sizes, [300, FRAME as u64, FRAME as u64], "{filter:?}");
        assert!(
            table.frames()[1].compressed_size > table.frames()[2].compressed_size,
            "{filter:?}: both frames have the same contents, at the lowest level and a high one"
        );
        let mut decoded = Vec::new();
        SeekableDecoder::open(Cursor::new(stream), filter)
            .unwrap()
            .read_to_end(&mut decoded)
            .unwrap();
        assert!(decoded == [&input[..300], &input[..FRAME], &input[..FRAME]].concat());
    }
}

#[test]
fn a_read_decodes_only_the_frames_it_touches() {
    let input = sample(20 * FRAME + 50);
    for filter in FILTERS {
        let (stream, _) = encode(&input, settings(filter, 2));
        for (start, len, frames) in [
            (0, 10, 1),
            (FRAME * 7, FRAME, 1),
            (FRAME * 7 - 1, 2, 2),
            (FRAME * 19 + 30, FRAME, 2),
            (input.len() - 1, 1, 1),
        ] {
            let mut decoder = SeekableDecoder::open(Cursor::new(stream.clone()), filter).unwrap();
            assert_eq!(
                decoder.seek(SeekFrom::Start(start as u64)).unwrap(),
                start as u64
            );
            let mut read = vec![0; len];
            decoder.read_exact(&mut read).unwrap();
            assert!(read == input[start..start + len], "{filter:?} {start}");
            assert_eq!(decoder.frames_decoded(), frames, "{filter:?} {start}");
        }
    }
}

#[test]
fn it_keeps_as_many_frames_as_asked() {
    let input = sample(4 * FRAME);
    let (stream, _) = encode(&input, settings(Filter::Zstd, 1));
    for (keep, decoded) in [(0, 6), (1, 6), (3, 3)] {
        let mut decoder = SeekableDecoder::open(Cursor::new(stream.clone()), Filter::Zstd)
            .unwrap()
            .keep(keep);
        for _ in 0..2 {
            for frame in 0..3 {
                decoder
                    .seek(SeekFrom::Start((frame * FRAME) as u64))
                    .unwrap();
                let mut read = [0; 100];
                decoder.read_exact(&mut read).unwrap();
                assert!(read == input[frame * FRAME..][..100]);
            }
        }
        assert_eq!(decoder.frames_decoded(), decoded, "keeping {keep}");
    }
}

#[test]
fn damage_stays_in_its_frame() {
    let input = sample(6 * FRAME);
    for filter in FILTERS {
        let (mut stream, table) = encode(&input, settings(filter, 1));
        let hurt = table.frames()[2].compressed();
        stream[(hurt.start + hurt.end) as usize / 2] ^= 0x55;
        // The end and the start are gone too: the table is known from elsewhere.
        let end = table.frames()[5].compressed().end as usize;
        stream.truncate(end);
        if filter == Filter::Xz {
            stream[..12].fill(0);
        }
        let mut decoder = SeekableDecoder::with_table(Cursor::new(stream), table.clone()).unwrap();
        for (at, frame) in table.frames().iter().enumerate() {
            decoder
                .seek(SeekFrom::Start(frame.uncompressed_offset))
                .unwrap();
            let mut read = vec![0; FRAME];
            let result = decoder.read_exact(&mut read);
            if at == 2 {
                assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
            } else {
                result.unwrap();
                assert!(read == input[at * FRAME..][..FRAME], "{filter:?} {at}");
            }
        }
    }
}

#[test]
fn a_stream_without_a_table_is_read_from_its_start() {
    let input = sample(3 * FRAME);
    let plain_zstd = zstd::encode_all(&input[..], 3).unwrap();
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
    gzip.write_all(&input).unwrap();
    for (filter, stream) in [
        (Filter::Zstd, plain_zstd),
        (Filter::Gzip, gzip.finish().unwrap()),
        (Filter::None, input.clone()),
    ] {
        let mut decoder = SeekableDecoder::open(Cursor::new(stream), filter).unwrap();
        assert_eq!(decoder.table().is_some(), filter == Filter::None);
        for at in [2 * FRAME, 5, input.len() - 10] {
            decoder.seek(SeekFrom::Start(at as u64)).unwrap();
            let mut read = [0; 10];
            decoder.read_exact(&mut read).unwrap();
            assert!(read == input[at..][..10], "{filter:?} {at}");
        }
        assert_eq!(
            decoder.seek(SeekFrom::End(-3)).unwrap(),
            input.len() as u64 - 3
        );
        let mut rest = Vec::new();
        decoder.read_to_end(&mut rest).unwrap();
        assert!(rest == input[input.len() - 3..], "{filter:?}");
        // Past the end there is nothing, as in a file.
        decoder.seek(SeekFrom::End(10)).unwrap();
        assert_eq!(decoder.read(&mut [0; 4]).unwrap(), 0);
        assert!(decoder.seek(SeekFrom::Start(0)).is_ok());
        assert!(decoder.seek(SeekFrom::Current(-1)).is_err());
    }
}

#[test]
fn an_xz_file_from_elsewhere_has_a_table_too() {
    let input = sample(200_000);
    let mut encoder = xz2::write::XzEncoder::new(Vec::new(), 6);
    encoder.write_all(&input).unwrap();
    let mut decoder =
        SeekableDecoder::open(Cursor::new(encoder.finish().unwrap()), Filter::Xz).unwrap();
    assert_eq!(decoder.table().unwrap().frames().len(), 1);
    decoder.seek(SeekFrom::Start(150_000)).unwrap();
    let mut read = [0; 100];
    decoder.read_exact(&mut read).unwrap();
    assert!(read == input[150_000..150_100]);
}

#[test]
fn a_table_that_does_not_add_up_is_refused() {
    let frame = |compressed_offset, uncompressed_offset| FrameRecord {
        compressed_offset,
        compressed_size: 10,
        uncompressed_offset,
        uncompressed_size: 100,
    };
    assert!(FrameTable::new(Filter::Zstd, vec![frame(0, 0), frame(10, 100)]).is_ok());
    for frames in [
        vec![frame(0, 5)],
        vec![frame(0, 0), frame(11, 100)],
        vec![frame(0, 0), frame(10, 99)],
        vec![frame(u64::MAX - 3, 0)],
        vec![FrameRecord {
            uncompressed_size: 1 << 50,
            ..frame(0, 0)
        }],
    ] {
        let error = FrameTable::new(Filter::Zstd, frames).unwrap_err();
        assert!(matches!(error.kind(), ErrorKind::Corrupt { .. }));
    }
    // Neither does one with frames of other sizes give anything but an error.
    let input = sample(2 * FRAME);
    for filter in FILTERS {
        let (stream, table) = encode(&input, settings(filter, 1));
        let mut frames = table.frames().to_vec();
        frames[0].uncompressed_size -= 1;
        frames[1].uncompressed_offset -= 1;
        let wrong = FrameTable::new(filter, frames).unwrap();
        let mut decoder = SeekableDecoder::with_table(Cursor::new(stream), wrong).unwrap();
        assert!(decoder.read(&mut [0; 10]).is_err(), "{filter:?}");
    }
}

#[test]
fn settings_that_make_no_sense_are_refused() {
    let refused = |settings| {
        FramedEncoder::new(Vec::new(), settings)
            .err()
            .unwrap()
            .kind()
            .clone()
    };
    assert_eq!(
        refused(FrameSettings::new(Filter::Gzip)),
        ErrorKind::UnsupportedFormat
    );
    let mut wrong = FrameSettings::new(Filter::Zstd);
    wrong.frame_size = Some(0);
    assert_eq!(refused(wrong), ErrorKind::InvalidRequest);
    wrong.frame_size = None;
    wrong.threads = Some(0);
    assert_eq!(refused(wrong), ErrorKind::InvalidRequest);
}

#[test]
fn a_memory_limit_changes_the_threads_and_not_frames_of_a_given_size() {
    let data: Vec<u8> = (0..3_000_000u32)
        .map(|n| (n.wrapping_mul(n) >> 13) as u8)
        .collect();
    for filter in [Filter::Zstd, Filter::Xz] {
        let make = |frame_size, memory, threads| {
            let mut settings = FrameSettings::new(filter);
            settings.frame_size = frame_size;
            settings.memory = memory;
            settings.threads = threads;
            let mut encoder = FramedEncoder::new(Vec::new(), settings).unwrap();
            encoder.write_all(&data).unwrap();
            encoder.finish().unwrap()
        };
        let (usual, _) = make(Some(500_000), None, None);
        for memory in [1, 100 << 20, 1 << 30] {
            assert!(make(Some(500_000), Some(memory), Some(3)).0 == usual);
        }
        // Without a size, little memory means small frames.
        assert_eq!(make(None, None, None).1.frames().len(), 1);
        assert!(make(None, Some(20 << 20), None).1.frames().len() > 1);
    }
}

#[test]
fn a_paused_encoder_waits() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;
    use xc_core::cancel::{CancelToken, scope};

    let data = vec![7u8; 100_000];
    let make = |token: &CancelToken, written: &AtomicU64| {
        scope(token, || {
            let mut settings = FrameSettings::new(Filter::Zstd);
            settings.frame_size = Some(10_000);
            let mut tar = xc_core::stream::tar::TarWriter::new(
                FramedEncoder::new(Vec::new(), settings).unwrap(),
            );
            for number in 0..40 {
                tar.append_bytes(format!("{number}"), &data).unwrap();
                written.fetch_add(1, Ordering::SeqCst);
            }
            tar.finish().unwrap().finish().unwrap().0
        })
    };
    let usual = make(&CancelToken::new(), &AtomicU64::new(0));
    let (token, written) = (CancelToken::new(), AtomicU64::new(0));
    token.pause();
    std::thread::scope(|threads| {
        let job = threads.spawn(|| make(&token, &written));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(written.load(Ordering::SeqCst), 0);
        token.resume();
        while written.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        token.pause();
        std::thread::sleep(Duration::from_millis(100));
        let before = written.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(written.load(Ordering::SeqCst), before);
        token.resume();
        assert!(job.join().unwrap() == usual);
    });
}
