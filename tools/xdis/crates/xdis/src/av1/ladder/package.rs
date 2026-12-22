//! Produce a static fMP4 package once. FFmpeg's DASH muxer can write DASH and
//! HLS manifests over the same fragments, which avoids a second mux pass.
use super::*;
mod signals;

const MPD: &str = "manifest.mpd";
const MASTER: &str = "master.m3u8";
const INIT: &str = "init-$RepresentationID$.mp4";
const MEDIA: &str = "seg-$RepresentationID$-$Number%05d$.m4s";

fn audio_enabled(plan: &Plan, spec: &Spec) -> bool {
    spec.audio_kbps != 0 && plan.probe.streams.iter().any(|s| s.kind == "audio")
}

fn aspect(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn sets(spec: &Spec, audio: bool) -> String {
    let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (i, r) in spec.renditions.iter().enumerate() {
        let g = aspect(r.width, r.height);
        groups
            .entry((r.codec, r.width / g, r.height / g))
            .or_default()
            .push(i.to_string());
    }
    let mut groups: Vec<_> = groups
        .into_values()
        .enumerate()
        .map(|(id, streams)| {
            // Video fragments use the only keyframes, which are on the common
            // frame grid. A 1ms lower bound cannot swallow a fractional-rate cut
            // or a short final segment. Audio has its own configured target.
            format!("id={id},seg_duration=0.001,streams={}", streams.join(","))
        })
        .collect();
    if audio {
        groups.push(format!("id={},streams={}", groups.len(), spec.renditions.len()));
    }
    groups.join(" ")
}

pub(super) fn write(
    opts: &super::super::Options,
    plan: &Plan,
    spec: &Spec,
    output: &tempfile::TempDir,
    lists: &[Input],
    version: &str,
    cancel: &CancelToken,
) -> Result<()> {
    let root = output.path();
    let audio = audio_enabled(plan, spec);
    let mut ffmpeg = Command::new(&opts.ffmpeg);
    ffmpeg.args(["-nostdin", "-hide_banner", "-v", "warning", "-xerror"]);
    for entry in lists {
        ffmpeg.args(["-f", "concat", "-safe", "1", "-i"]).arg(&entry.list);
    }
    if audio {
        ffmpeg.arg("-i").arg(&plan.source);
    }
    for n in 0..lists.len() {
        ffmpeg.args(["-map", &format!("{n}:v:0")]);
    }
    if audio {
        let n = lists.len();
        let micros = frame_micros(plan.probe.video.as_ref().unwrap().frames, plan.rate);
        let samples = (micros * 48_000).div_ceil(1_000_000);
        ffmpeg.args([
            "-map",
            &format!("{n}:a:0"),
            "-c:a",
            "aac",
            "-ac",
            "2",
            "-b:a",
            &format!("{}k", spec.audio_kbps),
            "-af",
            &format!("aresample=48000:async=1:first_pts=0,apad,atrim=end_sample={samples}"),
        ]);
    }
    ffmpeg.args(["-c:v", "copy", "-map_metadata", "-1", "-map_chapters", "-1"]);
    for (n, _) in spec
        .renditions
        .iter()
        .enumerate()
        .filter(|(_, r)| r.codec == Codec::Hevc)
    {
        ffmpeg.args([&format!("-tag:v:{n}"), "hvc1"]);
    }
    ffmpeg
        .args([
            "-seg_duration",
            &spec.segment_seconds.to_string(),
            "-dash_segment_type",
            "mp4",
            "-use_template",
            "1",
            "-use_timeline",
            "1",
            "-adaptation_sets",
            &sets(spec, audio),
            "-init_seg_name",
            INIT,
            "-media_seg_name",
            MEDIA,
            "-hls_playlist",
            "1",
            "-hls_master_name",
            MASTER,
            "-f",
            "dash",
        ])
        .arg(root.join(MPD));
    let result = process::run(&mut ffmpeg, cancel).context("package DASH/HLS ladder with FFmpeg")?;
    ensure!(
        !result.combined().to_ascii_lowercase().contains("non-monoton"),
        "FFmpeg corrected non-monotonic timestamps while packaging the ladder"
    );
    let provenance = serde_json::json!({
        "schema": 1,
        "ffmpeg_version": version,
        "format": spec.format,
        "segment_seconds": spec.segment_seconds,
        "audio": audio,
        "frame_rate": plan.rate,
        "frames": plan.probe.video.as_ref().unwrap().frames,
        "renditions": lists,
    });
    fs::write(root.join("ladder.json"), serde_json::to_vec_pretty(&provenance)?)?;
    Ok(())
}

struct Playlist {
    path: PathBuf,
    segments: Vec<f64>,
    peak_bps: u64,
    avg_bps: u64,
}

fn size(root: &Path, name: &str) -> Result<u64> {
    let path = root.join(name);
    let m = path
        .symlink_metadata()
        .with_context(|| format!("missing packaged file {}", path.display()))?;
    ensure!(
        m.is_file() && m.len() > 0,
        "empty or invalid packaged file {}",
        path.display()
    );
    Ok(m.len())
}

fn playlist(root: &Path, index: usize) -> Result<Playlist> {
    let path = root.join(format!("media_{index}.m3u8"));
    let text = fs::read_to_string(&path)?;
    ensure!(
        text.lines().next() == Some("#EXTM3U") && text.lines().any(|l| l == "#EXT-X-ENDLIST"),
        "incomplete media playlist {}",
        path.display()
    );
    let init = format!("init-{index}.mp4");
    ensure!(
        text.lines().any(|l| l == format!("#EXT-X-MAP:URI=\"{init}\"")),
        "unexpected init fragment in {}",
        path.display()
    );
    size(root, &init)?;
    let mut segments = Vec::new();
    let mut next = None;
    let mut peak_bps = 0;
    let mut bytes = 0;
    for line in text.lines() {
        if let Some(raw) = line.strip_prefix("#EXTINF:") {
            ensure!(next.is_none(), "missing segment URI in {}", path.display());
            let d: f64 = raw.split(',').next().unwrap_or("").parse()?;
            ensure!(
                d.is_finite() && d > 0.0,
                "invalid segment duration in {}",
                path.display()
            );
            next = Some(d);
        } else if !line.starts_with('#') && !line.trim().is_empty() {
            let name = format!("seg-{index}-{:05}.m4s", segments.len() + 1);
            ensure!(
                line == name,
                "unexpected segment URI in {}: {line}",
                path.display()
            );
            let elapsed = next.take().context("segment is missing EXTINF duration")?;
            let len = size(root, &name)?;
            peak_bps = peak_bps.max((len as f64 * 8.0 / elapsed).ceil() as u64);
            bytes += len;
            segments.push(elapsed);
        }
    }
    ensure!(
        !segments.is_empty() && next.is_none(),
        "incomplete segment list in {}",
        path.display()
    );
    let avg_bps = (bytes as f64 * 8.0 / segments.iter().sum::<f64>()).ceil() as u64;
    Ok(Playlist {
        path,
        segments,
        peak_bps,
        avg_bps,
    })
}

fn video(
    opts: &super::super::Options,
    plan: &Plan,
    r: &Rendition,
    list: &Playlist,
    cancel: &CancelToken,
) -> Result<()> {
    let grid = &plan.layout.chunks;
    ensure!(
        grid.len() == list.segments.len(),
        "{} has {} packaged segments, expected {}",
        r.name,
        list.segments.len(),
        grid.len()
    );
    for (i, (&elapsed, chunk)) in list.segments.iter().zip(grid).enumerate() {
        let expected = chunk.frames as f64 / plan.rate.as_f64();
        ensure!(
            (elapsed - expected).abs() <= 0.0021,
            "{} segment {i} duration {elapsed:.6}s does not match grid {expected:.6}s",
            r.name
        );
    }
    check_stream(&opts.ffprobe, &list.path, r, cancel)?;
    let out = read_frames(&opts.ffprobe, &list.path, cancel)?;
    let expected = plan.probe.video.as_ref().unwrap().frames;
    ensure!(
        out.frames.len() as u64 == expected,
        "{} has {} packaged frames, expected {expected}",
        r.name,
        out.frames.len()
    );
    let mut timing = FrameTiming::new(&list.path, plan.rate);
    let mut starts = grid.iter().map(|c| c.start_frame).peekable();
    for (i, frame) in out.frames.iter().enumerate() {
        let key = frame.key_frame == 1;
        let boundary = starts.peek() == Some(&(i as u64));
        ensure!(
            key == boundary,
            "{} has an unexpected keyframe decision at frame {i}",
            r.name
        );
        if boundary {
            starts.next();
        }
        timing.check(
            i,
            key,
            frame
                .best_effort_timestamp_time
                .as_deref()
                .and_then(|p| p.parse().ok()),
        )?;
    }
    Ok(())
}

fn verify_mpd(ffprobe: &Path, root: &Path, spec: &Spec, audio: bool, cancel: &CancelToken) -> Result<()> {
    let path = root.join(MPD);
    let text = fs::read_to_string(&path)?;
    ensure!(
        text.contains("type=\"static\"")
            && text.contains(&format!("initialization=\"{INIT}\""))
            && text.contains(&format!("media=\"{MEDIA}\"")),
        "DASH manifest is not a static local fMP4 presentation"
    );
    // Open the MPD, not the intermediate video, to catch missing links and
    // that every adaptation's init fragment exposes the expected track.
    let info = process::run(
        Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name,codec_type,width,height",
                "-of",
                "json",
            ])
            .arg(&path),
        cancel,
    )?;
    ensure!(info.stderr.is_empty(), "DASH manifest could not be fully opened");
    #[derive(Deserialize)]
    struct Dash {
        streams: Vec<Stream>,
    }
    #[derive(Deserialize)]
    struct Stream {
        codec_name: String,
        codec_type: String,
        width: Option<u32>,
        height: Option<u32>,
    }
    let dash: Dash = serde_json::from_slice(&info.stdout)?;
    let mut expected: Vec<_> = spec
        .renditions
        .iter()
        .map(|r| (r.codec.name(), Some(r.width), Some(r.height)))
        .collect();
    expected.sort_unstable();
    let mut actual: Vec<_> = dash
        .streams
        .iter()
        .filter(|s| s.codec_type == "video")
        .map(|s| (s.codec_name.as_str(), s.width, s.height))
        .collect();
    actual.sort_unstable();
    ensure!(
        actual == expected,
        "DASH manifest reels do not match the requested video renditions"
    );
    let audios = dash
        .streams
        .iter()
        .filter(|s| s.codec_type == "audio")
        .collect::<Vec<_>>();
    ensure!(
        audios.len() == usize::from(audio) && audios.iter().all(|s| s.codec_name == "aac"),
        "DASH manifest is missing the shared AAC track"
    );
    Ok(())
}

pub(super) fn verify(
    opts: &super::super::Options,
    plan: &Plan,
    spec: &Spec,
    root: &Path,
    cancel: &CancelToken,
) -> Result<()> {
    let n = spec.renditions.len();
    let mut video_lists = Vec::new();
    for (i, r) in spec.renditions.iter().enumerate() {
        let list = playlist(root, i)?;
        video(opts, plan, r, &list, cancel)?;
        video_lists.push(list);
    }
    // Compare segment *start times* as well as individual durations so
    // rounding cannot accumulate unnoticed over a long ladder.
    for candidate in video_lists.iter().skip(1) {
        let mut reference = 0.0;
        let mut compared = 0.0;
        for (&a, &b) in video_lists[0].segments.iter().zip(&candidate.segments) {
            reference += a;
            compared += b;
            ensure!(
                (reference - compared).abs() <= 0.0021,
                "packaged video renditions are not segment-aligned"
            );
        }
    }
    let audio = audio_enabled(plan, spec);
    let audio_list = audio.then(|| playlist(root, n)).transpose()?;
    if let Some(list) = &audio_list {
        let seconds = frame_micros(plan.probe.video.as_ref().unwrap().frames, plan.rate) as f64 / 1e6;
        ensure!(
            (list.segments.iter().sum::<f64>() - seconds).abs() <= 0.05,
            "shared audio does not match video duration within 50ms"
        );
    }
    let codecs = signals::write(&opts.ffprobe, root, spec, audio, cancel)?;
    verify_mpd(&opts.ffprobe, root, spec, audio, cancel)?;
    if spec.format != Format::Dash {
        amend_master(root, &video_lists, audio_list.as_ref(), &codecs)?;
        // FFmpeg generates wall-clock dates for its DASH-derived HLS views.
        // A static package instead has a media-relative VOD timeline.
        for list in video_lists.iter().chain(audio_list.iter()) {
            let old = fs::read_to_string(&list.path)?;
            let mut vod = String::from("#EXTM3U\n#EXT-X-PLAYLIST-TYPE:VOD\n");
            for line in old
                .lines()
                .skip(1)
                .filter(|l| !l.starts_with("#EXT-X-PROGRAM-DATE-TIME:"))
            {
                vod.push_str(line);
                vod.push('\n');
            }
            fs::write(&list.path, vod)?;
        }
    }
    if spec.format == Format::Hls {
        fs::remove_file(root.join(MPD))?;
    }
    if spec.format == Format::Dash {
        fs::remove_file(root.join(MASTER))?;
        for list in video_lists.into_iter().chain(audio_list) {
            fs::remove_file(list.path)?;
        }
    }
    Ok(())
}

fn amend_master(root: &Path, video: &[Playlist], audio: Option<&Playlist>, codecs: &[String]) -> Result<()> {
    let file = root.join(MASTER);
    let text = fs::read_to_string(&file)?;
    ensure!(
        text.lines().next() == Some("#EXTM3U"),
        "missing HLS master header"
    );
    let mut out = String::from("#EXTM3U\n#EXT-X-INDEPENDENT-SEGMENTS\n");
    let mut stream = None;
    let mut seen = BTreeSet::new();
    for line in text.lines().skip(1) {
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            ensure!(
                stream.replace(attrs).is_none(),
                "HLS master variant is missing a URI"
            );
        } else if let Some(attrs) = stream.take() {
            let index: usize = line
                .strip_prefix("media_")
                .and_then(|s| s.strip_suffix(".m3u8"))
                .context("unexpected HLS master URI")?
                .parse()?;
            let item = video.get(index).context("unexpected HLS master variant")?;
            ensure!(seen.insert(index), "duplicate variant in HLS master");
            let attrs = attrs
                .strip_prefix("BANDWIDTH=")
                .and_then(|a| a.split_once(','))
                .map(|(_, rest)| rest)
                .context("missing HLS bandwidth")?;
            let attrs = attrs
                .strip_prefix("AVERAGE-BANDWIDTH=")
                .and_then(|s| s.split_once(','))
                .map_or(attrs, |(_, rest)| rest);
            let codec = match codecs.get(video.len()) {
                Some(a) => format!("{},{a}", codecs[index]),
                None => codecs[index].clone(),
            };
            let attrs = if let Some((before, suffix)) = attrs.split_once("CODECS=\"") {
                let (_, tail) = suffix.split_once('"').context("invalid HLS codecs attribute")?;
                format!("{before}CODECS=\"{codec}\"{tail}")
            } else {
                format!("{attrs},CODECS=\"{codec}\"")
            };
            let peak = item.peak_bps + audio.map_or(0, |a| a.peak_bps);
            let avg = item.avg_bps + audio.map_or(0, |a| a.avg_bps);
            out.push_str(&format!(
                "#EXT-X-STREAM-INF:BANDWIDTH={peak},AVERAGE-BANDWIDTH={avg},{attrs}\n{line}\n"
            ));
        } else if !line.starts_with("#EXT-X-PROGRAM-DATE-TIME:") {
            out.push_str(line);
            out.push('\n');
        }
    }
    ensure!(
        stream.is_none() && seen.len() == video.len(),
        "HLS master is missing video variants"
    );
    fs::write(&file, out)?;
    Ok(())
}
