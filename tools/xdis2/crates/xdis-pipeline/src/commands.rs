//! The exact command of each task (plan.md G6). Encodes run the same argv on every host: the
//! golden test below pins it to legacy `worker.py`'s.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use xdis_core::settings::Denoise;
use xdis_core::{AudioAction, Chunk, Spec, SubAction, SubTrack};

use crate::layout::Layout;
use crate::tools::ResolvedTools;

/// What every task's command is built from.
pub struct Ctx<'a> {
    pub spec: &'a Spec,
    /// The path this host opens. The frozen spec still owns the shared source key.
    pub source: &'a Path,
    pub tools: &'a ResolvedTools,
    pub layout: &'a Layout,
    pub job: i64,
    /// BestSource's index of `source`, when it is not the shared source's: a piece's (G27).
    pub index: Option<&'a Path>,
    /// This machine's `lp`, instead of the job's.
    pub lp: Option<u8>,
}

impl Ctx<'_> {
    fn source_key(&self) -> String {
        self.spec.source_key()
    }
}

/// A command's argv, for logs and tests.
pub fn argv(cmd: &Command) -> Vec<String> {
    std::iter::once(cmd.get_program())
        .chain(cmd.get_args())
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

fn arg(key: &str, value: impl AsRef<std::ffi::OsStr>) -> OsString {
    let mut s = OsString::from(format!("{key}="));
    s.push(value);
    s
}

fn vspipe(ctx: &Ctx) -> Command {
    let d = &ctx.spec.decision;
    let mut c = Command::new(&ctx.tools.vspipe);
    c.arg("--arg").arg(arg("source", ctx.source));
    c.arg("--arg").arg(arg(
        "index_path",
        ctx.index
            .map(Path::to_path_buf)
            .unwrap_or_else(|| ctx.layout.index_prefix(&ctx.source_key())),
    ));
    c.arg("--arg").arg(format!("track={}", d.video_index));
    c.arg("--arg").arg(format!(
        "filter_mode={}",
        if d.qtgmc { "qtgmc" } else { "none" }
    ));
    c.arg("--arg").arg(format!("order={}", d.field_order));
    if d.assume_rate {
        let r = d.rate;
        // The stream's rate: QTGMC doubles it after this.
        let den = if d.qtgmc { r.den * 2 } else { r.den };
        c.arg("--arg").arg(format!("assume_fps={}/{den}", r.num));
    }
    c.arg("--arg").arg(arg(
        "runtime",
        ctx.tools.runtime.as_deref().unwrap_or(Path::new("")),
    ));
    c
}

/// Builds the source's index and prints its frame count and rate (`vspipe --info`).
pub fn index(ctx: &Ctx) -> Command {
    let mut c = vspipe(ctx);
    c.arg("--info").arg(ctx.layout.frames_vpy()).arg("-");
    c
}

/// Decoded frames `first` to `last` as Y4M on stdout, to be hashed (G27).
pub fn frames(ctx: &Ctx, first: u64, last: u64) -> Command {
    let mut c = vspipe(ctx);
    c.args(["--start", &first.to_string(), "--end", &last.to_string()]);
    c.args(["-c", "y4m"]).arg(ctx.layout.frames_vpy()).arg("-");
    c
}

/// The frames as the encoder gets them, all of them, with the profile's script.
pub fn picture(ctx: &Ctx) -> Command {
    let d = &ctx.spec.decision;
    let mut c = vspipe(ctx);
    c.args(["--start", "0", "--end", &(d.frames - 1).to_string()]);
    c.args(["-c", "y4m"])
        .arg(ctx.layout.picture_vpy(d))
        .arg("-");
    c
}

/// The video's keyframes in the intervals, in seconds: `pts_time,flags` lines. Packets only,
/// with no decoding; FFprobe seeks to each interval.
pub fn keyframes(tools: &ResolvedTools, source: &Path, intervals: &[(f64, f64)]) -> Command {
    let read: Vec<String> = intervals
        .iter()
        .map(|(a, b)| format!("{a:.6}%{b:.6}"))
        .collect();
    let mut c = Command::new(&tools.ffprobe);
    c.args(["-v", "error", "-select_streams", "v:0"]);
    c.args(["-show_entries", "packet=pts_time,flags", "-of", "csv=p=0"]);
    c.args(["-read_intervals", &read.join(",")]).arg(source);
    c
}

/// Seconds past a cut's keyframe that `-ss` is given: more than FFmpeg's 3/23 s.
pub const CUT_PAST: f64 = 0.2;

/// A chunk's piece: the video stream copied from the keyframe at `cut.from` to just before the
/// one at `cut.to` (G27), with `more` options for the output. Nothing else of the source: no audio, subtitles, chapters or tags.
pub fn cut(
    tools: &ResolvedTools,
    source: &Path,
    cut: &xdis_core::piece::Cut,
    more: &[&str],
    out: &Path,
) -> Command {
    let mut c = Command::new(&tools.ffmpeg);
    c.args(["-nostdin", "-hide_banner", "-v", "error", "-nostats", "-y"]);
    // FFmpeg seeks 3/23 s before `-ss` in a stream with B-frames, which from a keyframe's own
    // time lands on the keyframe before it: a GOP more than planned. A stream copy keeps the
    // packets between the keyframe and `-ss`, and `-t` counts from `-ss`.
    let at = if cut.from > 0.0 {
        cut.from + CUT_PAST
    } else {
        0.0
    };
    if at > 0.0 {
        c.args(["-ss", &format!("{at:.6}")]);
    }
    c.arg("-i").arg(source);
    if let Some(to) = cut.to {
        c.args(["-t", &format!("{:.6}", to - at)]);
    }
    c.args([
        "-map",
        "0:v:0",
        "-c",
        "copy",
        "-map_metadata",
        "-1",
        "-map_chapters",
        "-1",
    ]);
    c.args(more).args(["-f", "matroska"]).arg(out);
    c
}

/// What is done to the picture before the encoder. The frame source passes the whole picture as it
/// is, so that these settings do not change what the frame source is. Each frame is filtered by
/// itself, so chunks join without a seam.
pub fn picture_filters(spec: &Spec) -> Vec<String> {
    let d = &spec.decision;
    let mut filters = Vec::new();
    if let Some(crop) = &d.crop {
        filters.push(format!(
            "crop={}:{}:{}:{}",
            crop.width, crop.height, crop.left, crop.top
        ));
    }
    let light = spec.settings.video.denoise == Denoise::Light;
    let (width, height) = spec.picture();
    let scale = (width, height) != d.part();
    if (light || scale) && d.pix_fmt == "yuv420p10le" {
        // An 8-bit source keeps what the filters make between its steps.
        filters.push("format=yuv420p10le".into());
    }
    if light {
        filters.push("fftdnoiz=sigma=2:prev=0:next=0".into());
    }
    if scale {
        filters.push(format!(
            "scale={width}:{height}:flags=lanczos+accurate_rnd+full_chroma_int"
        ));
        // The even size is a pixel off the source's shape, which must not make the pixels oblong.
        filters.push(r"setsar=if(lt(abs(sar-1)\,0.01)\,1\,sar)".into());
    }
    filters
}

/// The frame source and the encoder of one chunk: `vspipe … | ffmpeg …`. FFmpeg's `-progress`
/// goes to its stdout.
pub fn encode(ctx: &Ctx, chunk: &Chunk, part: &Path) -> (Command, Command) {
    let mut src = vspipe(ctx);
    src.args([
        "--start",
        &chunk.start.to_string(),
        "--end",
        &(chunk.start + chunk.count - 1).to_string(),
    ]);
    src.args(["-r", "8", "-c", "y4m"])
        .arg(ctx.layout.picture_vpy(&ctx.spec.decision))
        .arg("-");

    let d = &ctx.spec.decision;
    let v = &ctx.spec.settings.video;
    let mut ff = Command::new(&ctx.tools.ffmpeg);
    ff.args([
        "-nostdin",
        "-hide_banner",
        "-v",
        "warning",
        "-xerror",
        "-nostats",
        "-n",
    ]);
    ff.args(["-progress", "pipe:1", "-stats_period", "1"]);
    if let Some(hdr) = &d.hdr {
        // As stream side data of the input: FFmpeg gives it to SVT-AV1, which writes metadata
        // OBUs, and to Matroska, which writes it in the track's colour element.
        if let Some(m) = hdr.mastering_display() {
            ff.args(["-mastering_display", &m]);
        }
        if let Some(l) = hdr.content_light() {
            ff.args(["-content_light", &l]);
        }
    }
    ff.args([
        "-f",
        "yuv4mpegpipe",
        "-i",
        "pipe:0",
        "-map",
        "0:v:0",
        "-an",
        "-sn",
    ]);
    let mut filters = picture_filters(ctx.spec);
    if d.hdr.is_some() {
        // A Y4M frame has a range and a matrix, and no primaries or transfer: the output options
        // below lose to the frames' "unknown", so the frames are tagged.
        filters.push(setparams(&d.color_args));
    } else if d.tag_frames {
        // Without a matrix and a range on the frames, FFmpeg converts them from BT.601 to what the
        // output options say. The mux writes the primaries and the transfer (G21.7); the filter
        // does not know every name of a transfer.
        let of_y4m = |pair: &&[String]| matches!(pair[0].as_str(), "-color_range" | "-colorspace");
        let args: Vec<String> = d
            .color_args
            .chunks(2)
            .filter(of_y4m)
            .flatten()
            .cloned()
            .collect();
        filters.push(setparams(&args));
    }
    if !filters.is_empty() {
        ff.args(["-vf", &filters.join(",")]);
    }
    ff.args([
        "-c:v",
        "libsvtav1",
        "-crf",
        &v.crf.to_string(),
        "-preset",
        &v.preset.to_string(),
    ]);
    let lp = ctx.lp.unwrap_or(v.lp);
    ff.args([
        "-svtav1-params",
        &match &v.svt_av1_params {
            Some(more) => format!("lp={lp}:{more}"),
            None => format!("lp={lp}"),
        },
    ]);
    ff.args(["-pix_fmt", &d.pix_fmt]);
    if v.svt_av1_params.is_none() {
        ff.args(["-g", &d.rate.frames_in(10).to_string()]);
    }
    ff.args([
        "-enc_time_base",
        &d.rate.time_base(),
        "-fps_mode",
        "passthrough",
    ]);
    ff.args(&d.color_args);
    ff.args(["-avoid_negative_ts", "disabled"]).arg(part);
    (src, ff)
}

/// `setparams` with the source's colour tags, from `-color_range tv -colorspace …` pairs.
fn setparams(color_args: &[String]) -> String {
    let fields: Vec<String> = color_args
        .chunks(2)
        .filter_map(|pair| {
            let key = match pair[0].as_str() {
                "-color_range" => "range",
                "-colorspace" => "colorspace",
                "-color_primaries" => "color_primaries",
                "-color_trc" => "color_trc",
                _ => return None,
            };
            Some(format!("{key}={}", pair.get(1)?))
        })
        .collect();
    format!("setparams={}", fields.join(":"))
}

/// The ITU-T H.273 code of a colour value as ffprobe names it: what AV1's sequence header holds.
/// `kind` is the FFmpeg option: `-color_primaries`, `-color_trc`, `-colorspace` or `-color_range`.
pub fn h273(kind: &str, name: &str) -> Option<u8> {
    let code = match (kind, name) {
        ("-color_range", "tv") => 0,
        ("-color_range", "pc") => 1,
        ("-color_primaries", p) => match p {
            "bt709" => 1,
            "bt470m" => 4,
            "bt470bg" => 5,
            "smpte170m" => 6,
            "smpte240m" => 7,
            "film" => 8,
            "bt2020" => 9,
            "smpte428" => 10,
            "smpte431" => 11,
            "smpte432" => 12,
            "ebu3213" | "jedec-p22" => 22,
            _ => return None,
        },
        ("-color_trc", t) => match t {
            "bt709" => 1,
            "gamma22" => 4,
            "gamma28" => 5,
            "smpte170m" => 6,
            "smpte240m" => 7,
            "linear" => 8,
            "log100" => 9,
            "log316" => 10,
            "iec61966-2-4" => 11,
            "bt1361e" => 12,
            "iec61966-2-1" => 13,
            "bt2020-10" => 14,
            "bt2020-12" => 15,
            "smpte2084" => 16,
            "smpte428" => 17,
            "arib-std-b67" => 18,
            _ => return None,
        },
        ("-colorspace", m) => match m {
            "gbr" => 0,
            "bt709" => 1,
            "fcc" => 4,
            "bt470bg" => 5,
            "smpte170m" => 6,
            "smpte240m" => 7,
            "ycgco" => 8,
            "bt2020nc" => 9,
            "bt2020c" => 10,
            "smpte2085" => 11,
            "chroma-derived-nc" => 12,
            "chroma-derived-c" => 13,
            "ictcp" => 14,
            _ => return None,
        },
        _ => return None,
    };
    Some(code)
}

/// The source's colour values, written into the joined stream's sequence headers (G21.7). The
/// chunks of an SDR job come from Y4M frames, which have no primaries or transfer, so FFmpeg
/// leaves them unknown; the mux puts them back, in the AV1 stream and in Matroska's header,
/// without touching the chunks or their keys.
fn colour_bsf(color_args: &[String]) -> Option<String> {
    let fields: Vec<String> = color_args
        .chunks(2)
        .filter_map(|pair| {
            let field = match pair[0].as_str() {
                "-color_primaries" => "color_primaries",
                "-color_trc" => "transfer_characteristics",
                "-colorspace" => "matrix_coefficients",
                "-color_range" => "color_range",
                _ => return None,
            };
            Some(format!("{field}={}", h273(&pair[0], pair.get(1)?)?))
        })
        .collect();
    (!fields.is_empty()).then(|| format!("av1_metadata={}", fields.join(":")))
}

/// Whether the job has an audio task: Opus tracks are encoded ahead of the mux. Copied tracks
/// come straight from the source at the mux.
pub fn has_audio_task(spec: &Spec) -> bool {
    let reused = spec.reuse.as_ref().is_some_and(|reuse| reuse.audio);
    !reused && has_opus(spec)
}

fn has_opus(spec: &Spec) -> bool {
    spec.decision
        .audio
        .iter()
        .any(|a| matches!(a.action, AudioAction::Opus { .. }))
}

/// Encodes the selected audio tracks to Opus, as legacy's mux did.
pub fn audio(ctx: &Ctx, part: &Path) -> Command {
    let mut c = Command::new(&ctx.tools.ffmpeg);
    c.args([
        "-nostdin",
        "-hide_banner",
        "-v",
        "error",
        "-xerror",
        "-y",
        "-nostats",
        "-progress",
        "pipe:1",
    ]);
    c.arg("-i").arg(ctx.source);
    for a in &ctx.spec.decision.audio {
        c.args(["-map", &format!("0:a:{}", a.ordinal)]);
    }
    for (i, a) in ctx.spec.decision.audio.iter().enumerate() {
        match a.action {
            AudioAction::Copy => {
                c.args([format!("-c:a:{i}"), "copy".into()]);
            }
            AudioAction::Opus { kbps, remix_51 } => {
                c.args([format!("-c:a:{i}"), "libopus".into()]);
                c.args([
                    format!("-b:a:{i}"),
                    format!("{kbps}k"),
                    format!("-vbr:a:{i}"),
                    "on".into(),
                ]);
                c.args([format!("-compression_level:a:{i}"), "10".into()]);
                if a.channels > 2 {
                    c.args([format!("-mapping_family:a:{i}"), "1".into()]);
                }
                if remix_51 {
                    c.args([
                        format!("-filter:a:{i}"),
                        "aresample=out_chlayout=5.1".into(),
                    ]);
                }
            }
        }
    }
    for (i, a) in ctx.spec.decision.audio.iter().enumerate() {
        if a.label.is_some() {
            // The source's statistics and codec names describe a track that is gone.
            c.args([format!("-map_metadata:s:a:{i}"), "-1".into()]);
        }
    }
    label_audio(&mut c, ctx.spec);
    c.args(["-vn", "-sn", "-dn", "-f", "matroska"]).arg(part);
    c
}

fn label_audio(c: &mut Command, spec: &Spec) {
    for (i, track) in spec.decision.audio.iter().enumerate() {
        let Some(label) = &track.label else { continue };
        let language = label.language.as_deref().unwrap_or("und");
        c.args([format!("-metadata:s:a:{i}"), format!("language={language}")]);
        c.args([
            format!("-metadata:s:a:{i}"),
            format!("title={}", label.title),
        ]);
        let flags = match (label.comment, i) {
            (true, _) => "comment",
            (false, 0) => "default",
            _ => "0",
        };
        c.args([format!("-disposition:a:{i}"), flags.into()]);
    }
}

/// Makes the encoder print its version, which it says only when it starts.
pub fn svt_version(tools: &ResolvedTools) -> Command {
    let mut c = Command::new(&tools.ffmpeg);
    c.args(["-nostdin", "-hide_banner", "-v", "warning", "-f", "lavfi"]);
    c.args(["-i", "color=s=64x64:d=0.04", "-c:v", "libsvtav1"]);
    c.args(["-f", "null", "-"]);
    c
}

/// The encoder's settings, as the video track's `XDIS_ENCODE_SETTINGS` tag.
fn settings_tag(spec: &Spec, svt: Option<&str>) -> String {
    let (v, a) = (&spec.settings.video, &spec.settings.audio);
    let mut tag = serde_json::json!({
        "encoder": "SVT-AV1",
        "crf": v.crf,
        "preset": v.preset,
        "lp": v.lp,
        "deinterlace": if spec.decision.qtgmc { "qtgmc" } else { "none" },
        "pixel_format": spec.decision.pix_fmt,
        "svt_av1_params": v.svt_av1_params,
        "ffmpeg_version": spec.ffmpeg_version,
    });
    if v.denoise == Denoise::Light {
        tag["denoise"] = "light".into();
    }
    if spec.picture() != spec.decision.part() {
        let (width, height) = spec.picture();
        tag["scaled_to"] = format!("{width}x{height}").into();
    }
    if let Some(hdr) = &spec.decision.hdr {
        tag["hdr"] = hdr.name().into();
        if !spec.decision.dropped.is_empty() {
            tag["hdr_dropped"] = spec.decision.dropped.clone().into();
        }
        if let Some(dovi) = &spec.decision.dovi {
            tag["dolby_vision"] = format!("profile {}", dovi.made()).into();
        }
    }
    if has_opus(spec) {
        tag["audio_codec"] = "Opus".into();
        tag["audio_stereo_target_kbps"] = a.stereo_kbps.into();
        tag["audio_surround_target_kbps"] = a.surround_kbps.into();
    }
    if let Some(svt) = svt {
        tag["svt_av1_version"] = svt.into();
    }
    tag.to_string()
}

/// The code the OCR models use for an ISO 639-2 language (`ger` → `deu`).
pub fn ocr_language(ctx: &Ctx, language: &str) -> Command {
    let mut c = Command::new(&ctx.tools.ocr_python);
    c.arg(ctx.layout.ocr_py()).args(["--language", language]);
    c
}

/// One PGS track out of the source.
pub fn extract_pgs(ctx: &Ctx, track: u32, sup: &Path) -> Command {
    let mut c = Command::new(&ctx.tools.ffmpeg);
    c.args(["-nostdin", "-hide_banner", "-v", "error", "-xerror", "-y"]);
    c.arg("-i").arg(ctx.source);
    c.args(["-map", &format!("0:s:{track}"), "-c:s", "copy", "-f", "sup"])
        .arg(sup);
    c
}

/// Reads the track: writes `<sup stem>.srt` beside `sup`.
pub fn ocr(ctx: &Ctx, language: &str, sup: &Path) -> Command {
    let mut c = Command::new(&ctx.tools.ocr_python);
    if let Some(t) = &ctx.tools.tessdata {
        c.env("TESSDATA_PREFIX", t);
    }
    c.arg(ctx.layout.ocr_py()).arg(language).arg(sup);
    c
}

/// The concat demuxer's list of verified chunks, each with its exact duration.
pub fn concat_list(spec: &Spec) -> String {
    concat_list_named(
        spec,
        spec.decision
            .chunks
            .iter()
            .map(|chunk| format!("{:05}.mkv", chunk.index)),
    )
}

/// The same frame durations for a set of verified, lease-named files in the concat directory.
pub fn concat_list_named(spec: &Spec, names: impl IntoIterator<Item = String>) -> String {
    let mut s = String::from("ffconcat version 1.0\n");
    for (c, name) in spec.decision.chunks.iter().zip(names) {
        s.push_str(&format!(
            "file '{name}'\nduration {:.9}\n",
            spec.decision.rate.seconds(c.count)
        ));
    }
    s
}

/// A text subtitle track as plain ASS: from its own file, or by its number in the source.
pub fn plain_ass(ctx: &Ctx, text: Option<&Path>, track: u32, out: &Path) -> Command {
    let mut c = Command::new(&ctx.tools.ffmpeg);
    c.args([
        "-nostdin",
        "-hide_banner",
        "-v",
        "error",
        "-xerror",
        "-y",
        "-i",
    ]);
    c.arg(text.unwrap_or(ctx.source));
    let map = match text {
        Some(_) => "0:s:0".into(),
        None => format!("0:s:{track}"),
    };
    c.args(["-map", &map, "-c:s", "ass", "-f", "ass"]).arg(out);
    c
}

/// Subtitle track `track` of a finished file as SubRip text.
pub fn text_of(tools: &ResolvedTools, file: &Path, track: usize, out: &Path) -> Command {
    let mut c = Command::new(&tools.ffmpeg);
    c.args(["-nostdin", "-hide_banner", "-v", "error", "-xerror", "-y"]);
    c.arg("-i").arg(file);
    c.args(["-map", &format!("0:s:{track}"), "-c:s", "srt", "-f", "srt"])
        .arg(out);
    c
}

/// Hashes of the packets of the picture and, with `audio`, the sound, to compare a joined file
/// with the one that they came from.
pub fn stream_hashes(tools: &ResolvedTools, spec: &Spec, file: &Path, audio: bool) -> Command {
    let mut c = Command::new(&tools.ffmpeg);
    c.args(["-nostdin", "-hide_banner", "-v", "error", "-xerror", "-i"]);
    c.arg(file).args(["-map", "0:v:0"]);
    if audio {
        c.args(["-map", "0:a"]);
    }
    c.args(["-c", "copy"]);
    let mut bsf: Vec<String> = colour_bsf(&spec.decision.color_args).into_iter().collect();
    if spec.decision.dovi.is_some() {
        // The published file may have none.
        bsf.push("filter_units=remove_types=5".into());
    }
    if !bsf.is_empty() {
        c.args(["-bsf:v:0", &bsf.join(",")]);
    }
    c.args(["-f", "streamhash", "-hash", "md5", "-"]);
    c
}

/// Dolby Vision's NAL units in HEVC, and every metadata OBU in AV1.
const RPU_UNITS: &str = "filter_units=pass_types=62";
const METADATA_UNITS: &str = "filter_units=pass_types=5";

/// The metadata units of each picture of `file`, without decoding: their bytes go to `data`, one
/// after another, and a list of their times and sizes to stdout.
fn units(tools: &ResolvedTools, file: &Path, track: &str, bsf: &str, data: &Path) -> Command {
    let mut c = Command::new(&tools.ffmpeg);
    c.args(["-nostdin", "-hide_banner", "-v", "error", "-xerror", "-y"]);
    c.arg("-i").arg(file);
    c.args(["-map", track, "-c", "copy", "-bsf:v", bsf, "-f", "data"]);
    c.arg(data);
    c.args(["-map", track, "-c", "copy", "-bsf:v", bsf, "-f", "framecrc"]);
    c.arg("-");
    c
}

/// The source's Dolby Vision RPUs (`dovi::payloads`).
pub fn rpus(ctx: &Ctx, data: &Path) -> Command {
    let track = format!("0:{}", ctx.spec.decision.video_index);
    units(ctx.tools, ctx.source, &track, RPU_UNITS, data)
}

/// The metadata of a joined file (`dovi::check`).
pub fn joined_metadata(tools: &ResolvedTools, file: &Path, data: &Path) -> Command {
    units(tools, file, "0:v:0", METADATA_UNITS, data)
}

/// The joined video alone, as Matroska on stdout, for `dovi::inject`.
pub fn joined_video(ctx: &Ctx, concat: &Path) -> Command {
    let mut c = Command::new(&ctx.tools.ffmpeg);
    c.args(["-nostdin", "-hide_banner", "-v", "error", "-xerror"]);
    joined_input(&mut c, ctx, concat);
    c.args(["-map", "0:v:0", "-c", "copy", "-map_chapters", "-1"]);
    c.args(["-avoid_negative_ts", "disabled", "-f", "matroska", "-"]);
    c
}

/// The chunks, or the published file that a job reuses.
fn joined_input(c: &mut Command, ctx: &Ctx, concat: &Path) {
    match &ctx.spec.reuse {
        Some(reuse) => c.arg("-i").arg(&reuse.file),
        None => c.args(["-f", "concat", "-safe", "1", "-i"]).arg(concat),
    };
}

/// Where the mux takes the picture from.
#[derive(Clone, Copy, Debug)]
pub enum Picture<'a> {
    /// The list of the chunks. A job that reuses a published file has that instead.
    Chunks(&'a Path),
    /// The joined picture with its Dolby Vision.
    Joined(&'a Path),
}

/// Joins the chunks, the audio, the subtitles, the chapters and the metadata into one file.
/// `subs` holds the text of each track that is not copied, by track, and `attached` says how many
/// attachments the source has.
pub fn mux(
    ctx: &Ctx,
    picture: Picture,
    audio: Option<&Path>,
    subs: &BTreeMap<u32, &Path>,
    svt: Option<&str>,
    attached: usize,
    part: &Path,
) -> Command {
    let d = &ctx.spec.decision;
    let mut c = Command::new(&ctx.tools.ffmpeg);
    c.args([
        "-nostdin",
        "-hide_banner",
        "-v",
        "error",
        "-xerror",
        "-y",
        "-nostats",
        "-progress",
        "pipe:1",
    ]);
    match picture {
        Picture::Joined(video) => {
            c.arg("-i").arg(video);
        }
        Picture::Chunks(concat) => joined_input(&mut c, ctx, concat),
    }
    c.arg("-i").arg(ctx.source);
    let mut next = 2;
    let audio_input = audio.map(|a| {
        c.arg("-i").arg(a);
        next += 1;
        next - 1
    });
    let mut sub_inputs = BTreeMap::new();
    for t in &d.subtitles {
        if let Some(p) = subs.get(&t.ordinal) {
            c.arg("-i").arg(p);
            sub_inputs.insert(t.ordinal, next);
            next += 1;
        }
    }
    let reused_audio =
        ctx.spec.reuse.as_ref().is_some_and(|reuse| reuse.audio) && has_opus(ctx.spec);
    let mut reused_input = 0;
    if let (Picture::Joined(_), true, Some(reuse)) = (picture, reused_audio, &ctx.spec.reuse) {
        // The joined picture has no sound beside it.
        c.arg("-i").arg(&reuse.file);
        reused_input = next;
    }
    c.args(["-map", "0:v:0"]);
    for (i, a) in d.audio.iter().enumerate() {
        let from = match audio_input {
            Some(n) => format!("{n}:a:{i}"),
            None if reused_audio => format!("{reused_input}:a:{i}"),
            None => format!("1:a:{}", a.ordinal),
        };
        c.args(["-map", &from]);
    }
    for t in &d.subtitles {
        let from = match sub_inputs.get(&t.ordinal) {
            Some(n) => format!("{n}:s:0"),
            None => format!("1:s:{}", t.ordinal),
        };
        c.args(["-map", &from]);
    }
    c.args([
        "-map",
        "1:t?",
        "-map_metadata",
        "1",
        "-map_chapters",
        "1",
        "-c",
        "copy",
    ]);
    if let Some(bsf) = colour_bsf(&d.color_args) {
        c.args(["-bsf:v:0", &bsf]);
    }
    for (i, t) in d.subtitles.iter().enumerate() {
        if let SubAction::Ocr { language } = &t.action {
            let title = t.label.clone().unwrap_or_else(|| {
                format!("{} (Tesseract OCR)", t.title.as_deref().unwrap_or(language))
            });
            let format = if t.look.is_some() { "ass" } else { "srt" };
            c.args([format!("-c:s:{i}"), format.into()]);
            c.args([format!("-metadata:s:s:{i}"), format!("language={language}")]);
            c.args([format!("-metadata:s:s:{i}"), format!("title={title}")]);
            let flags = if t.dispositions.is_empty() {
                "0"
            } else {
                &t.dispositions
            };
            c.args([format!("-disposition:s:{i}"), flags.to_string()]);
        } else if let Some(look) = &t.look {
            let format = if t.is_pgs() { "copy" } else { "ass" };
            c.args([format!("-c:s:{i}"), format.into()]);
            let language = look.language.as_deref().unwrap_or("und");
            c.args([format!("-metadata:s:s:{i}"), format!("language={language}")]);
            if let Some(title) = &t.title {
                c.args([format!("-metadata:s:s:{i}"), format!("title={title}")]);
            }
            let flags = if look.flags.is_empty() {
                "0"
            } else {
                &look.flags
            };
            c.args([format!("-disposition:s:{i}"), flags.to_string()]);
        }
    }
    if d.subtitles.iter().any(SubTrack::is_styled) {
        for (n, (name, _)) in crate::ass::FONTS.iter().enumerate() {
            let n = attached + n;
            c.arg("-attach").arg(ctx.layout.font(name));
            c.args([
                format!("-metadata:s:t:{n}"),
                format!("mimetype={}", crate::ass::FONT_TYPE),
                format!("-metadata:s:t:{n}"),
                format!("filename={name}"),
            ]);
        }
    }
    label_audio(&mut c, ctx.spec);
    // A published picture has the tag of its own encoder.
    if ctx.spec.settings.video.settings_tag && !reused_audio {
        c.args([
            "-metadata:s:v:0".into(),
            format!("XDIS_ENCODE_SETTINGS={}", settings_tag(ctx.spec, svt)),
        ]);
    }
    c.args(["-avoid_negative_ts", "disabled", "-f", "matroska"])
        .arg(part);
    c
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use xdis_core::{AudioTrack, Decision, Rate, Settings, SourceId};

    use super::*;
    use xdis_core::{Reuse, SubLook};

    fn spec() -> Spec {
        Spec {
            title: "A Documentary".into(),
            source: "/lib/E05.mkv".into(),
            source_id: SourceId {
                dev: 1,
                ino: 2,
                size: 3,
                mtime_ns: 4,
            },
            output: "/out/E05.av1.mkv".into(),
            source_sample: None,
            reuse: None,
            settings: Settings::default(),
            decision: Decision {
                video_index: 0,
                field_order: "tt".into(),
                qtgmc: true,
                assume_rate: false,
                rate: Rate::new(60000, 1001).unwrap(),
                frames: 312_096,
                pix_fmt: "yuv420p10le".into(),
                width: 1920,
                height: 1080,
                crop: None,
                script: None,
                color_args: vec!["-color_range".into(), "tv".into()],
                tag_frames: false,
                hdr: None,
                dovi: None,
                dropped: Vec::new(),
                audio: vec![AudioTrack {
                    ordinal: 0,
                    codec: "dts".into(),
                    channels: 6,
                    label: None,
                    action: AudioAction::Opus {
                        kbps: 512,
                        remix_51: true,
                    },
                }],
                subtitles: vec![
                    SubTrack {
                        ordinal: 0,
                        codec: "hdmv_pgs_subtitle".into(),
                        title: Some("SDH".into()),
                        dispositions: "hearing_impaired".into(),
                        label: None,
                        look: None,
                        corrections: Vec::new(),
                        action: SubAction::Ocr {
                            language: "eng".into(),
                        },
                    },
                    SubTrack {
                        ordinal: 1,
                        codec: "subrip".into(),
                        title: None,
                        dispositions: String::new(),
                        label: None,
                        look: None,
                        corrections: Vec::new(),
                        action: SubAction::Copy,
                    },
                ],
                chunks: vec![
                    Chunk {
                        index: 0,
                        start: 0,
                        count: 5994,
                    },
                    Chunk {
                        index: 14,
                        start: 83_916,
                        count: 5994,
                    },
                ],
            },
            ffmpeg_version: "n9.1".into(),
            tools: Default::default(),
        }
    }

    fn tools() -> ResolvedTools {
        ResolvedTools {
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
            vspipe: "vspipe".into(),
            ocr_python: "python3".into(),
            runtime: Some("/rt".into()),
            tessdata: None,
        }
    }

    #[test]
    fn the_encode_is_legacys() {
        let (spec, tools, layout) = (spec(), tools(), Layout::new(Path::new("/s")));
        let ctx = Ctx {
            spec: &spec,
            source: &spec.source,
            tools: &tools,
            layout: &layout,
            job: 7,
            index: None,
            lp: None,
        };
        let chunk = &spec.decision.chunks[1];
        let (src, ff) = encode(
            &ctx,
            chunk,
            &PathBuf::from("/s/xdis2/jobs/7/chunks/00014.partial.mkv"),
        );
        let key = spec.source_key();
        assert_eq!(
            argv(&src).join(" "),
            format!(
                "vspipe --arg source=/lib/E05.mkv --arg index_path=/s/xdis2/sources/{key}/source-index --arg track=0 \
                 --arg filter_mode=qtgmc --arg order=tt --arg runtime=/rt --start 83916 --end 89909 -r 8 -c y4m \
                 /s/xdis2/runtime/frames.vpy -"
            )
        );
        // As the running encode: `ps` shows these words for chunk 14 of E05.
        assert_eq!(
            argv(&ff).join(" "),
            "ffmpeg -nostdin -hide_banner -v warning -xerror -nostats -n -progress pipe:1 -stats_period 1 \
             -f yuv4mpegpipe -i pipe:0 -map 0:v:0 -an -sn -c:v libsvtav1 -crf 23 -preset 4 -svtav1-params lp=3 \
             -pix_fmt yuv420p10le -g 599 -enc_time_base 1001/60000 -fps_mode passthrough -color_range tv \
             -avoid_negative_ts disabled /s/xdis2/jobs/7/chunks/00014.partial.mkv"
        );
    }

    /// The words of a drama's runner's `worker.py` (2026-12): its SVT-AV1 settings follow
    /// `lp`, and the keyframe interval is the encoder's.
    #[test]
    fn the_picture_is_cropped_cleaned_and_scaled() {
        let mut spec = spec();
        let key = spec.video_key("");
        (spec.decision.width, spec.decision.height) = (3840, 2160);
        assert_eq!(picture_filters(&spec), Vec::<String>::new());
        spec.settings.video.height = Some(2160);
        assert_eq!(spec.video_key(""), key);
        spec.settings.video.height = Some(1080);
        spec.settings.video.denoise = Denoise::Light;
        spec.decision.pix_fmt = "yuv420p10le".into();
        spec.decision.crop = Some(xdis_core::Crop {
            width: 3840,
            height: 1606,
            left: 0,
            top: 276,
        });
        assert_eq!(
            picture_filters(&spec).join(","),
            "crop=3840:1606:0:276,format=yuv420p10le,fftdnoiz=sigma=2:prev=0:next=0,\
             scale=1920:804:flags=lanczos+accurate_rnd+full_chroma_int,\
             setsar=if(lt(abs(sar-1)\\,0.01)\\,1\\,sar)"
        );
        assert_ne!(spec.video_key(""), key);
    }

    #[test]
    fn the_house_encode_is_its_runners() {
        let mut spec = spec();
        spec.decision.qtgmc = false;
        spec.decision.assume_rate = true;
        spec.decision.field_order = "progressive".into();
        spec.decision.rate = Rate::new(24000, 1001).unwrap();
        spec.decision.color_args.clear();
        spec.settings.video.crf = 14;
        spec.settings.video.preset = 3;
        spec.settings.video.svt_av1_params = Some("tune=0:ac-bias=4:film-grain=10".into());
        spec.settings.video.settings_tag = true;
        spec.decision.audio[0].label = Some(xdis_core::AudioLabel {
            language: Some("eng".into()),
            title: "English 5.1".into(),
            comment: false,
        });
        spec.decision.subtitles[0].label = Some("English SDH (Tesseract OCR)".into());
        let (tools, layout) = (tools(), Layout::new(Path::new("/s")));
        let ctx = Ctx {
            spec: &spec,
            source: &spec.source,
            tools: &tools,
            layout: &layout,
            job: 7,
            index: None,
            lp: None,
        };
        let (src, ff) = encode(&ctx, &spec.decision.chunks[0], Path::new("/p.mkv"));
        let src = argv(&src).join(" ");
        assert!(src.contains("--arg filter_mode=none --arg order=progressive --arg assume_fps=24000/1001 --arg runtime=/rt"), "{src}");
        assert_eq!(
            argv(&ff).join(" "),
            "ffmpeg -nostdin -hide_banner -v warning -xerror -nostats -n -progress pipe:1 -stats_period 1 \
             -f yuv4mpegpipe -i pipe:0 -map 0:v:0 -an -sn -c:v libsvtav1 -crf 14 -preset 3 \
             -svtav1-params lp=3:tune=0:ac-bias=4:film-grain=10 -pix_fmt yuv420p10le \
             -enc_time_base 1001/24000 -fps_mode passthrough -avoid_negative_ts disabled /p.mkv"
        );
        let named = "-metadata:s:a:0 language=eng -metadata:s:a:0 title=English 5.1 -disposition:a:0 default";
        let a = argv(&audio(&ctx, Path::new("/a.mka"))).join(" ");
        assert!(
            a.contains(&format!("-map_metadata:s:a:0 -1 {named} -vn")),
            "{a}"
        );
        let m = argv(&mux(
            &ctx,
            Picture::Chunks(Path::new("/c.ffconcat")),
            Some(Path::new("/a.mka")),
            &BTreeMap::from([(0u32, Path::new("/0.srt"))]),
            Some("v3.1.2"),
            0,
            Path::new("/m.mkv"),
        ))
        .join(" ");
        // A `-map_metadata:s:` here would stop FFmpeg copying every other stream's tags.
        assert!(m.contains(named) && !m.contains("-map_metadata:s"), "{m}");
        assert!(m.contains("title=English SDH (Tesseract OCR)"), "{m}");
        assert!(m.contains("-metadata:s:v:0 XDIS_ENCODE_SETTINGS={"), "{m}");
        assert!(m.contains(r#""svt_av1_version":"v3.1.2""#), "{m}");
    }

    /// An HDR10 chunk carries the source's mastering display and light levels, and its colour
    /// tags are set on the frames, where FFmpeg takes them from.
    #[test]
    fn an_hdr10_encode_carries_its_metadata() {
        let mut spec = spec();
        spec.decision.qtgmc = false;
        spec.decision.field_order = "progressive".into();
        spec.decision.color_args = [
            "-color_range",
            "tv",
            "-colorspace",
            "bt2020nc",
            "-color_primaries",
            "bt2020",
            "-color_trc",
            "smpte2084",
        ]
        .map(String::from)
        .to_vec();
        spec.decision.hdr = Some(xdis_core::Hdr {
            transfer: "smpte2084".into(),
            mastering: Some([
                13250, 34500, 7500, 3000, 34000, 16000, 15635, 16450, 10_000_000, 1,
            ]),
            light: Some([756, 97]),
        });
        spec.decision.dropped = vec!["Dolby Vision profile 8.1 RPU".into()];
        spec.settings.video.settings_tag = true;
        let (tools, layout) = (tools(), Layout::new(Path::new("/s")));
        let ctx = Ctx {
            spec: &spec,
            source: &spec.source,
            tools: &tools,
            layout: &layout,
            job: 7,
            index: None,
            lp: None,
        };
        let (_, ff) = encode(&ctx, &spec.decision.chunks[0], Path::new("/p.mkv"));
        assert_eq!(
            argv(&ff).join(" "),
            "ffmpeg -nostdin -hide_banner -v warning -xerror -nostats -n -progress pipe:1 -stats_period 1 \
             -mastering_display G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1) \
             -content_light 756,97 -f yuv4mpegpipe -i pipe:0 -map 0:v:0 -an -sn \
             -vf setparams=range=tv:colorspace=bt2020nc:color_primaries=bt2020:color_trc=smpte2084 \
             -c:v libsvtav1 -crf 23 -preset 4 -svtav1-params lp=3 -pix_fmt yuv420p10le -g 599 \
             -enc_time_base 1001/60000 -fps_mode passthrough -color_range tv -colorspace bt2020nc \
             -color_primaries bt2020 -color_trc smpte2084 -avoid_negative_ts disabled /p.mkv"
        );
        let m = argv(&mux(
            &ctx,
            Picture::Chunks(Path::new("/c.ffconcat")),
            None,
            &BTreeMap::new(),
            None,
            0,
            Path::new("/m.mkv"),
        ))
        .join(" ");
        assert!(
            m.contains(r#""hdr":"HDR10","hdr_dropped":["Dolby Vision profile 8.1 RPU"]"#),
            "{m}"
        );
        assert!(
            m.contains(
                "-bsf:v:0 av1_metadata=color_range=0:matrix_coefficients=9:color_primaries=9:\
                 transfer_characteristics=16"
            ),
            "{m}"
        );
    }

    /// FFmpeg reads Y4M frames without a matrix as BT.601's, and `-colorspace bt709` makes it
    /// convert them. An SDR job whose colours that would change has them on its frames (G21.8).
    #[test]
    fn an_sdr_encode_keeps_its_colours() {
        let mut spec = spec();
        let (tools, layout) = (tools(), Layout::new(Path::new("/s")));
        let words = |spec: &Spec| {
            let ctx = Ctx {
                spec,
                source: &spec.source,
                tools: &tools,
                layout: &layout,
                job: 7,
                index: None,
                lp: None,
            };
            let (_, ff) = encode(&ctx, &spec.decision.chunks[0], Path::new("/p.mkv"));
            argv(&ff).join(" ")
        };
        // The transfer stays out of the filter, which does not know all names (`gamma28`).
        spec.decision.color_args = [
            "-color_range",
            "tv",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "gamma28",
        ]
        .map(String::from)
        .to_vec();
        let (before, key) = (words(&spec), spec.video_key(""));
        // A job that was added before keeps its command, so its chunks go together.
        assert!(!before.contains("setparams"), "{before}");
        spec.decision.tag_frames = true;
        let now = words(&spec);
        assert!(
            now.contains(" -vf setparams=range=tv:colorspace=bt709 -c:v libsvtav1 "),
            "{now}"
        );
        assert_ne!(spec.video_key(""), key);
        // After the other filters, which must not convert either.
        spec.settings.video.height = Some(540);
        let scaled = words(&spec);
        assert!(
            scaled.contains(",setparams=range=tv:colorspace=bt709 -c:v"),
            "{scaled}"
        );
    }

    #[test]
    fn audio_and_mux_map_what_was_decided() {
        let (spec, tools, layout) = (spec(), tools(), Layout::new(Path::new("/s")));
        let ctx = Ctx {
            spec: &spec,
            source: &spec.source,
            tools: &tools,
            layout: &layout,
            job: 7,
            index: None,
            lp: None,
        };
        let a = argv(&audio(&ctx, Path::new("/a.mka"))).join(" ");
        assert!(a.contains("-map 0:a:0 -c:a:0 libopus -b:a:0 512k -vbr:a:0 on -compression_level:a:0 10 -mapping_family:a:0 1 -filter:a:0 aresample=out_chlayout=5.1"), "{a}");
        let srt = PathBuf::from("/subs/0.srt");
        let subs = BTreeMap::from([(0u32, srt.as_path())]);
        let m = argv(&mux(
            &ctx,
            Picture::Chunks(Path::new("/c.ffconcat")),
            Some(Path::new("/a.mka")),
            &subs,
            None,
            0,
            Path::new("/m.mkv"),
        ))
        .join(" ");
        assert!(m.contains("-i /c.ffconcat -i /lib/E05.mkv -i /a.mka -i /subs/0.srt -map 0:v:0 -map 2:a:0 -map 3:s:0 -map 1:s:1 -map 1:t?"), "{m}");
        // Only what the source says: here, its range.
        assert!(
            m.contains("-c copy -bsf:v:0 av1_metadata=color_range=0 "),
            "{m}"
        );
        assert!(m.contains("-c:s:0 srt -metadata:s:s:0 language=eng -metadata:s:s:0 title=SDH (Tesseract OCR) -disposition:s:0 hearing_impaired"), "{m}");
        assert!(!m.contains("-c:s:1 srt"));
    }

    /// The picture and the sound of the published file, and styled text with its fonts after the
    /// source's own attachments.
    #[test]
    fn a_new_look_joins_the_published_file() {
        let mut spec = spec();
        spec.reuse = Some(Reuse {
            file: "/out/old.mkv".into(),
            audio: true,
            same_text: false,
        });
        spec.decision.subtitles[1].look = Some(SubLook {
            language: Some("fre".into()),
            flags: "forced".into(),
        });
        let (tools, layout) = (tools(), Layout::new(Path::new("/s")));
        let ctx = Ctx {
            spec: &spec,
            source: &spec.source,
            tools: &tools,
            layout: &layout,
            job: 7,
            index: None,
            lp: None,
        };
        assert!(!has_audio_task(&spec));
        let subs = BTreeMap::from([(0u32, Path::new("/0.srt")), (1, Path::new("/1.ass"))]);
        let concat = Path::new("/unused");
        let m = argv(&mux(
            &ctx,
            Picture::Chunks(concat),
            None,
            &subs,
            None,
            2,
            Path::new("/m.mkv"),
        ))
        .join(" ");
        assert!(m.contains("-i /out/old.mkv -i /lib/E05.mkv -i /0.srt -i /1.ass -map 0:v:0 -map 0:a:0 -map 2:s:0 -map 3:s:0 -map 1:t?"), "{m}");
        assert!(
            m.contains("-c:s:1 ass -metadata:s:s:1 language=fre -disposition:s:1 forced"),
            "{m}"
        );
        assert!(m.contains("-metadata:s:t:2 mimetype=application/x-truetype-font -metadata:s:t:2 filename=Roboto-Medium.ttf"), "{m}");
        assert!(!m.contains("/unused") && m.ends_with("/m.mkv"), "{m}");
        // With Dolby Vision the picture comes from a file of its own, and the sound does not.
        let picture = Picture::Joined(Path::new("/dovi.mkv"));
        let m = argv(&mux(
            &ctx,
            picture,
            None,
            &subs,
            None,
            2,
            Path::new("/m.mkv"),
        ));
        let m = m.join(" ");
        assert!(m.contains("-i /dovi.mkv -i /lib/E05.mkv -i /0.srt -i /1.ass -i /out/old.mkv -map 0:v:0 -map 4:a:0 -map 2:s:0"), "{m}");
    }

    #[test]
    fn the_concat_list_has_exact_durations() {
        assert_eq!(
            concat_list(&spec()),
            "ffconcat version 1.0\nfile '00000.mkv'\nduration 99.999900000\nfile '00014.mkv'\nduration 99.999900000\n"
        );
    }

    #[test]
    fn dolby_vision_takes_its_own_way_around_the_encoder() {
        let mut spec = spec();
        let (tools, layout) = (tools(), Layout::new(Path::new("/s")));
        let key = (spec.video_key("s"), spec.identity("s"));
        spec.decision.dovi = Some(xdis_core::Dovi {
            profile: 8,
            compat: 1,
        });
        // The same chunks in another file.
        assert_eq!(key.0, spec.video_key("s"));
        assert_ne!(key.1, spec.identity("s"));
        let ctx = Ctx {
            spec: &spec,
            source: &spec.source,
            tools: &tools,
            layout: &layout,
            job: 7,
            index: None,
            lp: None,
        };
        let read = argv(&rpus(&ctx, Path::new("/u"))).join(" ");
        let bsf = "-map 0:0 -c copy -bsf:v filter_units=pass_types=62";
        assert!(
            read.ends_with(&format!(
                "-i /lib/E05.mkv {bsf} -f data /u {bsf} -f framecrc -"
            )),
            "{read}"
        );
        let joined = argv(&joined_video(&ctx, Path::new("/c"))).join(" ");
        assert!(
            joined.contains("-f concat -safe 1 -i /c -map 0:v:0 -c copy"),
            "{joined}"
        );
        let hashed = argv(&stream_hashes(&tools, &spec, Path::new("/f"), false)).join(" ");
        assert!(hashed.contains("filter_units=remove_types=5"), "{hashed}");
    }
}
