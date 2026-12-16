//! Explicit subtitle mapping. Original paths never enter a filtergraph.
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use xx_ops::JobControl;

use crate::command::{DEMUXERS, file_url};
use crate::process::{Deadline, supervise};
use crate::{Codec, Container, Media, Tools, VideoJob};

pub const MAX_SUBTITLE_TRACKS: usize = 32;
const MAX_SUBTITLE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 32 * 1024 * 1024;
const PREPARE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, Default)]
pub struct SubtitleStream {
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
    pub forced: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SidecarKind {
    Srt,
    Ass,
    WebVtt,
}

impl SidecarKind {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.as_encoded_bytes();
        if ext.eq_ignore_ascii_case(b"srt") {
            Some(Self::Srt)
        } else if ext.eq_ignore_ascii_case(b"ass") {
            Some(Self::Ass)
        } else if ext.eq_ignore_ascii_case(b"vtt") {
            Some(Self::WebVtt)
        } else {
            None
        }
    }

    pub(crate) fn demuxer(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Ass => "ass",
            Self::WebVtt => "webvtt",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Ass => "ass",
            Self::WebVtt => "vtt",
        }
    }

    pub fn stream(self) -> SubtitleStream {
        SubtitleStream {
            codec: match self {
                Self::Srt => "subrip",
                Self::Ass => "ass",
                Self::WebVtt => "webvtt",
            }
            .into(),
            ..SubtitleStream::default()
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum SubtitleSource {
    /// Subtitle ordinal, not the absolute stream index.
    Embedded(usize),
    Sidecar(#[serde(with = "path_bytes")] PathBuf),
}

mod path_bytes {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::ffi::OsString;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        path.as_os_str().as_bytes().serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        Vec::<u8>::deserialize(deserializer).map(|bytes| PathBuf::from(OsString::from_vec(bytes)))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubtitleTrack {
    pub source: SubtitleSource,
    pub keep: bool,
    pub burn: bool,
    pub default: bool,
}

fn text_track(codec: &str) -> bool {
    matches!(
        codec,
        "ass"
            | "ssa"
            | "subrip"
            | "webvtt"
            | "mov_text"
            | "text"
            | "microdvd"
            | "subviewer"
            | "subviewer1"
            | "sami"
            | "mpl2"
            | "jacosub"
            | "vplayer"
            | "realtext"
            | "stl"
            | "ttml"
            | "eia_608"
    )
}

impl SubtitleStream {
    pub fn label(&self) -> &str {
        match self.codec.as_str() {
            "ass" | "ssa" => "ASS",
            "subrip" => "SubRip",
            "webvtt" => "WebVTT",
            "mov_text" => "Timed Text",
            "hdmv_pgs_subtitle" => "PGS",
            "dvd_subtitle" => "VobSub",
            "dvb_subtitle" => "DVB",
            "hdmv_text_subtitle" => "HDMV Text",
            "" => "Unknown",
            other => other,
        }
    }

    pub fn can_keep(&self, tools: &Tools, container: Container, trimmed: bool) -> bool {
        self.encoder(container, trimmed)
            .is_some_and(|name| name == "copy" || tools.subtitle_encoder_available(name))
            && (!trimmed || !text_track(&self.codec) || tools.subtitle_encoder_available("ass"))
    }

    pub fn can_burn(&self, tools: &Tools, codec: Codec) -> bool {
        codec != Codec::Copy
            && text_track(&self.codec)
            && tools.filter_available("subtitles")
            && tools.subtitle_encoder_available("ass")
    }

    fn encoder(&self, container: Container, normalized: bool) -> Option<&'static str> {
        if !text_track(&self.codec) {
            return (container == Container::Mkv
                && matches!(
                    self.codec.as_str(),
                    "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "hdmv_text_subtitle"
                ))
            .then_some("copy");
        }
        Some(match container {
            Container::Mp4 | Container::Mov if !normalized && self.codec == "mov_text" => "copy",
            Container::Mp4 | Container::Mov => "mov_text",
            Container::WebM if !normalized && self.codec == "webvtt" => "copy",
            Container::WebM => "webvtt",
            Container::Mkv => match self.codec.as_str() {
                "ass" | "ssa" | "subrip" | "webvtt" | "text" if !normalized => "copy",
                "ass" | "ssa" => "ass",
                "webvtt" => "webvtt",
                _ => "srt",
            },
        })
    }
}

pub fn validate_subtitles(job: &VideoJob, tools: &Tools, source: &[SubtitleStream]) -> Result<()> {
    ensure!(
        job.subtitles.len() <= MAX_SUBTITLE_TRACKS,
        "Choose at most {MAX_SUBTITLE_TRACKS} subtitle tracks"
    );
    let mut seen = std::collections::HashSet::new();
    let mut burned = false;
    let mut default = false;
    for track in &job.subtitles {
        ensure!(
            seen.insert(&track.source),
            "A subtitle track was selected twice"
        );
        if !track.keep && !track.burn {
            continue;
        }
        let info = stream_info(source, &track.source)?;
        if track.keep {
            let normalized = track.burn
                || job.start_ms != 0
                || job.end_ms.is_some()
                || matches!(track.source, SubtitleSource::Sidecar(_));
            ensure!(
                info.can_keep(tools, job.container, normalized),
                "{} subtitles cannot be kept in {} with this FFmpeg build",
                info.label(),
                job.container.label()
            );
            if track.default {
                ensure!(!default, "Choose only one default subtitle track");
                default = true;
            }
        } else {
            ensure!(
                !track.default,
                "A default subtitle must also be kept as a track"
            );
        }
        if track.burn {
            ensure!(
                info.can_burn(tools, job.codec),
                "Burn-in needs a text subtitle, libass and a video encoder rather than Passthru"
            );
            ensure!(!burned, "Choose only one subtitle track to burn in");
            burned = true;
        }
    }
    Ok(())
}

fn stream_info(source: &[SubtitleStream], selected: &SubtitleSource) -> Result<SubtitleStream> {
    match selected {
        SubtitleSource::Embedded(ordinal) => source
            .get(*ordinal)
            .cloned()
            .context("A selected subtitle is missing from the source"),
        SubtitleSource::Sidecar(path) => {
            ensure!(path.is_absolute(), "Subtitle paths must be absolute");
            let mut info = SidecarKind::from_path(path)
                .context("Import a .srt, .ass or .vtt subtitle")?
                .stream();
            info.title = path.file_stem().map(|name| {
                name.to_string_lossy()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(120)
                    .collect()
            });
            Ok(info)
        }
    }
}

#[derive(Default)]
pub(crate) struct SubtitlePlan {
    pub inputs: Vec<Input>,
    pub tracks: Vec<Mapping>,
    pub burn: Option<String>,
}

pub(crate) struct Input {
    pub kind: SidecarKind,
    pub name: String,
}

pub(crate) struct Mapping {
    /// None is the original video input. Other indices refer to the staged input list.
    pub input: Option<usize>,
    pub ordinal: usize,
    pub encoder: &'static str,
    pub language: Option<String>,
    pub title: Option<String>,
    pub disposition: &'static str,
}

pub(crate) fn prepare(
    tools: &Tools,
    job: &VideoJob,
    media: &Media,
    source: &Path,
    stage: &Path,
    control: &JobControl,
) -> Result<SubtitlePlan> {
    validate_subtitles(job, tools, &media.subtitles)?;
    let mut plan = SubtitlePlan::default();
    let mut bytes = 0u64;
    let trimmed = job.start_ms != 0 || job.end_ms.is_some();
    for (index, track) in job
        .subtitles
        .iter()
        .enumerate()
        .filter(|(_, t)| t.keep || t.burn)
    {
        control.check()?;
        let info = stream_info(&media.subtitles, &track.source)?;
        let native = match &track.source {
            SubtitleSource::Embedded(ordinal) => SubtitleFile::Embedded(*ordinal),
            SubtitleSource::Sidecar(path) => {
                let kind = SidecarKind::from_path(path).expect("validated extension");
                let name = format!("subtitle-{index}.{}", kind.extension());
                let raw = read_bounded(path, MAX_SUBTITLE_BYTES)?;
                bytes += raw.len() as u64;
                ensure!(
                    bytes <= MAX_TOTAL_BYTES,
                    "Imported subtitles exceed 32 MiB in total"
                );
                fs::write(stage.join(&name), raw)?;
                SubtitleFile::Staged(Input { kind, name })
            }
        };
        let sidecar = matches!(track.source, SubtitleSource::Sidecar(_));
        let normalize =
            track.burn || ((trimmed || sidecar) && track.keep && text_track(&info.codec));
        let file = if normalize {
            let name = format!("normalized-{index}.ass");
            extract_ass(tools, &native, source, stage, &name, control)?;
            let path = stage.join(&name);
            let raw = read_bounded(&path, MAX_SUBTITLE_BYTES)?;
            bytes += raw.len() as u64;
            ensure!(
                bytes <= MAX_TOTAL_BYTES,
                "Prepared subtitles exceed 32 MiB in total"
            );
            let raw =
                std::str::from_utf8(&raw).context("Prepared subtitles are not valid UTF-8")?;
            let end = job
                .end_ms
                .or(if sidecar { media.duration_ms } else { None });
            let (normalized, cues) = clip_ass(raw, job.start_ms, end)?;
            if cues == 0 {
                continue;
            }
            fs::write(&path, normalized)?;
            if track.burn {
                plan.burn = Some(name.clone());
            }
            SubtitleFile::Staged(Input {
                kind: SidecarKind::Ass,
                name,
            })
        } else {
            native
        };
        if track.keep {
            let (input, ordinal) = match file {
                SubtitleFile::Embedded(n) => (None, n),
                SubtitleFile::Staged(file) => {
                    let index = plan.inputs.len();
                    plan.inputs.push(file);
                    (Some(index), 0)
                }
            };
            plan.tracks.push(Mapping {
                input,
                ordinal,
                encoder: info
                    .encoder(job.container, normalize)
                    .context("Invalid subtitle container")?,
                language: info.language,
                title: info.title,
                disposition: match (track.default, info.forced) {
                    (true, true) => "default+forced",
                    (true, false) => "default",
                    (false, true) => "forced",
                    (false, false) => "0",
                },
            });
        }
    }
    Ok(plan)
}

enum SubtitleFile {
    Embedded(usize),
    Staged(Input),
}

fn read_bounded(path: &Path, max: u64) -> Result<Vec<u8>> {
    let fd = rustix::fs::open(
        path,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .with_context(|| format!("Could not open subtitle {}", path.display()))?;
    let file = File::from(fd);
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= max,
        "Subtitle must be a regular file no larger than 8 MiB"
    );
    let mut data = Vec::new();
    file.take(max + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= max, "Subtitle exceeds 8 MiB");
    Ok(data)
}

fn extract_ass(
    tools: &Tools,
    input: &SubtitleFile,
    source: &Path,
    stage: &Path,
    name: &str,
    control: &JobControl,
) -> Result<()> {
    let mut cmd = Command::new(
        tools
            .ffmpeg
            .as_ref()
            .context("Install ffmpeg to prepare subtitles")?,
    );
    cmd.current_dir(stage).args([
        "-hide_banner",
        "-v",
        "error",
        "-nostdin",
        "-xerror",
        "-n",
        "-protocol_whitelist",
        "file",
    ]);
    let ordinal = match input {
        SubtitleFile::Embedded(n) => {
            cmd.args(["-format_whitelist", DEMUXERS, "-i"])
                .arg(file_url(source));
            *n
        }
        SubtitleFile::Staged(input) => {
            cmd.args(["-f", input.kind.demuxer(), "-i"])
                .arg(file_url(Path::new(&input.name)));
            0
        }
    };
    cmd.args([
        "-map",
        &format!("0:s:{ordinal}"),
        "-c:s",
        "ass",
        "-map_metadata",
        "-1",
        "-map_chapters",
        "-1",
        "-fs",
        &(MAX_SUBTITLE_BYTES + 1).to_string(),
        "-f",
        "ass",
    ])
    .arg(file_url(Path::new(name)));
    let capture = supervise(
        &mut cmd,
        control,
        Deadline::Wall(PREPARE_TIMEOUT),
        true,
        |_| false,
    )?;
    ensure!(
        capture.status.success(),
        "Could not prepare subtitle. {}",
        capture.stderr
    );
    Ok(())
}

/// FFmpeg's ASS muxer writes the normal `Dialogue: Layer,Start,End,...` event form.
/// Keep the style/header intact and edit only timing, including cues crossing either trim edge.
fn clip_ass(data: &str, start: u64, end: Option<u64>) -> Result<(Vec<u8>, usize)> {
    let mut out = Vec::with_capacity(data.len());
    let mut cues = 0;
    let mut events = false;
    for line in data.lines() {
        if line.starts_with('[') {
            events = line.eq_ignore_ascii_case("[Events]");
        }
        if events && let Some(dialogue) = line.strip_prefix("Dialogue:") {
            let mut row = dialogue.splitn(4, ',');
            let (Some(layer), Some(from), Some(to), Some(rest)) =
                (row.next(), row.next(), row.next(), row.next())
            else {
                anyhow::bail!("Invalid prepared subtitle event");
            };
            let from = ass_time(from)
                .context("Invalid prepared subtitle start")?
                .max(start);
            let to = ass_time(to)
                .context("Invalid prepared subtitle end")?
                .min(end.unwrap_or(u64::MAX));
            if from < to {
                let at = (from - start) / 10;
                let until = (to - start).div_ceil(10);
                writeln!(
                    out,
                    "Dialogue:{layer},{},{},{rest}",
                    format_ass(at),
                    format_ass(until)
                )?;
                cues += 1;
            }
        } else {
            writeln!(out, "{line}")?;
        }
    }
    Ok((out, cues))
}

fn ass_time(value: &str) -> Option<u64> {
    let (hours, rest) = value.trim().split_once(':')?;
    let (minutes, rest) = rest.split_once(':')?;
    let (seconds, fraction) = rest.split_once('.')?;
    let (h, m, s, c) = (
        hours.parse::<u64>().ok()?,
        minutes.parse::<u64>().ok()?,
        seconds.parse::<u64>().ok()?,
        fraction.parse::<u64>().ok()?,
    );
    if m >= 60 || s >= 60 || c > 99 || fraction.len() != 2 {
        return None;
    }
    h.checked_mul(3_600_000)?
        .checked_add(m * 60_000 + s * 1000 + c * 10)
}

fn format_ass(centiseconds: u64) -> String {
    format!(
        "{}:{:02}:{:02}.{:02}",
        centiseconds / 360_000,
        centiseconds / 6000 % 60,
        centiseconds / 100 % 60,
        centiseconds % 100
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn subtitle_trimming_changes_only_timing_and_never_splits_text_commas() {
        let raw = "[Events]\nDialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,One, two\nDialogue: 0,0:00:04.00,0:00:07.00,Default,,0,0,0,,End\n";
        let (bytes, cues) = clip_ass(raw, 2000, Some(5000)).unwrap();
        assert_eq!(cues, 2);
        let expected = "[Events]\nDialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,One, two\nDialogue: 0,0:00:02.00,0:00:03.00,Default,,0,0,0,,End\n";
        assert_eq!(bytes, expected.as_bytes());
    }

    #[test]
    fn subtitle_track_paths_round_trip_without_utf8_or_filter_escaping() {
        let track = SubtitleTrack {
            source: SubtitleSource::Sidecar(
                std::ffi::OsString::from_vec(b"/example/'a:b,c\xff.srt".to_vec()).into(),
            ),
            keep: true,
            burn: false,
            default: true,
        };
        let stored = toml::to_string(&track).unwrap();
        assert_eq!(toml::from_str::<SubtitleTrack>(&stored).unwrap(), track);
    }

    #[test]
    fn subtitle_reader_refuses_fifo_and_oversized_files() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo.srt");
        assert!(
            Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        assert!(read_bounded(&fifo, MAX_SUBTITLE_BYTES).is_err());
        let large = dir.path().join("large.srt");
        File::create(&large)
            .unwrap()
            .set_len(MAX_SUBTITLE_BYTES + 1)
            .unwrap();
        assert!(read_bounded(&large, MAX_SUBTITLE_BYTES).is_err());
    }
}
