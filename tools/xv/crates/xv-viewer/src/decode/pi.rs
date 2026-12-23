//! Raspberry Pi V4L2 Request HEVC output. Scanout borrows the FFmpeg surface until the flip ends.

use std::ffi::c_int;
use std::os::fd::RawFd;

use anyhow::{Context, Result, ensure};
use ffmpeg_sys_next as ff;
use streetlight_client_core::Codec;

use super::{Decoder, Hw};

pub fn available() -> bool {
    super::ffmpeg_hardware_support(Codec::Hevc, ff::AVHWDeviceType::AV_HWDEVICE_TYPE_DRM)
        && std::fs::read_dir("/sys/class/video4linux").is_ok_and(|devices| {
            devices.flatten().any(|device| {
                std::fs::read_to_string(device.path().join("name"))
                    .is_ok_and(|name| name.trim() == "rpi-hevc-dec")
            })
        })
}

pub(super) unsafe extern "C" fn pick_drm_prime(
    _: *mut ff::AVCodecContext,
    mut offered: *const ff::AVPixelFormat,
) -> ff::AVPixelFormat {
    unsafe {
        while *offered != ff::AVPixelFormat::AV_PIX_FMT_NONE {
            if *offered == ff::AVPixelFormat::AV_PIX_FMT_DRM_PRIME {
                return *offered;
            }
            offered = offered.add(1);
        }
    }
    ff::AVPixelFormat::AV_PIX_FMT_NONE
}

pub struct RequestDecoder(Decoder);

impl RequestDecoder {
    pub fn new(node: &str) -> Result<Self> {
        ensure!(
            available(),
            "V4L2 Request HEVC requires rpi-hevc-dec and a Raspberry Pi FFmpeg build"
        );
        unsafe { Decoder::open(Codec::Hevc, Some(Hw::Drm(node)), true).map(Self) }
    }

    pub fn decode(&mut self, unit: &[u8]) -> Result<Option<Picture>> {
        self.0
            .decode_with(unit, |decoder| unsafe { Picture::new(decoder.frame) })
    }
}

pub const NV12: u32 = u32::from_le_bytes(*b"NV12");

#[derive(Clone, Copy)]
pub struct Plane {
    pub fd: RawFd,
    pub offset: u32,
    pub pitch: u32,
}

pub struct Picture {
    pub size: (u32, u32),
    pub modifier: u64,
    pub planes: [Plane; 2],
    frame: *mut ff::AVFrame,
}

// The cloned AVFrame owns refcounted, immutable DMA-BUF surfaces. The KMS thread only imports
// them for reading and releases the frame after replacing it on the display.
unsafe impl Send for Picture {}

impl Picture {
    unsafe fn new(frame: *const ff::AVFrame) -> Result<Self> {
        let frame = unsafe { frame.as_ref() }.context("empty FFmpeg frame")?;
        ensure!(
            frame.format == ff::AVPixelFormat::AV_PIX_FMT_DRM_PRIME as c_int,
            "V4L2 Request decoder did not return DRM PRIME"
        );
        let descriptor = unsafe { frame.data[0].cast::<ff::AVDRMFrameDescriptor>().as_ref() }
            .context("DRM PRIME frame has no descriptor")?;
        ensure!(
            (1..=descriptor.objects.len() as c_int).contains(&descriptor.nb_objects),
            "invalid number of DRM PRIME objects"
        );
        let layer = &descriptor.layers[0];
        ensure!(
            descriptor.nb_layers == 1 && layer.format == NV12 && layer.nb_planes == 2,
            "the direct display requires an NV12 DRM PRIME surface"
        );
        let mut modifier = None;
        let mut plane = |index: usize| -> Result<Plane> {
            let plane = &layer.planes[index];
            ensure!(
                (0..descriptor.nb_objects).contains(&plane.object_index),
                "invalid DRM PRIME plane object"
            );
            let object = &descriptor.objects[plane.object_index as usize];
            let offset = u32::try_from(plane.offset)?;
            let pitch = u32::try_from(plane.pitch)?;
            ensure!(
                object.fd >= 0 && pitch > 0 && (offset as usize) < object.size,
                "invalid DRM PRIME plane bounds"
            );
            ensure!(
                modifier.is_none_or(|m| m == object.format_modifier),
                "NV12 planes disagree on their DRM modifier"
            );
            modifier = Some(object.format_modifier);
            Ok(Plane {
                fd: object.fd,
                offset,
                pitch,
            })
        };
        let planes = [plane(0)?, plane(1)?];
        ensure!(
            frame.width > 0 && frame.height > 0 && frame.width % 2 == 0 && frame.height % 2 == 0,
            "invalid NV12 frame dimensions"
        );
        let owned = unsafe { ff::av_frame_clone(frame) };
        ensure!(!owned.is_null(), "could not retain DRM PRIME frame");
        Ok(Self {
            size: (frame.width as u32, frame.height as u32),
            modifier: modifier.unwrap(),
            planes,
            frame: owned,
        })
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe { ff::av_frame_free(&mut self.frame) };
    }
}
