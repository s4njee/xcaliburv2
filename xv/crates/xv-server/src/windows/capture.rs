use std::slice;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::{Context, Result, ensure};
use streetlight_proto::control::{ColorSpace, DisplayInfo};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, HMODULE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_ROTATE180,
    DXGI_MODE_ROTATION_ROTATE270,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIOutput, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutput6, IDXGIOutputDuplication,
};
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONULL, MonitorFromWindow};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::core::Interface;

use super::wide_name;
use super::window::Window;

// Eight 4K screens already exceed this bound. A distant monitor should not turn
// the empty space between screens into an unbounded frame allocation.
const MAX_DESKTOP_PIXELS: usize = 64 * 1024 * 1024;

pub struct Display {
    pub info: DisplayInfo,
    pub adapter: String,
    pub hdr_enabled: bool,
}

struct Output {
    display: Display,
    adapter: IDXGIAdapter1,
    output: IDXGIOutput,
    monitor: HMONITOR,
}

pub(super) struct Apartment;

impl Apartment {
    pub(super) fn enter() -> windows::core::Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

pub(super) struct DpiContext(DPI_AWARENESS_CONTEXT);

impl DpiContext {
    pub(super) fn enter() -> Self {
        // The saved context belongs to this calling thread.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for DpiContext {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

/// List active outputs and the DXGI adapters that own them.
pub fn displays() -> Result<Vec<Display>> {
    Ok(outputs()?
        .into_iter()
        .map(|output| output.display)
        .collect())
}

fn outputs() -> Result<Vec<Output>> {
    let _dpi = DpiContext::enter();
    // The bindings own the returned COM references. Enumeration stays on this thread.
    unsafe {
        let factory = CreateDXGIFactory1::<IDXGIFactory1>()?;
        let mut outputs = Vec::new();
        for index in 0.. {
            let adapter = match factory.EnumAdapters1(index) {
                Ok(adapter) => adapter,
                Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(error) => return Err(error.into()),
            };
            let adapter_name = wide_name(&adapter.GetDesc1()?.Description);
            for index in 0.. {
                let output = match adapter.EnumOutputs(index) {
                    Ok(output) => output,
                    Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(error) => return Err(error.into()),
                };
                let desc = output.GetDesc()?;
                if !desc.AttachedToDesktop.as_bool() {
                    continue;
                }
                let rect = desc.DesktopCoordinates;
                let Ok(width) = u32::try_from(i64::from(rect.right) - i64::from(rect.left)) else {
                    continue;
                };
                let Ok(height) = u32::try_from(i64::from(rect.bottom) - i64::from(rect.top)) else {
                    continue;
                };
                if width == 0 || height == 0 {
                    continue;
                }
                let rotation = match desc.Rotation {
                    DXGI_MODE_ROTATION_ROTATE90 => 90,
                    DXGI_MODE_ROTATION_ROTATE180 => 180,
                    DXGI_MODE_ROTATION_ROTATE270 => 270,
                    _ => 0,
                };
                let id = wide_name(&desc.DeviceName);
                let hdr_enabled = output
                    .cast::<IDXGIOutput6>()
                    .and_then(|output| output.GetDesc1())
                    .is_ok_and(|desc| {
                        desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
                    });
                outputs.push(Output {
                    display: Display {
                        info: DisplayInfo {
                            name: id.clone(),
                            id,
                            x: rect.left,
                            y: rect.top,
                            width,
                            height,
                            pixel_width: width,
                            pixel_height: height,
                            rotation,
                        },
                        adapter: adapter_name.clone(),
                        hdr_enabled,
                    },
                    adapter: adapter.clone(),
                    output,
                    monitor: desc.Monitor,
                });
            }
        }
        outputs.sort_by_key(|output| {
            let info = &output.display.info;
            (info.x != 0 || info.y != 0, info.y, info.x)
        });
        Ok(outputs)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Region {
    pub x: i32,
    pub y: i32,
    pub width: usize,
    pub height: usize,
}

pub(super) struct Desktop {
    outputs: Vec<MonitorCapture>,
    pub region: Region,
    pub pixels: Vec<u8>,
    pub format: PixelFormat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PixelFormat {
    Bgra8,
    ScRgb,
}

impl PixelFormat {
    pub fn bytes(self) -> usize {
        match self {
            Self::Bgra8 => 4,
            Self::ScRgb => 8,
        }
    }

    fn dxgi(self) -> DXGI_FORMAT {
        match self {
            Self::Bgra8 => DXGI_FORMAT_B8G8R8A8_UNORM,
            Self::ScRgb => DXGI_FORMAT_R16G16B16A16_FLOAT,
        }
    }

    fn graphics_capture(self) -> DirectXPixelFormat {
        match self {
            Self::Bgra8 => DirectXPixelFormat::B8G8R8A8UIntNormalized,
            Self::ScRgb => DirectXPixelFormat::R16G16B16A16Float,
        }
    }
}

impl Desktop {
    pub(super) fn probe_pattern(width: usize, height: usize) -> Self {
        let mut pixels = vec![0; width * height * 4 + 64];
        for (index, pixel) in pixels[..width * height * 4].chunks_exact_mut(4).enumerate() {
            let x = (index % width) as u8;
            let y = (index / width) as u8;
            pixel.copy_from_slice(&[x, y, x ^ y, 255]);
        }
        Self {
            outputs: Vec::new(),
            region: Region {
                x: 0,
                y: 0,
                width,
                height,
            },
            pixels,
            format: PixelFormat::Bgra8,
        }
    }

    pub(super) fn probe_hdr_pattern(width: usize, height: usize) -> Self {
        let format = PixelFormat::ScRgb;
        let mut pixels = vec![0; width * height * format.bytes() + 64];
        let bars = [0.0, 100.0, 400.0, 1000.0].map(|nits| {
            let [lo, hi] = half::f16::from_f32(nits / 80.0).to_le_bytes();
            [lo, hi, lo, hi, lo, hi, 0, 0x3c]
        });
        let stride = width * format.bytes();
        let (first, rest) = pixels[..height * stride].split_at_mut(stride);
        for (x, pixel) in first.chunks_exact_mut(format.bytes()).enumerate() {
            pixel.copy_from_slice(&bars[x * bars.len() / width]);
        }
        for row in rest.chunks_exact_mut(stride) {
            row.copy_from_slice(first);
        }
        Self {
            outputs: Vec::new(),
            region: Region {
                x: 0,
                y: 0,
                width,
                height,
            },
            pixels,
            format,
        }
    }

    pub(super) fn open(ids: &[String], color: ColorSpace) -> Result<Self> {
        let mut outputs = outputs()?;
        if ids.is_empty() {
            outputs.truncate(1);
        } else {
            outputs.retain(|output| ids.contains(&output.display.info.id));
            ensure!(
                outputs.len() == ids.len(),
                "a selected display is unavailable"
            );
        }
        let format = if color.bit_depth() == 10 {
            PixelFormat::ScRgb
        } else {
            PixelFormat::Bgra8
        };
        if format == PixelFormat::ScRgb {
            let active_hdr = outputs.iter().any(|output| output.display.hdr_enabled);
            if color == ColorSpace::Hdr10 {
                ensure!(
                    active_hdr,
                    "enable Windows HDR on a selected display to capture HDR10"
                );
            } else {
                ensure!(
                    !active_hdr,
                    "choose an SDR display for 10-bit BT.709 capture"
                );
            }
        }
        let display_info = || outputs.iter().map(|output| &output.display.info);
        let x = display_info()
            .map(|d| d.x)
            .min()
            .context("no active display")?;
        let y = display_info().map(|d| d.y).min().unwrap();
        let right = display_info()
            .map(|d| i64::from(d.x) + i64::from(d.width))
            .max()
            .unwrap();
        let bottom = display_info()
            .map(|d| i64::from(d.y) + i64::from(d.height))
            .max()
            .unwrap();
        let width = usize::try_from(right - i64::from(x))?;
        let height = usize::try_from(bottom - i64::from(y))?;
        let len = pixel_bytes(width, height, format)?;
        let outputs = outputs
            .into_iter()
            .map(|output| MonitorCapture::open(output, format))
            .collect::<Result<_>>()?;
        Ok(Self {
            outputs,
            region: Region {
                x,
                y,
                width,
                height,
            },
            // libswscale may read padding after the last scan line.
            pixels: vec![0; len + 64],
            format,
        })
    }

    pub(super) fn open_window(window: &Window, color: ColorSpace) -> Result<Self> {
        window.validate()?;
        let rect = window.region()?;
        let monitor = unsafe { MonitorFromWindow(window.hwnd(), MONITOR_DEFAULTTONULL) };
        let output = outputs()?
            .into_iter()
            .find(|output| output.monitor == monitor)
            .context("the shared window is off screen")?;
        let format = if color.bit_depth() == 10 {
            ensure!(
                output.display.hdr_enabled == (color == ColorSpace::Hdr10),
                "the window's monitor must match the requested HDR setting"
            );
            PixelFormat::ScRgb
        } else {
            PixelFormat::Bgra8
        };
        let (device, context) = d3d_device(&output.adapter)?;
        let factory = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item = unsafe { factory.CreateForWindow::<GraphicsCaptureItem>(window.hwnd()) }?;
        let size = item.Size()?;
        let width = usize::try_from(size.Width)?;
        let height = usize::try_from(size.Height)?;
        let len = pixel_bytes(width, height, format)?;
        let capture = GraphicsCapture::from_item(&device, item, format, true)?;
        let info = DisplayInfo {
            id: format!("window:{:?}", window.hwnd()),
            name: window.title.clone(),
            x: rect.x,
            y: rect.y,
            width: width as u32,
            height: height as u32,
            pixel_width: width as u32,
            pixel_height: height as u32,
            rotation: 0,
        };
        Ok(Self {
            outputs: vec![MonitorCapture {
                info,
                device,
                context,
                capture: Source::Graphics(capture),
                staging: None,
                has_frame: false,
                format,
            }],
            region: Region {
                width,
                height,
                ..rect
            },
            pixels: vec![0; len + 64],
            format,
        })
    }

    pub(super) fn move_window(&mut self, x: i32, y: i32) {
        let output = &mut self.outputs[0];
        output.info.x = x;
        output.info.y = y;
        self.region.x = x;
        self.region.y = y;
    }

    /// Poll every output so one still monitor cannot delay the others. Each output
    /// updates only its part of the combined desktop.
    pub(super) fn poll(&mut self) -> Result<bool> {
        let mut changed = false;
        for output in &mut self.outputs {
            if output.poll(&mut self.pixels, self.region)? {
                changed = true;
            }
        }
        Ok(changed && self.outputs.iter().all(|output| output.has_frame))
    }
}

fn pixel_bytes(width: usize, height: usize, format: PixelFormat) -> Result<usize> {
    let pixels = width
        .checked_mul(height)
        .context("desktop dimensions overflowed")?;
    ensure!(
        (1..=MAX_DESKTOP_PIXELS).contains(&pixels),
        "desktop region is too large"
    );
    Ok(pixels * format.bytes())
}

fn d3d_device(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    // The D3D device stays on the adapter owning the capture target.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    Ok((
        device.context("D3D11 returned no device")?,
        context.context("D3D11 returned no context")?,
    ))
}

struct MonitorCapture {
    info: DisplayInfo,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    capture: Source,
    staging: Option<ID3D11Texture2D>,
    has_frame: bool,
    format: PixelFormat,
}

enum Source {
    Duplication(IDXGIOutputDuplication),
    Graphics(GraphicsCapture),
}

impl MonitorCapture {
    fn open(output: Output, format: PixelFormat) -> Result<Self> {
        let info = output.display.info;
        let result = (|| -> Result<_> {
            let (device, context) = d3d_device(&output.adapter)?;
            unsafe {
                if format == PixelFormat::ScRgb {
                    let capture = GraphicsCapture::open(&device, output.monitor, format)?;
                    tracing::info!(output = %info.id, "Windows Graphics Capture opened in FP16 scRGB");
                    return Ok((device, context, Source::Graphics(capture)));
                }
                // Request the SDR format used by the rest of this pipeline. DXGI
                // can convert an exclusive game's scan-out surface to it.
                let duplication = output
                    .output
                    .cast::<IDXGIOutput5>()
                    .and_then(|output| {
                        output.DuplicateOutput1(&device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM])
                    })
                    .or_else(|_| {
                        output.output.cast::<IDXGIOutput1>()
                            .and_then(|output| output.DuplicateOutput(&device))
                    });
                let capture = match duplication {
                    Ok(duplication) => Source::Duplication(duplication),
                    Err(error) => {
                        tracing::debug!(output = %info.id, %error, "trying Windows Graphics Capture");
                        Source::Graphics(GraphicsCapture::open(&device, output.monitor, format)
                            .with_context(|| format!("Desktop Duplication failed: {error}"))?)
                    }
                };
                Ok((device, context, capture))
            }
        })()
        .with_context(|| format!("opening Windows capture for {}", info.id))?;
        let (device, context, capture) = result;
        Ok(Self {
            info,
            device,
            context,
            capture,
            staging: None,
            has_frame: false,
            format,
        })
    }

    fn poll(&mut self, canvas: &mut [u8], region: Region) -> Result<bool> {
        let capture = match &self.capture {
            Source::Graphics(capture) => {
                let Some(frame) = capture.poll()? else {
                    return Ok(false);
                };
                let size = frame.ContentSize()?;
                ensure!(
                    (size.Width, size.Height) == (self.info.width as i32, self.info.height as i32),
                    "Graphics Capture output changed size"
                );
                let interface = frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?;
                let texture = unsafe { interface.GetInterface::<ID3D11Texture2D>() }?;
                self.copy(&texture, canvas, region, 0)?;
                self.has_frame = true;
                return Ok(true);
            }
            Source::Duplication(capture) => capture.clone(),
        };
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut frame = None;
        match unsafe { capture.AcquireNextFrame(0, &mut info, &mut frame) } {
            Ok(()) => {}
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        let result = (|| -> Result<bool> {
            if info.LastPresentTime == 0 && self.has_frame {
                return Ok(false);
            }
            let texture = frame
                .context("DXGI returned no frame")?
                .cast::<ID3D11Texture2D>()?;
            self.copy(&texture, canvas, region, self.info.rotation)?;
            self.has_frame = true;
            Ok(true)
        })();
        // The surface is valid only until ReleaseFrame, even if copying failed.
        let released = unsafe { capture.ReleaseFrame() };
        let changed = result?;
        released?;
        Ok(changed)
    }

    fn copy(
        &mut self,
        texture: &ID3D11Texture2D,
        canvas: &mut [u8],
        region: Region,
        rotation: u16,
    ) -> Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        ensure!(
            desc.Format == self.format.dxgi(),
            "unexpected DXGI desktop pixel format"
        );
        let (width, height) = (desc.Width as usize, desc.Height as usize);
        pixel_bytes(width, height, self.format)?;
        let bytes = self.format.bytes();
        let (out_w, out_h) = (self.info.width as usize, self.info.height as usize);
        if matches!(rotation, 90 | 270) {
            ensure!(
                (height, width) == (out_w, out_h),
                "rotated output changed size"
            );
        } else {
            ensure!((width, height) == (out_w, out_h), "output changed size");
        }
        if self.staging.is_none() {
            desc.BindFlags = 0;
            desc.MiscFlags = 0;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            unsafe {
                self.device
                    .CreateTexture2D(&desc, None, Some(&mut self.staging))?
            };
        }
        let staging = self
            .staging
            .as_ref()
            .context("D3D11 returned no staging texture")?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context.CopyResource(staging, texture);
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }
        let pitch = mapped.RowPitch as usize;
        let result = if pitch < width * bytes || mapped.pData.is_null() {
            Err(anyhow::anyhow!("DXGI returned an invalid mapped image"))
        } else {
            // Only the active bytes of the last row are required. The texture
            // stays mapped for the lifetime of this slice.
            let source = unsafe {
                slice::from_raw_parts(
                    mapped.pData.cast::<u8>(),
                    pitch * (height - 1) + width * bytes,
                )
            };
            let offset_x = (self.info.x - region.x) as usize;
            let offset_y = (self.info.y - region.y) as usize;
            for y in 0..out_h {
                let start = ((offset_y + y) * region.width + offset_x) * bytes;
                let row = &mut canvas[start..start + out_w * bytes];
                if rotation == 0 {
                    row.copy_from_slice(&source[y * pitch..y * pitch + out_w * bytes]);
                    continue;
                }
                for (x, pixel) in row.chunks_exact_mut(bytes).enumerate() {
                    let (sx, sy) = match rotation {
                        90 => (y, height - 1 - x),
                        180 => (width - 1 - x, height - 1 - y),
                        270 => (width - 1 - y, x),
                        _ => unreachable!(),
                    };
                    let at = sy * pitch + sx * bytes;
                    pixel.copy_from_slice(&source[at..at + bytes]);
                }
            }
            Ok(())
        };
        unsafe { self.context.Unmap(staging, 0) };
        result
    }
}

struct GraphicsCapture {
    item: GraphicsCaptureItem,
    closed: Arc<AtomicBool>,
    close_token: i64,
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
}

impl GraphicsCapture {
    fn open(device: &ID3D11Device, monitor: HMONITOR, format: PixelFormat) -> Result<Self> {
        let factory = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item = unsafe { factory.CreateForMonitor::<GraphicsCaptureItem>(monitor) }?;
        Self::from_item(device, item, format, false)
    }

    fn from_item(
        device: &ID3D11Device,
        item: GraphicsCaptureItem,
        format: PixelFormat,
        window: bool,
    ) -> Result<Self> {
        ensure!(
            GraphicsCaptureSession::IsSupported()?,
            "Windows Graphics Capture is unavailable"
        );
        let device = device.cast::<IDXGIDevice>()?;
        let device =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&device) }?.cast::<IDirect3DDevice>()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &device,
            format.graphics_capture(),
            2,
            item.Size()?,
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        if window {
            session.SetIsCursorCaptureEnabled(false)?;
            if let Err(error) = session.SetIncludeSecondaryWindows(false)
                && error.code() != E_NOINTERFACE
            {
                return Err(error.into());
            }
        }
        let closed = Arc::new(AtomicBool::new(false));
        let on_close = closed.clone();
        let close_token = item.Closed(&TypedEventHandler::new(move |_, _| {
            on_close.store(true, Ordering::Release);
            Ok(())
        }))?;
        let capture = Self {
            item,
            closed,
            close_token,
            session,
            pool,
        };
        capture.session.StartCapture()?;
        Ok(capture)
    }

    fn poll(&self) -> Result<Option<Direct3D11CaptureFrame>> {
        ensure!(
            !self.closed.load(Ordering::Acquire),
            "Windows closed the capture target"
        );
        match self.pool.TryGetNextFrame() {
            Ok(frame) => Ok(Some(frame)),
            // The WinRT projection converts an empty (null) frame into E_POINTER.
            Err(error) if error.code() == E_POINTER => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

impl Drop for GraphicsCapture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
        let _ = self.item.RemoveClosed(self.close_token);
    }
}
