//! Video decode with FFmpeg (XV-801): VA-API where a driver opens, otherwise software.
//!
//! Hardware frames are copied back to system memory as NV12 and uploaded by the renderer; zero
//! copy is XV-805. Software decode uses slice threads only, so it never holds frames back.
//! A Raspberry Pi 5 has no H.264 hardware decoder and uses the software path.

use std::ffi::{CStr, CString, c_int};
use std::ptr;

use anyhow::{Result, bail};
use ffmpeg_sys_next as ff;
use streetlight_client_core::Codec;

/// How a picture's chroma is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Y plane, then interleaved UV at half size.
    Nv12,
    /// Y, U and V planes, U and V at half size.
    I420,
}

/// A decoded picture in tightly packed planes.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub layout: Layout,
    pub planes: Vec<Vec<u8>>,
    /// Local µs when the decoder finished it.
    pub decoded_us: u64,
    /// The host's capture time (low 32 bits), for latency.
    pub capture_us: u32,
}

pub struct Decoder {
    ctx: *mut ff::AVCodecContext,
    pkt: *mut ff::AVPacket,
    frame: *mut ff::AVFrame,
    sw: *mut ff::AVFrame,
    hardware: bool,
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
            {
                return *p;
            }
            p = p.add(1);
        }
        *fmts
    }
}

fn codec_name(codec: Codec) -> Result<&'static CStr> {
    Ok(match codec {
        Codec::H264 => c"h264",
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
    /// macOS.
    VideoToolbox,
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
        let mut tried = Vec::new();
        if hardware && cfg!(target_os = "linux") {
            for node in render_nodes() {
                match unsafe { Self::open(codec, Some(Hw::Vaapi(&node))) } {
                    Ok(d) => return Ok(d),
                    Err(e) => tried.push(format!("VA-API on {node}: {e:#}")),
                }
            }
        }
        if hardware && cfg!(target_os = "macos") {
            match unsafe { Self::open(codec, Some(Hw::VideoToolbox)) } {
                Ok(d) => return Ok(d),
                Err(e) => tried.push(format!("VideoToolbox: {e:#}")),
            }
        }
        match unsafe { Self::open(codec, None) } {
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

    unsafe fn open(codec: Codec, hw: Option<Hw>) -> Result<Self> {
        unsafe {
            let dec = ff::avcodec_find_decoder_by_name(codec_name(codec)?.as_ptr());
            if dec.is_null() {
                bail!("FFmpeg has no {codec:?} decoder");
            }
            let ctx = ff::avcodec_alloc_context3(dec);
            if let Some(hw) = hw {
                let (kind, name) = match hw {
                    Hw::Vaapi(node) => (
                        ff::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
                        Some(CString::new(node)?),
                    ),
                    Hw::VideoToolbox => (ff::AVHWDeviceType::AV_HWDEVICE_TYPE_VIDEOTOOLBOX, None),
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
                (*ctx).get_format = Some(pick_hardware);
                (*ctx).thread_count = 1;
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
                Some(Hw::VideoToolbox) => format!("{name} with VideoToolbox"),
                None => format!("{name} in software, {} threads", (*ctx).thread_count),
            };
            Ok(Self {
                ctx,
                pkt: ff::av_packet_alloc(),
                frame: ff::av_frame_alloc(),
                sw: ff::av_frame_alloc(),
                hardware: hw.is_some(),
                description,
            })
        }
    }

    /// Decodes one access unit; the newest finished picture, if any.
    pub fn decode(&mut self, au: &[u8]) -> Result<Option<Picture>> {
        unsafe {
            if ff::av_new_packet(self.pkt, au.len() as c_int) < 0 {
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
                out = Some(self.picture()?);
                ff::av_frame_unref(self.frame);
            }
            Ok(out)
        }
    }

    unsafe fn picture(&mut self) -> Result<Picture> {
        unsafe {
            let format = (*self.frame).format;
            let on_gpu = format == ff::AVPixelFormat::AV_PIX_FMT_VAAPI as c_int
                || format == ff::AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX as c_int;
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
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            let format = (*src).format;
            let copy = |plane: usize, row: usize, rows: usize| -> Vec<u8> {
                let stride = (*src).linesize[plane] as usize;
                let base = (*src).data[plane];
                let mut v = Vec::with_capacity(row * rows);
                for y in 0..rows {
                    v.extend_from_slice(std::slice::from_raw_parts(base.add(y * stride), row));
                }
                v
            };
            let (layout, planes) = if format == ff::AVPixelFormat::AV_PIX_FMT_NV12 as c_int {
                (Layout::Nv12, vec![copy(0, w, h), copy(1, cw * 2, ch)])
            } else if format == ff::AVPixelFormat::AV_PIX_FMT_YUV420P as c_int
                || format == ff::AVPixelFormat::AV_PIX_FMT_YUVJ420P as c_int
            {
                (
                    Layout::I420,
                    vec![copy(0, w, h), copy(1, cw, ch), copy(2, cw, ch)],
                )
            } else {
                bail!("unsupported picture format {format} (expected 4:2:0 8-bit)");
            };
            if src == self.sw {
                ff::av_frame_unref(self.sw);
            }
            Ok(Picture {
                width: w as u32,
                height: h as u32,
                layout,
                planes,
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
