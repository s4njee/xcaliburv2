//! The checks on each result (plan.md G6): an index against the plan, a chunk's frames and
//! format, and the joined file against the source, before anything is published.

use xdis_core::{Chunk, Probe, Rate, Spec, SubAction, TrackNames};

/// `Frames: 312096` and `FPS: 60000/1001 (59.940 fps)` from `vspipe --info`.
pub fn vspipe_info(stdout: &str) -> Option<(u64, Rate)> {
    let field = |name: &str| {
        stdout.lines().find_map(|l| {
            l.strip_prefix(name)
                .and_then(|r| r.strip_prefix(':'))
                .map(str::trim)
        })
    };
    let frames = field("Frames")?.parse().ok()?;
    let rate = Rate::parse(field("FPS")?.split_whitespace().next()?)?;
    Some((frames, rate))
}

pub fn check_index(spec: &Spec, stdout: &str) -> Result<(), String> {
    let d = &spec.decision;
    match vspipe_info(stdout) {
        Some((frames, rate)) if frames == d.frames && rate == d.rate => Ok(()),
        Some((frames, rate)) => Err(format!(
            "the index has {frames} frames at {rate}; the plan has {} at {}",
            d.frames, d.rate
        )),
        None => Err(format!(
            "vspipe --info said nothing readable: {}",
            stdout.trim()
        )),
    }
}

/// A chunk, probed with its video packets counted.
pub fn check_chunk(spec: &Spec, chunk: &Chunk, probe: &Probe) -> Result<(), String> {
    let d = &spec.decision;
    let v = probe.of("video");
    let [s] = v[..] else {
        return Err(format!(
            "chunk {} has {} video streams",
            chunk.index,
            v.len()
        ));
    };
    let start = s.start_time.as_deref().and_then(|t| t.parse::<f64>().ok());
    let rate = s.avg_frame_rate.as_deref().and_then(Rate::parse);
    let problems = [
        (s.codec_name.as_deref() != Some("av1")).then(|| format!("codec {:?}", s.codec_name)),
        (s.pix_fmt.as_deref() != Some(d.pix_fmt.as_str()))
            .then(|| format!("pixel format {:?}", s.pix_fmt)),
        (s.packets() != Some(chunk.count))
            .then(|| format!("{:?} frames, not {}", s.packets(), chunk.count)),
        (start != Some(0.0)).then(|| format!("start {:?}", s.start_time)),
        (!rate.is_some_and(|r| r.close_to(d.rate))).then(|| format!("rate {:?}", s.avg_frame_rate)),
    ];
    let problems: Vec<String> = problems.into_iter().flatten().collect();
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("chunk {}: {}", chunk.index, problems.join(", ")))
    }
}

pub fn check_audio(spec: &Spec, probe: &Probe) -> Result<(), String> {
    let n = probe.of("audio").len();
    if n != spec.decision.audio.len() {
        return Err(format!(
            "the audio file has {n} tracks, not {}",
            spec.decision.audio.len()
        ));
    }
    Ok(())
}

/// With clean names, every track must be the one that was planned: its channels, language and
/// title, in order.
fn check_names(spec: &Spec, out: &Probe, source: &Probe, problems: &mut Vec<String>) {
    if spec.settings.track_names != TrackNames::Clean {
        return;
    }
    for (track, want) in out.of("audio").iter().zip(&spec.decision.audio) {
        let Some(label) = &want.label else { continue };
        let got = (track.channels, track.language(), track.title());
        if got
            != (
                Some(want.channels),
                label.language.as_deref(),
                Some(label.title.as_str()),
            )
        {
            problems.push(format!("audio track {got:?}, not {:?}", label.title));
        }
    }
    let originals = source.of("subtitle");
    for (track, want) in out.of("subtitle").iter().zip(&spec.decision.subtitles) {
        let original = originals.get(want.ordinal as usize);
        let expected = match &want.action {
            SubAction::Ocr { language } => (Some(language.as_str()), want.label.as_deref()),
            SubAction::Copy => (
                original.and_then(|s| s.language()),
                original.and_then(|s| s.title()),
            ),
        };
        let got = (track.language(), track.title());
        if got != expected {
            problems.push(format!("subtitle track {got:?}, not {expected:?}"));
        }
    }
}

/// The joined file, probed with packets counted, against the spec and the source's probe.
pub fn check_mux(spec: &Spec, out: &Probe, source: &Probe) -> Result<(), String> {
    let d = &spec.decision;
    let video = out.of("video");
    let mut problems = Vec::new();
    match video.first() {
        Some(v) if video.len() == 1 => {
            if v.codec_name.as_deref() != Some("av1") {
                problems.push(format!("video codec {:?}", v.codec_name));
            }
            if v.pix_fmt.as_deref() != Some(d.pix_fmt.as_str()) {
                problems.push(format!("pixel format {:?}, not {}", v.pix_fmt, d.pix_fmt));
            }
            if v.packets() != Some(d.frames) {
                problems.push(format!("{:?} video frames, not {}", v.packets(), d.frames));
            }
            if !v
                .avg_frame_rate
                .as_deref()
                .and_then(Rate::parse)
                .is_some_and(|r| r.close_to(d.rate))
            {
                problems.push(format!("frame rate {:?}, not {}", v.avg_frame_rate, d.rate));
            }
        }
        _ => problems.push(format!("{} video streams", video.len())),
    }
    let (audio, subs) = (out.of("audio").len(), out.of("subtitle").len());
    if audio != d.audio.len() {
        problems.push(format!("{audio} audio tracks, not {}", d.audio.len()));
    }
    if subs != d.subtitles.len() {
        problems.push(format!("{subs} subtitle tracks, not {}", d.subtitles.len()));
    }
    check_names(spec, out, source, &mut problems);
    if !out.same_chapters(source) {
        problems.push(format!(
            "{} chapters that differ from the source's {}",
            out.chapters.len(),
            source.chapters.len()
        ));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("the mux has {}", problems.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_vspipe_info() {
        let out = "Width: 1920\nHeight: 1080\nFrames: 312096\nFPS: 60000/1001 (59.940 fps)\nFormat Name: YUV420P10\n";
        assert_eq!(
            vspipe_info(out),
            Some((312_096, Rate::new(60000, 1001).unwrap()))
        );
        assert_eq!(vspipe_info("nothing"), None);
    }

    #[test]
    fn a_chunk_must_be_exact() {
        let spec: Spec = serde_json::from_value(serde_json::json!({
            "title": "", "source": "/s", "source_id": {"dev": 0, "ino": 0, "size": 0, "mtime_ns": 0}, "output": "/o",
            "settings": {}, "ffmpeg_version": "",
            "decision": {"video_index": 0, "field_order": "tt", "qtgmc": true, "rate": "60000/1001", "frames": 10,
                         "pix_fmt": "yuv420p10le", "width": 0, "height": 0, "color_args": [], "audio": [], "subtitles": [], "chunks": []}
        }))
        .unwrap();
        let chunk = Chunk {
            index: 3,
            start: 0,
            count: 10,
        };
        let good = Probe::parse(br#"{"streams":[{"index":0,"codec_type":"video","codec_name":"av1","pix_fmt":"yuv420p10le",
            "nb_read_packets":"10","start_time":"0.000000","avg_frame_rate":"1000000000/16683333"}]}"#).unwrap();
        check_chunk(&spec, &chunk, &good).unwrap();
        let mut bad = good.clone();
        bad.streams[0].codec_name = Some("h264".into());
        assert!(
            check_chunk(&spec, &chunk, &bad)
                .unwrap_err()
                .contains("codec")
        );
        let mut bad = good.clone();
        bad.streams[0].nb_read_packets = Some("9".into());
        assert!(
            check_chunk(&spec, &chunk, &bad)
                .unwrap_err()
                .contains("not 10")
        );
        let mut bad = good.clone();
        bad.streams[0].pix_fmt = Some("yuv420p".into());
        assert!(
            check_chunk(&spec, &chunk, &bad)
                .unwrap_err()
                .contains("pixel format")
        );
        let mut bad = good.clone();
        bad.streams[0].start_time = Some("0.016".into());
        assert!(
            check_chunk(&spec, &chunk, &bad)
                .unwrap_err()
                .contains("start")
        );
        let mut bad = good;
        bad.streams[0].avg_frame_rate = Some("30000/1001".into());
        assert!(
            check_chunk(&spec, &chunk, &bad)
                .unwrap_err()
                .contains("rate")
        );

        let mut progressive = spec.clone();
        progressive.decision.qtgmc = false;
        assert_eq!(spec.encode_memory_mib(), 3500);
        assert_eq!(progressive.encode_memory_mib(), 1600);
    }
}
