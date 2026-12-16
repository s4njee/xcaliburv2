//! The colour a MP4 or QuickTime file declares for its video track, read from the file itself
//! (MAC-Z6): the `colr` box of the track's sample entry (`nclx`, or QuickTime's `nclc`), and
//! where that leaves a value unspecified, the HEVC stream's own header (the SPS's VUI, in the
//! `hvcC` box), as AVFoundation reads it.
//!
//! FFprobe normally reports the same. Homebrew's FFmpeg 9.0.2 doesn't: told to tag an HLG encode,
//! it writes a `colr` box saying "unspecified" and then believes that box over the stream, so the
//! clip loses its HDR label (measured 2026-12-16). Only the boxes on the way are read, each with a
//! size limit, so a large or broken file costs a few reads.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// What the container says, as FFmpeg names it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Colour {
    pub primaries: Option<&'static str>,
    pub transfer: Option<&'static str>,
    pub matrix: Option<&'static str>,
    pub range: Option<&'static str>,
}

/// The biggest container box read into memory (`moov` holds every sample's table).
const MOOV_LIMIT: u64 = 64 << 20;

/// The video track's colour, or None when the file isn't ISO-BMFF or declares none.
pub fn read(path: &Path) -> Option<Colour> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let moov = find_top(&mut file, len, *b"moov")?;
    from_moov(&moov)
}

/// The facts AVFoundation needs to convert a movie without FFprobe (MAC-Z5).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Movie {
    pub duration_ms: Option<u64>,
    /// The video track's display size, after a 90° or 270° rotation.
    pub dimensions: Option<(u32, u32)>,
    /// The video sample entry's four-character code, such as `hvc1`.
    pub codec: Option<[u8; 4]>,
    pub has_audio: bool,
    pub colour: Option<Colour>,
}

/// A MP4 or QuickTime file's duration, video size and codec, or None when it isn't one.
pub(crate) fn movie(path: &Path) -> Option<Movie> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let moov = find_top(&mut file, len, *b"moov")?;
    let mut movie = Movie {
        duration_ms: child(&moov, b"mvhd").and_then(duration_ms),
        colour: from_moov(&moov),
        ..Movie::default()
    };
    for (_, trak) in boxes(&moov).filter(|(kind, _)| kind == b"trak") {
        let Some(mdia) = child(trak, b"mdia") else {
            continue;
        };
        match child(mdia, b"hdlr").and_then(|h| h.get(8..12)) {
            Some(b"soun") => movie.has_audio = true,
            Some(b"vide") if movie.codec.is_none() => {
                movie.dimensions = child(trak, b"tkhd").and_then(display_size);
                movie.codec = (|| {
                    let stsd = child(child(child(mdia, b"minf")?, b"stbl")?, b"stsd")?;
                    boxes(stsd.get(8..)?).next().map(|(kind, _)| kind)
                })();
            }
            _ => {}
        }
    }
    Some(movie)
}

/// `mvhd`: version 0 has 32-bit times, version 1 64-bit; the timescale sits between.
fn duration_ms(mvhd: &[u8]) -> Option<u64> {
    let (scale, duration) = if *mvhd.first()? == 1 {
        let scale = u32::from_be_bytes(mvhd.get(20..24)?.try_into().ok()?);
        (
            scale,
            u64::from_be_bytes(mvhd.get(24..32)?.try_into().ok()?),
        )
    } else {
        let scale = u32::from_be_bytes(mvhd.get(12..16)?.try_into().ok()?);
        let duration = u32::from_be_bytes(mvhd.get(16..20)?.try_into().ok()?);
        (scale, u64::from(duration))
    };
    // All ones means "unknown" in either version.
    (scale > 0 && duration != u64::MAX && duration != u64::from(u32::MAX))
        .then(|| u64::try_from(u128::from(duration) * 1000 / u128::from(scale)).ok())
        .flatten()
}

/// `tkhd` ends with the 3×3 matrix and the 16.16 width and height.
fn display_size(tkhd: &[u8]) -> Option<(u32, u32)> {
    let end = tkhd.len().checked_sub(8)?;
    let width = u32::from_be_bytes(tkhd.get(end..end + 4)?.try_into().ok()?) >> 16;
    let height = u32::from_be_bytes(tkhd.get(end + 4..end + 8)?.try_into().ok()?) >> 16;
    let matrix = tkhd.get(end.checked_sub(36)?..end)?;
    // A quarter turn puts the scale in b and c instead of a and d.
    let turned = matrix[..4] == [0; 4] && matrix[4..8] != [0; 4];
    (width > 0 && height > 0).then_some(if turned {
        (height, width)
    } else {
        (width, height)
    })
}

/// The body of the top-level box `kind`, walking the file's boxes by their sizes.
fn find_top(file: &mut File, len: u64, kind: [u8; 4]) -> Option<Vec<u8>> {
    let mut at = 0u64;
    while at + 8 <= len {
        file.seek(SeekFrom::Start(at)).ok()?;
        let mut head = [0u8; 16];
        file.read_exact(&mut head[..8]).ok()?;
        let mut size = u64::from(u32::from_be_bytes(head[..4].try_into().ok()?));
        let mut header = 8;
        if size == 1 {
            file.read_exact(&mut head[8..16]).ok()?;
            size = u64::from_be_bytes(head[8..16].try_into().ok()?);
            header = 16;
        } else if size == 0 {
            size = len - at;
        }
        if size < header || at.checked_add(size)? > len {
            return None;
        }
        if head[4..8] == kind {
            let body = size - header;
            if body > MOOV_LIMIT {
                return None;
            }
            let mut buf = vec![0u8; usize::try_from(body).ok()?];
            file.read_exact(&mut buf).ok()?;
            return Some(buf);
        }
        at += size;
    }
    None
}

/// The child boxes of `body`: (kind, contents).
fn boxes(mut body: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        if body.len() < 8 {
            return None;
        }
        let mut size = u32::from_be_bytes(body[..4].try_into().ok()?) as usize;
        let kind: [u8; 4] = body[4..8].try_into().ok()?;
        let mut header = 8;
        if size == 1 {
            size = usize::try_from(u64::from_be_bytes(body.get(8..16)?.try_into().ok()?)).ok()?;
            header = 16;
        } else if size == 0 {
            size = body.len();
        }
        if size < header || size > body.len() {
            return None;
        }
        let (this, rest) = body.split_at(size);
        body = rest;
        Some((kind, &this[header..]))
    })
}

fn child<'a>(body: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(body).find(|(k, _)| k == kind).map(|(_, b)| b)
}

fn from_moov(moov: &[u8]) -> Option<Colour> {
    boxes(moov)
        .filter(|(kind, _)| kind == b"trak")
        .find_map(|(_, trak)| {
            let mdia = child(trak, b"mdia")?;
            // hdlr: version and flags, pre_defined, then the handler type.
            let handler = child(mdia, b"hdlr")?.get(8..12)?;
            if handler != b"vide" {
                return None;
            }
            let stsd = child(child(child(mdia, b"minf")?, b"stbl")?, b"stsd")?;
            // stsd: version and flags, entry count, then the sample entries.
            let (_, entry) = boxes(stsd.get(8..)?).next()?;
            // A visual sample entry's own fields take 78 bytes before its child boxes.
            sample_entry(entry.get(78..)?)
        })
}

fn sample_entry(children: &[u8]) -> Option<Colour> {
    let boxed = colr(children);
    let coded = child(children, b"hvcC").and_then(hevc::colour);
    match (boxed, coded) {
        (Some(boxed), Some(coded)) => Some(Colour {
            primaries: boxed.primaries.or(coded.primaries),
            transfer: boxed.transfer.or(coded.transfer),
            matrix: boxed.matrix.or(coded.matrix),
            range: boxed.range.or(coded.range),
        }),
        (boxed, coded) => boxed.or(coded),
    }
}

fn colr(children: &[u8]) -> Option<Colour> {
    // An ICC profile (`prof`) may come first; only the coded colour (`nclx`, `nclc`) is read.
    boxes(children)
        .filter(|(kind, _)| kind == b"colr")
        .find_map(|(_, body)| {
            let (tag, rest) = body.split_at_checked(4)?;
            if !(tag == b"nclx" || tag == b"nclc") || rest.len() < 6 {
                return None;
            }
            let code = |i: usize| u16::from_be_bytes([rest[i], rest[i + 1]]);
            Some(Colour {
                primaries: primaries(code(0)),
                transfer: transfer(code(2)),
                matrix: matrix(code(4)),
                // nclx has a full-range bit; QuickTime's nclc is always video range.
                range: Some(match (tag, rest.get(6)) {
                    (b"nclx", Some(flags)) if flags & 0x80 != 0 => "pc",
                    _ => "tv",
                }),
            })
        })
}

/// The colour in an HEVC sequence parameter set's VUI (ITU-T H.265 §7.3.2.2, Annex E).
mod hevc {
    use super::{Colour, matrix, primaries, transfer};

    /// From an `hvcC` box's body: its first SPS's colour, if it says.
    pub(super) fn colour(hvcc: &[u8]) -> Option<Colour> {
        let mut at = 23;
        for _ in 0..*hvcc.get(22)? {
            let kind = hvcc.get(at)? & 0x3f;
            let count = u16::from_be_bytes(hvcc.get(at + 1..at + 3)?.try_into().ok()?);
            at += 3;
            for _ in 0..count {
                let len = usize::from(u16::from_be_bytes(hvcc.get(at..at + 2)?.try_into().ok()?));
                let nal = hvcc.get(at + 2..at + 2 + len)?;
                at += 2 + len;
                if kind == 33 {
                    return sps(nal);
                }
            }
        }
        None
    }

    /// Big-endian bit reader over an RBSP (emulation prevention bytes removed).
    struct Bits {
        data: Vec<u8>,
        at: usize,
    }

    impl Bits {
        fn bit(&mut self) -> Option<u32> {
            let byte = *self.data.get(self.at / 8)?;
            let bit = (byte >> (7 - self.at % 8)) & 1;
            self.at += 1;
            Some(u32::from(bit))
        }

        fn bits(&mut self, n: u32) -> Option<u32> {
            (0..n).try_fold(0, |v, _| Some((v << 1) | self.bit()?))
        }

        fn skip(&mut self, n: usize) -> Option<()> {
            self.at += n;
            (self.at <= self.data.len() * 8).then_some(())
        }

        /// ue(v): Exp-Golomb.
        fn ue(&mut self) -> Option<u32> {
            let mut zeros = 0;
            while self.bit()? == 0 {
                zeros += 1;
                if zeros > 31 {
                    return None;
                }
            }
            Some((1u32 << zeros) - 1 + self.bits(zeros)?)
        }

        fn se(&mut self) -> Option<i64> {
            let v = i64::from(self.ue()?);
            Some(if v % 2 == 1 { (v + 1) / 2 } else { -(v / 2) })
        }
    }

    fn sps(nal: &[u8]) -> Option<Colour> {
        // The NAL header's two bytes, then the payload without emulation prevention bytes.
        let mut data = Vec::with_capacity(nal.len());
        let mut zeros = 0;
        for &b in nal.get(2..)? {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            data.push(b);
        }
        let r = &mut Bits { data, at: 0 };
        r.skip(4)?; // sps_video_parameter_set_id
        let max_sub_layers = r.bits(3)? as usize;
        r.skip(1)?;
        profile_tier_level(r, max_sub_layers)?;
        r.ue()?; // sps_seq_parameter_set_id
        if r.ue()? == 3 {
            r.skip(1)?;
        }
        r.ue()?;
        r.ue()?; // picture size
        if r.bit()? == 1 {
            for _ in 0..4 {
                r.ue()?; // conformance window
            }
        }
        r.ue()?;
        r.ue()?; // bit depths
        let poc_lsb_bits = r.ue()? + 4;
        let all_sub_layers = r.bit()? == 1;
        for _ in if all_sub_layers { 0 } else { max_sub_layers }..=max_sub_layers {
            r.ue()?;
            r.ue()?;
            r.ue()?;
        }
        for _ in 0..6 {
            r.ue()?; // coding and transform block sizes and depths
        }
        if r.bit()? == 1 && r.bit()? == 1 {
            scaling_list_data(r)?;
        }
        r.skip(2)?; // amp, sample_adaptive_offset
        if r.bit()? == 1 {
            r.skip(8)?;
            r.ue()?;
            r.ue()?;
            r.skip(1)?; // pcm
        }
        let sets = r.ue()? as usize;
        if sets > 64 {
            return None;
        }
        let mut deltas = Vec::with_capacity(sets);
        for i in 0..sets {
            let n = short_term_ref_pic_set(r, i, &deltas)?;
            deltas.push(n);
        }
        if r.bit()? == 1 {
            for _ in 0..r.ue()? {
                r.skip(poc_lsb_bits as usize + 1)?;
            }
        }
        r.skip(2)?; // temporal mvp, strong intra smoothing
        if r.bit()? == 0 {
            return None; // no VUI
        }
        if r.bit()? == 1 && r.bits(8)? == 255 {
            r.skip(32)?; // sample aspect ratio
        }
        if r.bit()? == 1 {
            r.skip(1)?; // overscan
        }
        if r.bit()? == 0 {
            return None; // no video signal type
        }
        r.skip(3)?; // video_format
        let full = r.bit()? == 1;
        let described = r.bit()? == 1;
        let code = |r: &mut Bits| r.bits(8).map(|c| c as u16);
        let (p, t, m) = if described {
            (code(r)?, code(r)?, code(r)?)
        } else {
            (2, 2, 2)
        };
        Some(Colour {
            primaries: primaries(p),
            transfer: transfer(t),
            matrix: matrix(m),
            range: Some(if full { "pc" } else { "tv" }),
        })
    }

    fn profile_tier_level(r: &mut Bits, max_sub_layers: usize) -> Option<()> {
        r.skip(96)?; // general profile, tier and level
        let mut present = Vec::with_capacity(max_sub_layers);
        for _ in 0..max_sub_layers {
            present.push((r.bit()? == 1, r.bit()? == 1));
        }
        if max_sub_layers > 0 {
            r.skip(2 * (8 - max_sub_layers))?;
        }
        for (profile, level) in present {
            if profile {
                r.skip(88)?;
            }
            if level {
                r.skip(8)?;
            }
        }
        Some(())
    }

    fn scaling_list_data(r: &mut Bits) -> Option<()> {
        for size in 0..4 {
            let step = if size == 3 { 3 } else { 1 };
            for _ in (0..6).step_by(step) {
                if r.bit()? == 0 {
                    r.ue()?;
                } else {
                    let coefs = 64.min(1 << (4 + (size << 1)));
                    if size > 1 {
                        r.se()?;
                    }
                    for _ in 0..coefs {
                        r.se()?;
                    }
                }
            }
        }
        Some(())
    }

    /// One st_ref_pic_set(idx) of the SPS; how many delta POCs it has.
    fn short_term_ref_pic_set(r: &mut Bits, idx: usize, previous: &[usize]) -> Option<usize> {
        if idx != 0 && r.bit()? == 1 {
            // Predicted from the set before it (in an SPS, delta_idx is always 1).
            r.skip(1)?;
            r.ue()?;
            let mut count = 0;
            for _ in 0..=*previous.get(idx - 1)? {
                let used = r.bit()? == 1;
                if used || r.bit()? == 1 {
                    count += 1;
                }
            }
            return Some(count);
        }
        let negative = r.ue()? as usize;
        let positive = r.ue()? as usize;
        if negative + positive > 32 {
            return None;
        }
        for _ in 0..negative + positive {
            r.ue()?;
            r.skip(1)?;
        }
        Some(negative + positive)
    }
}

/// ISO/IEC 23091-2 code points, under FFmpeg's names.
fn primaries(code: u16) -> Option<&'static str> {
    Some(match code {
        1 => "bt709",
        5 => "bt470bg",
        6 => "smpte170m",
        9 => "bt2020",
        11 => "smpte431",
        12 => "smpte432",
        _ => return None,
    })
}

fn transfer(code: u16) -> Option<&'static str> {
    Some(match code {
        1 => "bt709",
        6 => "smpte170m",
        8 => "linear",
        13 => "iec61966-2-1",
        14 => "bt2020-10",
        15 => "bt2020-12",
        16 => "smpte2084",
        18 => "arib-std-b67",
        _ => return None,
    })
}

fn matrix(code: u16) -> Option<&'static str> {
    Some(match code {
        0 => "gbr",
        1 => "bt709",
        5 => "bt470bg",
        6 => "smpte170m",
        9 => "bt2020nc",
        10 => "bt2020c",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box: its size, kind and body.
    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    /// A file with one video track whose sample entry holds `extra` boxes, after an `ftyp` and
    /// an `mdat` so the reader has to walk past them.
    fn movie(handler: &[u8; 4], entry_kind: &[u8; 4], extra: &[u8]) -> Vec<u8> {
        let mut entry = vec![0u8; 78];
        entry.extend_from_slice(extra);
        let mut stsd = vec![0u8, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend(mp4_box(entry_kind, &entry));
        let stbl = mp4_box(b"stbl", &mp4_box(b"stsd", &stsd));
        let minf = mp4_box(b"minf", &stbl);
        let mut hdlr = vec![0u8; 8];
        hdlr.extend_from_slice(handler);
        hdlr.extend_from_slice(&[0u8; 13]);
        let mut mdia = mp4_box(b"hdlr", &hdlr);
        mdia.extend(minf);
        let trak = mp4_box(b"trak", &mp4_box(b"mdia", &mdia));
        let mut file = mp4_box(b"ftyp", b"qt  \0\0\0\0qt  ");
        file.extend(mp4_box(b"mdat", &[7u8; 4096]));
        file.extend(mp4_box(b"moov", &trak));
        file
    }

    fn nclx(primaries: u16, transfer: u16, matrix: u16, full: bool) -> Vec<u8> {
        let mut body = b"nclx".to_vec();
        for code in [primaries, transfer, matrix] {
            body.extend_from_slice(&code.to_be_bytes());
        }
        body.push(if full { 0x80 } else { 0 });
        mp4_box(b"colr", &body)
    }

    fn colour_of(bytes: &[u8]) -> Option<Colour> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        std::fs::write(&path, bytes).unwrap();
        read(&path)
    }

    #[test]
    fn an_iphone_hlg_clip_is_hdr_from_its_own_colr_box() {
        // As an iPhone writes it: the colour, then a Dolby Vision configuration.
        let mut extra = nclx(9, 18, 9, false);
        extra.extend(mp4_box(b"dvvC", &[1, 0, 0x10, 0x0d]));
        let colour = colour_of(&movie(b"vide", b"hvc1", &extra)).unwrap();
        assert_eq!(
            colour,
            Colour {
                primaries: Some("bt2020"),
                transfer: Some("arib-std-b67"),
                matrix: Some("bt2020nc"),
                range: Some("tv"),
            }
        );
    }

    #[test]
    fn pq_sdr_and_quicktimes_nclc_are_read() {
        let pq = colour_of(&movie(b"vide", b"hvc1", &nclx(9, 16, 9, true))).unwrap();
        assert_eq!((pq.transfer, pq.range), (Some("smpte2084"), Some("pc")));
        let sdr = colour_of(&movie(b"vide", b"avc1", &nclx(1, 1, 1, false))).unwrap();
        assert_eq!(sdr.transfer, Some("bt709"));
        let mut nclc = b"nclc".to_vec();
        for code in [1u16, 1, 1] {
            nclc.extend_from_slice(&code.to_be_bytes());
        }
        let qt = colour_of(&movie(b"vide", b"apch", &mp4_box(b"colr", &nclc))).unwrap();
        assert_eq!((qt.transfer, qt.range), (Some("bt709"), Some("tv")));
    }

    /// The HEVC stream's own colour, where the box says "unspecified" as FFmpeg 9.0.2 writes it.
    /// Needs FFmpeg with x265, to make a real stream.
    #[test]
    fn an_unspecified_box_gives_way_to_the_hevc_streams_own_colour() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("x265.mov");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=64x64:r=5:d=1",
            ])
            .args([
                "-c:v",
                "libx265",
                "-pix_fmt",
                "yuv420p10le",
                "-tag:v",
                "hvc1",
            ])
            .args([
                "-x265-params",
                "pools=none:frame-threads=1:log-level=error:colorprim=bt2020:\
                 transfer=arib-std-b67:colormatrix=bt2020nc:range=full",
            ])
            .arg(&clip)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            eprintln!("skipping: no ffmpeg with x265");
            return;
        }
        let moov = {
            let mut file = File::open(&clip).unwrap();
            let len = file.metadata().unwrap().len();
            find_top(&mut file, len, *b"moov").unwrap()
        };
        let trak = child(&moov, b"trak").unwrap();
        let stsd = [b"mdia", b"minf", b"stbl", b"stsd"]
            .iter()
            .try_fold(trak, |body, kind| child(body, kind))
            .unwrap();
        let (_, entry) = boxes(&stsd[8..]).next().unwrap();
        let hvcc = child(&entry[78..], b"hvcC").unwrap();
        let want = Colour {
            primaries: Some("bt2020"),
            transfer: Some("arib-std-b67"),
            matrix: Some("bt2020nc"),
            range: Some("pc"),
        };
        assert_eq!(hevc::colour(hvcc), Some(want.clone()));
        // A box of FFmpeg 9.0.2's: primaries and transfer unspecified.
        let mut children = mp4_box(b"colr", b"nclc\0\x02\0\x02\0\x09");
        children.extend(mp4_box(b"hvcC", hvcc));
        let merged = sample_entry(&children).unwrap();
        assert_eq!(
            (merged.primaries, merged.transfer, merged.matrix),
            (want.primaries, want.transfer, want.matrix)
        );
    }

    #[test]
    fn files_without_a_video_colour_or_that_are_not_mp4_give_nothing() {
        assert_eq!(
            colour_of(&movie(b"soun", b"mp4a", &nclx(9, 18, 9, false))),
            None
        );
        assert_eq!(colour_of(&movie(b"vide", b"avc1", &[])), None);
        assert_eq!(colour_of(b"\x89PNG\r\n\x1a\n not a movie"), None);
        // A box that claims more than the file holds.
        let mut broken = movie(b"vide", b"hvc1", &nclx(9, 18, 9, false));
        broken.truncate(broken.len() - 10);
        assert_eq!(colour_of(&broken), None);
    }
}
