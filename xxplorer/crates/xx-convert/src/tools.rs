use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use xx_ops::JobControl;

use crate::command::{DEMUXERS, PROTOCOLS, file_url};
use crate::platform::is_program;
use crate::process::{Deadline, supervise};
use crate::{
    AudioCodec, Chapter, Codec, Container, Format, Profile, SubtitleStream, VideoColor, VideoFacts,
};

const PROBE: Duration = Duration::from_secs(5);

/// The `device` of VideoToolbox encoders that run through FFmpeg.
pub const VIDEOTOOLBOX: &str = "videotoolbox";
/// The `device` of the same encoders run through `avconvert`, on a Mac without FFmpeg.
pub const AVCONVERT: &str = "avconvert";

/// The Mac's chip, such as "Apple M2 Pro".
fn apple_chip() -> String {
    #[cfg(target_os = "macos")]
    {
        let mut buf = [0u8; 128];
        let mut len = buf.len();
        // SAFETY: the name is a C string; buf and len describe a writable buffer.
        let ok = unsafe {
            libc::sysctlbyname(
                c"machdep.cpu.brand_string".as_ptr(),
                buf.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        } == 0;
        if ok {
            let name = String::from_utf8_lossy(&buf[..len.min(buf.len())]);
            let name = name.trim_end_matches('\0').trim();
            if !name.is_empty() {
                return name.to_owned();
            }
        }
    }
    "Apple".into()
}

#[derive(Clone, Debug)]
pub struct Hardware {
    pub codec: Codec,
    pub device: String,
    pub label: String,
    profiles: Vec<Profile>,
}

#[derive(Default)]
pub struct Tools {
    pub(crate) ffmpeg: Option<PathBuf>,
    pub(crate) ffprobe: Option<PathBuf>,
    pub(crate) vips: Option<PathBuf>,
    pub(crate) vipsheader: Option<PathBuf>,
    pub(crate) vipsedit: Option<PathBuf>,
    pub(crate) exiv2: Option<PathBuf>,
    pub(crate) heif_info: Option<PathBuf>,
    pub(crate) avif_gain: Option<PathBuf>,
    pub(crate) magick: Option<PathBuf>,
    pub(crate) cjxl: Option<PathBuf>,
    pub(crate) djxl: Option<PathBuf>,
    /// macOS: AVFoundation's converter, which converts video when FFmpeg is missing.
    pub(crate) avconvert: Option<PathBuf>,
    /// macOS: xxplorer's ImageIO helper, which converts images when libvips is missing.
    pub(crate) imageio: Option<PathBuf>,
    /// The formats the ImageIO helper says it can write on this Mac.
    imageio_formats: Vec<Format>,
    encoders: HashSet<String>,
    filters: HashSet<String>,
    savers: HashSet<String>,
    heif_av1: bool,
    heif_hevc: bool,
    pub hardware: Vec<Hardware>,
}

impl Tools {
    #[cfg(test)]
    pub(crate) fn test_imageio(formats: &[Format]) -> Self {
        Self {
            imageio: Some("/Applications/XXplorer.app/Contents/MacOS/xx-imageio".into()),
            imageio_formats: formats.to_vec(),
            ..Self::default()
        }
    }

    /// Writes a script that stands in for a tool. `cp` writes the file that runs: a file this
    /// process had open could still be open in a program another test starts just then, and Linux
    /// refuses to run a file that is open for writing.
    #[cfg(all(test, unix))]
    pub(crate) fn test_program(path: &Path, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let text = path.with_extension("text");
        fs::write(&text, script).unwrap();
        fs::set_permissions(&text, fs::Permissions::from_mode(0o755)).unwrap();
        let copied = std::process::Command::new("cp")
            .arg("-p")
            .args([&text, path])
            .status()
            .unwrap();
        assert!(copied.success());
        fs::remove_file(text).unwrap();
    }

    #[cfg(test)]
    pub(crate) fn test_vips(vips: PathBuf) -> Self {
        Self {
            vips: Some(vips),
            savers: HashSet::from(["webpsave".into()]),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn test_video(ffmpeg: PathBuf, ffprobe: PathBuf) -> Self {
        Self {
            ffmpeg: Some(ffmpeg),
            ffprobe: Some(ffprobe),
            encoders: HashSet::from(["libx264".into()]),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn test_audio<const N: usize>(encoders: [&str; N]) -> Self {
        Self {
            encoders: encoders.into_iter().map(str::to_owned).collect(),
            ..Self::default()
        }
    }

    /// Probe once in a worker. Do not call on the UI thread.
    pub fn cached() -> &'static Self {
        static TOOLS: OnceLock<Tools> = OnceLock::new();
        TOOLS.get_or_init(Self::detect)
    }

    pub fn detect() -> Self {
        Self::detect_in(&env::var_os("PATH").unwrap_or_default())
    }

    /// The tools on `path` alone. `/usr/bin:/bin` is what a Mac without Homebrew has.
    pub fn detect_in(path: &std::ffi::OsStr) -> Self {
        let find = |tool| executable(path, tool);
        let mut tools = Self {
            ffmpeg: find("ffmpeg"),
            ffprobe: find("ffprobe"),
            vips: find("vips"),
            vipsheader: find("vipsheader"),
            vipsedit: find("vipsedit"),
            exiv2: find("exiv2"),
            heif_info: find("heif-info"),
            avif_gain: find("avifgainmaputil"),
            magick: find("magick"),
            cjxl: find("cjxl"),
            djxl: find("djxl"),
            ..Self::default()
        };
        if let Some(bin) = &tools.ffmpeg {
            let _ = supervise(
                Command::new(bin).args(["-hide_banner", "-encoders"]),
                &JobControl::default(),
                Deadline::Wall(PROBE),
                false,
                |line| {
                    let mut words = line.split_whitespace();
                    if words
                        .next()
                        .is_some_and(|flags| flags.starts_with(['V', 'A', 'S']) && flags.len() == 6)
                        && let Some(name) = words.next()
                    {
                        tools.encoders.insert(name.to_owned());
                    }
                    false
                },
            );
            let _ = supervise(
                Command::new(bin).args(["-hide_banner", "-filters"]),
                &JobControl::default(),
                Deadline::Wall(PROBE),
                false,
                |line| {
                    let mut words = line.split_whitespace();
                    if let (Some(flags), Some(name), Some(signature)) =
                        (words.next(), words.next(), words.next())
                        && (2..=3).contains(&flags.len())
                        && flags
                            .bytes()
                            .all(|b| matches!(b, b'.' | b'T' | b'S' | b'C'))
                        && signature.contains("->")
                    {
                        tools.filters.insert(name.to_owned());
                    }
                    false
                },
            );
        }
        if let Some(bin) = &tools.vips {
            let _ = supervise(
                Command::new(bin).args(["-l", "foreign"]),
                &JobControl::default(),
                Deadline::Wall(PROBE),
                false,
                |line| {
                    for format in Format::ALL {
                        let name = format!("({})", format.saver());
                        if line.contains(&name) {
                            tools.savers.insert(format.saver().into());
                        }
                    }
                    false
                },
            );
            if tools.savers.contains("heifsave") {
                // heifsave can be listed even if an optional compression
                // plugin is not installed. Exercise each backend once.
                if let Ok(stage) = tempfile::tempdir() {
                    let probe = |name: &str, opts: &str| {
                        let target = format!("./{name}[{opts}]");
                        supervise(
                            Command::new(bin).current_dir(stage.path()).args([
                                "black",
                                &target,
                                "64",
                                "64",
                                "--bands=3",
                            ]),
                            &JobControl::default(),
                            Deadline::Wall(PROBE),
                            true,
                            |_| false,
                        )
                        .is_ok_and(|capture| {
                            capture.status.success()
                                && fs::metadata(stage.path().join(name)).is_ok_and(|m| m.len() > 0)
                        })
                    };
                    tools.heif_av1 = probe(
                        "probe.avif",
                        r#"compression=av1,bitdepth=8,options="speed=9""#,
                    );
                    tools.heif_hevc = probe(
                        "probe.heic",
                        r#"compression=hevc,bitdepth=8,options="preset=ultrafast""#,
                    );
                } else {
                    // No private work directory is available for a trial.
                    // A real job can still stage next to its destination.
                    tools.heif_av1 = true;
                    tools.heif_hevc = true;
                }
            }
        }
        tools.hardware = tools.probe_hardware();
        if cfg!(target_os = "macos") {
            tools.detect_apple(path);
        }
        tools
    }

    /// What a Mac converts with when FFmpeg or libvips is missing (MAC-Z5): `avconvert` for
    /// video and the ImageIO helper, from beside this program or on `path`, for images.
    fn detect_apple(&mut self, path: &std::ffi::OsStr) {
        self.avconvert = executable(path, "avconvert");
        if self.ffmpeg.is_none() && self.avconvert.is_some() {
            let label = format!("{} · AVFoundation", apple_chip());
            for codec in [Codec::VtH264, Codec::VtHevc, Codec::VtProRes] {
                self.hardware.push(Hardware {
                    codec,
                    device: AVCONVERT.into(),
                    label: label.clone(),
                    profiles: Vec::new(),
                });
            }
        }
        self.imageio = env::current_exe()
            .ok()
            .map(|exe| exe.with_file_name(crate::apple::IMAGEIO))
            .filter(|helper| fs::metadata(helper).is_ok_and(|metadata| is_program(&metadata)))
            .or_else(|| executable(path, crate::apple::IMAGEIO));
        if let Some(helper) = &self.imageio {
            self.imageio_formats = crate::apple::writable_formats(helper);
        }
    }

    /// Images go to the ImageIO helper only when libvips is missing.
    pub(crate) fn native_images(&self) -> bool {
        self.vips.is_none() && self.imageio.is_some()
    }

    fn vips_available(&self, format: Format) -> bool {
        match format {
            Format::Jxl => self.vips.is_some() && self.cjxl.is_some(),
            Format::Heic => self.heif_hevc,
            Format::Avif => self.heif_av1,
            _ => self.savers.contains(format.saver()),
        }
    }

    pub fn image_available(&self, format: Format) -> bool {
        self.vips_available(format)
            || (self.native_images() && self.imageio_formats.contains(&format))
    }

    pub fn image_metadata_available(&self) -> bool {
        (self.vipsheader.is_some() && self.vipsedit.is_some()) || self.native_images()
    }

    pub fn tiff_exif_available(&self) -> bool {
        self.exiv2.is_some()
    }

    pub fn gain_map_available(&self) -> bool {
        self.avif_gain.is_some()
    }

    pub fn jpeg_422_available(&self) -> bool {
        self.magick.is_some()
    }

    pub fn video_available(&self, codec: Codec) -> bool {
        match codec {
            Codec::Copy => self.ffmpeg.is_some(),
            c if Codec::SOFTWARE.contains(&c) => self.encoders.contains(c.encoder()),
            _ => self.hardware.iter().any(|h| h.codec == codec),
        }
    }

    pub fn profile_available(&self, codec: Codec, device: Option<&str>, profile: Profile) -> bool {
        if profile == Profile::Auto || codec.fixed_profile() == Some(profile) {
            return true;
        }
        if Codec::SOFTWARE.contains(&codec) {
            return codec.adjustable_profiles().contains(&profile);
        }
        self.hardware.iter().any(|hardware| {
            hardware.codec == codec
                && Some(hardware.device.as_str()) == device
                && hardware.profiles.contains(&profile)
        })
    }

    pub fn audio_available(&self, codec: AudioCodec, container: Container) -> bool {
        codec.accepts(container)
            && codec
                .encoder(container)
                .is_some_and(|name| self.encoders.contains(name))
    }

    pub fn filter_available(&self, name: &str) -> bool {
        self.filters.contains(name)
    }

    pub fn subtitle_encoder_available(&self, name: &str) -> bool {
        self.encoders.contains(name)
    }

    fn probe_hardware(&self) -> Vec<Hardware> {
        let Some(ffmpeg) = &self.ffmpeg else {
            return vec![];
        };
        let mut found = Vec::new();
        let mut nodes: Vec<_> = fs::read_dir("/dev/dri")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().as_encoded_bytes().starts_with(b"renderD"))
            .collect();
        nodes.sort_by_key(|n| n.file_name());
        let mut test = |codec: Codec, device: String, label: String| {
            if !self.encoders.contains(codec.encoder()) {
                return;
            }
            let vaapi = Codec::VAAPI.contains(&codec);
            let encode = |profile: Profile| {
                let mut command = Command::new(ffmpeg);
                command.args(["-hide_banner", "-v", "error", "-nostdin"]);
                if vaapi {
                    command.args(["-vaapi_device", &device]);
                }
                command.args(["-f", "lavfi", "-i", "color=s=640x360"]);
                if vaapi {
                    command.args([
                        "-vf",
                        if codec.ten_bit() {
                            "format=p010le,hwupload"
                        } else {
                            "format=nv12,hwupload"
                        },
                    ]);
                }
                command.args(["-frames:v", "1", "-c:v", codec.encoder()]);
                match codec {
                    c if Codec::NVENC.contains(&c) => {
                        command.args(["-gpu", &device]);
                    }
                    Codec::VtHevc10 => {
                        command.args(["-pix_fmt", "p010le"]);
                    }
                    Codec::VtProRes => {
                        command.args(["-pix_fmt", "p210le"]);
                    }
                    _ => {}
                }
                if let Some(profile_name) =
                    profile.ffmpeg(codec).filter(|_| codec != Codec::NvencAv1)
                {
                    command.args(["-profile:v", profile_name]);
                    if profile == Profile::Baseline {
                        command.args(["-bf", "0"]);
                    }
                }
                command.args(["-f", "null", "-"]);
                supervise(
                    &mut command,
                    &JobControl::default(),
                    Deadline::Wall(PROBE),
                    false,
                    |_| false,
                )
                .is_ok_and(|exit| exit.status.success() && exit.stderr.is_empty())
            };
            if encode(codec.fixed_profile().unwrap_or(Profile::Auto)) {
                found.push(Hardware {
                    codec,
                    profiles: codec
                        .adjustable_profiles()
                        .iter()
                        .copied()
                        .filter(|&p| encode(p))
                        .collect(),
                    device,
                    label,
                });
            }
        };
        for node in nodes {
            let Some(device) = node.path().to_str().map(str::to_owned) else {
                continue;
            };
            let sysfs = Path::new("/sys/class/drm")
                .join(node.file_name())
                .join("device");
            let label = format!(
                "{} · VAAPI",
                gpu_name(&sysfs).unwrap_or_else(|| node.file_name().to_string_lossy().into_owned())
            );
            for codec in Codec::VAAPI {
                test(codec, device.clone(), label.clone());
            }
        }
        if let Some(sysfs) = nvidia_device() {
            let label = format!(
                "{} · NVENC",
                gpu_name(&sysfs).unwrap_or_else(|| "NVIDIA GPU".into())
            );
            for codec in Codec::NVENC {
                test(codec, "0".into(), label.clone());
            }
        }
        // Only NVIDIA's driver has this library, which FFmpeg needs for its encoders.
        #[cfg(windows)]
        if env::var_os("SystemRoot")
            .is_some_and(|root| Path::new(&root).join("System32/nvEncodeAPI64.dll").exists())
        {
            for codec in Codec::NVENC {
                test(codec, "0".into(), "NVIDIA GPU · NVENC".into());
            }
        }
        if cfg!(target_os = "macos") {
            let label = format!("{} · VideoToolbox", apple_chip());
            for codec in Codec::VIDEOTOOLBOX {
                test(codec, VIDEOTOOLBOX.into(), label.clone());
            }
        }
        found
    }
}

fn executable(path: &std::ffi::OsStr, name: &str) -> Option<PathBuf> {
    env::split_paths(path).find_map(|dir| {
        // Windows' search path may hold a folder that depends on where we are.
        if cfg!(windows) && !dir.is_absolute() {
            return None;
        }
        let path = dir.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        let metadata = fs::metadata(&path).ok()?;
        is_program(&metadata)
            .then(|| std::path::absolute(path).ok())
            .flatten()
    })
}

fn nvidia_device() -> Option<PathBuf> {
    fs::read_dir("/sys/class/drm")
        .ok()?
        .flatten()
        .find_map(|entry| {
            let device = entry.path().join("device");
            (entry.file_name().as_encoded_bytes().starts_with(b"renderD")
                && fs::read_to_string(device.join("vendor")).ok()?.trim() == "0x10de")
                .then_some(device)
        })
}

fn gpu_name(sysfs: &Path) -> Option<String> {
    let vendor = fs::read_to_string(sysfs.join("vendor")).ok()?;
    let device = fs::read_to_string(sysfs.join("device")).ok()?;
    let vendor = vendor.trim().strip_prefix("0x")?;
    let device = device.trim().strip_prefix("0x")?;
    for path in [
        "/usr/share/hwdata/pci.ids",
        "/usr/share/misc/pci.ids",
        "/usr/share/pci.ids",
    ] {
        let Ok(database) = fs::read_to_string(path) else {
            continue;
        };
        let mut matching_vendor = false;
        for line in database.lines() {
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            if !line.starts_with('\t') {
                matching_vendor = line.split_whitespace().next() == Some(vendor);
            } else if matching_vendor
                && let Some((id, name)) = line
                    .strip_prefix('\t')
                    .and_then(|line| line.split_once(' '))
                && id == device
            {
                let name = name.trim();
                return Some(
                    name.split_once('[')
                        .and_then(|(_, rest)| rest.strip_suffix(']'))
                        .unwrap_or(name)
                        .to_owned(),
                );
            }
        }
    }
    None
}

#[derive(Clone, Debug, Default)]
pub struct Media {
    pub duration_ms: Option<u64>,
    /// Format start timestamp, which FFmpeg adds to input-side seeks.
    pub start_time_us: i64,
    /// Storage after applying the source's display matrix.
    pub dimensions: Option<(u32, u32)>,
    pub pixel_aspect: Option<crate::PixelAspect>,
    pub codec: Option<String>,
    pub profile: Option<String>,
    pub bitrate_kbps: Option<u32>,
    pub ten_bit: bool,
    pub frame_rate: Option<f64>,
    pub hdr: Option<&'static str>,
    pub color: VideoColor,
    pub audio: Vec<AudioStream>,
    pub subtitles: Vec<SubtitleStream>,
    pub facts: VideoFacts,
    pub chapters: Vec<Chapter>,
}

#[derive(Clone, Debug, Default)]
pub struct AudioStream {
    pub codec: Option<String>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    pub language: Option<String>,
}

#[derive(Deserialize)]
struct Probe {
    #[serde(default)]
    streams: Vec<Stream>,
    format: Option<ProbeFormat>,
    #[serde(default)]
    chapters: Vec<ProbeChapter>,
}

#[derive(Deserialize)]
struct Stream {
    width: Option<u32>,
    height: Option<u32>,
    sample_aspect_ratio: Option<String>,
    codec_name: Option<String>,
    profile: Option<String>,
    codec_type: Option<String>,
    pix_fmt: Option<String>,
    avg_frame_rate: Option<String>,
    color_transfer: Option<String>,
    color_primaries: Option<String>,
    color_space: Option<String>,
    color_range: Option<String>,
    sample_rate: Option<String>,
    channels: Option<u32>,
    bit_rate: Option<String>,
    #[serde(default)]
    tags: Tags,
    #[serde(default)]
    side_data_list: Vec<SideData>,
    disposition: Option<Disposition>,
}

type Tags = BTreeMap<String, String>;

#[derive(Deserialize)]
struct SideData {
    rotation: Option<i32>,
}

#[derive(Deserialize)]
struct Disposition {
    attached_pic: Option<u8>,
    default: Option<u8>,
    forced: Option<u8>,
}

#[derive(Deserialize)]
struct ProbeFormat {
    duration: Option<String>,
    bit_rate: Option<String>,
    start_time: Option<String>,
    #[serde(default)]
    tags: Tags,
}

#[derive(Deserialize)]
struct ProbeChapter {
    start_time: Option<String>,
    end_time: Option<String>,
    #[serde(default)]
    tags: Tags,
}

fn clean_tag(value: &str) -> Option<String> {
    let text = value.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty() && text.len() <= 512 && !text.chars().any(char::is_control)).then_some(text)
}

fn tag(tags: &Tags, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        tags.iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .and_then(|(_, text)| clean_tag(text))
    })
}

fn milliseconds(value: &str) -> Option<u64> {
    let seconds = value.parse::<f64>().ok()?;
    (seconds.is_finite() && (0.0..=u64::MAX as f64 / 1000.).contains(&seconds))
        .then(|| (seconds * 1000.).round() as u64)
}

fn kilobits(value: &str) -> Option<u32> {
    let bits = value.parse::<u64>().ok()?;
    u32::try_from(bits / 1000).ok().filter(|&n| n > 0)
}

const VIDEO_PROBE: &str = concat!(
    "stream=width,height,sample_aspect_ratio,codec_name,codec_type,profile,pix_fmt,avg_frame_rate,color_transfer,color_primaries,color_space,color_range,sample_rate,channels,bit_rate",
    ":stream_disposition=attached_pic,default,forced:stream_side_data=rotation",
    ":stream_tags=language,LANGUAGE,title,TITLE,handler_name,creation_time,CREATION_TIME,date,DATE,make,MAKE,model,MODEL,location,LOCATION,location-eng,LOCATION-ENG,",
    "com.apple.quicktime.creationdate,COM.APPLE.QUICKTIME.CREATIONDATE,com.apple.quicktime.make,COM.APPLE.QUICKTIME.MAKE,",
    "com.apple.quicktime.model,COM.APPLE.QUICKTIME.MODEL,com.apple.quicktime.location.ISO6709,COM.APPLE.QUICKTIME.LOCATION.ISO6709",
    ":format=duration,bit_rate,start_time",
    ":format_tags=creation_time,CREATION_TIME,date,DATE,make,MAKE,model,MODEL,location,LOCATION,location-eng,LOCATION-ENG,",
    "com.apple.quicktime.creationdate,COM.APPLE.QUICKTIME.CREATIONDATE,com.apple.quicktime.make,COM.APPLE.QUICKTIME.MAKE,",
    "com.apple.quicktime.model,COM.APPLE.QUICKTIME.MODEL,com.apple.quicktime.location.ISO6709,COM.APPLE.QUICKTIME.LOCATION.ISO6709",
    ":chapter=start_time,end_time:chapter_tags=title,TITLE",
);

fn fps(rate: &str) -> Option<f64> {
    let (numerator, denominator) = rate.split_once('/')?;
    let rate = numerator.parse::<f64>().ok()? / denominator.parse::<f64>().ok()?;
    (rate.is_finite() && rate > 0.0).then_some(rate)
}

pub fn probe_video(tools: &Tools, source: &Path, control: &JobControl) -> Result<Media> {
    if tools.ffprobe.is_none() && tools.avconvert.is_some() {
        return crate::apple::probe(source);
    }
    let ffprobe = tools
        .ffprobe
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("Install ffmpeg to probe video"))?;
    let mut output = String::new();
    let mut oversized = false;
    let capture = supervise(
        Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                PROTOCOLS,
                "-format_whitelist",
                DEMUXERS,
                "-show_entries",
                VIDEO_PROBE,
                "-of",
                "json",
            ])
            .arg(file_url(source)),
        control,
        Deadline::Wall(PROBE),
        true,
        |line| {
            if !oversized && output.len() + line.len() <= 512 * 1024 {
                output.push_str(line);
            } else {
                oversized = true;
            }
            false
        },
    )?;
    ensure!(
        capture.status.success(),
        "Could not read video. {}",
        capture.stderr
    );
    ensure!(!oversized, "Video probe metadata is too large");
    let probe: Probe =
        serde_json::from_str(&output).context("Invalid video information from FFprobe")?;
    let mut media = read_probe(probe)?;
    fill_colour(&mut media, crate::mp4_colour::read(source));
    Ok(media)
}

/// What FFprobe left out of the video's colour, from the container's own `colr` box (MAC-Z6):
/// FFmpeg 9.0.2 drops HEVC's HLG and PQ transfer that iPhone clips declare there. FFprobe's
/// values win where it has them.
pub(crate) fn fill_colour(media: &mut Media, container: Option<crate::mp4_colour::Colour>) {
    let Some(container) = container else {
        return;
    };
    let color = &mut media.color;
    for (ours, theirs) in [
        (&mut color.primaries, container.primaries),
        (&mut color.transfer, container.transfer),
        (&mut color.matrix, container.matrix),
        (&mut color.range, container.range),
    ] {
        // FFprobe says "unknown" where the stream has no value, as 9.0.2 does for these.
        if ours
            .as_deref()
            .is_none_or(|v| matches!(v, "unknown" | "unspecified" | "reserved"))
            && let Some(theirs) = theirs
        {
            *ours = Some(theirs.to_owned());
        }
    }
    if media.hdr.is_none() {
        media.hdr = match color.transfer.as_deref() {
            Some("arib-std-b67") => Some("HLG"),
            Some("smpte2084") => Some("PQ"),
            _ => None,
        };
    }
}

fn read_probe(probe: Probe) -> Result<Media> {
    let stream = probe
        .streams
        .iter()
        .find(|stream| {
            stream.codec_type.as_deref() == Some("video")
                && stream.disposition.as_ref().and_then(|d| d.attached_pic) != Some(1)
        })
        .ok_or_else(|| anyhow::anyhow!("No video stream found"))?;
    let rotation = stream
        .side_data_list
        .iter()
        .find_map(|side| side.rotation)
        .unwrap_or(0);
    let rotated = rotation.rem_euclid(180) == 90;
    let dimensions = stream
        .width
        .zip(stream.height)
        .map(|(w, h)| if rotated { (h, w) } else { (w, h) });
    let pixel_aspect = stream.sample_aspect_ratio.as_deref().and_then(|ratio| {
        let (a, b) = ratio.split_once(':')?;
        let sar = crate::PixelAspect::new(a.parse().ok()?, b.parse().ok()?)?;
        Some(if rotated { sar.swapped() } else { sar })
    });
    let facts = VideoFacts::from_tags(|keys| {
        probe
            .format
            .as_ref()
            .and_then(|f| tag(&f.tags, keys))
            .or_else(|| tag(&stream.tags, keys))
    });
    let mut chapters: Vec<_> = probe
        .chapters
        .iter()
        .filter_map(|chapter| {
            let start = milliseconds(chapter.start_time.as_deref()?)?;
            let end = milliseconds(chapter.end_time.as_deref()?)?;
            (start < end).then(|| Chapter {
                start_ms: start,
                end_ms: end,
                title: tag(&chapter.tags, &["title"]),
            })
        })
        .collect();
    chapters.sort_by_key(|chapter| chapter.start_ms);
    Ok(Media {
        start_time_us: probe
            .format
            .as_ref()
            .and_then(|f| f.start_time.as_deref())
            .and_then(crate::range::signed_micros)
            .unwrap_or_default(),
        duration_ms: probe
            .format
            .as_ref()
            .and_then(|f| f.duration.as_deref())
            .and_then(milliseconds)
            .filter(|&ms| ms > 0),
        bitrate_kbps: probe
            .format
            .as_ref()
            .and_then(|f| f.bit_rate.as_deref())
            .and_then(kilobits),
        dimensions,
        pixel_aspect,
        codec: stream.codec_name.clone(),
        profile: stream.profile.as_deref().and_then(clean_tag),
        facts,
        chapters,
        ten_bit: stream
            .pix_fmt
            .as_deref()
            .is_some_and(|fmt| fmt.contains("10")),
        frame_rate: stream.avg_frame_rate.as_deref().and_then(fps),
        hdr: match stream.color_transfer.as_deref() {
            Some("arib-std-b67") => Some("HLG"),
            Some("smpte2084") => Some("PQ"),
            _ => None,
        },
        color: VideoColor {
            primaries: stream.color_primaries.clone(),
            transfer: stream.color_transfer.clone(),
            matrix: stream.color_space.clone(),
            range: stream.color_range.clone(),
        },
        subtitles: probe
            .streams
            .iter()
            .filter(|stream| stream.codec_type.as_deref() == Some("subtitle"))
            .map(|stream| SubtitleStream {
                codec: stream
                    .codec_name
                    .as_deref()
                    .and_then(clean_tag)
                    .unwrap_or_default(),
                language: language(&stream.tags),
                title: tag(&stream.tags, &["title"]).or_else(|| {
                    tag(&stream.tags, &["handler_name"]).filter(|s| s != "SubtitleHandler")
                }),
                default: stream.disposition.as_ref().and_then(|d| d.default) == Some(1),
                forced: stream.disposition.as_ref().and_then(|d| d.forced) == Some(1),
            })
            .collect(),
        audio: probe
            .streams
            .iter()
            .filter(|stream| stream.codec_type.as_deref() == Some("audio"))
            .map(|stream| AudioStream {
                codec: stream.codec_name.clone(),
                sample_rate: stream.sample_rate.as_deref().and_then(|s| s.parse().ok()),
                channels: stream.channels,
                bitrate_kbps: stream.bit_rate.as_deref().and_then(kilobits),
                language: language(&stream.tags),
            })
            .collect(),
    })
}

fn language(tags: &Tags) -> Option<String> {
    tag(tags, &["language"]).filter(|language| {
        (2..=3).contains(&language.len()) && language.bytes().all(|b| b.is_ascii_alphabetic())
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// MAC-Z6: a clip FFprobe reports without a transfer is HDR when its `colr` box says so;
    /// what FFprobe did report stays.
    #[test]
    fn the_containers_colour_fills_what_ffprobe_left_out() {
        let container = crate::mp4_colour::Colour {
            primaries: Some("bt2020"),
            transfer: Some("arib-std-b67"),
            matrix: Some("bt2020nc"),
            range: Some("tv"),
        };
        let mut media = Media {
            color: VideoColor {
                matrix: Some("bt709".into()),
                transfer: Some("unknown".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        fill_colour(&mut media, Some(container.clone()));
        assert_eq!(media.hdr, Some("HLG"));
        assert_eq!(media.color.transfer.as_deref(), Some("arib-std-b67"));
        assert_eq!(media.color.matrix.as_deref(), Some("bt709"));
        let mut sdr = Media {
            color: VideoColor {
                transfer: Some("bt709".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        fill_colour(&mut sdr, Some(container));
        assert_eq!(sdr.hdr, None, "FFprobe's transfer wins");
        let mut none = Media::default();
        fill_colour(&mut none, None);
        assert_eq!(none.hdr, None);
    }

    #[test]
    fn path_lookup_skips_non_executable_and_missing_tools() {
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("ffmpeg");
        assert!(executable(dir.path().as_os_str(), "ffmpeg").is_none());
        fs::write(&tool, b"test").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(executable(dir.path().as_os_str(), "ffmpeg").is_none());
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(executable(dir.path().as_os_str(), "ffmpeg"), Some(tool));
    }
}
