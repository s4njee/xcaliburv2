//! Probe the same device API and FFmpeg decoder used by the viewer.
use std::sync::OnceLock;
use streetlight_proto::video_caps::VideoProfile;

use super::Hw;

pub struct HardwareDecoder {
    pub name: String,
    pub profiles: Vec<VideoProfile>,
    #[cfg(target_os = "linux")]
    node: String,
}

impl HardwareDecoder {
    pub(super) fn backend(&self) -> Hw<'_> {
        #[cfg(target_os = "linux")]
        return Hw::Vaapi(&self.node);
        #[cfg(target_os = "macos")]
        return Hw::VideoToolbox;
        #[cfg(windows)]
        return Hw::D3d11va;
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        unreachable!("this platform does not report a hardware decoder")
    }
}

pub fn hardware_decoders() -> &'static [HardwareDecoder] {
    static INVENTORY: OnceLock<Vec<HardwareDecoder>> = OnceLock::new();
    INVENTORY.get_or_init(|| {
        let mut devices = Vec::new();
        #[cfg(target_os = "linux")]
        for node in super::render_nodes() {
            match vaapi(&node) {
                Ok(profiles) => devices.push(HardwareDecoder {
                    name: format!("VA-API on {node}"),
                    profiles,
                    node,
                }),
                Err(error) => tracing::debug!(%node, %error, "VA-API decoder probe failed"),
            }
        }
        #[cfg(target_os = "macos")]
        devices.push(HardwareDecoder {
            name: "VideoToolbox".into(),
            profiles: videotoolbox(),
        });
        #[cfg(windows)]
        match d3d11() {
            Ok(profiles) => devices.push(HardwareDecoder {
                name: "D3D11VA on the default adapter".into(),
                profiles,
            }),
            Err(error) => tracing::debug!(%error, "D3D11VA decoder probe failed"),
        }
        for device in &mut devices {
            let backend = device.backend();
            let kind = backend.device_type();
            device
                .profiles
                .retain(|profile| super::ffmpeg_hardware_support(profile.codec(), kind));
        }
        devices.retain(|device| !device.profiles.is_empty());
        devices
    })
}

#[cfg(target_os = "linux")]
fn vaapi(node: &str) -> anyhow::Result<Vec<VideoProfile>> {
    use VideoProfile::*;
    use anyhow::ensure;
    use libloading::Library;
    use std::ffi::{c_int, c_void};
    use std::os::fd::AsRawFd;

    #[repr(C)]
    struct Attribute {
        kind: c_int,
        value: u32,
    }

    type Display = *mut c_void;
    // libva ABI constants from va/va.h. Check the render-target format in
    // addition to the profile, since AV1 Main covers both bit depths.
    const VLD: c_int = 1;
    const RT_FORMAT: c_int = 0;
    const YUV420: u32 = 0x0000_0001;
    const YUV420_10: u32 = 0x0000_0100;
    const NOT_SUPPORTED: u32 = 0x8000_0000;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(node)?;
    unsafe {
        let va = Library::new("libva.so.2")?;
        let drm = Library::new("libva-drm.so.2")?;
        let open = drm.get::<unsafe extern "C" fn(c_int) -> Display>(b"vaGetDisplayDRM")?;
        let init = va.get::<unsafe extern "C" fn(Display, *mut c_int, *mut c_int) -> c_int>(
            b"vaInitialize",
        )?;
        let close = va.get::<unsafe extern "C" fn(Display) -> c_int>(b"vaTerminate")?;
        let attrs =
            va.get::<unsafe extern "C" fn(Display, c_int, c_int, *mut Attribute, c_int) -> c_int>(
                b"vaGetConfigAttributes",
            )?;
        let display = open(file.as_raw_fd());
        ensure!(!display.is_null(), "libva did not open the render node");
        let (mut major, mut minor) = (0, 0);
        let status = init(display, &mut major, &mut minor);
        if status != 0 {
            close(display);
            anyhow::bail!("libva initialization failed ({status})");
        }
        let profiles = [
            (H264ConstrainedBaseline, 13, YUV420),
            (H264Main, 6, YUV420),
            (H264High, 7, YUV420),
            (HevcMain, 17, YUV420),
            (HevcMain10, 18, YUV420_10),
            (Av1Main8, 32, YUV420),
            (Av1Main10, 32, YUV420_10),
        ]
        .into_iter()
        .filter_map(|(profile, id, format)| {
            let mut attr = Attribute {
                kind: RT_FORMAT,
                value: 0,
            };
            (attrs(display, id, VLD, &mut attr, 1) == 0
                && attr.value & NOT_SUPPORTED == 0
                && attr.value & format != 0)
                .then_some(profile)
        })
        .collect();
        close(display);
        Ok(profiles)
    }
}

#[cfg(target_os = "macos")]
fn videotoolbox() -> Vec<VideoProfile> {
    use VideoProfile::*;
    #[link(name = "VideoToolbox", kind = "framework")]
    unsafe extern "C" {
        fn VTIsHardwareDecodeSupported(codec: u32) -> u8;
    }
    // The query confirms the codec. Limit it to the common 8-bit profiles
    // until VideoToolbox can be exercised with the exact 10-bit format.
    [
        (b"avc1", H264ConstrainedBaseline),
        (b"avc1", H264Main),
        (b"avc1", H264High),
        (b"hvc1", HevcMain),
        (b"av01", Av1Main8),
    ]
    .into_iter()
    .filter_map(|(tag, profile)| {
        (unsafe { VTIsHardwareDecodeSupported(u32::from_be_bytes(*tag)) } != 0).then_some(profile)
    })
    .collect()
}

#[cfg(windows)]
fn d3d11() -> anyhow::Result<Vec<VideoProfile>> {
    use VideoProfile::*;
    use anyhow::Context;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_FORMAT_P010};
    use windows::core::Interface;

    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
        let video = device
            .context("D3D11 did not return a device")?
            .cast::<ID3D11VideoDevice>()?;
        let available: Vec<_> = (0..video.GetVideoDecoderProfileCount())
            .filter_map(|index| video.GetVideoDecoderProfile(index).ok())
            .collect();
        let h264 = D3D11_DECODER_PROFILE_H264_VLD_NOFGT;
        Ok([
            (H264ConstrainedBaseline, h264, DXGI_FORMAT_NV12),
            (H264Main, h264, DXGI_FORMAT_NV12),
            (H264High, h264, DXGI_FORMAT_NV12),
            (
                HevcMain,
                D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
                DXGI_FORMAT_NV12,
            ),
            (
                HevcMain10,
                D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10,
                DXGI_FORMAT_P010,
            ),
            (
                Av1Main8,
                D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0,
                DXGI_FORMAT_NV12,
            ),
            (
                Av1Main10,
                D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0,
                DXGI_FORMAT_P010,
            ),
        ]
        .into_iter()
        .filter_map(|(profile, guid, format)| {
            (available.contains(&guid)
                && video
                    .CheckVideoDecoderFormat(&guid, format)
                    .is_ok_and(|supported| supported.as_bool()))
            .then_some(profile)
        })
        .collect())
    }
}
