use std::collections::VecDeque;
use std::ffi::CStr;
use std::ptr;
use std::slice;
use std::str::FromStr;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use ffmpeg_sys_next as ff;
use streetlight_host_core::desktop::StreamFormat;
use streetlight_proto::{
    control::{Codec, ColorSpace},
    media::FrameOrigin,
    video_caps::VideoProfile,
};

use super::capture::{Desktop, PixelFormat};
use super::hdr;

// FFmpeg 9.1 moved this flag from a macro to an enum.
const SWS_BILINEAR: i32 = 2;
const FIRST_KEYFRAME_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EncoderChoice {
    #[default]
    Auto,
    Nvenc,
    Amf,
    Qsv,
    Mf,
    MfSoftware,
    X264,
}

impl FromStr for EncoderChoice {
    type Err = &'static str;

    fn from_str(name: &str) -> std::result::Result<Self, Self::Err> {
        match name {
            "auto" => Ok(Self::Auto),
            "nvenc" => Ok(Self::Nvenc),
            "amf" => Ok(Self::Amf),
            "qsv" => Ok(Self::Qsv),
            "mf" => Ok(Self::Mf),
            "mf-software" => Ok(Self::MfSoftware),
            "x264" => Ok(Self::X264),
            _ => Err("choose auto, nvenc, amf, qsv, mf, mf-software, or x264"),
        }
    }
}

impl EncoderChoice {
    fn codec(self, codec: Codec) -> Option<&'static CStr> {
        Some(match (self, codec) {
            (Self::Nvenc, Codec::H264) => c"h264_nvenc",
            (Self::Nvenc, Codec::Hevc) => c"hevc_nvenc",
            (Self::Nvenc, Codec::Av1) => c"av1_nvenc",
            (Self::Amf, Codec::H264) => c"h264_amf",
            (Self::Amf, Codec::Hevc) => c"hevc_amf",
            (Self::Amf, Codec::Av1) => c"av1_amf",
            (Self::Qsv, Codec::H264) => c"h264_qsv",
            (Self::Qsv, Codec::Hevc) => c"hevc_qsv",
            (Self::Qsv, Codec::Av1) => c"av1_qsv",
            (Self::Mf | Self::MfSoftware, Codec::H264) => c"h264_mf",
            (Self::Mf, Codec::Hevc) => c"hevc_mf",
            (Self::X264, Codec::H264) => c"libx264",
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Auto => "automatic",
            Self::Nvenc => "NVIDIA NVENC",
            Self::Amf => "AMD AMF",
            Self::Qsv => "Intel Quick Sync",
            Self::Mf => "Media Foundation (hardware)",
            Self::MfSoftware => "Media Foundation (software)",
            Self::X264 => "libx264",
        }
    }

    pub(super) fn hardware(self) -> bool {
        matches!(self, Self::Nvenc | Self::Amf | Self::Qsv | Self::Mf)
    }

    fn options(self) -> &'static [(&'static CStr, &'static CStr)] {
        match self {
            Self::Nvenc => &[
                (c"preset", c"p3"),
                (c"tune", c"ull"),
                (c"rc", c"cbr"),
                (c"rc-lookahead", c"0"),
                (c"delay", c"0"),
                (c"zerolatency", c"1"),
                (c"forced-idr", c"1"),
            ],
            Self::Amf => &[
                (c"usage", c"ultralowlatency"),
                (c"rc", c"cbr"),
                (c"quality", c"speed"),
                (c"async_depth", c"1"),
                (c"preanalysis", c"0"),
                (c"forced_idr", c"1"),
            ],
            Self::Qsv => &[
                (c"preset", c"veryfast"),
                (c"async_depth", c"1"),
                (c"low_delay_brc", c"1"),
                (c"forced_idr", c"1"),
            ],
            Self::Mf => &[
                (c"hw_encoding", c"1"),
                (c"rate_control", c"cbr"),
                (c"scenario", c"display_remoting"),
            ],
            Self::MfSoftware => &[
                (c"hw_encoding", c"0"),
                (c"rate_control", c"cbr"),
                (c"scenario", c"display_remoting"),
            ],
            Self::X264 => &[
                (c"preset", c"ultrafast"),
                (c"tune", c"zerolatency"),
                (c"forced-idr", c"1"),
            ],
            Self::Auto => unreachable!("auto is resolved before opening an encoder"),
        }
    }

    fn codec_options(self, codec: Codec) -> &'static [(&'static CStr, &'static CStr)] {
        match (self, codec) {
            (Self::Qsv, Codec::H264) => &[(c"look_ahead", c"0")],
            (Self::Amf, Codec::Hevc) => &[(c"header_insertion_mode", c"idr")],
            (Self::Amf, Codec::Av1) => &[(c"header_insertion_mode", c"gop")],
            _ => &[],
        }
    }
}

const HARDWARE: [EncoderChoice; 4] = [
    EncoderChoice::Mf,
    EncoderChoice::Nvenc,
    EncoderChoice::Amf,
    EncoderChoice::Qsv,
];
const SOFTWARE: [EncoderChoice; 2] = [EncoderChoice::MfSoftware, EncoderChoice::X264];

struct Sample {
    encoder: EncoderChoice,
    median: Duration,
}

const PROFILES: [VideoProfile; 4] = [
    VideoProfile::H264High,
    VideoProfile::HevcMain,
    VideoProfile::Av1Main8,
    VideoProfile::HevcMain10,
];

struct CodecSelection {
    profile: VideoProfile,
    candidates: Vec<EncoderChoice>,
    hardware_available: bool,
    probe_report: String,
}

pub(super) struct Selection {
    codecs: Vec<CodecSelection>,
    current: Mutex<Option<(VideoProfile, EncoderChoice)>>,
}

impl Selection {
    pub(super) fn probe(requested: EncoderChoice) -> Result<Self> {
        // FFmpeg and Media Foundation objects stay on a dedicated COM MTA.
        thread::Builder::new()
            .name("xv-encoder-probe".into())
            .spawn(move || {
                let _apartment = super::capture::Apartment::enter()?;
                let mut codecs = Vec::new();
                let mut errors = Vec::new();
                for profile in PROFILES {
                    match CodecSelection::probe(profile, requested) {
                        Ok(result) => codecs.push(result),
                        Err(error) => {
                            tracing::debug!(codec = profile.name(), %error, "Windows encoder probe failed");
                            errors.push(error.to_string());
                        }
                    }
                }
                ensure!(!codecs.is_empty(), "Windows encoder probe failed ({})", errors.join("; "));
                let selection = Self { codecs, current: Mutex::new(None) };
                tracing::info!("{}", selection.summary());
                Ok(selection)
            })?
            .join()
            .map_err(|_| anyhow::anyhow!("Windows encoder probe panicked"))?
    }

    fn for_codec(&self, codec: Codec, depth: u8) -> Option<&CodecSelection> {
        self.codecs
            .iter()
            .find(|entry| entry.profile.codec() == codec && entry.profile.bit_depth() == depth)
    }

    pub(super) fn codecs(&self) -> Vec<Codec> {
        self.codecs
            .iter()
            .filter(|entry| entry.profile.bit_depth() == 8)
            .map(|entry| entry.profile.codec())
            .collect()
    }

    pub(super) fn hardware_profiles(&self) -> Vec<VideoProfile> {
        self.codecs
            .iter()
            .filter(|entry| entry.hardware_available)
            .map(|entry| entry.profile)
            .collect()
    }

    pub(super) fn name(&self) -> String {
        match *self.current.lock().unwrap() {
            Some((profile, choice)) => format!("{} {}", choice.name(), profile.name()),
            None => self
                .codecs
                .iter()
                .map(|entry| format!("{} {}", entry.candidates[0].name(), entry.profile.name()))
                .collect::<Vec<_>>()
                .join(", "),
        }
    }

    pub(super) fn set_current(&self, format: &StreamFormat, index: Option<usize>) {
        *self.current.lock().unwrap() = index.and_then(|index| {
            self.for_codec(format.codec, format.color.bit_depth())
                .map(|entry| (entry.profile, entry.candidates[index]))
        });
    }

    pub(super) fn summary(&self) -> String {
        let reports = self
            .codecs
            .iter()
            .map(|entry| entry.probe_report.as_str())
            .collect::<Vec<_>>();
        format!(
            "Windows video encoders {} ({})",
            self.name(),
            reports.join("; ")
        )
    }

    pub(super) fn open(
        &self,
        format: &StreamFormat,
        kbps: u32,
        first: usize,
    ) -> Result<(Encoder, usize)> {
        let codec = codec_name(format.codec);
        let options = self
            .for_codec(format.codec, format.color.bit_depth())
            .ok_or_else(|| anyhow::anyhow!("no selected Windows {codec} encoder"))?;
        let mut errors = Vec::new();
        for (index, &candidate) in options.candidates.iter().enumerate().skip(first) {
            if format.hardware_required && !candidate.hardware() {
                continue;
            }
            match Encoder::try_open(format, kbps, candidate) {
                Ok(encoder) => {
                    tracing::info!(encoder = candidate.name(), codec, "Windows encoder started");
                    return Ok((encoder, index));
                }
                Err(error) => errors.push(format!("{}: {error:#}", candidate.name())),
            }
        }
        ensure!(
            !errors.is_empty(),
            "all selected Windows {codec} encoders have failed"
        );
        bail!(
            "cannot open a selected Windows {codec} encoder ({})",
            errors.join("; ")
        )
    }
}

impl CodecSelection {
    fn probe(profile: VideoProfile, requested: EncoderChoice) -> Result<Self> {
        let mut samples = Vec::new();
        let mut errors = Vec::new();
        let candidates = if requested == EncoderChoice::Auto {
            HARDWARE.as_slice()
        } else {
            std::slice::from_ref(&requested)
        };
        let codec = profile.codec();
        let hdr = profile.bit_depth() == 10;
        let mut format = StreamFormat {
            width: 1920,
            height: 1080,
            fps: 60,
            codec,
            color: if hdr {
                ColorSpace::Hdr10
            } else {
                ColorSpace::Sdr709
            },
            hdr_metadata: hdr.then(hdr::pattern_metadata),
            hardware_required: false,
            audio: false,
            audio_channels: 0,
            displays: Vec::new(),
            layout: None,
            curtain: None,
            cursor_metadata: false,
            viewer: String::new(),
        };
        let mut measure = |format: &StreamFormat,
                           choices: &[EncoderChoice],
                           samples: &mut Vec<Sample>| {
            for &encoder in choices
                .iter()
                .filter(|encoder| encoder.codec(codec).is_some())
            {
                match measure_encoder(encoder, format) {
                    Ok(median) => samples.push(Sample { encoder, median }),
                    Err(error) => {
                        tracing::debug!(encoder = encoder.name(), codec = codec_name(codec), %error, "encoder probe failed");
                        errors.push(format!("{}: {error:#}", encoder.name()));
                    }
                }
            }
        };
        for (width, height, fps) in [(1920, 1080, 60), (640, 360, 30)] {
            (format.width, format.height, format.fps) = (width, height, fps);
            measure(&format, candidates, &mut samples);
            if requested == EncoderChoice::Auto {
                // A stable sort prefers hardware Media Foundation on an exact tie.
                samples.sort_by_key(|sample| sample.median);
                if !hdr {
                    measure(&format, &SOFTWARE, &mut samples);
                }
            }
            if !samples.is_empty() {
                break;
            }
        }
        let name = profile.name();
        ensure!(!samples.is_empty(), "{name}: {}", errors.join("; "));
        let scores = samples
            .iter()
            .map(|sample| {
                format!(
                    "{} {:.2} ms",
                    sample.encoder.name(),
                    sample.median.as_secs_f64() * 1e3
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let hardware_available = samples.iter().any(|sample| sample.encoder.hardware());
        let mut candidates: Vec<_> = samples.into_iter().map(|sample| sample.encoder).collect();
        if requested == EncoderChoice::Auto && codec == Codec::H264 {
            // Keep the original H.264 recovery paths for a different stream format.
            for encoder in [
                EncoderChoice::Mf,
                EncoderChoice::MfSoftware,
                EncoderChoice::X264,
            ] {
                if !candidates.contains(&encoder) {
                    candidates.push(encoder);
                }
            }
        }
        Ok(Self {
            profile,
            hardware_available,
            candidates,
            probe_report: format!(
                "{name} {}×{}@{} probe median: {scores}",
                format.width, format.height, format.fps
            ),
        })
    }
}

fn codec_name(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "H.264",
        Codec::Hevc => "HEVC",
        Codec::Av1 => "AV1",
        Codec::H264444 => "H.264 4:4:4",
        Codec::Auto => "automatic",
    }
}

fn measure_encoder(choice: EncoderChoice, format: &StreamFormat) -> Result<Duration> {
    const FRAMES: usize = 20;
    const WARMUP: usize = 4;
    let kbps = if format.fps == 60 { 12_000 } else { 2_500 };
    let mut encoder = Encoder::try_open(format, kbps, choice)?;
    let mut frame = if format.color == ColorSpace::Hdr10 {
        Desktop::probe_hdr_pattern(format.width as usize, format.height as usize)
    } else {
        Desktop::probe_pattern(format.width as usize, format.height as usize)
    };
    let mut submitted = [None; FRAMES];
    let mut elapsed = [None; FRAMES];
    let interval = Duration::from_secs_f64(1.0 / f64::from(format.fps));
    for index in 0..FRAMES {
        let now = Instant::now();
        submitted[index] = Some(now);
        // Move a stripe through the synthetic image so the encoder sees changes.
        let bytes = frame.format.bytes();
        let stride = frame.region.width * bytes;
        let start = index * stride;
        for pixel in frame.pixels[start..start + stride].chunks_exact_mut(bytes) {
            pixel[0] ^= 0xff;
        }
        encoder.send(
            &frame,
            false,
            Stamp {
                time: index as u32,
                origin: FrameOrigin::Capture,
            },
            |_, _, stamp| {
                let input = stamp.time as usize;
                if let Some(started) = submitted.get(input).copied().flatten() {
                    elapsed[input].get_or_insert_with(|| started.elapsed());
                }
            },
        )?;
        if index + 1 != FRAMES {
            thread::sleep((now + interval).saturating_duration_since(Instant::now()));
        }
    }
    let mut samples: Vec<_> = elapsed.into_iter().skip(WARMUP).flatten().collect();
    ensure!(
        samples.len() >= FRAMES - WARMUP - 2,
        "encoder delivered only {} of {} measured frames during the probe",
        samples.len(),
        FRAMES - WARMUP,
    );
    samples.sort_unstable();
    Ok(samples[samples.len() / 2])
}

#[derive(Clone, Copy)]
pub(super) struct Stamp {
    pub time: u32,
    pub origin: FrameOrigin,
}

pub(super) struct Encoder {
    codec: *mut ff::AVCodecContext,
    frame: *mut ff::AVFrame,
    packet: *mut ff::AVPacket,
    annex_b: *mut ff::AVBSFContext,
    output_codec: Codec,
    color: ColorSpace,
    rgb48: Vec<u16>,
    hdr_sei: Option<Vec<u8>>,
    scale: *mut ff::SwsContext,
    source: (usize, usize),
    pts: i64,
    stamps: VecDeque<(i64, Stamp)>,
    awaiting_keyframe_since: Option<Instant>,
}

impl Encoder {
    fn try_open(format: &StreamFormat, kbps: u32, choice: EncoderChoice) -> Result<Self> {
        let hdr = format.color == ColorSpace::Hdr10;
        let ten_bit = format.color.bit_depth() == 10;
        ensure!(
            !ten_bit || format.codec == Codec::Hevc,
            "Windows 10-bit encoding requires HEVC"
        );
        let hdr_sei = if hdr {
            let metadata = format
                .hdr_metadata
                .as_ref()
                .context("HDR10 requires mastering metadata")?;
            metadata.validate()?;
            Some(hdr::hevc_sei(metadata))
        } else {
            None
        };
        // All FFmpeg state belongs to the capture worker. Drop frees partially
        // initialized objects if any step fails.
        unsafe {
            let name = choice
                .codec(format.codec)
                .ok_or_else(|| anyhow::anyhow!("encoder does not support the codec"))?;
            let engine = ff::avcodec_find_encoder_by_name(name.as_ptr());
            ensure!(!engine.is_null(), "encoder is unavailable");
            let mut encoder = Self {
                codec: ff::avcodec_alloc_context3(engine),
                frame: ff::av_frame_alloc(),
                packet: ff::av_packet_alloc(),
                annex_b: ptr::null_mut(),
                output_codec: format.codec,
                color: format.color,
                rgb48: Vec::new(),
                hdr_sei,
                scale: ptr::null_mut(),
                source: (0, 0),
                pts: 0,
                stamps: VecDeque::new(),
                awaiting_keyframe_since: None,
            };
            ensure!(
                !encoder.codec.is_null() && !encoder.frame.is_null() && !encoder.packet.is_null(),
                "cannot allocate encoder objects"
            );
            let ctx = &mut *encoder.codec;
            ctx.width = format.width.try_into()?;
            ctx.height = format.height.try_into()?;
            let fps = i32::try_from(format.fps)?;
            ctx.time_base = ff::AVRational { num: 1, den: fps };
            ctx.framerate = ff::AVRational { num: fps, den: 1 };
            ctx.pix_fmt = if ten_bit {
                ff::AVPixelFormat::AV_PIX_FMT_P010LE
            } else {
                ff::AVPixelFormat::AV_PIX_FMT_NV12
            };
            ctx.profile = match format.codec {
                Codec::H264 => ff::AV_PROFILE_H264_HIGH,
                Codec::Hevc if ten_bit => ff::AV_PROFILE_HEVC_MAIN_10,
                Codec::Hevc => ff::AV_PROFILE_HEVC_MAIN,
                Codec::Av1 => ff::AV_PROFILE_AV1_MAIN,
                _ => unreachable!("encoder was already checked"),
            };
            if hdr {
                ctx.color_primaries = ff::AVColorPrimaries::AVCOL_PRI_BT2020;
                ctx.color_trc = ff::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE2084;
                ctx.colorspace = ff::AVColorSpace::AVCOL_SPC_BT2020_NCL;
            } else {
                ctx.color_primaries = ff::AVColorPrimaries::AVCOL_PRI_BT709;
                ctx.color_trc = ff::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
                ctx.colorspace = ff::AVColorSpace::AVCOL_SPC_BT709;
            }
            ctx.color_range = ff::AVColorRange::AVCOL_RANGE_MPEG;
            ctx.bit_rate = i64::from(kbps) * 1000;
            ctx.rc_max_rate = ctx.bit_rate;
            ctx.rc_buffer_size = (ctx.bit_rate / 4) as i32;
            ctx.max_b_frames = 0;
            ctx.gop_size = fps * 2;
            ctx.flags |= ff::AV_CODEC_FLAG_LOW_DELAY as i32;

            if matches!(
                choice,
                EncoderChoice::Nvenc | EncoderChoice::Amf | EncoderChoice::Qsv
            ) {
                ctx.refs = 1;
            }
            if choice == EncoderChoice::Qsv {
                // Require a hardware implementation even with NV12 in system memory.
                check(
                    ff::av_hwdevice_ctx_create(
                        &mut ctx.hw_device_ctx,
                        ff::AVHWDeviceType::AV_HWDEVICE_TYPE_QSV,
                        c"hw_any".as_ptr(),
                        ptr::null_mut(),
                        0,
                    ),
                    "opening a hardware Quick Sync device",
                )?;
            }
            for &(key, value) in choice
                .options()
                .iter()
                .chain(choice.codec_options(format.codec))
            {
                check(
                    ff::av_opt_set(ctx.priv_data, key.as_ptr(), value.as_ptr(), 0),
                    "setting encoder options",
                )
                .map_err(|error| {
                    anyhow::anyhow!(
                        "{} {}: {error}",
                        key.to_string_lossy(),
                        value.to_string_lossy()
                    )
                })?;
            }
            check(
                ff::avcodec_open2(encoder.codec, engine, ptr::null_mut()),
                "opening encoder",
            )?;
            let ctx = &*encoder.codec;
            let frame = &mut *encoder.frame;
            frame.width = ctx.width;
            frame.height = ctx.height;
            frame.format = ctx.pix_fmt as i32;
            frame.color_primaries = ctx.color_primaries;
            frame.color_trc = ctx.color_trc;
            frame.colorspace = ctx.colorspace;
            frame.color_range = ctx.color_range;
            check(
                ff::av_frame_get_buffer(encoder.frame, 64),
                "allocating encoder frame",
            )?;

            let filter_name = match format.codec {
                Codec::H264 => Some(c"h264_mp4toannexb"),
                Codec::Hevc if hdr => Some(c"hevc_mp4toannexb,hevc_metadata=video_full_range_flag=0:colour_primaries=9:transfer_characteristics=16:matrix_coefficients=9"),
                Codec::Hevc => Some(c"hevc_mp4toannexb"),
                _ => None,
            };
            if let Some(name) = filter_name {
                check(
                    ff::av_bsf_list_parse_str(name.as_ptr(), &mut encoder.annex_b),
                    "opening video bitstream filters",
                )?;
                let filter = &mut *encoder.annex_b;
                check(
                    ff::avcodec_parameters_from_context(filter.par_in, encoder.codec),
                    "configuring Annex B input",
                )?;
                if hdr && choice == EncoderChoice::Amf {
                    // AMF can report an SPS without its VPS at initialization.
                    // Header insertion is set to IDR, so the HDR metadata filter
                    // can read the complete parameter sets from the first packet.
                    ff::av_freep(ptr::addr_of_mut!((*filter.par_in).extradata).cast());
                    (*filter.par_in).extradata_size = 0;
                }
                filter.time_base_in = ctx.time_base;
                check(ff::av_bsf_init(encoder.annex_b), "opening Annex B filter")?;
            }
            encoder.awaiting_keyframe_since = Some(Instant::now());
            Ok(encoder)
        }
    }

    pub(super) fn awaiting_keyframe(&self) -> bool {
        self.awaiting_keyframe_since.is_some()
    }

    pub(super) fn send(
        &mut self,
        desktop: &Desktop,
        keyframe: bool,
        stamp: Stamp,
        mut output: impl FnMut(Vec<u8>, bool, Stamp),
    ) -> Result<()> {
        ensure!(
            self.awaiting_keyframe_since
                .is_none_or(|start| start.elapsed() < FIRST_KEYFRAME_TIMEOUT),
            "encoder did not produce its first keyframe"
        );
        let size = (desktop.region.width, desktop.region.height);
        let (width, height) = (i32::try_from(size.0)?, i32::try_from(size.1)?);
        let hdr = self.color == ColorSpace::Hdr10;
        let ten_bit = self.color.bit_depth() == 10;
        ensure!(
            ten_bit == (desktop.format == PixelFormat::ScRgb),
            "capture and encoder bit depth differ"
        );
        let stride = width
            .checked_mul(if ten_bit { 6 } else { 4 })
            .ok_or_else(|| anyhow::anyhow!("invalid desktop stride"))?;
        unsafe {
            check(
                ff::av_frame_make_writable(self.frame),
                "making encoder frame writable",
            )?;
            let frame = &mut *self.frame;
            if size != self.source {
                self.scale = ff::sws_getCachedContext(
                    self.scale,
                    width,
                    height,
                    if ten_bit {
                        ff::AVPixelFormat::AV_PIX_FMT_RGB48LE
                    } else {
                        ff::AVPixelFormat::AV_PIX_FMT_BGRA
                    },
                    frame.width,
                    frame.height,
                    (*self.codec).pix_fmt,
                    SWS_BILINEAR,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                );
                ensure!(!self.scale.is_null(), "cannot configure desktop scaling");
                let matrix = ff::sws_getCoefficients(if hdr {
                    ff::SWS_CS_BT2020
                } else {
                    ff::SWS_CS_ITU709
                } as i32);
                check(
                    ff::sws_setColorspaceDetails(
                        self.scale,
                        matrix,
                        1,
                        matrix,
                        0,
                        0,
                        1 << 16,
                        1 << 16,
                    ),
                    "setting the video matrix and range",
                )?;
                self.source = size;
            }
            let pixels = if ten_bit {
                let count = size.0 * size.1;
                self.rgb48.resize(count * 3 + 32, 0);
                hdr::encode_rgb48(
                    &desktop.pixels[..count * 8],
                    &mut self.rgb48[..count * 3],
                    hdr,
                );
                self.rgb48.as_ptr().cast()
            } else {
                desktop.pixels.as_ptr()
            };
            let planes = [pixels, ptr::null(), ptr::null(), ptr::null()];
            let strides = [stride, 0, 0, 0];
            let rows = ff::sws_scale(
                self.scale,
                planes.as_ptr(),
                strides.as_ptr(),
                0,
                height,
                frame.data.as_ptr(),
                frame.linesize.as_ptr(),
            );
            ensure!(rows == frame.height, "could not convert the whole desktop");
            frame.pts = self.pts;
            frame.pict_type = if self.pts == 0 || (keyframe && !self.awaiting_keyframe()) {
                ff::AVPictureType::AV_PICTURE_TYPE_I
            } else {
                ff::AVPictureType::AV_PICTURE_TYPE_NONE
            };
            check(
                ff::avcodec_send_frame(self.codec, self.frame),
                "sending desktop frame",
            )?;
            self.stamps.push_back((self.pts, stamp));
            self.pts += 1;
            if self.stamps.len() > 64 {
                self.stamps.pop_front();
            }
            while ready(ff::avcodec_receive_packet(self.codec, self.packet))? {
                if self.annex_b.is_null() {
                    self.emit_packet(stamp, &mut output);
                } else {
                    check(
                        ff::av_bsf_send_packet(self.annex_b, self.packet),
                        "converting video packet to Annex B",
                    )?;
                    while ready(ff::av_bsf_receive_packet(self.annex_b, self.packet))? {
                        self.emit_packet(stamp, &mut output);
                    }
                }
            }
        }
        Ok(())
    }

    fn emit_packet(&mut self, stamp: Stamp, output: &mut impl FnMut(Vec<u8>, bool, Stamp)) {
        // The packet and its contents stay owned by this worker until unref.
        let packet = unsafe { &*self.packet };
        if let Some(index) = self.stamps.iter().position(|(pts, _)| *pts == packet.pts) {
            self.stamps.drain(..index);
        }
        let actual_stamp = self.stamps.pop_front().map_or(stamp, |(_, value)| value);
        if packet.size > 0 {
            let bytes = unsafe { slice::from_raw_parts(packet.data, packet.size as usize) };
            let awaiting = self.awaiting_keyframe();
            let keyframe = if self.hdr_sei.is_some() {
                annex_b_random_access(self.output_codec, bytes)
            } else if !awaiting || self.output_codec == Codec::Av1 {
                packet.flags & ff::AV_PKT_FLAG_KEY as i32 != 0
            } else {
                annex_b_random_access(self.output_codec, bytes)
            };
            if !awaiting || keyframe {
                self.awaiting_keyframe_since = None;
                let bytes = match self.hdr_sei.as_ref().filter(|_| keyframe) {
                    Some(sei) => hdr::insert_prefix_sei(bytes, sei),
                    None => bytes.to_vec(),
                };
                output(bytes, keyframe, actual_stamp);
            }
        }
        unsafe { ff::av_packet_unref(self.packet) };
    }
}

fn annex_b_random_access(codec: Codec, packet: &[u8]) -> bool {
    packet.windows(4).any(|bytes| {
        bytes[..3] == [0, 0, 1]
            && match codec {
                Codec::H264 => bytes[3] & 0x1f == 5,
                Codec::Hevc => matches!((bytes[3] >> 1) & 0x3f, 16..=21),
                _ => false,
            }
    })
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            ff::sws_freeContext(self.scale);
            ff::av_bsf_free(&mut self.annex_b);
            ff::av_packet_free(&mut self.packet);
            ff::av_frame_free(&mut self.frame);
            ff::avcodec_free_context(&mut self.codec);
        }
    }
}

fn ready(code: i32) -> Result<bool> {
    if code == ff::AVERROR(libc::EAGAIN) || code == ff::AVERROR_EOF {
        return Ok(false);
    }
    check(code, "receiving video packet")?;
    Ok(true)
}

fn check(code: i32, operation: &str) -> Result<()> {
    if code < 0 {
        let mut message = [0; 128];
        unsafe {
            ff::av_strerror(code, message.as_mut_ptr(), message.len());
            bail!(
                "{operation}: {}",
                CStr::from_ptr(message.as_ptr()).to_string_lossy()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires a Windows hardware or software H.264 encoder"]
fn windows_encoder_override_excludes_automatic_fallbacks() -> Result<()> {
    let automatic = Selection::probe(EncoderChoice::Auto)?;
    let (requested, forced) = match Selection::probe(EncoderChoice::Mf) {
        Ok(forced) => (EncoderChoice::Mf, forced),
        Err(_) => (
            automatic.for_codec(Codec::H264, 8).unwrap().candidates[0],
            Selection::probe(automatic.for_codec(Codec::H264, 8).unwrap().candidates[0])?,
        ),
    };
    assert_eq!(
        forced.for_codec(Codec::H264, 8).unwrap().candidates,
        [requested]
    );
    eprintln!("Auto: {}", automatic.summary());
    eprintln!("Override: {}", forced.summary());
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires a Windows Media Foundation or libx264 H.264 encoder"]
fn windows_encoder_restarts_with_one_annex_b_idr_after_resize() -> Result<()> {
    let _apartment = super::capture::Apartment::enter()?;
    let format = StreamFormat {
        width: 640,
        height: 480,
        fps: 30,
        codec: Codec::H264,
        color: streetlight_proto::control::ColorSpace::Sdr709,
        hdr_metadata: None,
        hardware_required: false,
        audio: false,
        audio_channels: 0,
        displays: Vec::new(),
        layout: None,
        curtain: None,
        cursor_metadata: false,
        viewer: String::new(),
    };
    let selection = Selection::probe(EncoderChoice::Auto)?;
    // The output format stays fixed when the captured monitor changes mode.
    for (width, height) in [(640, 480), (800, 600)] {
        let surface = Desktop::probe_pattern(width, height);
        let mut first = 0;
        let packets = 'encoders: loop {
            let (mut encoder, selected) = selection.open(&format, 2000, first)?;
            assert!(encoder.awaiting_keyframe());
            let mut packets = Vec::new();
            for index in 0..30 {
                let stamp = Stamp {
                    time: index * 33_333,
                    origin: FrameOrigin::Capture,
                };
                let request = encoder.awaiting_keyframe();
                if encoder
                    .send(&surface, request, stamp, |bytes, key, _| {
                        packets.push((bytes, key));
                    })
                    .is_err()
                {
                    break;
                }
                if packets.len() >= 6 {
                    assert!(!encoder.awaiting_keyframe());
                    break 'encoders packets;
                }
            }
            first = selected + 1;
        };
        let (first, key) = &packets[0];
        assert!(key);
        assert!(first.starts_with(&[0, 0, 1]) || first.starts_with(&[0, 0, 0, 1]));
        assert!(
            first
                .windows(4)
                .any(|bytes| bytes[..3] == [0, 0, 1] && bytes[3] & 0x1f == 5)
        );
        assert_eq!(packets.iter().filter(|(_, key)| *key).count(), 1);
    }
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires a Windows hardware HEVC or AV1 encoder"]
fn windows_hevc_av1_keyframes_restart_the_decoder() -> Result<()> {
    let _apartment = super::capture::Apartment::enter()?;
    let selection = Selection::probe(EncoderChoice::Auto)?;
    let mut tested = 0;
    for codec in [Codec::Hevc, Codec::Av1] {
        let Some(options) = selection.for_codec(codec, 8) else {
            continue;
        };
        for &choice in &options.candidates {
            let format = StreamFormat {
                width: 1920,
                height: 1080,
                fps: 60,
                codec,
                color: streetlight_proto::control::ColorSpace::Sdr709,
                hdr_metadata: None,
                hardware_required: true,
                audio: false,
                audio_channels: 0,
                displays: Vec::new(),
                layout: None,
                curtain: None,
                cursor_metadata: false,
                viewer: String::new(),
            };
            let mut encoder = Encoder::try_open(&format, 12_000, choice)?;
            let mut frame = Desktop::probe_pattern(1920, 1080);
            let mut samples = Vec::new();
            for time in 0..30 {
                let stride = 1920 * 4;
                frame.pixels[(time as usize * stride)..][..stride].fill(255);
                let stamp = Stamp {
                    time,
                    origin: FrameOrigin::Capture,
                };
                encoder.send(&frame, time == 15, stamp, |bytes, key, stamp| {
                    samples.push((bytes, key, stamp.time));
                })?;
            }
            ensure!(
                samples.len() >= 27,
                "{} produced too few packets",
                choice.name()
            );
            ensure!(
                samples[0].1,
                "{} did not start with a keyframe",
                choice.name()
            );
            let restart = samples
                .iter()
                .position(|(_, key, time)| *key && *time >= 15)
                .ok_or_else(|| {
                    anyhow::anyhow!("{} did not emit a requested keyframe", choice.name())
                })?;
            if codec == Codec::Hevc {
                for index in [0, restart] {
                    ensure!(
                        annex_b_random_access(codec, &samples[index].0),
                        "HEVC keyframe was not Annex B random access"
                    );
                }
            }
            if let Some(output) = std::env::var_os("XV_CODEC_TEST_OUTPUT") {
                use std::io::Write;
                let extension = if codec == Codec::Hevc { "hevc" } else { "obu" };
                let path = std::path::PathBuf::from(output).join(format!("{choice:?}.{extension}"));
                let mut file = std::fs::File::create(path)?;
                for (packet, _, _) in &samples[restart..] {
                    file.write_all(packet)?;
                }
            }
            eprintln!(
                "{} {}: {} packets, restarted at {}",
                choice.name(),
                codec_name(codec),
                samples.len(),
                samples[restart].2
            );
            tested += 1;
        }
    }
    ensure!(tested > 0, "no hardware HEVC or AV1 encoder available");
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires a Windows HEVC Main10 hardware encoder"]
fn windows_hdr10_pattern_survives_hardware_encoding() -> Result<()> {
    use std::io::Write;

    let _apartment = super::capture::Apartment::enter()?;
    let profile = VideoProfile::HevcMain10;
    let options = CodecSelection::probe(profile, EncoderChoice::Auto)?;
    let format = StreamFormat {
        width: 640,
        height: 360,
        fps: 30,
        codec: Codec::Hevc,
        color: ColorSpace::Hdr10,
        hdr_metadata: Some(hdr::pattern_metadata()),
        hardware_required: true,
        audio: false,
        audio_channels: 0,
        displays: Vec::new(),
        layout: None,
        curtain: None,
        cursor_metadata: false,
        viewer: String::new(),
    };
    let sei = hdr::hevc_sei(format.hdr_metadata.as_ref().unwrap());
    let scene = Desktop::probe_hdr_pattern(format.width as usize, format.height as usize);
    for choice in options.candidates {
        let mut encoder = Encoder::try_open(&format, 10_000, choice)?;
        let mut samples = Vec::new();
        for time in 0..30 {
            let stamp = Stamp {
                time,
                origin: FrameOrigin::Capture,
            };
            encoder.send(&scene, time == 15, stamp, |bytes, key, stamp| {
                samples.push((bytes, key, stamp.time));
            })?;
        }
        ensure!(
            samples.len() >= 27 && samples[0].1,
            "{choice:?} missed the first keyframe"
        );
        let restart = samples
            .iter()
            .position(|(_, key, time)| *key && *time >= 15)
            .context("encoder did not honor the HDR keyframe request")?;
        for (bytes, _, _) in [&samples[0], &samples[restart]] {
            ensure!(
                bytes.windows(sei.len()).any(|part| part == sei),
                "{choice:?} omitted HDR metadata"
            );
        }
        if let Some(output) = std::env::var_os("XV_CODEC_TEST_OUTPUT") {
            let path = std::path::PathBuf::from(output).join(format!("{choice:?}-hdr10.hevc"));
            let mut file = std::fs::File::create(path)?;
            for (bytes, _, _) in &samples[restart..] {
                file.write_all(bytes)?;
            }
        }
        eprintln!(
            "{choice:?} {profile:?}: {} packets, restarted at {}",
            samples.len(),
            samples[restart].2
        );
    }
    Ok(())
}
