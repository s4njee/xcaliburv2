use std::path::PathBuf;

use super::*;
use crate::{format, read};

/// Silence: 100 frames of 128 kbit/s at 44.1 kHz.
fn mp3() -> Vec<u8> {
    let mut frame = vec![0xff, 0xfb, 0x90, 0x00];
    frame.resize(417, 0);
    frame.repeat(100)
}

/// An ID3v2.3 tag with one frame nobody here knows, and the title in Latin-1.
fn old_tag() -> Vec<u8> {
    let frame =
        |id: &[u8], body: &[u8]| [id, &(body.len() as u32).to_be_bytes(), &[0, 0], body].concat();
    let frames = [
        frame(b"TIT2", b"\0Old title"),
        frame(b"TPE1", b"\0Band"),
        frame(b"PRIV", b"someone\0secret"),
    ]
    .concat();
    let len = frames.len() as u32;
    let safe = [21, 14, 7, 0].map(|shift| (len >> shift & 0x7f) as u8);
    [&b"ID3\x03\0\0"[..], &safe, &frames].concat()
}

fn old_end() -> Vec<u8> {
    let mut tag = b"TAGOld title".to_vec();
    tag.resize(128, 0);
    tag
}

fn everything() -> SongChange {
    SongChange {
        title: Some("Ünïcode ✓".into()),
        artist: Some("Someone else".into()),
        album: Some("Record".into()),
        track: Some(Some(7)),
        year: Some(Some(1999)),
    }
}

fn edit(path: &Path, change: &Change) -> anyhow::Result<()> {
    let mut file = File::options().read(true).write(true).open(path)?;
    apply(&mut file, change)
}

fn song_at(path: &Path) -> Song {
    let format = format(&path.to_string_lossy(), None).unwrap();
    match details(path, format) {
        Some(Details::Song(song)) => song,
        other => panic!("{path:?}: {other:?}"),
    }
}

/// Change everything, then take the title and year out again. The sound must stay as it was.
fn check_song(path: &Path) {
    let length = read(path, Format::Audio).duration_ms;
    edit(path, &Change::Song(everything())).unwrap_or_else(|e| panic!("{path:?}: {e:#}"));
    let mut want = Song::default();
    update(&mut want, &everything());
    assert_eq!(song_at(path), want, "{path:?}");
    let change = SongChange {
        title: Some("  ".into()),
        year: Some(None),
        ..SongChange::default()
    };
    edit(path, &Change::Song(change)).unwrap_or_else(|e| panic!("{path:?}: {e:#}"));
    want.title.clear();
    want.year = None;
    assert_eq!(song_at(path), want, "{path:?}");
    assert_eq!(read(path, Format::Audio).duration_ms, length, "{path:?}");
}

#[test]
fn songs_with_and_without_tags() {
    let temp = tempfile::tempdir().unwrap();
    for (name, contents) in [
        ("plain.mp3", mp3()),
        ("new.mp3", [old_tag(), mp3()].concat()),
        ("both.mp3", [old_tag(), mp3(), old_end()].concat()),
        ("old.mp3", [mp3(), old_end()].concat()),
    ] {
        let path = temp.path().join(name);
        std::fs::write(&path, contents).unwrap();
        check_song(&path);
        let after = std::fs::read(&path).unwrap();
        let sound = mp3();
        assert!(after.windows(sound.len()).any(|part| part == sound));
    }
}

#[test]
fn a_song_keeps_its_other_tags_and_its_version() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("a.mp3");
    std::fs::write(&path, [old_tag(), mp3(), old_end()].concat()).unwrap();
    let change = SongChange {
        album: Some("Record".into()),
        year: Some(Some(2001)),
        ..SongChange::default()
    };
    edit(&path, &Change::Song(change)).unwrap();
    let after = std::fs::read(&path).unwrap();
    assert!(after.starts_with(b"ID3\x03"));
    let has = |text: &[u8]| after.windows(text.len()).any(|part| part == text);
    assert!(has(b"someone\0secret"));
    assert!(has(b"TYER"), "ID3v2.3 has no TDRC");
    let song = song_at(&path);
    assert_eq!((&*song.title, &*song.artist), ("Old title", "Band"));
    assert_eq!((&*song.album, song.year), ("Record", Some(2001)));
}

#[test]
fn what_is_not_a_song_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("a.mp3");
    for contents in [
        b"not a song at all".to_vec(),
        [b"OggS".to_vec(), mp3()].concat(),
    ] {
        std::fs::write(&path, &contents).unwrap();
        assert_eq!(details(&path, Format::Audio), None);
        edit(&path, &Change::Song(everything())).unwrap_err();
        assert!(std::fs::read(&path).unwrap() == contents);
    }
}

fn photo(folder: &Path, name: &str) -> PathBuf {
    let path = folder.join(name);
    let mut picture = ::image::RgbImage::new(40, 30);
    for (x, y, pixel) in picture.enumerate_pixels_mut() {
        *pixel = ::image::Rgb([x as u8 * 6, y as u8 * 8, 90]);
    }
    picture.save(&path).unwrap();
    path
}

fn date(text: &str) -> DateTime {
    text.parse().unwrap()
}

/// A block as a camera writes it.
fn exif_block(little: bool, fields: &[(exif::Tag, &str)]) -> Vec<u8> {
    let fields: Vec<_> = fields
        .iter()
        .map(|(tag, text)| exif::Field {
            tag: *tag,
            ifd_num: exif::In::PRIMARY,
            value: exif::Value::Ascii(vec![text.as_bytes().to_vec()]),
        })
        .collect();
    let mut writer = exif::experimental::Writer::new();
    fields.iter().for_each(|field| writer.push_field(field));
    let mut out = std::io::Cursor::new(Vec::new());
    writer.write(&mut out, little).unwrap();
    out.into_inner()
}

fn with_exif(photo: &[u8], block: &[u8]) -> Vec<u8> {
    let len = (block.len() + 8) as u16;
    [
        &photo[..2],
        &[0xff, 0xe1],
        &len.to_be_bytes(),
        b"Exif\0\0",
        block,
        &photo[2..],
    ]
    .concat()
}

fn text(path: &Path, tag: exif::Tag) -> Option<String> {
    let mut file = std::io::BufReader::new(File::open(path).unwrap());
    let exif = exif::Reader::new().read_from_container(&mut file).ok()?;
    let field = exif.get_field(tag, exif::In::PRIMARY)?;
    Some(field.display_value().to_string())
}

#[test]
fn a_date_is_added_and_changed() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["a.jpg", "a.png"] {
        let path = photo(temp.path(), name);
        let pixels = ::image::open(&path).unwrap();
        assert_eq!(details(&path, Format::Image), Some(Details::Photo(None)));
        let mut size = 0;
        for when in ["2001-02-03T04:05:06", "1999-12-31T23:59:59"] {
            edit(&path, &Change::Taken(date(when))).unwrap();
            assert_eq!(
                details(&path, Format::Image),
                Some(Details::Photo(Some(date(when))))
            );
            let now = std::fs::metadata(&path).unwrap().len();
            assert!(size == 0 || size == now, "changed where it stands");
            size = now;
        }
        assert!(::image::open(&path).unwrap() == pixels);
        assert!(read(&path, Format::Image).taken.is_some());
    }
}

#[test]
fn a_photo_keeps_its_other_details() {
    let temp = tempfile::tempdir().unwrap();
    let path = photo(temp.path(), "a.jpg");
    let plain = std::fs::read(&path).unwrap();
    use exif::Tag;
    for little in [true, false] {
        for old in [None, Some("2020:01:01 01:01:01"), Some("unknown")] {
            for digitized in ["2020:01:01 01:01:01", "2021:01:01 01:01:01"] {
                let mut fields = vec![
                    (Tag::Make, "Maker"),
                    (Tag::DateTimeDigitized, digitized),
                    (Tag::LensModel, "A lens"),
                ];
                fields.extend(old.map(|old| (Tag::DateTimeOriginal, old)));
                std::fs::write(&path, with_exif(&plain, &exif_block(little, &fields))).unwrap();
                edit(&path, &Change::Taken(date("2005-06-07T08:09:10"))).unwrap();
                assert_eq!(text(&path, Tag::Make).unwrap(), "\"Maker\"");
                assert_eq!(text(&path, Tag::LensModel).unwrap(), "\"A lens\"");
                assert_eq!(
                    text(&path, Tag::DateTimeOriginal).unwrap(),
                    "2005-06-07 08:09:10"
                );
                // The other date goes along only if it was the same.
                let along = old == Some(digitized);
                assert_eq!(
                    text(&path, Tag::DateTimeDigitized).unwrap() == "2005-06-07 08:09:10",
                    along
                );
                ::image::open(&path).unwrap();
            }
        }
    }
}

#[test]
fn damaged_photos_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let path = photo(temp.path(), "a.jpg");
    let plain = std::fs::read(&path).unwrap();
    let change = Change::Taken(date("2005-06-07T08:09:10"));
    let block = exif_block(
        true,
        &[(exif::Tag::DateTimeOriginal, "2020:01:01 01:01:01")],
    );
    let good = with_exif(&plain, &block);
    // Cut anywhere in the header, or with any byte of the block wrong: an error or a good
    // result, never a panic.
    for cut in 0..block.len() + 12 {
        std::fs::write(&path, &good[..cut]).unwrap();
        edit(&path, &change).unwrap_err();
    }
    for at in 12..12 + block.len() {
        let mut bad = good.clone();
        bad[at] ^= 0xff;
        std::fs::write(&path, bad).unwrap();
        let _ = edit(&path, &change);
    }
}

#[test]
fn a_photo_turns_and_nothing_else_changes() {
    let temp = tempfile::tempdir().unwrap();
    let path = photo(temp.path(), "a.jpg");
    let plain = std::fs::read(&path).unwrap();
    let scan = |bytes: &[u8]| {
        let at = bytes.windows(2).rposition(|b| b == [0xff, 0xda]).unwrap();
        bytes[at..].to_vec()
    };
    let up = |path: &Path| orientation(&mut File::open(path).unwrap());
    let right = Change::Turn { right: true };
    let left = Change::Turn { right: false };
    let details = [
        (exif::Tag::Make, "Maker"),
        (exif::Tag::DateTimeOriginal, "2020:01:01 01:01:01"),
    ];
    let blocks = [true, false].map(|little| with_exif(&plain, &exif_block(little, &details)));
    for (made, bytes) in [&plain, &blocks[0], &blocks[1]].into_iter().enumerate() {
        std::fs::write(&path, bytes).unwrap();
        for want in [6, 3, 8, 1] {
            edit(&path, &right).unwrap();
            assert_eq!(up(&path), Some(want));
            let now = std::fs::read(&path).unwrap();
            assert_eq!(
                scan(&now),
                scan(bytes),
                "not one bit of the picture changed"
            );
            ::image::open(&path).unwrap();
            if made > 0 {
                assert_eq!(text(&path, exif::Tag::Make).unwrap(), "\"Maker\"");
                let taken = text(&path, exif::Tag::DateTimeOriginal).unwrap();
                assert_eq!(taken, "2020-01-01 01:01:01");
            }
        }
        let len = std::fs::metadata(&path).unwrap().len();
        for want in [8, 3] {
            edit(&path, &left).unwrap();
            assert_eq!(up(&path), Some(want));
        }
        let now = std::fs::metadata(&path).unwrap().len();
        assert_eq!(now, len, "only the first turn adds anything");
    }
    for orientation in 1..=8 {
        let other = taken::turned(orientation, true);
        assert_ne!(other, orientation);
        assert_eq!(taken::turned(other, false), orientation);
    }

    let png = photo(temp.path(), "a.png");
    let before = std::fs::read(&png).unwrap();
    edit(&png, &right).unwrap_err();
    assert!(std::fs::read(&png).unwrap() == before);
    let good = &blocks[0];
    for at in 12..12 + exif_block(true, &details).len() {
        let mut bad = good.clone();
        bad[at] ^= 0xff;
        std::fs::write(&path, bad).unwrap();
        let _ = edit(&path, &right);
    }
}

/// Files made by other programs: `XX_META_SAMPLES=folder`.
#[test]
#[ignore = "needs a folder of samples"]
fn samples() {
    let folder = std::env::var_os("XX_META_SAMPLES").unwrap();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match format(&path.to_string_lossy(), None) {
            Some(Format::Audio) if details(&path, Format::Audio).is_none() => {
                println!("{path:?} is refused");
            }
            Some(Format::Audio) => check_song(&path),
            Some(Format::Image) => {
                let when = date("2005-06-07T08:09:10");
                let result = edit(&path, &Change::Taken(when));
                println!("{path:?}: {result:?} {:?}", details(&path, Format::Image));
            }
            _ => {}
        }
    }
}
