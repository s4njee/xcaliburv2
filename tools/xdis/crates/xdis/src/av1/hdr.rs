//! HDR is verified in presentation order, independent of the encoded picture
//! bytes. FFmpeg carries dynamic side data through trim/setpts; each encoder sees
//! only the frames it owns, and the coordinator checks them again after the join.
use std::io::{BufRead, BufReader};
use std::process::Stdio;

use xxhash_rust::xxh3::Xxh3;

use super::*;

const HDR_PLUS: &str = "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)";
const DOLBY: &str = "Dolby Vision Metadata";
const RPU: &str = "Dolby Vision RPU Data";
const CONFIG: &str = "DOVI configuration record";
const MASTERING: &str = "Mastering display metadata";
const LIGHT: &str = "Content light level metadata";
const CHROMA_SCALE: f64 = 50_000.0;
const LUMA_SCALE: f64 = 10_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Codec {
    pub(super) aom: bool,
    pub(super) dolby: bool,
}

impl Codec {
    pub(super) fn name(self) -> &'static str {
        if self.aom {
            "libaom-av1"
        } else {
            "libsvtav1"
        }
    }
}

#[derive(Default)]
pub(super) struct Hdr {
    pub(super) codec: Option<Codec>,
    source: Option<Scan>,
}

impl Hdr {
    pub(super) fn codec(&self) -> Codec {
        self.codec.unwrap_or(Codec {
            aom: false,
            dolby: false,
        })
    }

    pub(super) fn preview(video: &Video) -> Self {
        Self {
            codec: Some(Codec {
                aom: video.hdr.hdr10plus,
                dolby: video.hdr.dolby_vision.is_some(),
            }),
            source: None,
        }
    }

    pub(super) fn inspect(video: &Video, opts: &Options, path: &Path, cancel: &CancelToken) -> Result<Self> {
        // Ten-bit sources can have dynamic metadata that first appears well
        // after ffprobe's short header sample, including SDR-compatible Dolby.
        let likely_hdr = video.color.is_hdr()
            || video.hdr.has_dynamic_metadata()
            || video.hdr.mastering_display.is_some()
            || video.hdr.content_light.is_some()
            || video.pix_fmt.as_deref() == Some("yuv420p10le");
        if !likely_hdr && video.field_order != FieldOrder::Unknown {
            return Ok(Self::default());
        }
        let source = scan(&opts.ffprobe, path, &video.index.to_string(), cancel)
            .context("scan source HDR metadata")?;
        ensure!(
            source.frames.len() as u64 == video.frames,
            "HDR scan decoded {} frames, expected {}",
            source.frames.len(),
            video.frames
        );
        ensure!(
            source.frames.iter().all(|f| f.progressive),
            "AV1 chunking currently needs progressive video (decoded scan)"
        );
        let aom = source.frames.iter().any(|f| f.plus.is_some());
        let dolby = source.dolby.is_some() || source.frames.iter().any(|f| f.dolby.is_some());
        ensure!(
            !video.hdr.hdr10plus || aom,
            "source HDR10+ payloads could not be decoded"
        );
        let is_hdr = video.color.is_hdr() || aom || dolby || source.static_hdr != Static::default();
        if !is_hdr {
            return Ok(Self::default());
        }
        ensure!(
            video.pix_fmt.as_deref() == Some("yuv420p10le"),
            "HDR output needs a 10-bit 4:2:0 source"
        );
        if aom {
            ensure!(
                video.color.transfer.as_deref() == Some("smpte2084")
                    && video.color.primaries.as_deref() == Some("bt2020")
                    && video.color.space.as_deref() == Some("bt2020nc"),
                "HDR10+ needs a BT.2020 non-constant-luminance PQ base layer"
            );
            ensure!(
                opts.preset <= 8,
                "HDR10+ uses libaom-av1, whose --preset range is 0–8"
            );
        }
        if dolby {
            let d = source
                .dolby
                .as_ref()
                .context("Dolby Vision source has no readable configuration record")?;
            let compatible = match d.compat {
                1 => {
                    video.color.transfer.as_deref() == Some("smpte2084")
                        && video.color.space.as_deref() == Some("bt2020nc")
                        && video.color.primaries.as_deref() == Some("bt2020")
                }
                4 => {
                    video.color.transfer.as_deref() == Some("arib-std-b67")
                        && video.color.space.as_deref() == Some("bt2020nc")
                        && video.color.primaries.as_deref() == Some("bt2020")
                }
                _ => false,
            };
            ensure!(!d.el && d.bl && d.rpu
                && matches!((video.codec.as_str(), d.profile), ("hevc", 8) | ("av1", 10))
                && compatible,
                "unsupported Dolby Vision profile {}.{}; use a single-layer PQ or HLG source (HEVC 8.1/8.4 or AV1 10.1/10.4)",
                d.profile, d.compat);
            ensure!(
                source.frames.iter().all(|f| f.dolby.is_some() && f.no_residual),
                "Dolby Vision requires a decoded base-layer RPU on every frame without residual enhancement"
            );
        }
        Ok(Self {
            codec: Some(Codec { aom, dolby }),
            source: Some(source),
        })
    }

    pub(super) fn is_hdr(&self) -> bool {
        self.source.is_some()
    }

    pub(super) fn input_args(&self, args: &mut Vec<String>) {
        if let Some(source) = &self.source {
            args.push("-noautorotate".into());
            if let Some(m) = &source.static_hdr.mastering {
                args.extend(["-mastering_display".into(), m.input_value()]);
            }
            if let Some([cll, fall]) = source.static_hdr.light {
                args.extend(["-content_light".into(), format!("{cll},{fall}")]);
            }
        }
    }

    pub(super) fn verify(
        &self,
        ffprobe: &Path,
        path: &Path,
        first: u64,
        frames: u64,
        rate: Rational,
        cancel: &CancelToken,
    ) -> Result<()> {
        let Some(source) = &self.source else {
            return check_frames(ffprobe, path, frames, rate, cancel);
        };
        let actual = scan(ffprobe, path, "v:0", cancel).context("scan encoded HDR metadata")?;
        Self::compare(source, &actual, path, first, frames, rate)
    }

    fn compare(
        source: &Scan,
        actual: &Scan,
        path: &Path,
        first: u64,
        frames: u64,
        rate: Rational,
    ) -> Result<()> {
        let expected = &source.frames[first as usize..(first + frames) as usize];
        ensure!(
            actual.frames.len() == expected.len(),
            "{} has {} decoded frames, expected {}",
            path.display(),
            actual.frames.len(),
            frames
        );
        ensure!(
            actual.static_hdr.matches(&source.static_hdr),
            "static HDR metadata differs in {}: expected {:?}, found {:?}",
            path.display(),
            source.static_hdr,
            actual.static_hdr
        );
        for (field, value) in &source.color {
            ensure!(
                actual.color.get(field) == Some(value),
                "HDR stream property {field} changed in {}: expected {value}, found {:?}",
                path.display(),
                actual.color.get(field)
            );
        }
        match (&source.dolby, &actual.dolby) {
            (Some(s), Some(a)) if a.profile == 10 && a.compat == s.compat && a.rpu && a.bl && !a.el => {}
            (None, None) => {}
            _ => bail!(
                "Dolby Vision stream configuration was not preserved in {}",
                path.display()
            ),
        }
        let mut timing = FrameTiming::new(path, rate);
        for (i, (e, a)) in expected.iter().zip(&actual.frames).enumerate() {
            timing.check(i, a.key, a.pts)?;
            ensure!(
                a.progressive,
                "interlaced HDR output at source frame {}",
                first + i as u64
            );
            ensure!(
                a.plus == e.plus,
                "HDR10+ metadata differs at source frame {} in {}",
                first + i as u64,
                path.display()
            );
            ensure!(
                a.dolby == e.dolby,
                "Dolby Vision metadata differs at source frame {} in {}",
                first + i as u64,
                path.display()
            );
        }
        Ok(())
    }
}

// Decoded static metadata from either the bitstream or the container. Keep the
// physical values so HEVC integer units and Matroska/AV1 rounding compare fairly.
#[derive(Debug, Clone, PartialEq)]
struct Mastering([f64; 10]);

impl Mastering {
    fn parse(fields: &BTreeMap<String, String>) -> Result<Self> {
        let mut data = [0.0; 10];
        for (i, name) in [
            "green_x",
            "green_y",
            "blue_x",
            "blue_y",
            "red_x",
            "red_y",
            "white_point_x",
            "white_point_y",
            "max_luminance",
            "min_luminance",
        ]
        .into_iter()
        .enumerate()
        {
            let v = fields
                .get(name)
                .and_then(|s| Rational::parse(s.trim_matches('"')))
                .context("incomplete or invalid mastering display metadata")?
                .as_f64();
            let max = if i < 8 {
                1.0
            } else {
                (i32::MAX as f64) / LUMA_SCALE
            };
            ensure!(
                v.is_finite() && (0.0..=max).contains(&v),
                "invalid mastering display {name}"
            );
            data[i] = v;
        }
        ensure!(data[9] <= data[8], "invalid mastering display luminance range");
        Ok(Self(data))
    }

    fn input_value(&self) -> String {
        let [gx, gy, bx, by, rx, ry, wx, wy, max, min] = std::array::from_fn(|i| {
            (self.0[i] * if i < 8 { CHROMA_SCALE } else { LUMA_SCALE }).round() as u32
        });
        format!("G({gx},{gy})B({bx},{by})R({rx},{ry})WP({wx},{wy})L({max},{min})")
    }

    fn matches(&self, other: &Self) -> bool {
        // Matroska demuxing uses 1/100000 rationals. SVT AV1's MDCV fields use
        // their own binary fixed-point units. Allow only conversion rounding.
        self.0.iter().zip(other.0).enumerate().all(|(i, (a, b))| {
            let tolerance = match i {
                8 => 0.004,
                9 => 0.00007,
                _ => 0.00004,
            };
            (*a - b).abs() <= tolerance
        })
    }
}

#[derive(Debug, Default, PartialEq)]
struct Static {
    mastering: Option<Mastering>,
    light: Option<[u16; 2]>,
}

impl Static {
    fn matches(&self, other: &Self) -> bool {
        // CTA-861/AV1 use zero for unknown. Some encoders omit an all-zero
        // record rather than writing a metadata OBU that conveys no values.
        self.light.unwrap_or([0, 0]) == other.light.unwrap_or([0, 0])
            && match (&self.mastering, &other.mastering) {
                (Some(a), Some(b)) => a.matches(b),
                (None, None) => true,
                _ => false,
            }
    }
}

#[derive(Debug)]
struct Dolby {
    profile: u8,
    compat: u8,
    rpu: bool,
    el: bool,
    bl: bool,
}

#[derive(Default)]
struct Frame {
    key: bool,
    pts: Option<f64>,
    progressive: bool,
    plus: Option<u128>,
    dolby: Option<u128>,
    no_residual: bool,
    raw_rpu: bool,
}

#[derive(Default)]
struct Scan {
    frames: Vec<Frame>,
    static_hdr: Static,
    dolby: Option<Dolby>,
    color: BTreeMap<String, String>,
}

#[derive(Default)]
struct Side {
    kind: String,
    fields: BTreeMap<String, String>,
    digest: Xxh3,
}

impl Side {
    fn line(&mut self, field: &str, value: &str) {
        if field == "side_data_type" {
            self.kind = value.trim_matches('"').into();
        } else if matches!(self.kind.as_str(), HDR_PLUS | DOLBY) {
            // Do not collect fields into a map here: ffprobe's HDR10+ writer
            // repeats keys for the individual RGB, percentile and curve values.
            self.digest.update(field.as_bytes());
            self.digest.update(b"=");
            self.digest.update(value.as_bytes());
            self.digest.update(b"\n");
            if matches!(field, "disable_residual_flag" | "num_windows") {
                self.fields.insert(field.into(), value.into());
            }
        } else if matches!(self.kind.as_str(), MASTERING | LIGHT | CONFIG) {
            self.fields.insert(field.into(), value.into());
        }
    }

    fn finish(self, scan: &mut Scan, frame: Option<&mut Frame>) -> Result<()> {
        let number = |key| -> Result<u16> {
            Ok(self
                .fields
                .get(key)
                .context("missing HDR metadata field")?
                .parse()?)
        };
        match self.kind.as_str() {
            MASTERING => {
                let m = Mastering::parse(&self.fields)?;
                ensure!(
                    scan.static_hdr.mastering.as_ref().is_none_or(|s| s.matches(&m)),
                    "mastering display metadata changes within the source or output"
                );
                scan.static_hdr.mastering = Some(m);
            }
            LIGHT => {
                let value = [number("max_content")?, number("max_average")?];
                ensure!(
                    scan.static_hdr.light.is_none_or(|s| s == value),
                    "content light levels change within the source or output"
                );
                scan.static_hdr.light = Some(value);
            }
            CONFIG => {
                scan.dolby = Some(Dolby {
                    profile: number("dv_profile")?.try_into()?,
                    compat: number("dv_bl_signal_compatibility_id")?.try_into()?,
                    rpu: number("rpu_present_flag")? == 1,
                    el: number("el_present_flag")? == 1,
                    bl: number("bl_present_flag")? == 1,
                });
            }
            HDR_PLUS => {
                ensure!(
                    (1..=3).contains(&number("num_windows")?),
                    "ffprobe did not expose the decoded HDR10+ payload"
                );
                let f = frame.context("HDR10+ metadata is not attached to a decoded frame")?;
                ensure!(
                    f.plus.replace(self.digest.digest128()).is_none(),
                    "multiple HDR10+ records on one frame"
                );
            }
            DOLBY => {
                let f = frame.context("Dolby Vision metadata is not attached to a decoded frame")?;
                ensure!(
                    f.dolby.replace(self.digest.digest128()).is_none(),
                    "multiple Dolby Vision records on one frame"
                );
                f.no_residual = self.fields.get("disable_residual_flag").is_some_and(|v| v == "1");
            }
            RPU => {
                if let Some(f) = frame {
                    f.raw_rpu = true;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn finish_frame(result: &mut Scan, frame: Frame) -> Result<()> {
    ensure!(
        !frame.raw_rpu || frame.dolby.is_some(),
        "Dolby Vision RPU could not be decoded"
    );
    result.frames.push(frame);
    Ok(())
}

fn parse(reader: impl BufRead) -> Result<Scan> {
    let mut out = Scan::default();
    let mut frame = None::<(usize, Frame)>;
    let mut side = None::<(usize, Side)>;
    let flush = |out: &mut Scan, frame: &mut Option<(usize, Frame)>, side: &mut Option<(usize, Side)>| {
        if let Some((_, data)) = side.take() {
            data.finish(out, frame.as_mut().map(|f| &mut f.1))?;
        }
        Ok::<_, anyhow::Error>(())
    };
    for line in reader.lines() {
        let line = line?;
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Some((section, rest)) = key
            .strip_prefix("frames.frame.")
            .map(|s| ("frame", s))
            .or_else(|| key.strip_prefix("streams.stream.").map(|s| ("stream", s)))
        else {
            continue;
        };
        let (index, field) = rest.split_once('.').context("invalid ffprobe HDR row")?;
        if section == "frame" {
            let index = index.parse::<usize>()?;
            if frame.as_ref().is_none_or(|f| f.0 != index) {
                flush(&mut out, &mut frame, &mut side)?;
                if let Some((_, prev)) = frame.take() {
                    finish_frame(&mut out, prev)?;
                }
                ensure!(index == out.frames.len(), "unexpected frame order in HDR scan");
                frame = Some((index, Frame::default()));
            }
        } else if frame.is_some() {
            flush(&mut out, &mut frame, &mut side)?;
            finish_frame(&mut out, frame.take().unwrap().1)?;
        }
        if let Some((index, field)) = field
            .strip_prefix("side_data_list.side_data.")
            .and_then(|s| s.split_once('.'))
        {
            let index = index.parse::<usize>()?;
            if side.as_ref().is_none_or(|s| s.0 != index) {
                flush(&mut out, &mut frame, &mut side)?;
                side = Some((index, Side::default()));
            }
            side.as_mut().unwrap().1.line(field, value);
        } else if let Some((_, f)) = frame.as_mut() {
            match field {
                "key_frame" => f.key = value == "1",
                "best_effort_timestamp_time" => f.pts = value.trim_matches('"').parse().ok(),
                "interlaced_frame" => f.progressive = value == "0",
                _ => {}
            }
        } else if matches!(
            field,
            "color_range"
                | "color_space"
                | "color_transfer"
                | "color_primaries"
                | "pix_fmt"
                | "width"
                | "height"
        ) && !matches!(value, "\"unknown\"" | "\"unspecified\"" | "\"N/A\"")
        {
            out.color.insert(field.to_owned(), value.to_owned());
        }
    }
    flush(&mut out, &mut frame, &mut side)?;
    if let Some((_, prev)) = frame {
        finish_frame(&mut out, prev)?;
    }
    Ok(out)
}

fn scan(ffprobe: &Path, path: &Path, stream: &str, cancel: &CancelToken) -> Result<Scan> {
    let (read, write) = std::io::pipe()?;
    std::thread::scope(|scope| {
        let probe = scope.spawn(move || process::run_io(
            Command::new(ffprobe)
                .args(["-v", "error", "-select_streams", stream, "-show_frames",
                    "-show_entries", "frame=key_frame,best_effort_timestamp_time,interlaced_frame:frame_side_data:stream=width,height,pix_fmt,color_range,color_space,color_transfer,color_primaries:stream_side_data",
                    "-of", "flat", "--"])
                .arg(path),
            cancel, Stdio::null(), write.into(),
        ));
        let parsed = parse(BufReader::new(read));
        let status = probe
            .join()
            .map_err(|_| anyhow::anyhow!("HDR scan process panicked"))?;
        if let Ok(output) = &status {
            ensure!(
                output.stderr.is_empty(),
                "decode errors in {}: {}",
                path.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        // A parse error can close the pipe early, so retain that more useful diagnostic.
        let result = parsed?;
        status?;
        Ok(result)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(a: u8, b: u8) -> Scan {
        let sample = format!(
            r#"frames.frame.0.key_frame=1
frames.frame.0.best_effort_timestamp_time="0.000000"
frames.frame.0.interlaced_frame=0
frames.frame.0.side_data_list.side_data.9.side_data_type="{HDR_PLUS}"
frames.frame.0.side_data_list.side_data.9.num_windows=1
frames.frame.0.side_data_list.side_data.9.maxscl="{a}/100000"
frames.frame.0.side_data_list.side_data.9.maxscl="60/100000"
frames.frame.1.key_frame=0
frames.frame.1.best_effort_timestamp_time="0.040000"
frames.frame.1.interlaced_frame=0
frames.frame.1.side_data_list.side_data.0.side_data_type="{HDR_PLUS}"
frames.frame.1.side_data_list.side_data.0.num_windows=1
frames.frame.1.side_data_list.side_data.0.maxscl="{b}/100000"
frames.frame.1.side_data_list.side_data.0.maxscl="60/100000"
"#,
        );
        parse(sample.as_bytes()).unwrap()
    }

    #[test]
    fn comparison_keeps_duplicate_fields_and_frame_order() {
        let source = frames(16, 17);
        let unmatched = frames(17, 16);
        let rate = Rational { num: 25, den: 1 };
        let path = Path::new("chunk.mkv");
        Hdr::compare(&source, &frames(16, 17), path, 0, 2, rate).unwrap();
        assert!(Hdr::compare(&source, &unmatched, path, 0, 2, rate)
            .unwrap_err()
            .to_string()
            .contains("HDR10+ metadata differs at source frame 0"));
    }

    #[test]
    fn dolby_profile_changes_but_compatibility_is_preserved() {
        let conf = |profile, compat| Dolby {
            profile,
            compat,
            rpu: true,
            bl: true,
            el: false,
        };
        let mut source = frames(16, 17);
        source.dolby = Some(conf(8, 1));
        let mut actual = frames(16, 17);
        for (f, a) in source.frames.iter_mut().zip(&mut actual.frames) {
            f.dolby = Some(7);
            a.dolby = Some(7);
        }
        let check = |s: &Scan, a: &Scan| {
            Hdr::compare(s, a, Path::new("video.mkv"), 0, 2, Rational { num: 25, den: 1 })
        };
        assert!(check(&source, &actual).is_err());
        actual.dolby = Some(conf(10, 4));
        assert!(check(&source, &actual).is_err());
        actual.dolby = Some(conf(10, 1));
        check(&source, &actual).unwrap();
        actual.frames[1].dolby = None;
        assert!(check(&source, &actual)
            .unwrap_err()
            .to_string()
            .contains("Dolby Vision metadata differs at source frame 1"));
    }
}
