//! The exact command of each task (plan.md G6). Encodes run the same argv on every host: the
//! golden test below pins it to legacy `worker.py`'s.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use xdis_core::{AudioAction, Chunk, Spec, SubAction};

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
        ctx.layout.index_prefix(&ctx.source_key()),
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
        .arg(ctx.layout.frames_vpy())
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
    ff.args([
        "-c:v",
        "libsvtav1",
        "-crf",
        &v.crf.to_string(),
        "-preset",
        &v.preset.to_string(),
    ]);
    ff.args([
        "-svtav1-params",
        &match &v.svt_av1_params {
            Some(more) => format!("lp={}:{more}", v.lp),
            None => format!("lp={}", v.lp),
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

/// Whether the job has an audio task: Opus tracks are encoded ahead of the mux. Copied tracks
/// come straight from the source at the mux.
pub fn has_audio_task(spec: &Spec) -> bool {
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
    if has_audio_task(spec) {
        tag["audio_codec"] = "Opus".into();
        tag["audio_stereo_target_kbps"] = a.stereo_kbps.into();
        tag["audio_surround_target_kbps"] = a.surround_kbps.into();
    }
    if let Some(svt) = svt {
        tag["svt_av1_version"] = svt.into();
    }
    tag.to_string()
}

/// pgsrip's code for an ISO 639-2 language (`eng` → `en`).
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

/// Tesseract through pgsrip: writes `<sup stem>.srt` beside `sup`.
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

/// Joins the chunks, the audio, the subtitles, the chapters and the metadata into one file.
/// `subs` holds the OCRed text of each OCR track, by track.
pub fn mux(
    ctx: &Ctx,
    concat: &Path,
    audio: Option<&Path>,
    subs: &BTreeMap<u32, &Path>,
    svt: Option<&str>,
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
    c.args(["-f", "concat", "-safe", "1", "-i"]).arg(concat);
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
    c.args(["-map", "0:v:0"]);
    for (i, a) in d.audio.iter().enumerate() {
        let from = match audio_input {
            Some(n) => format!("{n}:a:{i}"),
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
    for (i, t) in d.subtitles.iter().enumerate() {
        if let SubAction::Ocr { language } = &t.action {
            let title = t.label.clone().unwrap_or_else(|| {
                format!("{} (Tesseract OCR)", t.title.as_deref().unwrap_or(language))
            });
            c.args([format!("-c:s:{i}"), "srt".into()]);
            c.args([format!("-metadata:s:s:{i}"), format!("language={language}")]);
            c.args([format!("-metadata:s:s:{i}"), format!("title={title}")]);
            let flags = if t.dispositions.is_empty() {
                "0"
            } else {
                &t.dispositions
            };
            c.args([format!("-disposition:s:{i}"), flags.to_string()]);
        }
    }
    label_audio(&mut c, ctx.spec);
    if ctx.spec.settings.video.settings_tag {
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

    use xdis_core::{AudioTrack, Decision, Rate, Settings, SourceId, SubTrack};

    use super::*;

    fn spec() -> Spec {
        Spec {
            title: "The Vietnam War".into(),
            source: "/lib/E05.mkv".into(),
            source_id: SourceId {
                dev: 1,
                ino: 2,
                size: 3,
                mtime_ns: 4,
            },
            output: "/out/E05.av1.mkv".into(),
            source_sample: None,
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
                color_args: vec!["-color_range".into(), "tv".into()],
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

    /// The words of the Python runner's `worker.py` (2026-12): its SVT-AV1 settings follow
    /// `lp`, and the keyframe interval is the encoder's.
    #[test]
    fn the_python_runners_encode_is_kept() {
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
            Path::new("/c.ffconcat"),
            Some(Path::new("/a.mka")),
            &BTreeMap::from([(0u32, Path::new("/0.srt"))]),
            Some("v3.1.2"),
            Path::new("/m.mkv"),
        ))
        .join(" ");
        // A `-map_metadata:s:` here would stop FFmpeg copying every other stream's tags.
        assert!(m.contains(named) && !m.contains("-map_metadata:s"), "{m}");
        assert!(m.contains("title=English SDH (Tesseract OCR)"), "{m}");
        assert!(m.contains("-metadata:s:v:0 XDIS_ENCODE_SETTINGS={"), "{m}");
        assert!(m.contains(r#""svt_av1_version":"v3.1.2""#), "{m}");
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
        };
        let a = argv(&audio(&ctx, Path::new("/a.mka"))).join(" ");
        assert!(a.contains("-map 0:a:0 -c:a:0 libopus -b:a:0 512k -vbr:a:0 on -compression_level:a:0 10 -mapping_family:a:0 1 -filter:a:0 aresample=out_chlayout=5.1"), "{a}");
        let srt = PathBuf::from("/subs/0.srt");
        let subs = BTreeMap::from([(0u32, srt.as_path())]);
        let m = argv(&mux(
            &ctx,
            Path::new("/c.ffconcat"),
            Some(Path::new("/a.mka")),
            &subs,
            None,
            Path::new("/m.mkv"),
        ))
        .join(" ");
        assert!(m.contains("-i /c.ffconcat -i /lib/E05.mkv -i /a.mka -i /subs/0.srt -map 0:v:0 -map 2:a:0 -map 3:s:0 -map 1:s:1 -map 1:t?"), "{m}");
        assert!(m.contains("-c:s:0 srt -metadata:s:s:0 language=eng -metadata:s:s:0 title=SDH (Tesseract OCR) -disposition:s:0 hearing_impaired"), "{m}");
        assert!(!m.contains("-c:s:1 srt"));
    }

    #[test]
    fn the_concat_list_has_exact_durations() {
        assert_eq!(
            concat_list(&spec()),
            "ffconcat version 1.0\nfile '00000.mkv'\nduration 99.999900000\nfile '00014.mkv'\nduration 99.999900000\n"
        );
    }
}
