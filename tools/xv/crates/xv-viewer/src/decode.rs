//! Video decode with FFmpeg (XV-801): VA-API where a driver opens, otherwise software.
//!
//! Hardware frames are copied back to system memory as NV12 or P010 and uploaded by the renderer; zero
//! copy is XV-805. Software decode uses slice threads only, so it never holds frames back.
//! A Raspberry Pi 5 has no H.264 hardware decoder and uses the software path.

use std::ffi::{CStr, CString, c_int};
use std::ptr;

use anyhow::{Result, bail};
use ffmpeg_sys_next as ff;
use streetlight_client_core::Codec;

mod probe;
pub use probe::hardware_decoders;
#[cfg(target_os = "linux")]
pub(crate) mod pi;

pub fn automatic_profiles() -> &'static [streetlight_proto::video_caps::VideoProfile] {
    use std::sync::OnceLock;
    use streetlight_proto::video_caps::VideoProfile;
    static PROFILES: OnceLock<Vec<VideoProfile>> = OnceLock::new();
    PROFILES.get_or_init(|| {
        hardware_decoders()
            .first()
            .into_iter()
            .flat_map(|device| device.profiles.iter().copied())
            .filter(|profile| {
                // FFmpeg's HEVC VideoToolbox path can fall back within
                // VideoToolbox without reporting that change to the viewer.
                !(cfg!(target_os = "macos") && profile.codec() == Codec::Hevc)
            })
            .collect()
    })
}

/// How a picture's chroma is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Y plane, then interleaved UV at half size.
    Nv12,
    /// 10-bit Y and interleaved UV in the high bits of little-endian 16-bit words.
    P010,
    /// Y, U and V planes, U and V at half size.
    I420,
    /// Y, U and V planes at full resolution.
    I444,
}

impl Layout {
    pub(crate) fn chroma_size(self, (width, height): (u32, u32)) -> (u32, u32) {
        match self {
            Self::Nv12 | Self::P010 | Self::I420 => (width.div_ceil(2), height.div_ceil(2)),
            Self::I444 => (width, height),
        }
    }

    pub(crate) fn interleaved(self) -> bool {
        matches!(self, Self::Nv12 | Self::P010)
    }
}

/// A decoded picture in tightly packed planes.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub layout: Layout,
    pub planes: Vec<Vec<u8>>,
    pub(crate) hdr_luminance: HdrLuminance,
    /// Local µs when the decoder finished it.
    pub decoded_us: u64,
    /// The host's capture time (low 32 bits), for latency.
    pub capture_us: u32,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct HdrLuminance {
    pub mastering_black: Option<f32>,
    pub mastering_peak: Option<f32>,
    pub content_peak: Option<f32>,
}

impl HdrLuminance {
    fn update(&mut self, frame: *const ff::AVFrame) {
        // Public field prefixes from libavutil/mastering_display_metadata.h.
        // FFmpeg owns the structs and may append fields to them.
        #[derive(Clone, Copy)]
        #[repr(C)]
        struct Mastering {
            chromaticities: [ff::AVRational; 8],
            min_luminance: ff::AVRational,
            max_luminance: ff::AVRational,
            has_primaries: c_int,
            has_luminance: c_int,
        }
        #[derive(Clone, Copy)]
        #[repr(C)]
        struct ContentLight {
            max_cll: u32,
            max_fall: u32,
        }

        unsafe fn read<T: Copy>(
            frame: *const ff::AVFrame,
            kind: ff::AVFrameSideDataType,
        ) -> Option<T> {
            let side = unsafe { ff::av_frame_get_side_data(frame, kind).as_ref() }?;
            if side.size < std::mem::size_of::<T>() || side.data.is_null() {
                return None;
            }
            Some(unsafe { side.data.cast::<T>().read_unaligned() })
        }
        use ff::AVFrameSideDataType::{
            AV_FRAME_DATA_CONTENT_LIGHT_LEVEL, AV_FRAME_DATA_MASTERING_DISPLAY_METADATA,
        };
        // The decoder can attach side data only when it changes. Keep it with
        // this decoder so a fresh stream never inherits the previous metadata.
        if let Some(mastering) =
            unsafe { read::<Mastering>(frame, AV_FRAME_DATA_MASTERING_DISPLAY_METADATA) }
        {
            let nits = |rational: ff::AVRational| rational.num as f32 / rational.den as f32;
            let black = nits(mastering.min_luminance);
            let peak = nits(mastering.max_luminance);
            if mastering.has_luminance != 0
                && (0.0..=10_000.0).contains(&black)
                && peak > black
                && peak <= 10_000.0
            {
                self.mastering_black = Some(black);
                self.mastering_peak = Some(peak);
            }
        }
        if let Some(light) =
            unsafe { read::<ContentLight>(frame, AV_FRAME_DATA_CONTENT_LIGHT_LEVEL) }
        {
            self.content_peak = (1..=10_000)
                .contains(&light.max_cll)
                .then_some(light.max_cll as f32);
        }
    }
}

pub struct Decoder {
    ctx: *mut ff::AVCodecContext,
    pkt: *mut ff::AVPacket,
    frame: *mut ff::AVFrame,
    sw: *mut ff::AVFrame,
    hardware: bool,
    require_hardware: bool,
    hdr_luminance: HdrLuminance,
    pub description: String,
}

// The FFmpeg objects are only used from the thread that owns the decoder.
unsafe impl Send for Decoder {}

/// Chooses the hardware format FFmpeg offers, or the first (software) one when it offers none.
unsafe extern "C" fn pick_hardware(
    _ctx: *mut ff::AVCodecContext,
    fmts: *const ff::AVPixelFormat,
) -> ff::AVPixelFormat {
    unsafe {
        let mut p = fmts;
        while *p != ff::AVPixelFormat::AV_PIX_FMT_NONE {
            if *p == ff::AVPixelFormat::AV_PIX_FMT_VAAPI
                || *p == ff::AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX
                || *p == ff::AVPixelFormat::AV_PIX_FMT_D3D11
            {
                return *p;
            }
            p = p.add(1);
        }
        *fmts
    }
}

unsafe extern "C" fn require_gpu(
    ctx: *mut ff::AVCodecContext,
    formats: *const ff::AVPixelFormat,
) -> ff::AVPixelFormat {
    let picked = unsafe { pick_hardware(ctx, formats) };
    match picked {
        ff::AVPixelFormat::AV_PIX_FMT_VAAPI
        | ff::AVPixelFormat::AV_PIX_FMT_D3D11
        | ff::AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX => picked,
        _ => ff::AVPixelFormat::AV_PIX_FMT_NONE,
    }
}

fn ffmpeg_hardware_support(codec: Codec, device: ff::AVHWDeviceType) -> bool {
    let Ok(name) = codec_name(codec) else {
        return false;
    };
    unsafe {
        let decoder = ff::avcodec_find_decoder_by_name(name.as_ptr());
        if decoder.is_null() {
            return false;
        }
        for index in 0.. {
            let info = ff::avcodec_get_hw_config(decoder, index);
            if info.is_null() {
                break;
            }
            if (*info).device_type == device {
                return true;
            }
        }
    }
    false
}

fn codec_name(codec: Codec) -> Result<&'static CStr> {
    Ok(match codec {
        Codec::H264 | Codec::H264444 => c"h264",
        Codec::Hevc => c"hevc",
        Codec::Av1 => c"av1",
        Codec::Auto => bail!("the stream has no codec yet"),
    })
}

/// A hardware decoder to try.
#[derive(Clone, Copy)]
enum Hw<'a> {
    /// VA-API on this `/dev/dri/renderD*` node (Linux).
    Vaapi(&'a str),
    #[cfg(target_os = "linux")]
    Drm(&'a str),
    /// macOS.
    VideoToolbox,
    /// Windows.
    D3d11va,
}

impl Hw<'_> {
    fn device_type(self) -> ff::AVHWDeviceType {
        match self {
            Self::Vaapi(_) => ff::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
            #[cfg(target_os = "linux")]
            Self::Drm(_) => ff::AVHWDeviceType::AV_HWDEVICE_TYPE_DRM,
            Self::VideoToolbox => ff::AVHWDeviceType::AV_HWDEVICE_TYPE_VIDEOTOOLBOX,
            Self::D3d11va => ff::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
        }
    }
}

/// Which `/dev/dri/renderD*` nodes to try for VA-API, in order.
fn render_nodes() -> Vec<String> {
    if let Ok(node) = std::env::var("XV_RENDER_NODE") {
        return vec![node];
    }
    let mut nodes: Vec<String> = std::fs::read_dir("/dev/dri")
        .map(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.path().display().to_string())
                .filter(|p| p.contains("renderD"))
                .collect()
        })
        .unwrap_or_default();
    nodes.sort();
    nodes
}

impl Decoder {
    /// A decoder for `codec`: the OS's hardware decoder when `hardware` and it opens, otherwise
    /// software.
    pub fn new(codec: Codec, hardware: bool) -> Result<Self> {
        let hardware = hardware && codec != Codec::H264444;
        let mut tried = Vec::new();
        if hardware && cfg!(target_os = "linux") {
            for node in render_nodes() {
                match unsafe { Self::open(codec, Some(Hw::Vaapi(&node)), false) } {
                    Ok(d) => return Ok(d),
                    Err(e) => tried.push(format!("VA-API on {node}: {e:#}")),
                }
            }
        }
        if hardware && cfg!(target_os = "macos") {
            match unsafe { Self::open(codec, Some(Hw::VideoToolbox), false) } {
                Ok(d) => return Ok(d),
                Err(e) => tried.push(format!("VideoToolbox: {e:#}")),
            }
        }
        if hardware && cfg!(windows) {
            match unsafe { Self::open(codec, Some(Hw::D3d11va), false) } {
                Ok(d) => return Ok(d),
                Err(e) => tried.push(format!("D3D11VA: {e:#}")),
            }
        }
        match unsafe { Self::open(codec, None, false) } {
            Ok(d) => {
                if !tried.is_empty() {
                    tracing::info!(
                        "no hardware decoder ({}); decoding in software",
                        tried.join("; ")
                    );
                }
                Ok(d)
            }
            Err(e) => {
                tried.push(format!("software: {e:#}"));
                bail!("no {codec:?} decoder: {}", tried.join("; "))
            }
        }
    }

    /// Use the device advertised during automatic codec selection.
    pub fn hardware_only(codec: Codec, bit_depth: u8) -> Result<Self> {
        let device = hardware_decoders()
            .first()
            .filter(|_| {
                automatic_profiles()
                    .iter()
                    .any(|profile| profile.codec() == codec && profile.bit_depth() == bit_depth)
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "no {bit_depth}-bit hardware decoder for {codec:?} on the selected device"
                )
            })?;
        unsafe { Self::open(codec, Some(device.backend()), true) }
    }

    unsafe fn open(codec: Codec, hw: Option<Hw>, require_hardware: bool) -> Result<Self> {
        unsafe {
            let name = codec_name(codec)?;
            let dec = if hw.is_none() && codec == Codec::Av1 {
                [c"libdav1d", c"libaom-av1", name]
                    .into_iter()
                    .map(|name| ff::avcodec_find_decoder_by_name(name.as_ptr()))
                    .find(|decoder| !decoder.is_null())
                    .unwrap_or(ptr::null())
            } else {
                ff::avcodec_find_decoder_by_name(name.as_ptr())
            };
            if dec.is_null() {
                bail!("FFmpeg has no {codec:?} decoder");
            }
            let ctx = ff::avcodec_alloc_context3(dec);
            if let Some(hw) = hw {
                let kind = hw.device_type();
                let name = match hw {
                    Hw::Vaapi(node) => Some(CString::new(node)?),
                    #[cfg(target_os = "linux")]
                    Hw::Drm(node) => Some(CString::new(node)?),
                    _ => None,
                };
                let mut device = ptr::null_mut();
                let r = ff::av_hwdevice_ctx_create(
                    &mut device,
                    kind,
                    name.as_ref().map_or(ptr::null(), |n| n.as_ptr()),
                    ptr::null_mut(),
                    0,
                );
                if r < 0 {
                    let mut c = ctx;
                    ff::avcodec_free_context(&mut c);
                    bail!("device: error {r}");
                }
                (*ctx).hw_device_ctx = device;
                (*ctx).get_format = Some(if require_hardware {
                    require_gpu
                } else {
                    pick_hardware
                });
                (*ctx).thread_count = 1;
                #[cfg(target_os = "linux")]
                if matches!(hw, Hw::Drm(_)) {
                    (*ctx).get_format = Some(pi::pick_drm_prime);
                    // The scanout side may still own the current and queued pictures.
                    (*ctx).extra_hw_frames = 4;
                }
            } else {
                let threads = std::env::var("XV_DECODE_THREADS")
                    .ok()
                    .and_then(|t| t.parse().ok())
                    .unwrap_or_else(|| {
                        std::thread::available_parallelism().map_or(2, |n| n.get().min(4))
                    });
                (*ctx).thread_count = threads as c_int;
                // Slice threads add no delay; frame threads would hold frames back.
                (*ctx).thread_type = ff::FF_THREAD_SLICE as c_int;
            }
            (*ctx).flags |= ff::AV_CODEC_FLAG_LOW_DELAY as c_int;
            (*ctx).flags2 |= ff::AV_CODEC_FLAG2_FAST as c_int;
            let r = ff::avcodec_open2(ctx, dec, ptr::null_mut());
            if r < 0 {
                let mut c = ctx;
                ff::avcodec_free_context(&mut c);
                bail!("avcodec_open2: error {r}");
            }
            let name = CStr::from_ptr((*dec).name).to_string_lossy();
            let description = match hw {
                Some(Hw::Vaapi(node)) => format!("{name} with VA-API on {node}"),
                #[cfg(target_os = "linux")]
                Some(Hw::Drm(node)) => format!("{name} with V4L2 Request on {node}"),
                Some(Hw::VideoToolbox) => format!("{name} with VideoToolbox"),
                Some(Hw::D3d11va) => format!("{name} with D3D11VA"),
                None => format!("{name} in software, {} threads", (*ctx).thread_count),
            };
            Ok(Self {
                ctx,
                pkt: ff::av_packet_alloc(),
                frame: ff::av_frame_alloc(),
                sw: ff::av_frame_alloc(),
                hardware: hw.is_some(),
                require_hardware,
                hdr_luminance: HdrLuminance::default(),
                description,
            })
        }
    }

    /// Decodes one access unit; the newest finished picture, if any.
    pub fn decode(&mut self, au: &[u8]) -> Result<Option<Picture>> {
        self.decode_with(au, |decoder| unsafe { decoder.picture() })
    }

    fn decode_with<T>(
        &mut self,
        au: &[u8],
        mut picture: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Option<T>> {
        unsafe {
            let size = c_int::try_from(au.len())?;
            if ff::av_new_packet(self.pkt, size) < 0 {
                bail!("out of memory");
            }
            ptr::copy_nonoverlapping(au.as_ptr(), (*self.pkt).data, au.len());
            let r = ff::avcodec_send_packet(self.ctx, self.pkt);
            ff::av_packet_unref(self.pkt);
            if r < 0 && r != ff::AVERROR(libc::EAGAIN) {
                bail!("send_packet: error {r}");
            }
            let mut out = None;
            loop {
                let r = ff::avcodec_receive_frame(self.ctx, self.frame);
                if r == ff::AVERROR(libc::EAGAIN) || r == ff::AVERROR_EOF {
                    break;
                }
                if r < 0 {
                    bail!("receive_frame: error {r}");
                }
                if (*self.frame).decode_error_flags != 0
                    || (*self.frame).flags & ff::AV_FRAME_FLAG_CORRUPT as c_int != 0
                {
                    ff::av_frame_unref(self.frame);
                    bail!("corrupt picture");
                }
                let picture = picture(self);
                ff::av_frame_unref(self.frame);
                out = Some(picture?);
            }
            Ok(out)
        }
    }

    unsafe fn picture(&mut self) -> Result<Picture> {
        unsafe {
            let format = (*self.frame).format;
            let on_gpu = format == ff::AVPixelFormat::AV_PIX_FMT_VAAPI as c_int
                || format == ff::AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX as c_int
                || format == ff::AVPixelFormat::AV_PIX_FMT_D3D11 as c_int;
            anyhow::ensure!(
                !self.require_hardware || on_gpu,
                "the decoder returned a software picture in hardware-only mode"
            );
            let src = if self.hardware && on_gpu {
                ff::av_frame_unref(self.sw);
                let r = ff::av_hwframe_transfer_data(self.sw, self.frame, 0);
                if r < 0 {
                    bail!("copying the picture from the GPU: error {r}");
                }
                self.sw
            } else {
                self.frame
            };
            let (w, h) = ((*src).width as usize, (*src).height as usize);
            let format = (*src).format;
            let copy = |plane: usize, row: usize, rows: usize| -> Vec<u8> {
                let stride = (*src).linesize[plane] as isize;
                let base = (*src).data[plane];
                let mut v = Vec::with_capacity(row * rows);
                for y in 0..rows {
                    v.extend_from_slice(std::slice::from_raw_parts(
                        base.offset(y as isize * stride),
                        row,
                    ));
                }
                v
            };
            let layout = if format == ff::AVPixelFormat::AV_PIX_FMT_NV12 as c_int {
                Layout::Nv12
            } else if format == ff::AVPixelFormat::AV_PIX_FMT_P010LE as c_int
                || format == ff::AVPixelFormat::AV_PIX_FMT_YUV420P10LE as c_int
            {
                Layout::P010
            } else if format == ff::AVPixelFormat::AV_PIX_FMT_YUV420P as c_int
                || format == ff::AVPixelFormat::AV_PIX_FMT_YUVJ420P as c_int
            {
                Layout::I420
            } else if format == ff::AVPixelFormat::AV_PIX_FMT_YUV444P as c_int {
                Layout::I444
            } else {
                bail!("unsupported picture format {format} (expected NV12, P010, or planar YUV)");
            };
            let (cw, ch) = layout.chroma_size((w as u32, h as u32));
            let (cw, ch) = (cw as usize, ch as usize);
            let planes = match layout {
                Layout::Nv12 => vec![copy(0, w, h), copy(1, cw * 2, ch)],
                Layout::P010 if format == ff::AVPixelFormat::AV_PIX_FMT_YUV420P10LE as c_int => {
                    planar_10_to_p010(copy(0, w * 2, h), copy(1, cw * 2, ch), copy(2, cw * 2, ch))
                }
                Layout::P010 => vec![copy(0, w * 2, h), copy(1, cw * 4, ch)],
                Layout::I420 | Layout::I444 => {
                    vec![copy(0, w, h), copy(1, cw, ch), copy(2, cw, ch)]
                }
            };
            if src == self.sw {
                ff::av_frame_unref(self.sw);
            }
            if layout == Layout::P010 {
                self.hdr_luminance.update(self.frame);
            }
            Ok(Picture {
                width: w as u32,
                height: h as u32,
                layout,
                planes,
                hdr_luminance: self.hdr_luminance,
                decoded_us: 0,
                capture_us: 0,
            })
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            ff::av_frame_free(&mut self.frame);
            ff::av_frame_free(&mut self.sw);
            ff::av_packet_free(&mut self.pkt);
            ff::avcodec_free_context(&mut self.ctx);
        }
    }
}

fn planar_10_to_p010(mut y: Vec<u8>, u: Vec<u8>, v: Vec<u8>) -> Vec<Vec<u8>> {
    let to_p010 = |bytes: &[u8]| (u16::from_le_bytes([bytes[0], bytes[1]]) << 6).to_le_bytes();
    for value in y.as_chunks_mut::<2>().0 {
        *value = to_p010(value);
    }
    let mut uv = Vec::with_capacity(u.len() + v.len());
    for (u, v) in u.as_chunks::<2>().0.iter().zip(v.as_chunks::<2>().0) {
        uv.extend_from_slice(&to_p010(u));
        uv.extend_from_slice(&to_p010(v));
    }
    vec![y, uv]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lossless_h264_444_preserves_chroma_at_single_pixel_edges() {
        // One limited-range BT.709 frame encoded with libx264 at QP 0.
        let packet = include_bytes!("../tests/fixtures/chroma-444.h264");
        let mut decoder = Decoder::new(Codec::H264, false).unwrap();
        let frame = decoder.decode(packet).unwrap().unwrap();
        assert_eq!(
            (frame.width, frame.height, frame.layout),
            (16, 16, Layout::I444)
        );
        assert_eq!(frame.planes[0], vec![128; 256]);
        assert_eq!(frame.planes[1], [64, 192].repeat(128));
        assert_eq!(frame.planes[2], [192, 64].repeat(128));
    }

    #[test]
    fn lossless_main10_preserves_each_luma_step_in_p010() {
        // A lossless limited-range BT.709 ramp from 64 to 940, with neutral chroma.
        let packet = include_bytes!("../tests/fixtures/gradient-10bit.hevc");
        let mut decoder = Decoder::new(Codec::Hevc, false).unwrap();
        let frame = decoder.decode(packet).unwrap().unwrap();
        assert_eq!(
            (frame.width, frame.height, frame.layout),
            (878, 64, Layout::P010)
        );
        for (x, word) in frame.planes[0][..878 * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .enumerate()
        {
            assert_eq!(
                u16::from_le_bytes([word[0], word[1]]),
                (64 + x.min(876) as u16) << 6
            );
        }
        assert!(
            frame.planes[1]
                .as_chunks::<2>()
                .0
                .iter()
                .all(|word| *word == [0, 128])
        );
    }
}
