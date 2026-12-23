//! Short samples of a source, to see what a setting does before a whole title gets it
//! (backlog.md G19): where to take them, how to cut them out, and what they say of the whole.

use std::path::Path;
use std::process::Command;

use xdis_core::{AudioAction, Decision, Probe, Stream};

use crate::commands::{self, Ctx};
use crate::tools::ResolvedTools;

/// What a second of the picture is like. Only good for comparing places of one source.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    /// 0 to 255, whatever the bit depth.
    pub luma: f64,
    pub motion: f64,
    pub grain: f64,
}

/// A second at `at`, decoded and measured.
pub fn look(tools: &ResolvedTools, source: &Path, at: f64) -> Command {
    let mut c = Command::new(&tools.ffmpeg);
    c.args(["-nostdin", "-hide_banner", "-v", "error"]);
    c.args(["-ss", &format!("{at:.3}"), "-t", "1", "-i"]);
    c.arg(source).args(["-map", "0:v:0", "-vf"]);
    c.args([
        "signalstats=stat=tout,metadata=print:file=-",
        "-f",
        "null",
        "-",
    ]);
    c
}

/// The means of what [`look`] printed. `None`: it decoded nothing.
pub fn read_look(lines: &str) -> Option<Look> {
    let mut sums = [0.0; 3];
    let mut frames = 0.0;
    let mut depth = 8.0;
    for line in lines.lines() {
        let Some((key, value)) = line
            .strip_prefix("lavfi.signalstats.")
            .and_then(|line| line.split_once('='))
        else {
            continue;
        };
        let Ok(value) = value.trim().parse::<f64>() else {
            continue;
        };
        match key {
            "YAVG" => {
                sums[0] += value;
                frames += 1.0;
            }
            "YDIF" => sums[1] += value,
            "TOUT" => sums[2] += value,
            "YBITDEPTH" => depth = value,
            _ => {}
        }
    }
    let scale = 2f64.powf(8.0 - depth);
    (frames > 0.0).then(|| Look {
        luma: sums[0] / frames * scale,
        motion: sums[1] / frames * scale,
        grain: sums[2] / frames,
    })
}

/// Seconds at which to look, evenly over the source without its first and last twentieth, where
/// logos and credits are.
pub fn places(duration: f64, seconds: f64, count: usize) -> Vec<f64> {
    let (from, to) = (duration * 0.05, (duration * 0.95 - seconds).max(0.0));
    if to <= from {
        return vec![0.0];
    }
    let step = (to - from) / count as f64;
    (0..count).map(|n| from + step * (n as f64 + 0.5)).collect()
}

/// Nearly black pictures say nothing about a setting. Limited video's black is 16.
const BLACK: f64 = 22.0;

/// The dark, the bright, the moving and the grainy place, as many as there are, each `apart`
/// seconds from the others.
pub fn pick(looks: &[(f64, Look)], apart: f64) -> Vec<(&'static str, f64)> {
    let mut left: Vec<_> = looks.iter().filter(|(_, l)| l.luma > BLACK).collect();
    if left.is_empty() {
        left = looks.iter().collect();
    }
    let mut found: Vec<(&'static str, f64)> = Vec::new();
    type Kind = (&'static str, fn(&Look) -> f64);
    let kinds: [Kind; 4] = [
        ("dark", |l| -l.luma),
        ("bright", |l| l.luma),
        ("moving", |l| l.motion),
        ("grainy", |l| l.grain),
    ];
    for (name, how) in kinds {
        left.retain(|(at, _)| found.iter().all(|(_, other)| (at - other).abs() >= apart));
        let most = left.iter().max_by(|a, b| how(&a.1).total_cmp(&how(&b.1)));
        if let Some((at, _)) = most {
            found.push((name, *at));
        }
    }
    found
}

/// A sample as a file of its own: like a chunk's piece (G27), and without the pictures before its
/// first keyframe, which need others that are not there.
pub fn cut(
    tools: &ResolvedTools,
    source: &Path,
    keyframes: &[f64],
    at: f64,
    seconds: f64,
    out: &Path,
) -> Option<Command> {
    // The last keyframe before the place, and the first one after its end.
    let from = keyframes
        .iter()
        .copied()
        .filter(|&k| k <= at)
        .max_by(f64::total_cmp);
    let from = from.or_else(|| keyframes.iter().copied().min_by(f64::total_cmp))?;
    let to = keyframes
        .iter()
        .copied()
        .filter(|&k| k >= from + seconds)
        .min_by(f64::total_cmp);
    let cut = xdis_core::piece::Cut {
        from,
        to,
        expected: 0,
    };
    let mut c = commands::cut(
        tools,
        source,
        &cut,
        &["-bsf:v", "noise=drop=lt(pts\\,startpts)"],
        out,
    );
    c.stdin(std::process::Stdio::null());
    Some(c)
}

/// The score of an encoded sample against its source, filtered as the encoder saw it: the frame
/// source, and FFmpeg, which prints the score.
pub fn vmaf(ctx: &Ctx, encoded: &Path) -> (Command, Command) {
    let d = &ctx.spec.decision;
    let frames = commands::frames(ctx, 0, d.frames - 1);
    let mut ff = Command::new(&ctx.tools.ffmpeg);
    ff.args(["-nostdin", "-hide_banner", "-v", "info", "-nostats", "-i"]);
    ff.arg(encoded);
    ff.args(["-f", "yuv4mpegpipe", "-i", "pipe:0", "-lavfi"]);
    let model = if ctx.spec.picture().1 > 1200 {
        "vmaf_4k_v0.6.1"
    } else {
        "vmaf_v0.6.1"
    };
    let same = format!("format={},settb=1/1000,setpts=N", d.pix_fmt);
    let mut picture = commands::picture_filters(ctx.spec);
    picture.push(same.clone());
    let picture = picture.join(",");
    ff.arg(format!(
        "[0:v]{same}[a];[1:v]{picture}[b];[a][b]libvmaf=n_threads=4:model=version={model}"
    ));
    ff.args(["-f", "null", "-"]);
    (frames, ff)
}

pub fn read_vmaf(log: &str) -> Option<f64> {
    let (_, score) = log.rsplit_once("VMAF score: ")?;
    score.split_whitespace().next()?.parse().ok()
}

/// One sample before and after.
#[derive(Clone, Copy, Debug)]
pub struct Sizes {
    pub source: u64,
    pub encoded: u64,
}

/// The picture's size in all of a source with `source` bytes of it, and how far that may be off.
/// A place that was hard for the disc's encoder is hard for this one too, so the samples count by
/// their size there.
pub fn whole(samples: &[Sizes], source: u64) -> Option<(u64, Option<u64>)> {
    let before: f64 = samples.iter().map(|s| s.source as f64).sum();
    if before == 0.0 {
        return None;
    }
    let after: f64 = samples.iter().map(|s| s.encoded as f64).sum();
    let ratio = after / before;
    let n = samples.len() as f64;
    let margin = (samples.len() > 1).then(|| {
        let off: f64 = samples
            .iter()
            .map(|s| (s.encoded as f64 - ratio * s.source as f64).powi(2))
            .sum();
        let error = (off * n / (n - 1.0)).sqrt() / before;
        (2.0 * error * source as f64) as u64
    });
    Some(((ratio * source as f64) as u64, margin))
}

fn stream_bytes(stream: &Stream, seconds: f64) -> Option<u64> {
    let tag = |name: &str| {
        let mut tags = stream.tags.iter();
        tags.find(|(key, _)| key.to_ascii_uppercase().starts_with(name))
            .and_then(|(_, value)| value.parse::<f64>().ok())
    };
    tag("NUMBER_OF_BYTES")
        .map(|bytes| bytes as u64)
        .or_else(|| {
            let rate = tag("BPS")?;
            Some((rate / 8.0 * seconds) as u64)
        })
}

/// The bytes of a source's picture, as its file says or, without that, those that no other
/// stream is known to have.
pub fn picture_bytes(probe: &Probe, file: u64, seconds: f64) -> u64 {
    let video = probe.of("video");
    if let Some(bytes) = video.first().and_then(|v| stream_bytes(v, seconds)) {
        return bytes.min(file);
    }
    let others = probe.streams.iter().filter(|s| !s.is("video"));
    let known: u64 = others.filter_map(|s| stream_bytes(s, seconds)).sum();
    file.saturating_sub(known)
}

/// The bytes of the sound in the new file. The flag says that a copied track is not in them.
pub fn sound_bytes(probe: &Probe, decision: &Decision, seconds: f64) -> (u64, bool) {
    let tracks = probe.of("audio");
    let (mut sum, mut missing) = (0, false);
    for track in &decision.audio {
        match &track.action {
            AudioAction::Opus { kbps, .. } => {
                sum += (f64::from(*kbps) * 125.0 * seconds) as u64;
            }
            AudioAction::Copy => {
                let stream = tracks.get(track.ordinal as usize);
                match stream.and_then(|s| stream_bytes(s, seconds)) {
                    Some(bytes) => sum += bytes,
                    None => missing = true,
                }
            }
        }
    }
    (sum, missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_places_differ_and_black_is_not_dark() {
        let look = |luma, motion, grain| Look {
            luma,
            motion,
            grain,
        };
        let looks = [
            (100.0, look(16.0, 0.0, 0.0)),
            (200.0, look(30.0, 1.0, 0.1)),
            (205.0, look(29.0, 9.0, 0.1)),
            (300.0, look(180.0, 2.0, 0.2)),
            (400.0, look(90.0, 8.0, 0.1)),
            (500.0, look(80.0, 1.0, 0.9)),
        ];
        assert_eq!(
            pick(&looks, 10.0),
            [
                ("dark", 205.0),
                ("bright", 300.0),
                ("moving", 400.0),
                ("grainy", 500.0)
            ]
        );
        assert_eq!(pick(&looks[..1], 10.0), [("dark", 100.0)]);
        let at = places(1000.0, 10.0, 4);
        assert!(at.len() == 4 && at[0] > 50.0 && at[3] < 940.0, "{at:?}");
        assert_eq!(places(5.0, 10.0, 4), [0.0]);
    }

    #[test]
    fn ten_bit_pictures_are_measured_like_others() {
        let text = |scale: f64| {
            format!(
                "frame:0\nlavfi.signalstats.YAVG={}\nlavfi.signalstats.YDIF={}\nlavfi.signalstats.YBITDEPTH={}\nlavfi.signalstats.TOUT=0.5\n",
                50.0 * scale,
                2.0 * scale,
                if scale > 1.0 { 10 } else { 8 }
            )
        };
        assert_eq!(read_look(&text(1.0)), read_look(&text(4.0)));
        assert_eq!(read_look("nothing"), None);
        assert_eq!(
            read_vmaf("[libvmaf @ 0x1] VMAF score: 94.18\n"),
            Some(94.18)
        );
    }

    #[test]
    fn a_whole_file_is_estimated_with_a_margin() {
        let of = |source, encoded| Sizes { source, encoded };
        let even = [of(100, 10), of(300, 30)];
        assert_eq!(whole(&even, 4000), Some((400, Some(0))));
        let (size, margin) = whole(&[of(100, 5), of(100, 15)], 4000).unwrap();
        assert_eq!(size, 400);
        assert!(margin.unwrap() > 200);
        assert_eq!(whole(&even[..1], 4000), Some((400, None)));
        assert_eq!(whole(&[], 4000), None);
    }
}
