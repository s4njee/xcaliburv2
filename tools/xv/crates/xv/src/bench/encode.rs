//! A software encoder for the benchmark's generated frames.

use std::ptr;
use std::slice;

use anyhow::{Result, ensure};
use ffmpeg_sys_next as ff;

use super::{MARKERS, Scenario, scene};

pub(super) const MARKER_SIZE: usize = 32;

pub(super) struct Encoder {
    ctx: *mut ff::AVCodecContext,
    frame: *mut ff::AVFrame,
    packet: *mut ff::AVPacket,
    width: usize,
    height: usize,
    pts: i64,
}

impl Encoder {
    pub(super) fn new(width: u32, height: u32, fps: u32) -> Result<Self> {
        // All allocations are owned by `encoder`, including on an early return.
        unsafe {
            let codec = ff::avcodec_find_encoder_by_name(c"libx264".as_ptr());
            ensure!(!codec.is_null(), "xv bench needs FFmpeg with libx264");
            let encoder = Self {
                ctx: ff::avcodec_alloc_context3(codec),
                frame: ff::av_frame_alloc(),
                packet: ff::av_packet_alloc(),
                width: width as usize,
                height: height as usize,
                pts: 0,
            };
            ensure!(
                !encoder.ctx.is_null() && !encoder.frame.is_null() && !encoder.packet.is_null(),
                "allocating benchmark encoder"
            );
            let ctx = &mut *encoder.ctx;
            ctx.width = width as i32;
            ctx.height = height as i32;
            ctx.pix_fmt = ff::AVPixelFormat::AV_PIX_FMT_YUV420P;
            ctx.time_base = ff::AVRational {
                num: 1,
                den: fps as i32,
            };
            ctx.framerate = ff::AVRational {
                num: fps as i32,
                den: 1,
            };
            ctx.gop_size = fps as i32;
            ctx.thread_count = 1;
            check(
                ff::av_opt_set(ctx.priv_data, c"preset".as_ptr(), c"ultrafast".as_ptr(), 0),
                "select x264 preset",
            )?;
            check(
                ff::av_opt_set(ctx.priv_data, c"tune".as_ptr(), c"zerolatency".as_ptr(), 0),
                "select x264 tune",
            )?;
            check(
                ff::avcodec_open2(encoder.ctx, codec, ptr::null_mut()),
                "open x264",
            )?;

            let frame = &mut *encoder.frame;
            frame.width = ctx.width;
            frame.height = ctx.height;
            frame.format = ctx.pix_fmt as i32;
            check(
                ff::av_frame_get_buffer(encoder.frame, 32),
                "allocate benchmark frame",
            )?;
            Ok(encoder)
        }
    }

    pub(super) fn frame(
        &mut self,
        scenario: Scenario,
        phase: usize,
        markers: u8,
        keyframe: bool,
    ) -> Result<(Vec<u8>, bool)> {
        unsafe {
            check(
                ff::av_frame_make_writable(self.frame),
                "make benchmark frame writable",
            )?;
            let frame = &mut *self.frame;
            let stride = frame.linesize[0] as usize;
            let y_plane = slice::from_raw_parts_mut(frame.data[0], self.height * stride);
            for (y, row) in y_plane.chunks_exact_mut(stride).enumerate() {
                scene::draw(scenario, phase, y, &mut row[..self.width]);
                if scenario.sends_input() && y < MARKER_SIZE {
                    for (bit, cell) in row[..MARKERS * MARKER_SIZE]
                        .as_chunks_mut::<MARKER_SIZE>()
                        .0
                        .iter_mut()
                        .enumerate()
                    {
                        cell.fill(if markers & (1 << bit) != 0 { 224 } else { 32 });
                    }
                }
            }
            for plane in 1..=2 {
                let size = self.height / 2 * frame.linesize[plane] as usize;
                ptr::write_bytes(frame.data[plane], 128, size);
            }
            frame.pts = self.pts;
            self.pts += 1;
            frame.pict_type = if keyframe {
                ff::AVPictureType::AV_PICTURE_TYPE_I
            } else {
                ff::AVPictureType::AV_PICTURE_TYPE_NONE
            };
            check(
                ff::avcodec_send_frame(self.ctx, self.frame),
                "encode benchmark frame",
            )?;
            check(
                ff::avcodec_receive_packet(self.ctx, self.packet),
                "read benchmark packet",
            )?;
            let packet = &*self.packet;
            let data = slice::from_raw_parts(packet.data, packet.size as usize).to_vec();
            let key = packet.flags & ff::AV_PKT_FLAG_KEY != 0;
            ff::av_packet_unref(self.packet);
            Ok((data, key))
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            ff::av_packet_free(&mut self.packet);
            ff::av_frame_free(&mut self.frame);
            ff::avcodec_free_context(&mut self.ctx);
        }
    }
}

fn check(code: i32, operation: &str) -> Result<()> {
    if code < 0 {
        let mut error = [0; 128];
        unsafe {
            ff::av_strerror(code, error.as_mut_ptr(), error.len());
            let detail = std::ffi::CStr::from_ptr(error.as_ptr()).to_string_lossy();
            anyhow::bail!("{operation}: {detail}");
        }
    }
    Ok(())
}
