//! Running ffprobe. Counting a remux's packets reads the whole file, so results are cached by the
//! file's identity under `~/.cache/xcalibur/xdis2/probes/`.

use std::path::{Path, PathBuf};
use std::process::Command;

use xdis_core::{Probe, Rate, SourceId, Spec, Stream};

use crate::tools::{ResolvedTools, ToolError};

/// A program's output, or what it said when it failed.
pub(crate) fn output(command: &mut Command) -> Result<Vec<u8>, ToolError> {
    let tool = Path::new(command.get_program()).display().to_string();
    let out = command.output().map_err(|source| ToolError::Spawn {
        tool: tool.clone(),
        source,
    })?;
    if !out.status.success() {
        let message = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(ToolError::Output {
            tool,
            message: format!("exited {}: {message}", out.status),
        });
    }
    Ok(out.stdout)
}

fn run(tools: &ResolvedTools, args: &[&std::ffi::OsStr]) -> Result<Vec<u8>, ToolError> {
    output(Command::new(&tools.ffprobe).args(args))
}

fn parsed(tools: &ResolvedTools, json: Vec<u8>) -> Result<Probe, ToolError> {
    Probe::parse(&json).map_err(|message| ToolError::Output {
        tool: tools.ffprobe.display().to_string(),
        message,
    })
}

/// The file's length in seconds, as its container says.
pub fn duration(tools: &ResolvedTools, path: &Path) -> Result<f64, ToolError> {
    let args = ["-v", "error", "-show_entries", "format=duration"];
    let args = args.into_iter().chain(["-of", "default=nw=1:nk=1"]);
    let mut args: Vec<&std::ffi::OsStr> = args.map(std::ffi::OsStr::new).collect();
    args.push(path.as_os_str());
    let said = run(tools, &args)?;
    let said = String::from_utf8_lossy(&said);
    let seconds = said.trim().parse().ok();
    seconds
        .filter(|s: &f64| s.is_finite() && *s > 0.0)
        .ok_or_else(|| ToolError::Output {
            tool: tools.ffprobe.display().to_string(),
            message: format!("the file has no length: {:?}", said.trim()),
        })
}

/// Streams and chapters, without reading the whole file. `count`: also every stream's packets.
pub fn probe(tools: &ResolvedTools, path: &Path, count: bool) -> Result<Probe, ToolError> {
    let mut args: Vec<&std::ffi::OsStr> = vec!["-v".as_ref(), "error".as_ref()];
    if count {
        args.push("-count_packets".as_ref());
    }
    args.extend(["-show_streams", "-show_chapters", "-of", "json"].map(std::ffi::OsStr::new));
    args.push(path.as_os_str());
    parsed(tools, run(tools, &args)?)
}

/// The first pictures' side data, which HEVC carries there and not in its header: mastering
/// display, light levels, HDR10+ and Dolby Vision. Kept short: the types, and the fields of the
/// static records.
pub fn first_frames(tools: &ResolvedTools, path: &Path, stream: u32) -> Result<Probe, ToolError> {
    let stream = stream.to_string();
    let args: Vec<&std::ffi::OsStr> = vec![
        "-v".as_ref(),
        "error".as_ref(),
        "-select_streams".as_ref(),
        stream.as_ref(),
        "-read_intervals".as_ref(),
        "%+#5".as_ref(),
        "-show_frames".as_ref(),
        "-show_entries".as_ref(),
        "frame=side_data_list".as_ref(),
        "-of".as_ref(),
        "json".as_ref(),
        path.as_os_str(),
    ];
    let mut probe = parsed(tools, run(tools, &args)?)?;
    for data in probe.frames.iter_mut().flat_map(|f| &mut f.side_data_list) {
        if !matches!(
            data.side_data_type.as_str(),
            xdis_core::SideData::MASTERING | xdis_core::SideData::LIGHT
        ) {
            data.fields.clear();
        }
    }
    probe.frames.retain(|f| !f.side_data_list.is_empty());
    Ok(probe)
}

/// One stream's packet count: its frame count, for video.
pub fn count_packets(
    tools: &ResolvedTools,
    path: &Path,
    selector: &str,
) -> Result<Probe, ToolError> {
    let args: Vec<&std::ffi::OsStr> = vec![
        "-v".as_ref(),
        "error".as_ref(),
        "-select_streams".as_ref(),
        selector.as_ref(),
        "-count_packets".as_ref(),
        "-show_streams".as_ref(),
        "-of".as_ref(),
        "json".as_ref(),
        path.as_os_str(),
    ];
    parsed(tools, run(tools, &args)?)
}

pub fn source_id(meta: &std::fs::Metadata) -> SourceId {
    use std::os::unix::fs::MetadataExt;
    SourceId {
        dev: meta.dev(),
        ino: meta.ino(),
        size: meta.size(),
        mtime_ns: meta
            .mtime()
            .saturating_mul(1_000_000_000)
            .saturating_add(meta.mtime_nsec()),
    }
}

/// Whether `path` still is the source that `spec` was planned from, or with `copied` a copy of it.
///
/// Device and inode numbers alone say nothing: a disk that is mounted again may have others.
pub fn is_source(path: &std::path::Path, spec: &Spec, copied: bool) -> std::io::Result<bool> {
    let meta = std::fs::metadata(path)?;
    let (found, planned) = (source_id(&meta), &spec.source_id);
    let same_time = found.mtime_ns == planned.mtime_ns
        || copied && is_rounded(found.mtime_ns, planned.mtime_ns);
    if !meta.is_file() || found.size != planned.size || !same_time {
        return Ok(false);
    }
    match &spec.source_sample {
        Some(sample) => Ok(crate::files::source_sample(path)? == *sample),
        None => Ok(copied || found == *planned),
    }
}

/// Whether `time` is `exact` as a disk keeps it that counts in larger steps: NTFS and Windows
/// shares in 100 ns, ExFAT in 10 ms, FAT in 2 s.
fn is_rounded(time: i64, exact: i64) -> bool {
    [
        100,
        1_000,
        1_000_000,
        10_000_000,
        1_000_000_000,
        2_000_000_000,
    ]
    .into_iter()
    .any(|step| time % step == 0 && time.abs_diff(exact) < step.unsigned_abs())
}

/// How many frames the video has, and whether its own timestamps can be trusted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Timing {
    pub frames: u64,
    /// The frames are evenly spaced at the stream's rate, but the presentation timestamps don't
    /// say so. The frame source must be told the rate.
    pub assume_rate: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Cached {
    probe: Probe,
    timing: Timing,
}

/// Some Blu-ray AVC titles keep each field in its own packet. Decoding a short sample tells these
/// from interlaced frames in single packets.
fn has_field_packets(
    tools: &ResolvedTools,
    path: &Path,
    video: &Stream,
) -> Result<bool, ToolError> {
    if video.codec_name.as_deref() != Some("h264")
        || !xdis_core::decide::is_interlaced(video.field_order.as_deref())
    {
        return Ok(false);
    }
    let sample = count(
        tools,
        path,
        video,
        &["-read_intervals", "%+#240", "-count_packets"],
    )?;
    Ok(sample.0 > sample.1 + 1)
}

/// The packets and decoded frames of the video stream, with more ffprobe options.
fn count(
    tools: &ResolvedTools,
    path: &Path,
    video: &Stream,
    options: &[&str],
) -> Result<(u64, u64), ToolError> {
    let selector = video.index.to_string();
    let mut args: Vec<&std::ffi::OsStr> = ["-v", "error", "-select_streams", &selector]
        .into_iter()
        .chain(options.iter().copied())
        .chain(["-count_frames", "-show_streams", "-of", "json"])
        .map(std::ffi::OsStr::new)
        .collect();
    args.push(path.as_os_str());
    let counted = parsed(tools, run(tools, &args)?)?;
    let stream = counted.streams.first();
    Ok((
        stream.and_then(Stream::packets).unwrap_or(0),
        stream.and_then(Stream::frames).unwrap_or(0),
    ))
}

/// Some VC-1 remuxes lack the presentation timestamps of many packets. Their rate is still known
/// when every decode timestamp is on the stream's frame grid and no packet is reordered.
fn check_decode_grid(
    packets: &[(Option<i64>, Option<i64>)],
    rate: Rate,
    time_base: Rate,
) -> Result<(), String> {
    let tick = i128::from(time_base.num) * i128::from(rate.num);
    let frame = i128::from(time_base.den) * i128::from(rate.den);
    // Two milliseconds, in the same units; a coarser time base rounds by a tick.
    let unit = i128::from(time_base.den) * i128::from(rate.num);
    let slack = (unit / 500).max(tick) as u128;
    for (i, (pts, dts)) in packets.iter().enumerate() {
        let Some(dts) = dts else {
            return Err(format!("packet {} has no decode timestamp", i + 1));
        };
        if (i128::from(*dts) * tick).abs_diff(i as i128 * frame) > slack {
            return Err(format!("irregular decode timestamp at packet {}", i + 1));
        }
        if let Some(pts) = pts
            && ((i128::from(*pts) - i128::from(*dts)) * tick).unsigned_abs() > slack
        {
            return Err(format!("reordered packet {}", i + 1));
        }
    }
    Ok(())
}

/// The number of the first frame that is not at its time, from sorted timestamps. `tick` and
/// `frame` are the time base and the time of a frame in the same units.
///
/// Matroska rounds timestamps to its time base. Two rounded ones can be one tick farther apart than
/// their mathematical interval, so both the interval and the cumulative timing are checked.
fn off_cadence(pts: &[i64], tick: i128, frame: i128) -> Option<usize> {
    let first = *pts.first()?;
    let timing = |pts: i64, after: i64| (i128::from(pts) - i128::from(after)) * tick;
    // Some muxers round twice. Two ticks are still far less than a frame when a frame has 16 or more.
    let slack = (if frame >= tick * 16 { tick * 2 } else { tick }) as u128;
    pts.windows(2)
        .enumerate()
        .find(|(i, pair)| {
            pair[1] == pair[0]
                || timing(pair[1], pair[0]).abs_diff(frame) > slack
                || timing(pair[1], first).abs_diff((*i as i128 + 1) * frame) > slack
        })
        .map(|(i, _)| i + 2)
}

/// Counts the video packets and checks their presentation cadence. Video packets arrive in decode
/// order, so B-frame reordering must be removed before comparing frame times.
fn check_cadence(tools: &ResolvedTools, path: &Path, video: &Stream) -> Result<Timing, ToolError> {
    let error = |message| ToolError::Output {
        tool: tools.ffprobe.display().to_string(),
        message,
    };
    let Some(rate) = video.avg_frame_rate.as_deref().and_then(Rate::parse) else {
        // Let `decide` report the missing nominal frame rate.
        return Ok(Timing::default());
    };
    if has_field_packets(tools, path, video)? {
        // The loop filter doesn't change how many frames there are. BestSource counts them again
        // with its own decoder when it builds the index.
        let (_, frames) = count(
            tools,
            path,
            video,
            &["-threads", "6", "-skip_loop_filter", "all"],
        )?;
        return Ok(Timing {
            frames,
            assume_rate: true,
        });
    }
    let time_base = video
        .time_base
        .as_deref()
        .and_then(Rate::parse)
        .ok_or_else(|| error("cannot check video cadence without a stream time base".into()))?;
    if [rate.num, rate.den, time_base.num, time_base.den]
        .into_iter()
        .any(|n| i32::try_from(n).is_err())
    {
        return Err(error(
            "video timing is outside FFmpeg's rational range".into(),
        ));
    }
    let selector = video.index.to_string();
    let mut args: Vec<_> = [
        "-v",
        "error",
        "-select_streams",
        &selector,
        "-show_entries",
        "packet=pts,dts",
        "-of",
        "csv=p=0",
    ]
    .into_iter()
    .map(std::ffi::OsStr::new)
    .collect();
    args.push(path.as_os_str());
    let output = run(tools, &args)?;
    let text = std::str::from_utf8(&output)
        .map_err(|_| error("ffprobe produced invalid text for video timestamps".into()))?;
    let packets = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut fields = line.split(',').map(|field| match field {
                "N/A" | "" => Ok(None),
                number => number.parse::<i64>().map(Some),
            });
            Ok((
                fields.next().unwrap_or(Ok(None))?,
                fields.next().unwrap_or(Ok(None))?,
            ))
        })
        .collect::<Result<Vec<(Option<i64>, Option<i64>)>, std::num::ParseIntError>>()
        .map_err(|e| error(format!("unreadable video timestamp: {e}")))?;
    let mut pts: Vec<i64> = packets.iter().filter_map(|(pts, _)| *pts).collect();
    if pts.len() < packets.len() {
        check_decode_grid(&packets, rate, time_base).map_err(|why| {
            error(format!(
                "{} of {} video packets have no presentation timestamp, and {why}",
                packets.len() - pts.len(),
                packets.len()
            ))
        })?;
        return Ok(Timing {
            frames: packets.len() as u64,
            assume_rate: true,
        });
    }
    pts.sort_unstable();
    if pts.is_empty() {
        return Ok(Timing::default());
    }
    let tick = i128::from(time_base.num) * i128::from(rate.num);
    let frame = i128::from(time_base.den) * i128::from(rate.den);
    if let Some(at) = off_cadence(&pts, tick, frame) {
        return Err(error(format!(
            "variable frame rate: video timing differs from {rate} at frame {at}"
        )));
    }
    Ok(Timing {
        frames: pts.len() as u64,
        assume_rate: false,
    })
}

/// A probe and the video frame count, after confirming constant frame timing.
pub fn probe_source(
    tools: &ResolvedTools,
    cache: Option<&Path>,
    path: &Path,
    id: SourceId,
) -> Result<(Probe, Timing), ToolError> {
    let key = xdis_core::hash_hex(
        serde_json::json!(["probe/4", path, id, tools.ffprobe])
            .to_string()
            .as_bytes(),
    );
    let file: Option<PathBuf> = cache.map(|c| c.join(format!("{key}.json")));
    if let Some(f) = &file
        && let Ok(bytes) = std::fs::read(f)
        && let Ok(c) = serde_json::from_slice::<Cached>(&bytes)
    {
        return Ok((c.probe, c.timing));
    }
    let mut probe = probe(tools, path, false)?;
    let mut videos = probe
        .streams
        .iter()
        .filter(|s| s.is("video") && !s.disposition("attached_pic"));
    let (timing, hdr) = match (videos.next(), videos.next()) {
        (Some(video), None) => (
            check_cadence(tools, path, video)?,
            matches!(
                video.color_transfer.as_deref(),
                Some("smpte2084" | "arib-std-b67")
            )
            .then_some(video.index),
        ),
        _ => (Timing::default(), None),
    };
    if let Some(index) = hdr {
        probe.frames = first_frames(tools, path, index)?.frames;
    }
    if let Some(f) = &file
        && let Some(dir) = f.parent()
        && std::fs::create_dir_all(dir).is_ok()
    {
        let text = serde_json::to_vec(&Cached {
            probe: probe.clone(),
            timing,
        })
        .expect("a probe serializes");
        let _ = crate::files::write_atomic(f, &text);
    }
    Ok((probe, timing))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_time_may_be_rounded_twice() {
        // Milliseconds at 24000/1001: the units are 1/24000 ms, a tick is 24000 and a frame 1001000.
        let (tick, frame) = (24_000, 1_001_000);
        let exact: Vec<i64> = (0..200).map(|i| (i * 1001 + 12) / 24).collect();
        assert_eq!(off_cadence(&exact, tick, frame), None);
        for (by, found) in [(1, None), (-1, None), (3, Some(51)), (-3, Some(51))] {
            let mut pts = exact.clone();
            pts[50] += by;
            assert_eq!(off_cadence(&pts, tick, frame), found, "{by}");
        }
        // One frame that is twice as long, and a drift.
        let late: Vec<i64> = (0..200)
            .map(|i| exact[i] + if i > 99 { 42 } else { 0 })
            .collect();
        assert_eq!(off_cadence(&late, tick, frame), Some(101));
        let slow: Vec<i64> = (0..200).map(|i| i * 42).collect();
        assert!(off_cadence(&slow, tick, frame).is_some());
        // Frames of few ticks get no more than one.
        assert_eq!(off_cadence(&[0, 10, 22, 30], 1, 10), Some(3));
        assert_eq!(off_cadence(&[0, 10, 21, 30], 1, 10), None);
    }

    #[test]
    fn a_copy_may_have_a_rounded_time() {
        let exact = 1_766_600_001_234_567_891;
        for rounded in [
            1_766_600_001_234_567_800,
            1_766_600_001_230_000_000,
            1_766_600_001_000_000_000,
            1_766_600_000_000_000_000,
            1_766_600_002_000_000_000,
        ] {
            assert!(is_rounded(rounded, exact), "{rounded}");
        }
        for other in [
            1_766_600_001_234_567_892,
            1_766_600_001_250_000_000,
            1_766_600_001_234_000_001,
            1_766_600_004_000_000_000,
        ] {
            assert!(!is_rounded(other, exact), "{other}");
        }
    }

    #[test]
    fn a_source_is_known_by_its_size_time_and_sample() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.mkv");
        std::fs::write(&path, b"a film").unwrap();
        let mut spec: Spec = serde_json::from_value(serde_json::json!({
            "title": "", "source": "/s", "source_id": {"dev": 0, "ino": 0, "size": 0, "mtime_ns": 0}, "output": "/o",
            "settings": {}, "ffmpeg_version": "",
            "decision": {"video_index": 0, "field_order": "tt", "qtgmc": true, "rate": "60000/1001", "frames": 10,
                         "pix_fmt": "yuv420p10le", "width": 0, "height": 0, "color_args": [], "audio": [], "subtitles": [], "chunks": []}
        }))
        .unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        spec.source_id = source_id(&meta);
        spec.source_sample = Some(crate::files::source_sample(&path).unwrap());
        assert!(is_source(&path, &spec, false).unwrap());
        // As after the disk was mounted again.
        spec.source_id.dev += 1;
        spec.source_id.ino += 1;
        assert!(is_source(&path, &spec, false).unwrap());
        let write = |bytes: &[u8], time| {
            std::fs::write(&path, bytes).unwrap();
            let times = std::fs::FileTimes::new().set_modified(time);
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_times(times)
                .unwrap();
        };
        let time = meta.modified().unwrap();
        write(b"b film", time);
        assert!(!is_source(&path, &spec, false).unwrap());
        assert!(!is_source(&path, &spec, true).unwrap());
        let whole = std::time::UNIX_EPOCH
            + std::time::Duration::from_secs(
                time.duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs(),
            );
        write(b"a film", whole);
        assert!(is_source(&path, &spec, true).unwrap());
        write(b"a film", whole + std::time::Duration::from_secs(60));
        assert!(!is_source(&path, &spec, true).unwrap());
    }

    #[test]
    fn missing_presentation_times_need_an_exact_decode_grid() {
        let rate = Rate::new(24000, 1001).unwrap();
        let ms = Rate::new(1, 1000).unwrap();
        // As one real source: Matroska milliseconds, with over half of the PTS missing.
        let good: Vec<_> = (0..5000_i64)
            .map(|i| {
                let t = (i * 1_001_000 + 12_000) / 24_000;
                ((i % 3 == 0).then_some(t), Some(t))
            })
            .collect();
        check_decode_grid(&good, rate, ms).unwrap();
        let broken = |i: usize, packet: (Option<i64>, Option<i64>)| {
            let mut packets = good.clone();
            packets[i] = packet;
            check_decode_grid(&packets, rate, ms).unwrap_err()
        };
        let t = good[3000].1.unwrap();
        assert!(broken(3000, (None, None)).contains("no decode"));
        assert!(broken(3000, (None, Some(t + 5))).contains("irregular"));
        assert!(broken(3000, (Some(t + 42), Some(t))).contains("reordered"));
        // A dropped frame moves everything after it.
        let mut dropped = good.clone();
        dropped.remove(100);
        assert!(check_decode_grid(&dropped, rate, ms).is_err());
    }
}
