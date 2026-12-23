//! Black bars (backlog.md G21.1): where they are, whether they stay, and copied picture subtitles
//! moved to the cropped picture.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use xdis_core::{Crop, Decision, SourceId, SubAction, decide::TEXT_SUBTITLES};

use crate::tools::{ResolvedTools, ToolError};

/// Enough that a scene in another format of two minutes in a film is not missed.
const PLACES: usize = 72;
/// Fewer places with a picture than this say too little.
const FEWEST: usize = 8;
/// Bars that are thinner in all are left.
const LEAST: u32 = 8;

/// Four pictures at `at`, and the part of them that is not black.
fn look(tools: &ResolvedTools, source: &Path, at: f64) -> Command {
    let mut c = Command::new(&tools.ffmpeg);
    c.args(["-nostdin", "-hide_banner", "-v", "error"]);
    c.args(["-ss", &format!("{at:.3}"), "-i"]).arg(source);
    c.args(["-map", "0:v:0", "-an", "-sn", "-dn", "-frames:v", "4"]);
    c.args([
        "-vf",
        "cropdetect=limit=24/255:round=2:skip=0:reset=0,metadata=print:file=-",
        "-f",
        "null",
        "-",
    ]);
    c
}

/// What [`look`] found last. `None`: black, or nothing was decoded.
fn read_look(lines: &str) -> Option<Crop> {
    let last = |key: &str| {
        let mut values = lines
            .lines()
            .rev()
            .filter_map(|line| line.strip_prefix("lavfi.cropdetect.")?.split_once('='));
        let (_, value) = values.find(|(k, _)| *k == key)?;
        value.trim().parse::<i64>().ok()
    };
    let size = |key| u32::try_from(last(key)?).ok().filter(|size| *size > 0);
    let at = |key| u32::try_from(last(key)?).ok();
    Some(Crop {
        width: size("w")?,
        height: size("h")?,
        left: at("x")?,
        top: at("y")?,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bars {
    None,
    Crop(Crop),
    /// There are some, but they stay, for this reason.
    Stay(String),
}

/// The bars of a `width` by `height` picture that is `areas` at the places that were looked at.
/// Nothing that any of them shows is cut away.
fn bars(areas: &[Crop], width: u32, height: u32) -> Bars {
    if areas.len() < FEWEST {
        return Bars::Stay("too little of the picture could be seen".into());
    }
    let edges = |a: &Crop| [a.left, a.top, a.left + a.width, a.top + a.height];
    let mut all = edges(&areas[0]);
    let mut counts = BTreeMap::<[u32; 4], usize>::new();
    for area in areas {
        let [left, top, right, bottom] = edges(area);
        all = [
            all[0].min(left),
            all[1].min(top),
            all[2].max(right),
            all[3].max(bottom),
        ];
        *counts.entry([left, top, right, bottom]).or_default() += 1;
    }
    let cut = |[left, top, right, bottom]: [u32; 4]| {
        (width + left).saturating_sub(right) >= LEAST
            || (height + top).saturating_sub(bottom) >= LEAST
    };
    // Dark scenes only look smaller, so what most places show is the picture, and what shows more
    // has another format.
    let usual = counts.into_iter().max_by_key(|(_, n)| *n).expect("some").0;
    let slack = [width / 50, height / 50, width / 50, height / 50];
    let differs = (0..4).any(|n| all[n].abs_diff(usual[n]) > slack[n]);
    if differs && cut(usual) {
        return Bars::Stay("the picture's shape changes".into());
    }
    if !cut(all) {
        return Bars::None;
    }
    // Colour is stored for two by two pixels.
    let [left, top] = [all[0] & !1, all[1] & !1];
    let size = |from: u32, to: u32, most: u32| (to - from).next_multiple_of(2).min(most - from);
    Bars::Crop(Crop {
        width: size(left, all[2], width) & !1,
        height: size(top, all[3], height) & !1,
        left,
        top,
    })
}

/// Looks at places all over a source. The areas are kept in `cache`.
fn areas(
    tools: &ResolvedTools,
    cache: Option<&Path>,
    source: &Path,
    id: SourceId,
    seconds: f64,
) -> Result<Vec<Crop>, ToolError> {
    let key = serde_json::json!(["crop/1", source, id, PLACES]).to_string();
    let file = cache.map(|c| c.join(format!("{}.json", xdis_core::hash_hex(key.as_bytes()))));
    if let Some(file) = &file
        && let Ok(text) = std::fs::read(file)
        && let Ok(areas) = serde_json::from_slice(&text)
    {
        return Ok(areas);
    }
    let next = AtomicUsize::new(0);
    let found: Mutex<Vec<Crop>> = Mutex::default();
    let failed: Mutex<Option<ToolError>> = Mutex::default();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    if n >= PLACES || failed.lock().expect("no panics").is_some() {
                        return;
                    }
                    let at = seconds * (n as f64 + 0.5) / PLACES as f64;
                    match crate::probe::output(&mut look(tools, source, at)) {
                        Ok(lines) => {
                            let area = read_look(&String::from_utf8_lossy(&lines));
                            found.lock().expect("no panics").extend(area);
                        }
                        Err(error) => *failed.lock().expect("no panics") = Some(error),
                    }
                }
            });
        }
    });
    if let Some(error) = failed.into_inner().expect("no panics") {
        return Err(error);
    }
    let found = found.into_inner().expect("no panics");
    if let Some(file) = &file
        && let Some(folder) = file.parent()
        && std::fs::create_dir_all(folder).is_ok()
    {
        let text = serde_json::to_vec(&found).expect("areas serialize");
        let _ = crate::files::write_atomic(file, &text);
    }
    Ok(found)
}

/// Takes the bars off `decision`, or says why they stay.
pub(crate) fn apply(
    tools: &ResolvedTools,
    cache: Option<&Path>,
    source: &Path,
    id: SourceId,
    decision: &mut Decision,
    looks: &[xdis_core::SubLook],
) -> Result<Option<String>, ToolError> {
    let seconds = decision.rate.seconds(decision.frames);
    let areas = areas(tools, cache, source, id, seconds)?;
    let crop = match bars(&areas, decision.width, decision.height) {
        Bars::None => return Ok(None),
        Bars::Stay(why) => return Ok(Some(format!("bars stay: {why}"))),
        Bars::Crop(crop) => crop,
    };
    let fixed = decision.subtitles.iter().find(|track| {
        track.action == SubAction::Copy
            && !track.is_pgs()
            && (track.codec == "ass"
                || track.codec == "ssa"
                || !TEXT_SUBTITLES.contains(&track.codec.as_str()))
    });
    if let Some(track) = fixed {
        return Ok(Some(format!(
            "bars stay: subtitle track {} ({}) has places in the whole picture",
            track.ordinal, track.codec
        )));
    }
    for track in &mut decision.subtitles {
        if track.is_pgs() {
            track.look = looks.get(track.ordinal as usize).cloned();
        }
    }
    decision.crop = Some(crop);
    Ok(None)
}

const PALETTE: u8 = 0x14;
const OBJECT: u8 = 0x15;
const COMPOSITION: u8 = 0x16;
const WINDOWS: u8 = 0x17;
const END: u8 = 0x80;
/// The bytes of a display set without a picture.
const EMPTY: usize = 3 * 13 + 11 + 1;

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    let pair = bytes.get(at..at + 2)?;
    Some(u32::from(u16::from_be_bytes([pair[0], pair[1]])))
}

fn put(bytes: &mut [u8], at: usize, value: u32) {
    let value = u16::try_from(value).unwrap_or(u16::MAX);
    bytes[at..at + 2].copy_from_slice(&value.to_be_bytes());
}

/// `crop` in the pixels of a PGS stream's own screen: a 4K disc's is often 1920 by 1080.
fn on_screen(crop: &Crop, whole: (u32, u32), composition: &[u8]) -> Option<Crop> {
    let screen = (number(composition, 0)?, number(composition, 2)?);
    let of = |n: u32, screen: u32, whole: u32| match u64::from(whole) {
        0 => n,
        whole => {
            let n = (u64::from(n) * u64::from(screen) + whole / 2) / whole;
            u32::try_from(n).unwrap_or(u32::MAX)
        }
    };
    Some(Crop {
        width: of(crop.width, screen.0, whole.0),
        height: of(crop.height, screen.1, whole.1),
        left: of(crop.left, screen.0, whole.0),
        top: of(crop.top, screen.1, whole.1),
    })
}

/// A PGS stream (`.sup`) for the cropped picture of a source of the size `whole`. What was on a bar
/// goes to the nearest edge. `None`: it is not a whole PGS stream.
pub fn moved(sup: &[u8], crop: &Crop, whole: (u32, u32)) -> Option<Vec<u8>> {
    let mut out = sup.to_vec();
    let mut sizes = BTreeMap::<u32, (u32, u32)>::new();
    // The compositions and windows of the display set so far, by where their contents start.
    let (mut compositions, mut windows) = (Vec::new(), Vec::new());
    let mut first = None;
    let mut at = 0;
    while at < sup.len() {
        let head = sup.get(at..at + 13)?;
        if &head[..2] != b"PG" {
            return None;
        }
        let from = at + 13;
        let to = from + number(head, 11)? as usize;
        let body = sup.get(from..to)?;
        match head[10] {
            // The first part of an object has its size.
            OBJECT if body.get(3)? & 0x80 != 0 => {
                sizes.insert(number(body, 0)?, (number(body, 7)?, number(body, 9)?));
            }
            COMPOSITION => compositions.push(from..to),
            WINDOWS => windows.push(from..to),
            END => {
                let mut deltas = BTreeMap::new();
                // Its screen says how large the places are.
                let Some(composition) = compositions.first().cloned() else {
                    if windows.is_empty() {
                        at = to;
                        continue;
                    }
                    return None;
                };
                let crop = &on_screen(crop, whole, &sup[composition])?;
                first.get_or_insert(*crop);
                for range in windows.drain(..) {
                    move_windows(&mut out[range], crop, &mut deltas)?;
                }
                for range in compositions.drain(..) {
                    move_objects(&mut out[range], crop, &sizes, &deltas)?;
                }
            }
            OBJECT | PALETTE => {}
            _ => return None,
        }
        at = to;
    }
    if !compositions.is_empty() || !windows.is_empty() {
        return None;
    }
    // FFmpeg starts a file of pictures at its first one. An empty screen at zero keeps the times.
    let mut screen = [0; 11];
    let crop = first.as_ref().unwrap_or(crop);
    put(&mut screen, 0, crop.width);
    put(&mut screen, 2, crop.height);
    (screen[4], screen[7]) = (0x10, 0x80);
    let mut made = Vec::with_capacity(out.len() + EMPTY);
    for (kind, body) in [(COMPOSITION, &screen[..]), (WINDOWS, &[0]), (END, &[])] {
        made.extend(b"PG");
        made.extend([0; 8]);
        made.extend([kind, 0, body.len() as u8]);
        made.extend(body);
    }
    made.extend(out);
    Some(made)
}

/// `at` less the bar before it, with `size` inside `most`.
fn shift(at: u32, bar: u32, size: u32, most: u32) -> u32 {
    at.saturating_sub(bar).min(most.saturating_sub(size))
}

/// Moves each window as a whole, so that its objects keep their places in it. One that is larger
/// than the picture becomes as large.
fn move_windows(
    body: &mut [u8],
    crop: &Crop,
    moved: &mut BTreeMap<u8, Option<[i64; 2]>>,
) -> Option<()> {
    for n in 0..usize::from(*body.first()?) {
        let window = body.get_mut(1 + n * 9..10 + n * 9)?;
        let (x, y) = (number(window, 1)?, number(window, 3)?);
        let (w, h) = (number(window, 5)?, number(window, 7)?);
        let fits = w <= crop.width && h <= crop.height;
        let (left, top) = if fits {
            (
                shift(x, crop.left, w, crop.width),
                shift(y, crop.top, h, crop.height),
            )
        } else {
            (0, 0)
        };
        put(window, 1, left);
        put(window, 3, top);
        if !fits {
            put(window, 5, crop.width);
            put(window, 7, crop.height);
        }
        let by = [
            i64::from(left) - i64::from(x),
            i64::from(top) - i64::from(y),
        ];
        moved.insert(window[0], fits.then_some(by));
    }
    Some(())
}

fn move_objects(
    body: &mut [u8],
    crop: &Crop,
    sizes: &BTreeMap<u32, (u32, u32)>,
    windows: &BTreeMap<u8, Option<[i64; 2]>>,
) -> Option<()> {
    let count = *body.get(10)?;
    put(body, 0, crop.width);
    put(body, 2, crop.height);
    let mut at = 11;
    for _ in 0..count {
        let object = body.get_mut(at..)?;
        if object.len() < 8 {
            return None;
        }
        let cropped = object[3] & 0x80 != 0;
        let (x, y) = (number(object, 4)?, number(object, 6)?);
        let (left, top) = match windows.get(&object[2]) {
            Some(Some([dx, dy])) => (
                u32::try_from(i64::from(x) + dx).unwrap_or(0),
                u32::try_from(i64::from(y) + dy).unwrap_or(0),
            ),
            _ => {
                let (w, h) = if cropped {
                    (number(object, 12)?, number(object, 14)?)
                } else {
                    sizes.get(&number(object, 0)?).copied().unwrap_or((0, 0))
                };
                (
                    shift(x, crop.left, w, crop.width),
                    shift(y, crop.top, h, crop.height),
                )
            }
        };
        put(object, 4, left);
        put(object, 6, top);
        at += if cropped { 16 } else { 8 };
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(width: u32, height: u32) -> Crop {
        Crop {
            width,
            height,
            left: (1920 - width) / 2,
            top: (1080 - height) / 2,
        }
    }

    #[test]
    fn bars_go_only_when_every_place_has_them() {
        let wide = area(1920, 804);
        let mut places = vec![wide; 40];
        // A dark scene, and one with a line more.
        places.push(area(600, 300));
        places.push(area(1920, 806));
        let Bars::Crop(crop) = bars(&places, 1920, 1080) else {
            panic!("no crop");
        };
        assert_eq!((crop.width, crop.height, crop.left), (1920, 808, 0));
        assert_eq!(crop.top % 2, 0);
        // Two minutes in IMAX.
        places.push(area(1920, 1080));
        assert!(matches!(bars(&places, 1920, 1080), Bars::Stay(why) if why.contains("shape")));
        assert_eq!(bars(&[area(1920, 1076); 40], 1920, 1080), Bars::None);
        assert!(matches!(bars(&[wide; 3], 1920, 1080), Bars::Stay(_)));
        // A dark film without bars.
        let mut dark = vec![area(1000, 700); 30];
        dark.extend([area(1920, 1080); 20]);
        assert!(!matches!(bars(&dark, 1920, 1080), Bars::Crop(_)));
    }

    #[test]
    fn a_look_is_read_from_the_last_picture() {
        let lines = "frame:0\nlavfi.cropdetect.w=100\nlavfi.cropdetect.h=50\nframe:1\n\
            lavfi.cropdetect.x1=0\nlavfi.cropdetect.w=1920\nlavfi.cropdetect.h=800\n\
            lavfi.cropdetect.x=0\nlavfi.cropdetect.y=140\n";
        assert_eq!(read_look(lines), Some(area(1920, 800)));
        assert_eq!(read_look(&lines.replace("h=800", "h=-1078")), None);
        assert_eq!(read_look(""), None);
    }

    fn segment(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut bytes = b"PG".to_vec();
        bytes.extend([0; 8]);
        bytes.push(kind);
        bytes.extend((body.len() as u16).to_be_bytes());
        bytes.extend(body);
        bytes
    }

    fn words(numbers: &[u16]) -> Vec<u8> {
        numbers.iter().flat_map(|n| n.to_be_bytes()).collect()
    }

    /// One object of 400 by 60 at `y`, in a window of `size` at `corner`.
    fn picture(y: u16, corner: [u16; 2], size: [u16; 2]) -> Vec<u8> {
        let mut composition = words(&[1920, 1080]);
        composition.extend([0x10, 0, 1, 0x80, 0, 0, 1, 0, 7, 0, 0]);
        composition.extend(words(&[760, y]));
        let mut windows = vec![1, 0];
        windows.extend(words(&[corner[0], corner[1], size[0], size[1]]));
        let mut object = vec![0, 7, 0, 0xc0, 0, 0, 9];
        object.extend(words(&[400, 60]));
        object.extend([1, 2, 3]);
        [
            segment(COMPOSITION, &composition),
            segment(WINDOWS, &windows),
            segment(PALETTE, &[0, 0]),
            segment(OBJECT, &object),
            segment(END, &[]),
        ]
        .concat()
    }

    #[test]
    fn picture_subtitles_move_onto_the_cropped_picture() {
        let crop = area(1920, 800);
        let place = |sup: &[u8]| {
            let made = moved(sup, &crop, (1920, 1080)).unwrap();
            let made = &made[EMPTY..];
            assert_eq!(made.len(), sup.len());
            assert_eq!(
                (number(made, 13), number(made, 15)),
                (Some(1920), Some(800))
            );
            let window = 13 + 19 + 13 + 1;
            (
                number(made, 13 + 17).unwrap(),
                number(made, window + 3).unwrap(),
                number(made, window + 7).unwrap(),
            )
        };
        // In the picture: 140 less. On the bar below: at the edge. The object stays in its window.
        assert_eq!(place(&picture(700, [760, 700], [400, 60])), (560, 560, 60));
        assert_eq!(place(&picture(990, [760, 980], [400, 80])), (730, 720, 80));
        // A window of the whole screen.
        assert_eq!(place(&picture(1000, [0, 0], [1920, 1080])), (740, 0, 800));
        let sup = picture(700, [760, 700], [400, 60]);
        let whole = (1920, 1080);
        assert_eq!(moved(&sup[..sup.len() - 13], &crop, whole), None);
        assert_eq!(moved(&sup[..sup.len() - 3], &crop, whole), None);
        // The same screen on a 4K picture.
        let large = Crop {
            width: 3840,
            height: 1600,
            left: 0,
            top: 280,
        };
        assert_eq!(moved(&sup, &large, (3840, 2160)), moved(&sup, &crop, whole));
    }
}
