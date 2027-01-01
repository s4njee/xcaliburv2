//! The checks on each result (plan.md G6): an index against the plan, a chunk's frames and
//! format, and the joined file against the source, before anything is published.

use xdis_core::{Chunk, Probe, Rate, SideData, Spec, Stream, SubAction, TrackNames};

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

/// The frame count must match exactly; the rate only closely, as for chunks and the joined file.
/// A container's average rate is frames over its duration, so a source can plan at `13978/583`
/// while BestSource reads the stream's own `24000/1001`: the same frames, the same timing.
pub fn check_index(spec: &Spec, stdout: &str) -> Result<(), String> {
    let d = &spec.decision;
    match vspipe_info(stdout) {
        Some((frames, rate)) if frames == d.frames && rate.close_to(d.rate) => Ok(()),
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
    let mut problems: Vec<String> = problems.into_iter().flatten().collect();
    check_hdr(spec, s, &mut problems);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("chunk {}: {}", chunk.index, problems.join(", ")))
    }
}

/// The joined file has the source's colour values, where the source has them and they have an
/// AV1 code (G21.7). Not for files made before: legacy's and the first xdis2 files have none.
pub fn check_colour(spec: &Spec, out: &Probe) -> Result<(), String> {
    let Some(video) = out.of("video").first().copied() else {
        return Err("the mux has no video stream".into());
    };
    let mut problems = Vec::new();
    for pair in spec.decision.color_args.chunks(2) {
        let got = match pair[0].as_str() {
            "-color_range" => &video.color_range,
            "-colorspace" => &video.color_space,
            "-color_primaries" => &video.color_primaries,
            "-color_trc" => &video.color_transfer,
            _ => continue,
        };
        let Some(want) = pair.get(1) else { continue };
        let Some(code) = crate::commands::h273(&pair[0], want) else {
            continue;
        };
        if got
            .as_deref()
            .and_then(|g| crate::commands::h273(&pair[0], g))
            != Some(code)
        {
            problems.push(format!("{} {got:?}, not {want}", &pair[0][1..]));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("the mux has {}", problems.join(", ")))
    }
}

/// An HDR result has the source's colour tags and static metadata, as Matroska's header says.
fn check_hdr(spec: &Spec, video: &Stream, problems: &mut Vec<String>) {
    let Some(hdr) = &spec.decision.hdr else {
        return;
    };
    for pair in spec.decision.color_args.chunks(2) {
        let (got, name) = match pair[0].as_str() {
            "-color_range" => (&video.color_range, "colour range"),
            "-colorspace" => (&video.color_space, "matrix"),
            "-color_primaries" => (&video.color_primaries, "primaries"),
            "-color_trc" => (&video.color_transfer, "transfer"),
            _ => continue,
        };
        if let Some(want) = pair.get(1)
            && got.as_deref() != Some(want.as_str())
        {
            problems.push(format!("{name} {got:?}, not {want}"));
        }
    }
    problems.extend(hdr.check(
        video.side_data(SideData::MASTERING),
        video.side_data(SideData::LIGHT),
    ));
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
            let (width, height) = spec.picture();
            if (width, height) != (d.width, d.height)
                && (v.width, v.height) != (Some(width), Some(height))
            {
                problems.push(format!(
                    "a picture of {:?} by {:?}, not {width} by {height}",
                    v.width, v.height
                ));
            }
            check_hdr(spec, v, &mut problems);
            if let Some(dovi) = &d.dovi {
                problems.extend(dovi.check(v.side_data(SideData::DOVI_CONFIG)));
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
    for (track, want) in out.of("subtitle").iter().zip(&d.subtitles) {
        if want.is_styled() && track.codec_name.as_deref() != Some("ass") {
            problems.push(format!(
                "subtitle track {} as {:?}, not ASS",
                want.ordinal, track.codec_name
            ));
        }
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
    fn an_index_matches_frames_exactly_and_the_rate_closely() {
        let spec: Spec = serde_json::from_value(serde_json::json!({
            "title": "", "source": "/s", "source_id": {"dev": 0, "ino": 0, "size": 0, "mtime_ns": 0}, "output": "/o",
            "settings": {}, "ffmpeg_version": "",
            "decision": {"video_index": 0, "field_order": "progressive", "qtgmc": false, "rate": "13978/583", "frames": 75214,
                         "pix_fmt": "yuv420p10le", "width": 0, "height": 0, "color_args": [], "audio": [], "subtitles": [], "chunks": []}
        }))
        .unwrap();
        let info = |frames: u64, fps: &str| format!("Frames: {frames}\nFPS: {fps} (23.976 fps)\n");
        check_index(&spec, &info(75214, "24000/1001")).unwrap();
        check_index(&spec, &info(75214, "13978/583")).unwrap();
        assert!(
            check_index(&spec, &info(75213, "24000/1001"))
                .unwrap_err()
                .contains("75213 frames")
        );
        assert!(check_index(&spec, &info(75214, "25/1")).is_err());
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

    #[test]
    fn an_hdr_chunk_needs_its_tags_and_metadata() {
        let spec: Spec = serde_json::from_value(serde_json::json!({
            "title": "", "source": "/s", "source_id": {"dev": 0, "ino": 0, "size": 0, "mtime_ns": 0}, "output": "/o",
            "settings": {}, "ffmpeg_version": "",
            "decision": {"video_index": 0, "field_order": "progressive", "qtgmc": false, "rate": "24000/1001",
                "frames": 10, "pix_fmt": "yuv420p10le", "width": 0, "height": 0,
                "color_args": ["-color_range", "tv", "-colorspace", "bt2020nc", "-color_primaries", "bt2020",
                               "-color_trc", "smpte2084"],
                "hdr": {"transfer": "smpte2084",
                        "mastering": [13250, 34500, 7500, 3000, 34000, 16000, 15635, 16450, 10000000, 1],
                        "light": [756, 97]},
                "audio": [], "subtitles": [], "chunks": []}
        }))
        .unwrap();
        let chunk = Chunk {
            index: 0,
            start: 0,
            count: 10,
        };
        // As ffprobe reads a chunk that SVT-AV1 wrote with `-mastering_display`.
        let good = Probe::parse(br#"{"streams":[{"index":0,"codec_type":"video","codec_name":"av1",
            "pix_fmt":"yuv420p10le","nb_read_packets":"10","start_time":"0.000000","avg_frame_rate":"24000/1001",
            "color_range":"tv","color_space":"bt2020nc","color_primaries":"bt2020","color_transfer":"smpte2084",
            "side_data_list":[
             {"side_data_type":"Content light level metadata","max_content":756,"max_average":97},
             {"side_data_type":"Mastering display metadata","red_x":"17/25","red_y":"8/25","green_x":"53/200",
              "green_y":"69/100","blue_x":"3/20","blue_y":"3/50","white_point_x":"3127/10000",
              "white_point_y":"329/1000","min_luminance":"1/10000","max_luminance":"1000/1"}]}]}"#)
        .unwrap();
        check_chunk(&spec, &chunk, &good).unwrap();
        let mut bad = good.clone();
        bad.streams[0].color_transfer = None;
        bad.streams[0].side_data_list.clear();
        let e = check_chunk(&spec, &chunk, &bad).unwrap_err();
        assert!(
            e.contains("transfer None, not smpte2084")
                && e.contains("no mastering display")
                && e.contains("light levels None"),
            "{e}"
        );
    }

    #[test]
    fn the_mux_must_have_the_sources_colour_values() {
        let mut spec: Spec = serde_json::from_value(serde_json::json!({
            "title": "", "source": "/s", "source_id": {"dev": 0, "ino": 0, "size": 0, "mtime_ns": 0}, "output": "/o",
            "settings": {}, "ffmpeg_version": "",
            "decision": {"video_index": 0, "field_order": "progressive", "qtgmc": false, "rate": "24000/1001",
                "frames": 10, "pix_fmt": "yuv420p", "width": 0, "height": 0,
                "color_args": ["-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709",
                               "-color_trc", "bt709"],
                "audio": [], "subtitles": [], "chunks": []}
        }))
        .unwrap();
        // As the first xdis2 files: range and matrix, no primaries or transfer.
        let before = Probe::parse(br#"{"streams":[{"index":0,"codec_type":"video","codec_name":"av1",
            "color_range":"tv","color_space":"bt709","color_transfer":"unknown","color_primaries":"unknown"}]}"#)
        .unwrap();
        let e = check_colour(&spec, &before).unwrap_err();
        assert!(
            e.contains("color_primaries Some(\"unknown\"), not bt709") && e.contains("color_trc"),
            "{e}"
        );
        let mut after = before.clone();
        after.streams[0].color_transfer = Some("bt709".into());
        after.streams[0].color_primaries = Some("bt709".into());
        check_colour(&spec, &after).unwrap();
        // A value with no AV1 code, or none at all, asks for nothing.
        spec.decision.color_args = vec!["-color_trc".into(), "reserved".into()];
        check_colour(&spec, &before).unwrap();
    }
}
