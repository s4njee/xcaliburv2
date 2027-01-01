//! Dolby Vision (plan.md, "G21.6 status"). The encoder sees pictures only, so the dynamic
//! metadata takes its own way: every frame's RPU is read out of the source, made one of profile
//! 10, and put beside its picture when the chunks are joined. The encoded picture is the same with
//! or without it.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};

use dolby_vision::rpu::ConversionMode;
use dolby_vision::rpu::dovi_rpu::DoviRpu;
use dolby_vision::rpu::extension_metadata::blocks::ExtMetadataBlock;
use xdis_core::{Crop, Dovi, Rate, Spec};

/// The payload of each packet of a stream in the order of their times, from FFmpeg's `framecrc`
/// list and the packets' bytes one after another.
fn packets<'a>(list: &str, data: &'a [u8]) -> Result<Vec<&'a [u8]>, String> {
    let mut by_time = BTreeMap::new();
    let mut rest = data;
    for line in list.lines().filter(|line| !line.starts_with('#')) {
        let mut fields = line.split(',').map(str::trim);
        let pts = fields.nth(2).and_then(|f| f.parse::<i64>().ok());
        let size = fields.nth(1).and_then(|f| f.parse::<usize>().ok());
        let (Some(pts), Some(size)) = (pts.filter(|t| *t != i64::MIN), size) else {
            return Err(format!("a picture without a time: {line}"));
        };
        let Some((packet, after)) = rest.split_at_checked(size) else {
            return Err("the metadata is cut short".into());
        };
        rest = after;
        if by_time.insert(pts, packet).is_some() {
            return Err(format!("two pictures at time {pts}"));
        }
    }
    if !rest.is_empty() {
        return Err(format!("{} bytes of metadata too many", rest.len()));
    }
    Ok(by_time.into_values().collect())
}

/// How far the picture's edges moved: the crop, then the scale.
struct Shape {
    crop: Crop,
    full: (u32, u32),
    made: (u32, u32),
}

impl Shape {
    /// `None` when the made picture is the source's.
    fn of(spec: &Spec) -> Option<Shape> {
        let d = &spec.decision;
        let full = (d.width, d.height);
        let made = spec.picture();
        (made != full).then(|| Shape {
            crop: d.crop.unwrap_or(Crop {
                width: d.width,
                height: d.height,
                left: 0,
                top: 0,
            }),
            full,
            made,
        })
    }

    /// Black bars of the source, in pixels from its left, right, top and bottom, on the made
    /// picture.
    fn bars(&self, [left, right, top, bottom]: [u16; 4]) -> [u16; 4] {
        let Crop {
            width,
            height,
            left: x,
            top: y,
        } = self.crop;
        let moved = |bar: u16, cut: u32, of: u32, made: u32| {
            let left_over = u64::from(u32::from(bar).saturating_sub(cut));
            let of = u64::from(of.max(1));
            u16::try_from((left_over * u64::from(made) + of / 2) / of).unwrap_or(0)
        };
        let right_cut = self.full.0.saturating_sub(x + width);
        let bottom_cut = self.full.1.saturating_sub(y + height);
        [
            moved(left, x, width, self.made.0),
            moved(right, right_cut, width, self.made.0),
            moved(top, y, height, self.made.1),
            moved(bottom, bottom_cut, height, self.made.1),
        ]
    }
}

/// One RPU of HEVC as the body of an AV1 metadata OBU (ITU-T T.35, from the country code on).
fn converted(nal: &[u8], dovi: &Dovi, shape: Option<&Shape>) -> Result<Vec<u8>, String> {
    // FFmpeg gives the NAL unit after a start code or its length.
    let at = nal
        .windows(4)
        .take(5)
        .position(|w| w == [0x7C, 0x01, 0x19, 0x08])
        .ok_or("no Dolby Vision RPU")?;
    let mut rpu = DoviRpu::parse_unspec62_nalu(&nal[at..]).map_err(|e| format!("{e:#}"))?;
    if rpu.dovi_profile != dovi.profile {
        return Err(format!(
            "an RPU of profile {}, not {}",
            rpu.dovi_profile, dovi.profile
        ));
    }
    if dovi.profile == 7 {
        // Without the enhancement layer: what it was for is taken out of the RPU too.
        rpu.convert_with_mode(ConversionMode::To81)
            .map_err(|e| format!("{e:#}"))?;
    }
    if let Some(shape) = shape {
        let bars = rpu.vdr_dm_data.as_ref().and_then(|dm| {
            dm.get_block(5).and_then(|block| match block {
                ExtMetadataBlock::Level5(b) => Some([
                    b.active_area_left_offset,
                    b.active_area_right_offset,
                    b.active_area_top_offset,
                    b.active_area_bottom_offset,
                ]),
                _ => None,
            })
        });
        if let Some(bars) = bars {
            let [left, right, top, bottom] = shape.bars(bars);
            rpu.set_active_area_offsets(left, right, top, bottom)
                .map_err(|e| format!("{e:#}"))?;
        }
    }
    rpu.write_av1_rpu_metadata_obu_t35_complete()
        .map_err(|e| format!("{e:#}"))
}

/// The metadata of every frame of the output, in order, from the source's RPUs.
pub fn payloads(spec: &Spec, list: &str, data: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let dovi = spec.decision.dovi.as_ref().ok_or("no Dolby Vision")?;
    let nals = packets(list, data)?;
    if nals.len() as u64 != spec.decision.frames {
        return Err(format!(
            "Dolby Vision metadata for {} frames, not {}",
            nals.len(),
            spec.decision.frames
        ));
    }
    let shape = Shape::of(spec);
    let mut made: Vec<Vec<u8>> = Vec::with_capacity(nals.len());
    for (i, nal) in nals.iter().enumerate() {
        // The frames of a shot often have the same.
        let payload = match made.last() {
            Some(last) if nals[i - 1] == *nal => last.clone(),
            _ => converted(nal, dovi, shape.as_ref()).map_err(|e| format!("frame {i}: {e}"))?,
        };
        made.push(payload);
    }
    Ok(made)
}

/// Whether the joined file has `wanted` on its frames: `list` and `data` are its metadata OBUs.
pub fn check(wanted: &[Vec<u8>], list: &str, data: &[u8]) -> Result<(), String> {
    let got = packets(list, data)?;
    if got.len() != wanted.len() {
        return Err(format!(
            "Dolby Vision metadata on {} frames, not {}",
            got.len(),
            wanted.len()
        ));
    }
    for (i, (unit, want)) in got.iter().zip(wanted).enumerate() {
        let mut found = obus(unit)?.into_iter().filter_map(|o| o.dovi(unit));
        if found.next() != Some(want.as_slice()) || found.next().is_some() {
            return Err(format!("frame {i} has other Dolby Vision metadata"));
        }
    }
    Ok(())
}

// AV1 open bitstream units (AV1 specification §5.3).

const OBU_FRAME_HEADER: u8 = 3;
const OBU_METADATA: u8 = 5;
const OBU_FRAME: u8 = 6;
const METADATA_T35: u8 = 4;
/// The country, the provider (Dolby) and the provider's code before every RPU.
const T35_DOLBY: &[u8] = &[0xB5, 0x00, 0x3B, 0x00, 0x00, 0x08, 0x00];

struct Obu {
    kind: u8,
    start: usize,
    body: usize,
    end: usize,
}

impl Obu {
    /// The T.35 payload, if this is Dolby Vision metadata.
    fn dovi<'a>(&self, unit: &'a [u8]) -> Option<&'a [u8]> {
        let body = &unit[self.body..self.end];
        let payload = body.strip_prefix(&[METADATA_T35])?;
        if self.kind != OBU_METADATA || !payload.starts_with(T35_DOLBY) {
            return None;
        }
        // Trailing bits: a one, then zeros.
        let last = payload.iter().rposition(|b| *b != 0)?;
        (payload[last] == 0x80).then(|| &payload[..last])
    }
}

fn leb128(data: &[u8]) -> Option<(usize, usize)> {
    let mut value = 0u64;
    for (i, byte) in data.iter().take(8).enumerate() {
        value |= u64::from(byte & 0x7F) << (7 * i);
        if byte & 0x80 == 0 {
            return Some((usize::try_from(value).ok()?, i + 1));
        }
    }
    None
}

fn obus(unit: &[u8]) -> Result<Vec<Obu>, String> {
    let mut list = Vec::new();
    let mut at = 0;
    while at < unit.len() {
        let head = unit[at];
        let mut body = at + 1 + usize::from(head & 4 != 0);
        let end = if head & 2 != 0 {
            let (size, n) = unit
                .get(body..)
                .and_then(leb128)
                .ok_or("an AV1 unit without a size")?;
            body += n;
            body.checked_add(size)
        } else {
            Some(unit.len())
        };
        let Some(end) = end.filter(|end| head & 0x80 == 0 && body <= *end && *end <= unit.len())
        else {
            return Err("an AV1 unit that is not whole".into());
        };
        list.push(Obu {
            kind: (head >> 3) & 15,
            start: at,
            body,
            end,
        });
        at = end;
    }
    Ok(list)
}

/// A temporal unit with `payload` before its first frame, in place of what it had.
fn with_payload(unit: &[u8], payload: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(unit.len() + payload.len() + 8);
    let mut done = false;
    for obu in obus(unit)? {
        if obu.dovi(unit).is_some() {
            continue;
        }
        if !done && matches!(obu.kind, OBU_FRAME_HEADER | OBU_FRAME) {
            out.push((OBU_METADATA << 3) | 2);
            let mut size = payload.len() + 2;
            while size > 0x7F {
                out.push((size & 0x7F) as u8 | 0x80);
                size >>= 7;
            }
            out.push(size as u8);
            out.push(METADATA_T35);
            out.extend_from_slice(payload);
            out.push(0x80);
            done = true;
        }
        out.extend_from_slice(&unit[obu.start..obu.end]);
    }
    done.then_some(out)
        .ok_or_else(|| "a picture without a frame".into())
}

// Matroska, as far as FFmpeg writes it to a pipe.

const SEGMENT: u32 = 0x1853_8067;
const SEEK_HEAD: u32 = 0x114D_9B74;
const CUES: u32 = 0x1C53_BB6B;
const VOID: u32 = 0xEC;
const CRC: u32 = 0xBF;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK_ENTRY: u32 = 0xAE;
const BLOCK_ADDITION_MAPPING: u32 = 0x41E4;
const BLOCK_ADD_ID_NAME: u32 = 0x41A4;
const BLOCK_ADD_ID_TYPE: u32 = 0x41E7;
const BLOCK_ADD_ID_EXTRA: u32 = 0x41ED;
const CLUSTER: u32 = 0x1F43_B675;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
/// More than any cluster or header of one video track.
const MOST: u64 = 1 << 30;

fn put(out: &mut Vec<u8>, id: u32, body: &[u8]) {
    let id = id.to_be_bytes();
    let from = id.iter().position(|b| *b != 0).unwrap_or(3);
    out.extend_from_slice(&id[from..]);
    out.extend_from_slice(&(body.len() as u64 | 1 << 56).to_be_bytes());
    out.extend_from_slice(body);
}

/// An element's ID and size; the size is `None` when unknown. `None` at the end of the file.
fn head(input: &mut impl BufRead) -> io::Result<Option<(u32, Option<u64>)>> {
    if input.fill_buf()?.is_empty() {
        return Ok(None);
    }
    let mut number = |most: u32, keep: bool| -> io::Result<(u64, bool)> {
        let mut first = [0];
        input.read_exact(&mut first)?;
        let more = first[0].leading_zeros();
        if more >= most {
            return Err(io::Error::other("not Matroska"));
        }
        let mask = 0xFFu64 >> (more + 1);
        let mut value = u64::from(first[0]) & if keep { 0xFF } else { mask };
        let mut unknown = u64::from(first[0]) & mask == mask;
        for _ in 0..more {
            let mut byte = [0];
            input.read_exact(&mut byte)?;
            value = value << 8 | u64::from(byte[0]);
            unknown &= byte[0] == 0xFF;
        }
        Ok((value, unknown))
    };
    let (id, _) = number(4, true)?;
    let (size, unknown) = number(8, false)?;
    Ok(Some((id as u32, (!unknown).then_some(size))))
}

fn children(mut body: &[u8]) -> io::Result<Vec<(u32, &[u8])>> {
    let mut list = Vec::new();
    while let Some((id, size)) = head(&mut body)? {
        let size = size.and_then(|n| usize::try_from(n).ok());
        let Some((child, rest)) = size.and_then(|n| body.split_at_checked(n)) else {
            return Err(io::Error::other("a Matroska element that is not whole"));
        };
        list.push((id, child));
        body = rest;
    }
    Ok(list)
}

/// Rewrites a Matroska file with one video track: `config` goes into the track's header, and
/// `edit` makes each packet anew. Returns the number of packets.
fn rewrite(
    mut input: impl BufRead,
    mut out: impl Write,
    config: &[u8; 24],
    mut edit: impl FnMut(u64, &[u8]) -> Result<Vec<u8>, String>,
) -> io::Result<u64> {
    let mut count = 0;
    let mut block = |body: &[u8]| -> io::Result<Vec<u8>> {
        // The track (one byte for the only track), the time, and flags with no lacing.
        if body.len() < 4 || body[0] & 0x80 == 0 || body[3] & 6 != 0 {
            return Err(io::Error::other("an unusual Matroska block"));
        }
        let packet = edit(count, &body[4..]).map_err(io::Error::other)?;
        count += 1;
        Ok([&body[..4], &packet].concat())
    };
    while let Some((id, size)) = head(&mut input)? {
        if id == SEGMENT {
            // Its parts follow; the size is not known yet.
            out.write_all(&SEGMENT.to_be_bytes())?;
            out.write_all(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF])?;
            continue;
        }
        let size = size
            .filter(|n| *n <= MOST)
            .ok_or_else(|| io::Error::other("a Matroska element without a usable size"))?;
        let mut body = Vec::new();
        if input.by_ref().take(size).read_to_end(&mut body)? as u64 != size {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let mut made = Vec::with_capacity(body.len() + body.len() / 8);
        match id {
            // Places in the file, which have moved.
            SEEK_HEAD | CUES | VOID => continue,
            TRACKS => {
                for (id, child) in children(&body)? {
                    match id {
                        CRC | VOID => {}
                        TRACK_ENTRY => put(&mut made, id, &track(child, config)?),
                        _ => put(&mut made, id, child),
                    }
                }
            }
            CLUSTER => {
                for (id, child) in children(&body)? {
                    match id {
                        CRC | VOID => {}
                        SIMPLE_BLOCK => put(&mut made, id, &block(child)?),
                        BLOCK_GROUP => {
                            let mut group = Vec::with_capacity(child.len() + 1024);
                            for (id, part) in children(child)? {
                                match id {
                                    CRC | VOID => {}
                                    BLOCK => put(&mut group, id, &block(part)?),
                                    _ => put(&mut group, id, part),
                                }
                            }
                            put(&mut made, id, &group);
                        }
                        _ => put(&mut made, id, child),
                    }
                }
            }
            _ => made = body,
        }
        let mut whole = Vec::with_capacity(made.len() + 12);
        put(&mut whole, id, &made);
        out.write_all(&whole)?;
    }
    out.flush()?;
    Ok(count)
}

fn track(entry: &[u8], config: &[u8; 24]) -> io::Result<Vec<u8>> {
    let mut made = Vec::with_capacity(entry.len() + 100);
    for (id, child) in children(entry)? {
        if !matches!(id, CRC | VOID | BLOCK_ADDITION_MAPPING) {
            put(&mut made, id, child);
        }
    }
    let mut mapping = Vec::new();
    put(
        &mut mapping,
        BLOCK_ADD_ID_NAME,
        b"Dolby Vision configuration",
    );
    // `dvcC` up to profile 7, `dvvC` from 8 to 10.
    put(&mut mapping, BLOCK_ADD_ID_TYPE, b"dvvC");
    put(&mut mapping, BLOCK_ADD_ID_EXTRA, config);
    put(&mut made, BLOCK_ADDITION_MAPPING, &mapping);
    Ok(made)
}

/// The Dolby Vision configuration record of a stream with RPUs and no enhancement layer.
fn config(profile: u8, compat: u8, (width, height): (u32, u32), rate: Rate) -> [u8; 24] {
    let level = level(width, height, rate);
    let mut out = [0; 24];
    out[0] = 1;
    out[2] = profile << 1 | level >> 5;
    // The RPU and the base layer are there.
    out[3] = (level & 31) << 3 | 0b101;
    out[4] = compat << 4;
    out
}

/// The level: the smallest whose pixels per second and width are enough.
fn level(width: u32, height: u32, rate: Rate) -> u8 {
    const LEVELS: [(u64, u32); 13] = [
        (1280 * 720 * 24, 1280),
        (1280 * 720 * 30, 1280),
        (1920 * 1080 * 24, 1920),
        (1920 * 1080 * 30, 2560),
        (1920 * 1080 * 60, 3840),
        (3840 * 2160 * 24, 3840),
        (3840 * 2160 * 30, 3840),
        (3840 * 2160 * 48, 3840),
        (3840 * 2160 * 60, 3840),
        (3840 * 2160 * 120, 3840),
        (7680 * 4320 * 30, 7680),
        (7680 * 4320 * 60, 7680),
        (7680 * 4320 * 120, 7680),
    ];
    let pixels = f64::from(width) * f64::from(height) * rate.as_f64();
    let fits = |(most, widest): &(u64, u32)| pixels <= *most as f64 && width <= *widest;
    LEVELS.iter().position(fits).unwrap_or(12) as u8 + 1
}

/// Copies the joined video from `input` to `out`, both Matroska, with each frame's metadata.
pub fn inject(
    spec: &Spec,
    payloads: &[Vec<u8>],
    input: impl BufRead,
    out: impl Write,
) -> io::Result<()> {
    let d = &spec.decision;
    let compat = d.dovi.as_ref().map_or(1, Dovi::compat_made);
    let config = config(10, compat, spec.picture(), d.rate);
    let count = rewrite(input, out, &config, |i, unit| {
        let payload = payloads.get(i as usize).ok_or("more pictures than RPUs")?;
        with_payload(unit, payload).map_err(|e| format!("frame {i}: {e}"))
    })?;
    if count != payloads.len() as u64 {
        return Err(io::Error::other(format!(
            "{count} pictures, and Dolby Vision metadata for {}",
            payloads.len()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use dolby_vision::rpu::extension_metadata::blocks::ExtMetadataBlockLevel5;
    use dolby_vision::rpu::generate::GenerateConfig;

    use super::*;

    fn spec(profile: u8, frames: u64, crop: bool, height: Option<u16>) -> Spec {
        let mut value = serde_json::json!({
            "title": "", "source": "/s", "source_id": {"dev": 0, "ino": 0, "size": 0, "mtime_ns": 0},
            "output": "/o", "settings": {"video": {"height": height}}, "ffmpeg_version": "",
            "decision": {"video_index": 0, "field_order": "progressive", "qtgmc": false,
                "rate": "24000/1001", "frames": frames, "pix_fmt": "yuv420p10le",
                "width": 3840, "height": 2160, "color_args": [], "audio": [], "subtitles": [],
                "chunks": [], "dovi": {"profile": profile, "compat": 1}}
        });
        if crop {
            value["decision"]["crop"] =
                serde_json::json!({"width": 3840, "height": 1600, "left": 0, "top": 280});
        }
        serde_json::from_value(value).unwrap()
    }

    /// An RPU of profile 8.1 with black bars, which also say which frame it is.
    fn rpu(left: u16) -> DoviRpu {
        DoviRpu::profile81_config(&GenerateConfig {
            level5: ExtMetadataBlockLevel5::from_offsets(left, 0, 280, 284),
            ..GenerateConfig::default()
        })
        .unwrap()
    }

    /// As FFmpeg lists HEVC packets: in the order they are decoded.
    fn source(frames: &[(i64, Vec<u8>)]) -> (String, Vec<u8>) {
        let mut list = String::from("#tb 0: 1/1000\n");
        let mut data = Vec::new();
        for (pts, nal) in frames {
            let size = nal.len() + 4;
            list.push_str(&format!(
                "0, 0, {pts:10}, 42, {size:8}, 0x0e442321, F=0x0\n"
            ));
            data.extend([0, 0, 0, 1]);
            data.extend(nal);
        }
        (list, data)
    }

    fn nal(left: u16) -> Vec<u8> {
        rpu(left).write_hevc_unspec62_nalu().unwrap()
    }

    fn bars(payload: &[u8]) -> [u16; 4] {
        let rpu = DoviRpu::parse_itu_t35_dovi_metadata_obu(payload).unwrap();
        match rpu.vdr_dm_data.unwrap().get_block(5) {
            Some(ExtMetadataBlock::Level5(b)) => [
                b.active_area_left_offset,
                b.active_area_right_offset,
                b.active_area_top_offset,
                b.active_area_bottom_offset,
            ],
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn rpus_follow_the_order_of_the_pictures() {
        // Decoded as I P B B.
        let (list, data) = source(&[(0, nal(0)), (125, nal(3)), (42, nal(1)), (83, nal(2))]);
        let made = payloads(&spec(8, 4, false, None), &list, &data).unwrap();
        let lefts: Vec<u16> = made.iter().map(|p| bars(p)[0]).collect();
        assert_eq!(lefts, [0, 1, 2, 3]);
        // Nothing but the wrapping is new.
        let parsed = DoviRpu::parse_itu_t35_dovi_metadata_obu(&made[2]).unwrap();
        assert_eq!(parsed.write_rpu().unwrap(), rpu(2).write_rpu().unwrap());

        let refused =
            |spec: &Spec, list: &str, data: &[u8]| payloads(spec, list, data).unwrap_err();
        assert!(refused(&spec(8, 5, false, None), &list, &data).contains("4 frames, not 5"));
        assert!(refused(&spec(7, 4, false, None), &list, &data).contains("profile 8, not 7"));
        assert!(refused(&spec(8, 4, false, None), &list, &data[..90]).contains("cut short"));
        let twice = list.replace("       125,", "        42,");
        assert!(refused(&spec(8, 4, false, None), &twice, &data).contains("two pictures"));
        // FFmpeg's "no time".
        let lost = list.replace("       125,", "-9223372036854775808,");
        assert!(refused(&spec(8, 4, false, None), &lost, &data).contains("without a time"));
        let mut broken = data.clone();
        broken[40] ^= 1;
        assert!(refused(&spec(8, 4, false, None), &list, &broken).contains("frame 0"));
    }

    #[test]
    fn profile_7_loses_its_enhancement_layer() {
        let mut source_rpu = rpu(0);
        source_rpu.convert_with_mode(ConversionMode::ToMel).unwrap();
        assert_eq!(source_rpu.dovi_profile, 7);
        let (list, data) = source(&[(0, source_rpu.write_hevc_unspec62_nalu().unwrap())]);
        let made = payloads(&spec(7, 1, false, None), &list, &data).unwrap();
        let parsed = DoviRpu::parse_itu_t35_dovi_metadata_obu(&made[0]).unwrap();
        assert_eq!((parsed.dovi_profile, parsed.el_type), (8, None));
        assert!(parsed.header.disable_residual_flag);
    }

    #[test]
    fn black_bars_move_with_the_picture() {
        let (list, data) = source(&[(0, nal(8))]);
        let of =
            |crop, height| bars(&payloads(&spec(8, 1, crop, height), &list, &data).unwrap()[0]);
        assert_eq!(of(false, None), [8, 0, 280, 284]);
        // 280 rows are gone at both sides.
        assert_eq!(of(true, None), [8, 0, 0, 4]);
        assert_eq!(of(false, Some(1080)), [4, 0, 140, 142]);
        assert_eq!(of(true, Some(1080)), [4, 0, 0, 2]);
    }

    /// A temporal unit: a sequence header, the HDR10 light levels, then a frame.
    fn unit(byte: u8) -> Vec<u8> {
        vec![
            0x0A, 2, 7, 7, 0x2A, 6, 1, 3, 0xE8, 0, 97, 0x80, 0x32, 2, byte, 9,
        ]
    }

    fn cluster(blocks: &[Vec<u8>]) -> Vec<u8> {
        let mut body = Vec::new();
        put(&mut body, 0xE7, &[0]);
        for (i, packet) in blocks.iter().enumerate() {
            let block = [&[0x81, 0, i as u8, 0x80][..], packet].concat();
            if i == 1 {
                let mut group = Vec::new();
                put(&mut group, BLOCK, &block);
                put(&mut group, 0x9B, &[42]);
                put(&mut body, BLOCK_GROUP, &group);
            } else {
                put(&mut body, SIMPLE_BLOCK, &block);
            }
        }
        body
    }

    fn file(blocks: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        put(&mut out, 0x1A45_DFA3, b"header");
        out.extend(SEGMENT.to_be_bytes());
        out.extend([0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        put(&mut out, SEEK_HEAD, b"places");
        let (mut entry, mut tracks) = (Vec::new(), Vec::new());
        put(&mut entry, 0xD7, &[1]);
        // An older configuration, as a published file has.
        put(&mut entry, BLOCK_ADDITION_MAPPING, b"");
        put(&mut tracks, TRACK_ENTRY, &entry);
        put(&mut out, TRACKS, &tracks);
        put(&mut out, CLUSTER, &cluster(blocks));
        put(&mut out, CUES, b"places");
        out
    }

    #[test]
    fn every_picture_gets_its_metadata_and_only_that_changes() {
        let (list, data) = source(&[(0, nal(0)), (83, nal(2)), (42, nal(1))]);
        let spec = spec(8, 3, false, None);
        let wanted = payloads(&spec, &list, &data).unwrap();
        let units = [unit(1), unit(2), unit(3)];
        let mut made = Vec::new();
        inject(&spec, &wanted, file(&units).as_slice(), &mut made).unwrap();

        let with: Vec<Vec<u8>> = units
            .iter()
            .zip(&wanted)
            .map(|(unit, payload)| with_payload(unit, payload).unwrap())
            .collect();
        // Before the frame, after the sequence header and the light levels.
        assert_eq!(with[0][..12], units[0][..12]);
        assert!(with[0].ends_with(&units[0][12..]));
        let mut expected = file(&with);
        let places = |id| {
            let mut element = Vec::new();
            put(&mut element, id, b"places");
            element
        };
        for gone in [places(SEEK_HEAD), places(CUES)] {
            let at = expected
                .windows(gone.len())
                .position(|w| w == gone)
                .unwrap();
            expected.drain(at..at + gone.len());
        }
        let (mut entry, mut old, mut new) = (Vec::new(), Vec::new(), Vec::new());
        put(&mut entry, 0xD7, &[1]);
        let entry_made = track(&entry, &config(10, 1, (3840, 2160), spec.decision.rate)).unwrap();
        put(&mut entry, BLOCK_ADDITION_MAPPING, b"");
        put(&mut old, TRACK_ENTRY, &entry);
        put(&mut new, TRACK_ENTRY, &entry_made);
        let (mut old_tracks, mut new_tracks) = (Vec::new(), Vec::new());
        put(&mut old_tracks, TRACKS, &old);
        put(&mut new_tracks, TRACKS, &new);
        let at = expected
            .windows(old_tracks.len())
            .position(|w| w == old_tracks)
            .unwrap();
        expected.splice(at..at + old_tracks.len(), new_tracks);
        assert_eq!(made, expected);

        // The file that has it gets the same again, not twice.
        let mut again = Vec::new();
        inject(&spec, &wanted, made.as_slice(), &mut again).unwrap();
        assert_eq!(again, made);

        // What FFmpeg reads back: the metadata units only.
        let read = |units: &[Vec<u8>]| {
            let (mut list, mut data) = (String::new(), Vec::new());
            for (i, unit) in units.iter().enumerate() {
                let metadata: Vec<u8> = obus(unit)
                    .unwrap()
                    .iter()
                    .filter(|o| o.kind == OBU_METADATA)
                    .flat_map(|o| unit[o.start..o.end].to_vec())
                    .collect();
                list.push_str(&format!("0, {i}, {i}, 1, {}, 0x0\n", metadata.len()));
                data.extend(metadata);
            }
            check(&wanted, &list, &data)
        };
        read(&with).unwrap();
        let swapped = [with[1].clone(), with[0].clone(), with[2].clone()];
        assert!(read(&swapped).unwrap_err().contains("frame 0"));
        assert!(read(&units).unwrap_err().contains("frame 0"));
        assert!(read(&with[..2]).unwrap_err().contains("2 frames, not 3"));
    }

    #[test]
    fn a_video_of_another_length_is_refused() {
        let (list, data) = source(&[(0, nal(0)), (42, nal(1))]);
        let spec = spec(8, 2, false, None);
        let wanted = payloads(&spec, &list, &data).unwrap();
        let run = |units: &[Vec<u8>]| {
            let file = file(units);
            inject(&spec, &wanted, file.as_slice(), Vec::new())
                .unwrap_err()
                .to_string()
        };
        assert!(run(&[unit(1)]).contains("1 pictures"));
        assert!(run(&[unit(1), unit(2), unit(3)]).contains("more pictures"));
        let whole = file(&[unit(1), unit(2)]);
        assert!(inject(&spec, &wanted, &whole[..whole.len() - 25], Vec::new()).is_err());
        assert!(inject(&spec, &wanted, &b"RIFF"[..], Vec::new()).is_err());
    }

    #[test]
    fn the_level_is_the_smallest_that_fits() {
        let film = Rate::new(24000, 1001).unwrap();
        let fast = Rate::new(60000, 1001).unwrap();
        for (size, rate, want) in [
            ((1280, 720), film, 1),
            ((1920, 1080), film, 3),
            ((1920, 1080), fast, 5),
            ((3840, 1600), film, 6),
            ((3840, 2160), film, 6),
            ((3840, 2160), fast, 9),
        ] {
            assert_eq!(level(size.0, size.1, rate), want, "{size:?}");
        }
        // Profile 10, level 6, RPU and base layer, compatible with HDR10.
        let record = config(10, 1, (3840, 2160), film);
        assert_eq!(record[..6], [1, 0, 0x14, 0x35, 0x10, 0]);
    }
}
