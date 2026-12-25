//! Drawing decoded pictures with wgpu, fitted to the window with black bars.

use std::str::FromStr;
use std::sync::Arc;

use anyhow::{Context, Result};
use streetlight_proto::control::ColorSpace;
use winit::window::Window;

use crate::decode::{HdrLuminance, Layout, Picture};

const SHADER: &str = r#"
struct Params { planar: u32, linearize: u32, p010: u32, dither: u32, crop: vec4<f32>, output: vec4<u32> };
@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var u_tex: texture_2d<f32>;
@group(0) @binding(2) var v_tex: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;
@group(0) @binding(4) var<uniform> params: Params;

struct Out { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> Out {
    // One triangle that covers the viewport.
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: Out;
    o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(p.x, 1.0 - p.y);
    return o;
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// The bytes of each P010 word occupy two ordinary UNORM channels. Decode
// their linear combination after sampling, so filtering preserves all 10 bits.
fn p010_code(bytes: vec2<f32>) -> f32 {
    return dot(bytes, vec2<f32>(255.0, 65280.0)) / 64.0;
}

fn bayer2(p: vec2<u32>) -> u32 {
    return 2u * (p.x ^ p.y) + p.y;
}

// ST 2084 decoded to linear light with 1.0 at 10,000 cd/m².
fn pq_to_linear(pq: vec3<f32>) -> vec3<f32> {
    let m1 = 2610.0 / 16384.0;
    let m2 = 2523.0 / 32.0;
    let c1 = 3424.0 / 4096.0;
    let p = pow(pq, vec3<f32>(1.0 / m2));
    return pow(max(p - c1, vec3<f32>(0.0)) / (2413.0 / 128.0 - (2392.0 / 128.0) * p), vec3<f32>(1.0 / m1));
}

fn linear_to_pq(value: f32) -> f32 {
    let p = pow(value, 2610.0 / 16384.0);
    return pow((3424.0 / 4096.0 + (2413.0 / 128.0) * p) / (1.0 + (2392.0 / 128.0) * p), 2523.0 / 32.0);
}

fn rec2020_to_rec709(rgb: vec3<f32>) -> vec3<f32> {
    return mat3x3<f32>(vec3<f32>(1.660491, -0.124550, -0.018151),
                       vec3<f32>(-0.587641, 1.132900, -0.100579),
                       vec3<f32>(-0.072850, -0.008349, 1.118730)) * rgb;
}

// BT.2390 display-to-display EETF on luminance, with a 100 cd/m² SDR
// reference white. Preserve chromaticity through the highlight roll-off.
fn tone_map(linear2020: vec3<f32>) -> vec3<f32> {
    let source_black = bitcast<f32>(params.output.y);
    let source_range = bitcast<f32>(params.output.z);
    let max_lum = bitcast<f32>(params.output.w);
    let y = dot(linear2020, vec3<f32>(0.2627, 0.6780, 0.0593));
    let e1 = clamp((linear_to_pq(y) - source_black) / source_range, 0.0, 1.0);
    let knee = 1.5 * max_lum - 0.5;
    var e2 = e1;
    if (e1 > knee && max_lum < 1.0) {
        let t = (e1 - knee) / (1.0 - knee);
        let t2 = t * t;
        let t3 = t2 * t;
        e2 = (2.0 * t3 - 3.0 * t2 + 1.0) * knee
           + (t3 - 2.0 * t2 + t) * (1.0 - knee)
           + (-2.0 * t3 + 3.0 * t2) * max_lum;
    }
    let inv = 1.0 - e2;
    let target_black = -source_black / source_range;
    let e3 = e2 + target_black * inv * inv * inv * inv;
    let mapped = clamp(pq_to_linear(vec3<f32>(max(e3 * source_range + source_black, 0.0))).r * 100.0, 0.0, 1.0);
    let rgb = rec2020_to_rec709(linear2020) * (mapped / max(y, 1e-8));
    // Compress out-of-gamut Rec.709 colors toward their mapped luminance.
    let rgb_min = min(min(rgb.r, rgb.g), rgb.b);
    let rgb_max = max(max(rgb.r, rgb.g), rgb.b);
    let saturation = min(1.0, min(mapped / max(mapped - rgb_min, 1e-6),
                                  (1.0 - mapped) / max(rgb_max - mapped, 1e-6)));
    return clamp(mix(vec3<f32>(mapped), rgb, saturation), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn to_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(rgb, vec3<f32>(1.0 / 2.4)) - 0.055, 12.92 * rgb, rgb <= vec3<f32>(0.0031308));
}

fn sdr_output(encoded: vec3<f32>, position: vec2<f32>) -> vec4<f32> {
    var rgb = encoded;
    if (params.dither == 1u) {
        let pixel = vec2<u32>(position);
        let low = pixel & vec2<u32>(1u);
        let high = (pixel >> vec2<u32>(1u)) & vec2<u32>(1u);
        let threshold = f32(4u * bayer2(low) + bayer2(high));
        rgb += vec3<f32>((threshold - 7.5) / (16.0 * 255.0));
    }
    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    if (params.linearize == 1u) {
        rgb = to_linear(rgb);
    }
    return vec4<f32>(rgb, 1.0);
}

// An image xv draws itself, at SDR brightness.
fn drawn(rgb: vec3<f32>, position: vec2<f32>) -> vec4<f32> {
    if (params.output.x == 1u) {
        let linear = to_linear(rgb) / 100.0;
        return vec4<f32>(linear_to_pq(linear.r), linear_to_pq(linear.g), linear_to_pq(linear.b), 1.0);
    }
    if (params.output.x == 2u) {
        return vec4<f32>(to_linear(rgb) * 1.25, 1.0);
    }
    return sdr_output(rgb, position);
}

@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    let sample_at = params.crop.xy + in.uv * params.crop.zw;
    // 4 is a premultiplied RGBA image such as the host’s pointer or an opaque menu.
    if (params.planar == 4u) {
        let shape = textureSample(y_tex, samp, sample_at);
        let rgb = clamp(shape.rgb / max(shape.a, 0.001), vec3<f32>(0.0), vec3<f32>(1.0));
        return vec4<f32>(drawn(rgb, in.pos.xy).rgb * shape.a, shape.a);
    }
    let y = textureSample(y_tex, samp, sample_at).rg;
    // 2 is the grey menu, 3 the overlay with full-range colour. Both are at SDR brightness.
    if (params.planar == 2u || params.planar == 3u) {
        var rgb = vec3<f32>(y.r);
        if (params.planar == 3u) {
            let chroma = textureSample(u_tex, samp, sample_at).rg - vec2<f32>(128.0 / 255.0);
            rgb = clamp(rgb + vec3<f32>(1.5748 * chroma.g, -0.1873 * chroma.r - 0.4681 * chroma.g,
                                        1.8556 * chroma.r), vec3<f32>(0.0), vec3<f32>(1.0));
        }
        return drawn(rgb, in.pos.xy);
    }
    let uv = textureSample(u_tex, samp, sample_at);
    var yy: f32;
    var pb: f32;
    var pr: f32;
    // Limited-range video code values, shared by BT.709 SDR and BT.2020 HDR.
    if (params.p010 == 1u) {
        yy = (p010_code(y) - 64.0) / 876.0;
        pb = (p010_code(uv.rg) - 512.0) / 896.0;
        pr = (p010_code(uv.ba) - 512.0) / 896.0;
    } else {
        var cr = uv.g;
        if (params.planar == 1u) {
            cr = textureSample(v_tex, samp, sample_at).r;
        }
        yy = (y.r * 255.0 - 16.0) / 219.0;
        pb = (uv.r * 255.0 - 128.0) / 224.0;
        pr = (cr * 255.0 - 128.0) / 224.0;
    }
    if (params.output.x != 0u) {
        let pq = clamp(vec3<f32>(yy + 1.4746 * pr, yy - 0.164553 * pb - 0.571353 * pr,
                                 yy + 1.8814 * pb), vec3<f32>(0.0), vec3<f32>(1.0));
        if (params.output.x == 1u) {
            return vec4<f32>(pq, 1.0);
        }
        let linear2020 = pq_to_linear(pq);
        if (params.output.x == 3u) {
            return sdr_output(to_srgb(tone_map(linear2020)), in.pos.xy);
        }
        // scRGB is linear Rec.709 with a value of 1.0 at 80 cd/m². Signed
        // components outside the Rec.709 gamut must survive the conversion.
        let scrgb = rec2020_to_rec709(linear2020) * (10000.0 / 80.0);
        return vec4<f32>(scrgb, 1.0);
    }
    let rgb = vec3<f32>(yy + 1.5748 * pr, yy - 0.1873 * pb - 0.4681 * pr, yy + 1.8556 * pb);
    return sdr_output(rgb, in.pos.xy);
}
"#;

struct Planes {
    size: (u32, u32),
    layout: Layout,
    textures: Vec<wgpu::Texture>,
    bind: wgpu::BindGroup,
}

/// The host's pointer (P2.2), drawn over a picture that lacks it.
struct Cursor {
    shape: u32,
    texture: wgpu::Texture,
    bind: wgpu::BindGroup,
    spot: Spot,
}

/// A pointer's size and place, in pixels of the stream's `source`.
#[derive(Clone, Copy, Default)]
struct Spot {
    size: (u32, u32),
    hotspot: (i32, i32),
    at: (i32, i32),
    source: (u32, u32),
}

#[derive(Clone, Copy)]
pub(crate) enum Chrome {
    Bar,
    Connection,
    Reconnect,
    Menu,
    Hint,
}

struct Layer {
    planes: Planes,
    visible: bool,
    rect: Rect,
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    crop: Option<[f32; 4]>,
    scaling: Scaling,
    luminance: HdrLuminance,
    planes: Option<Planes>,
    menu: Option<Planes>,
    menu_visible: bool,
    chrome: [Option<Layer>; 5],
    dim: Option<Planes>,
    dimmed: bool,
    top_inset: u32,
    overlay: Option<Planes>,
    overlay_visible: bool,
    cursor: Option<Cursor>,
    cursor_visible: bool,
    cursor_pipeline: wgpu::RenderPipeline,
    present_modes: Vec<wgpu::PresentMode>,
    vsync: Option<Vsync>,
    output: OutputEncoding,
    pub description: String,
    pub(crate) adapter: xv_ctl::viewer::GraphicsAdapter,
}

const PARAMS_SIZE: u64 = 48;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputEncoding {
    Sdr,
    Pq,
    ScRgb,
    ToneMapped,
}

fn hdr_target(
    caps: &wgpu::SurfaceCapabilities,
    display: &wgpu::DisplayHdrInfo,
) -> Result<(wgpu::TextureFormat, wgpu::SurfaceColorSpace, OutputEncoding)> {
    use wgpu::{SurfaceColorSpace as Color, SurfaceColorSpaces as Colors, TextureFormat as Format};
    // Metal reports both live and potential headroom. The live value can stay
    // at 1 until an EDR layer is active on the screen.
    let supports_hdr = if cfg!(target_os = "macos") {
        display
            .headroom
            .and_then(|headroom| headroom.potential)
            .map(|value| value > 1.0)
    } else {
        display.coarse.and_then(|coarse| coarse.high_dynamic_range)
    };
    anyhow::ensure!(
        supports_hdr != Some(false),
        "the viewer's display has no active HDR output"
    );
    let pq_formats = if cfg!(target_os = "macos") {
        [Format::Rgba16Float, Format::Rgb10a2Unorm]
    } else {
        [Format::Rgb10a2Unorm, Format::Rgba16Float]
    };
    for format in pq_formats {
        if caps.color_spaces(format).contains(Colors::BT2100_PQ) {
            return Ok((format, Color::Bt2100Pq, OutputEncoding::Pq));
        }
    }
    if !cfg!(target_os = "macos")
        && caps
            .color_spaces(Format::Rgba16Float)
            .contains(Colors::EXTENDED_SRGB_LINEAR)
    {
        return Ok((
            Format::Rgba16Float,
            Color::ExtendedSrgbLinear,
            OutputEncoding::ScRgb,
        ));
    }
    anyhow::bail!("the window system offers no compatible HDR surface")
}

fn open_gpu(window: Arc<Window>, hdr: bool) -> Result<(wgpu::Surface<'static>, wgpu::Adapter)> {
    let mut desc =
        wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(window.clone()));
    if hdr {
        #[cfg(target_os = "linux")]
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            anyhow::ensure!(
                matches!(
                    window.window_handle()?.as_raw(),
                    RawWindowHandle::Wayland(_)
                ),
                "HDR playback on Linux requires a Wayland session"
            );
            desc.backends &= wgpu::Backends::VULKAN;
        }
        #[cfg(windows)]
        {
            desc.backends &= wgpu::Backends::DX12;
        }
        #[cfg(target_os = "macos")]
        {
            desc.backends &= wgpu::Backends::METAL;
        }
    }
    anyhow::ensure!(
        !desc.backends.is_empty(),
        "no requested graphics backend can draw this window"
    );
    let instance = wgpu::Instance::new(desc);
    let surface = instance
        .create_surface(window)
        .context("cannot draw into the window")?;
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: Some(&surface),
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .context("no GPU adapter can draw this window")?;
    Ok((surface, adapter))
}

/// How the picture fits a window of another size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scaling {
    /// All of it, with bars where the shapes differ.
    #[default]
    Fit,
    /// No bars: the edges that do not fit are cut off.
    Fill,
    /// One pixel for each pixel, centred.
    Actual,
}

impl Scaling {
    pub fn name(self) -> &'static str {
        match self {
            Self::Fit => "fit",
            Self::Fill => "fill",
            Self::Actual => "actual",
        }
    }

    pub(crate) fn next(self) -> Self {
        match self {
            Self::Fit => Self::Fill,
            Self::Fill => Self::Actual,
            Self::Actual => Self::Fit,
        }
    }
}

impl FromStr for Scaling {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        [Self::Fit, Self::Fill, Self::Actual]
            .into_iter()
            .find(|scaling| scaling.name() == value)
            .ok_or("expected fit, fill or actual")
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Vsync {
    On,
    Off,
    Vrr,
}

impl FromStr for Vsync {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "on" => Ok(Self::On),
            "off" => Ok(Self::Off),
            "vrr" => Ok(Self::Vrr),
            _ => Err("expected on, off or vrr"),
        }
    }
}

fn select_present_mode(
    supported: &[wgpu::PresentMode],
    immediate: bool,
    vsync: Option<Vsync>,
) -> wgpu::PresentMode {
    use wgpu::PresentMode::{Fifo, Immediate, Mailbox};
    let preferences: &[_] = match vsync {
        Some(Vsync::On | Vsync::Vrr) => &[Fifo],
        Some(Vsync::Off) => &[Immediate, Mailbox, Fifo],
        None if immediate => &[Immediate, Mailbox, Fifo],
        None => &[Mailbox, Fifo],
    };
    preferences
        .iter()
        .copied()
        .find(|mode| supported.contains(mode))
        .unwrap_or(supported[0])
}

fn choose_format(formats: &[wgpu::TextureFormat], ten_bit: bool) -> wgpu::TextureFormat {
    if ten_bit && formats.contains(&wgpu::TextureFormat::Rgb10a2Unorm) {
        return wgpu::TextureFormat::Rgb10a2Unorm;
    }
    formats
        .iter()
        .copied()
        .find(|f| !f.has_srgb_suffix())
        .unwrap_or(formats[0])
}

fn plane_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("planes"),
        entries: &[
            texture_entry(0),
            texture_entry(1),
            texture_entry(2),
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    })
}
fn yuv_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("yuv"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("yuv"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("yuv"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}
fn make_planes(
    device: &wgpu::Device,
    plane_layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    params: &wgpu::Buffer,
    size: (u32, u32),
    layout: Layout,
) -> Planes {
    let (cw, ch) = layout.chroma_size(size);
    let texture = |label, w, h, format| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let textures = match layout {
        Layout::Nv12 => vec![
            texture("y", size.0, size.1, wgpu::TextureFormat::R8Unorm),
            texture("uv", cw, ch, wgpu::TextureFormat::Rg8Unorm),
            texture("unused", 1, 1, wgpu::TextureFormat::R8Unorm),
        ],
        Layout::P010 => vec![
            texture("y words", size.0, size.1, wgpu::TextureFormat::Rg8Unorm),
            texture("uv words", cw, ch, wgpu::TextureFormat::Rgba8Unorm),
            texture("unused", 1, 1, wgpu::TextureFormat::R8Unorm),
        ],
        Layout::I420 | Layout::I444 => vec![
            texture("y", size.0, size.1, wgpu::TextureFormat::R8Unorm),
            texture("u", cw, ch, wgpu::TextureFormat::R8Unorm),
            texture("v", cw, ch, wgpu::TextureFormat::R8Unorm),
        ],
    };
    let views: Vec<_> = textures
        .iter()
        .map(|t| t.create_view(&Default::default()))
        .collect();
    let bind = bind_planes(
        device,
        plane_layout,
        sampler,
        params,
        [&views[0], &views[1], &views[2]],
    );
    // Interleaved layouts use the third texture only to complete the bind group.
    Planes {
        size,
        layout,
        textures: textures
            .into_iter()
            .take(if layout.interleaved() { 2 } else { 3 })
            .collect(),
        bind,
    }
}

fn bind_planes(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    params: &wgpu::Buffer,
    [y, u, v]: [&wgpu::TextureView; 3],
) -> wgpu::BindGroup {
    let entries = [
        wgpu::BindingResource::TextureView(y),
        wgpu::BindingResource::TextureView(u),
        wgpu::BindingResource::TextureView(v),
        wgpu::BindingResource::Sampler(sampler),
        params.as_entire_binding(),
    ];
    let entries: Vec<_> = (0..)
        .zip(entries)
        .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("planes"),
        layout,
        entries: &entries,
    })
}

fn upload_planes(queue: &wgpu::Queue, planes: &Planes, picture: &Picture) {
    for (texture, data) in planes.textures.iter().zip(&picture.planes) {
        let bpp = texture.format().block_copy_size(None).unwrap();
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(texture.width() * bpp),
                rows_per_image: Some(texture.height()),
            },
            texture.size(),
        );
    }
}

fn write_plane(queue: &wgpu::Queue, texture: &wgpu::Texture, data: &[u8]) {
    let bpp = texture.format().block_copy_size(None).unwrap();
    queue.write_texture(
        texture.as_image_copy(),
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(texture.width() * bpp),
            rows_per_image: Some(texture.height()),
        },
        texture.size(),
    );
}

fn set_params(
    queue: &wgpu::Queue,
    buffer: &wgpu::Buffer,
    layout: Layout,
    format: wgpu::TextureFormat,
    crop: [f32; 4],
    output: OutputEncoding,
    luminance: HdrLuminance,
) {
    use wgpu::TextureFormat::*;
    let eight_bit_output = matches!(
        format,
        Rgba8Unorm | Rgba8UnormSrgb | Bgra8Unorm | Bgra8UnormSrgb
    );
    let p010 = layout == Layout::P010;
    let [x, y, w, h] = crop;
    let [hdr_min, hdr_range, sdr_peak] = if output == OutputEncoding::ToneMapped {
        tone_map_params(luminance)
    } else {
        [0.0; 3]
    };
    let params = [
        (!layout.interleaved()) as u32,
        format.has_srgb_suffix() as u32,
        p010 as u32,
        (p010 && eight_bit_output) as u32,
        x.to_bits(),
        y.to_bits(),
        w.to_bits(),
        h.to_bits(),
        output as u32,
        hdr_min.to_bits(),
        hdr_range.to_bits(),
        sdr_peak.to_bits(),
    ];
    queue.write_buffer(buffer, 0, bytemuck::cast_slice(&params));
}

fn tone_map_params(luminance: HdrLuminance) -> [f32; 3] {
    let encode = |nits: f32| {
        let p = (nits / 10_000.0).powf(2610.0 / 16384.0);
        ((3424.0 / 4096.0 + (2413.0 / 128.0) * p) / (1.0 + (2392.0 / 128.0) * p))
            .powf(2523.0 / 32.0)
    };
    let peak = luminance
        .content_peak
        .or(luminance.mastering_peak)
        .unwrap_or(1000.0)
        .max(100.0);
    let black = luminance
        .mastering_black
        .filter(|&nits| nits < 100.0)
        .unwrap_or(0.0);
    let minimum = encode(black);
    let range = (encode(peak) - minimum).max(f32::EPSILON);
    [minimum, range, (encode(100.0) - minimum) / range]
}

impl Renderer {
    pub fn new(
        window: Arc<Window>,
        immediate: bool,
        vsync: Option<Vsync>,
        color: ColorSpace,
        tone_map: bool,
    ) -> Result<Self> {
        let hdr = color == ColorSpace::Hdr10;
        let prefer_native = hdr && !tone_map;
        #[cfg(target_os = "linux")]
        let prefer_native = prefer_native
            && crate::wayland_color::prefers_hdr(&window)
                .inspect_err(|error| tracing::debug!(%error, "Wayland display range unavailable"))
                .ok()
                .flatten()
                != Some(false);
        let native = prefer_native
            .then(|| open_gpu(window.clone(), true))
            .transpose();
        let (surface, adapter, try_native_hdr) = match native {
            Ok(Some((surface, adapter))) => (surface, adapter, true),
            _ => {
                if let Err(error) = native {
                    tracing::debug!(%error, "native HDR graphics backend unavailable");
                }
                let (surface, adapter) = open_gpu(window.clone(), false)?;
                (surface, adapter, false)
            }
        };
        let caps = surface.get_capabilities(&adapter);
        let native_target = try_native_hdr
            .then(|| {
                hdr_target(&caps, &surface.display_hdr_info(&adapter))
                    .inspect_err(|error| {
                        tracing::debug!(%error, "HDR display unavailable");
                    })
                    .ok()
            })
            .flatten();
        let (format, color_space, output) = if let Some(target) = native_target {
            target
        } else if hdr {
            let srgb = wgpu::SurfaceColorSpaces::SRGB;
            let formats = caps
                .format_capabilities
                .iter()
                .filter(|cap| cap.color_spaces.contains(srgb))
                .map(|cap| cap.format)
                .collect::<Vec<_>>();
            anyhow::ensure!(
                !formats.is_empty(),
                "the window system offers no SDR surface for tone mapping"
            );
            (
                choose_format(&formats, true),
                wgpu::SurfaceColorSpace::Srgb,
                OutputEncoding::ToneMapped,
            )
        } else {
            (
                choose_format(&caps.formats, color.bit_depth() == 10),
                wgpu::SurfaceColorSpace::Auto,
                OutputEncoding::Sdr,
            )
        };
        let info = adapter.get_info();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("xv"),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .context("cannot open the GPU")?;
        let present_mode = select_present_mode(&caps.present_modes, immediate, vsync);
        if matches!(vsync, Some(Vsync::Vrr)) {
            tracing::info!(
                "VRR presentation uses the display and compositor adaptive sync settings"
            );
        }
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            desired_maximum_frame_latency: 1,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
        };
        surface.configure(&device, &config);

        let layout = plane_layout(&device);
        let pipeline = yuv_pipeline(&device, &layout, format, None);
        let cursor_pipeline = yuv_pipeline(
            &device,
            &layout,
            format,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("params"),
            size: PARAMS_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut description = format!(
            "{} ({:?}), {:?}, {format:?}",
            info.name, info.backend, present_mode
        );
        if output == OutputEncoding::ToneMapped {
            description.push_str(", HDR10 to SDR (BT.2390)");
        } else if hdr {
            description.push_str(&format!(", {color_space:?} HDR"));
        }
        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            layout,
            sampler,
            params,
            crop: None,
            scaling: Scaling::default(),
            luminance: HdrLuminance::default(),
            planes: None,
            menu: None,
            menu_visible: false,
            chrome: Default::default(),
            dim: None,
            dimmed: false,
            top_inset: 0,
            overlay: None,
            overlay_visible: false,
            cursor: None,
            cursor_visible: false,
            cursor_pipeline,
            present_modes: caps.present_modes,
            vsync,
            output,
            description,
            adapter: xv_ctl::viewer::GraphicsAdapter {
                name: info.name,
                vendor_id: info.vendor,
                device_id: info.device,
            },
        })
    }

    pub(crate) fn set_immediate(&mut self, immediate: bool) {
        let present_mode = select_present_mode(&self.present_modes, immediate, self.vsync);
        if present_mode != self.config.present_mode {
            self.config.present_mode = present_mode;
            self.surface.configure(&self.device, &self.config);
            tracing::debug!(?present_mode, "presentation mode changed");
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.write_params();
    }

    /// The rectangle the picture fills, in window pixels: `(x, y, w, h)`.
    pub fn video_rect(&self) -> Option<(f32, f32, f32, f32)> {
        Some(self.placement()?.0)
    }

    /// [`Self::video_rect`], and the part of the picture in it: `[x, y, w, h]` from 0 to 1. On a
    /// tile of several monitors that is the whole tile.
    pub(crate) fn placement(&self) -> Option<Placement> {
        let planes = self.planes.as_ref()?;
        let top = self.top_inset.min(self.config.height.saturating_sub(1));
        let window = (self.config.width, self.config.height - top);
        let (mut rect, visible) = if self.crop.is_some() {
            ((0.0, 0.0, window.0 as f32, window.1 as f32), WHOLE)
        } else {
            place(planes.size, window, self.scaling)
        };
        rect.1 += top as f32;
        Some((rect, visible))
    }

    pub(crate) fn set_scaling(&mut self, scaling: Scaling) {
        self.scaling = scaling;
        self.write_params();
    }

    fn write_params(&self) {
        let Some((planes, (_, visible))) = self.planes.as_ref().zip(self.placement()) else {
            return;
        };
        set_params(
            &self.queue,
            &self.params,
            planes.layout,
            self.config.format,
            self.crop.unwrap_or(visible),
            self.output,
            self.luminance,
        );
    }

    pub(crate) fn set_crop(&mut self, crop: [f32; 4]) {
        self.crop = Some(crop);
    }

    pub(crate) fn set_menu(&mut self, image: Option<((u32, u32), &[u8])>) {
        self.menu_visible = image.is_some();
        let Some((size, image)) = image else { return };
        if self.menu.as_ref().is_none_or(|p| p.size != size) {
            self.menu = Some(self.drawn_planes(2, size));
        }
        write_plane(&self.queue, &self.menu.as_ref().unwrap().textures[0], image);
    }

    pub(crate) fn set_top_inset(&mut self, height: u32) {
        self.top_inset = height;
        self.write_params();
    }

    pub(crate) fn set_chrome(
        &mut self,
        kind: Chrome,
        bitmap: Option<(&crate::session_theme::Bitmap, Rect)>,
    ) {
        let slot = kind as usize;
        let Some((bitmap, rect)) = bitmap else {
            if let Some(layer) = &mut self.chrome[slot] {
                layer.visible = false;
            }
            return;
        };
        if self.chrome[slot]
            .as_ref()
            .is_none_or(|layer| layer.planes.size != bitmap.size)
        {
            self.chrome[slot] = Some(Layer {
                planes: self.rgba_planes("session controls", bitmap.size),
                visible: true,
                rect,
            });
        }
        let layer = self.chrome[slot].as_mut().unwrap();
        layer.visible = true;
        layer.rect = rect;
        write_plane(&self.queue, &layer.planes.textures[0], &bitmap.pixels);
    }

    pub(crate) fn set_dimmed(&mut self, dimmed: bool) {
        self.dimmed = dimmed;
        if dimmed && self.dim.is_none() {
            let planes = self.rgba_planes("reconnecting shade", (1, 1));
            write_plane(&self.queue, &planes.textures[0], &[0, 0, 0, 166]);
            self.dim = Some(planes);
        }
    }

    fn rgba_planes(&self, label: &str, size: (u32, u32)) -> Planes {
        let texture = self.rgba_texture(label, size);
        let view = texture.create_view(&Default::default());
        let bind = bind_planes(
            &self.device,
            &self.layout,
            &self.sampler,
            &self.drawn_params(4),
            [&view; 3],
        );
        Planes {
            size,
            layout: Layout::Nv12,
            textures: vec![texture],
            bind,
        }
    }

    fn rgba_texture(&self, label: &str, size: (u32, u32)) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    }

    /// Shader parameters for an image xv draws itself: `kind` is the shader's `planar`.
    fn drawn_params(&self, kind: u32) -> wgpu::Buffer {
        let params = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("drawn image params"),
            size: PARAMS_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let values = [
            kind,
            self.config.format.has_srgb_suffix() as u32,
            0,
            0,
            0,
            0,
            1.0f32.to_bits(),
            1.0f32.to_bits(),
            self.output as u32,
            0,
            0,
            0,
        ];
        self.queue
            .write_buffer(&params, 0, bytemuck::cast_slice(&values));
        params
    }

    fn drawn_planes(&self, kind: u32, size: (u32, u32)) -> Planes {
        make_planes(
            &self.device,
            &self.layout,
            &self.sampler,
            &self.drawn_params(kind),
            size,
            Layout::Nv12,
        )
    }

    /// Draws the host's pointer where `snapshot` has it, or none while the host hides it.
    pub(crate) fn set_cursor(&mut self, snapshot: &streetlight_proto::cursor::Snapshot) {
        let at = &snapshot.position;
        self.cursor_visible = false;
        let Some(bitmap) = snapshot.bitmap.as_ref().filter(|bitmap| {
            at.visible
                && at.source_width > 0
                && at.source_height > 0
                && bitmap.id == at.shape_id
                && bitmap.valid()
        }) else {
            return;
        };
        let size = (bitmap.width, bitmap.height);
        if self.cursor.as_ref().is_none_or(|c| c.spot.size != size) {
            let texture = self.rgba_texture("pointer", size);
            let view = texture.create_view(&Default::default());
            let bind = bind_planes(
                &self.device,
                &self.layout,
                &self.sampler,
                &self.drawn_params(4),
                [&view; 3],
            );
            self.cursor = Some(Cursor {
                shape: bitmap.id.wrapping_sub(1),
                texture,
                bind,
                spot: Spot::default(),
            });
        }
        let cursor = self.cursor.as_mut().unwrap();
        if cursor.shape != bitmap.id {
            write_plane(&self.queue, &cursor.texture, &bitmap.rgba);
            cursor.shape = bitmap.id;
        }
        cursor.spot = Spot {
            size,
            hotspot: (bitmap.hotspot_x, bitmap.hotspot_y),
            at: (at.x, at.y),
            source: (at.source_width, at.source_height),
        };
        self.cursor_visible = true;
    }

    /// The host's pointer in window pixels, and the part of the window it may cover.
    fn cursor_place(&self) -> Option<(&Cursor, Rect, [u32; 4])> {
        let cursor = self.cursor.as_ref().filter(|_| self.cursor_visible)?;
        let (picture, visible) = self.placement()?;
        let visible = self.crop.unwrap_or(visible);
        let window = (self.config.width, self.config.height);
        Some((
            cursor,
            pointer_rect(cursor.spot, picture, visible),
            clip(picture, window)?,
        ))
    }

    /// Shows `canvas` over the picture, in the top left corner, or nothing.
    pub(crate) fn set_overlay(&mut self, canvas: Option<&crate::overlay::Canvas>) {
        self.overlay_visible = canvas.is_some();
        let Some(canvas) = canvas else { return };
        if self.overlay.as_ref().is_none_or(|p| p.size != canvas.size) {
            self.overlay = Some(self.drawn_planes(3, canvas.size));
        }
        let planes = self.overlay.as_ref().unwrap();
        write_plane(&self.queue, &planes.textures[0], &canvas.y);
        write_plane(&self.queue, &planes.textures[1], &canvas.uv);
    }

    /// Where the overlay goes, in whole multiples of its size so its letters stay sharp.
    fn overlay_rect(&self, size: (u32, u32), scale: f64) -> (f32, f32, f32, f32) {
        let window = (self.config.width as f32, self.config.height as f32);
        let scale = (scale.round() as f32).max(1.0);
        let (w, h) = (size.0 as f32, size.1 as f32);
        let fit = scale.min(window.0 / w).min(window.1 / h);
        let (w, h) = ((w * fit).floor(), (h * fit).floor());
        let margin = (12.0 * scale).min(window.0 - w).min(window.1 - h).max(0.0);
        (margin, margin, w, h)
    }

    /// Uploads `picture` as the one to draw.
    pub fn upload(&mut self, picture: &Picture) {
        let size = (picture.width, picture.height);
        if self
            .planes
            .as_ref()
            .is_none_or(|p| p.size != size || p.layout != picture.layout)
        {
            self.planes = Some(make_planes(
                &self.device,
                &self.layout,
                &self.sampler,
                &self.params,
                size,
                picture.layout,
            ));
        }
        let planes = self.planes.as_ref().unwrap();
        upload_planes(&self.queue, planes, picture);
        self.luminance = picture.hdr_luminance;
        self.write_params();
    }

    /// Draws the current picture (or black). False when the surface needs another try.
    pub fn draw(&mut self) -> bool {
        self.draw_scaled(1.0)
    }

    /// [`Self::draw`], with the overlay sized for a screen of this scale.
    pub(crate) fn draw_scaled(&mut self, scale: f64) -> bool {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return false;
            }
            other => {
                tracing::debug!("surface: {other:?}");
                return false;
            }
        };
        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("video"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            let picture = if self.menu_visible {
                self.menu.as_ref().map(|menu| {
                    let window = (self.config.width, self.config.height);
                    (menu, fit(menu.size, window))
                })
            } else {
                self.planes.as_ref().zip(self.video_rect())
            };
            if let Some((planes, (x, y, w, h))) = picture {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &planes.bind, &[]);
                pass.set_viewport(x, y, w, h, 0.0, 1.0);
                pass.draw(0..3, 0..1);
            }
            if !self.menu_visible
                && !self.dimmed
                && let Some((cursor, (x, y, w, h), clip)) = self.cursor_place()
            {
                pass.set_pipeline(&self.cursor_pipeline);
                pass.set_bind_group(0, &cursor.bind, &[]);
                pass.set_viewport(x, y, w.max(1.0), h.max(1.0), 0.0, 1.0);
                pass.set_scissor_rect(clip[0], clip[1], clip[2], clip[3]);
                pass.draw(0..3, 0..1);
                pass.set_scissor_rect(0, 0, self.config.width, self.config.height);
            }
            if self.overlay_visible
                && !self.menu_visible
                && let Some(planes) = &self.overlay
            {
                let (x, y, w, h) = self.overlay_rect(planes.size, scale);
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &planes.bind, &[]);
                pass.set_viewport(x, y, w.max(1.0), h.max(1.0), 0.0, 1.0);
                pass.draw(0..3, 0..1);
            }
            let mut rgba = |planes: &Planes, (x, y, w, h): Rect| {
                let width = self.config.width as f32;
                let height = self.config.height as f32;
                if x >= width || y >= height {
                    return;
                }
                pass.set_pipeline(&self.cursor_pipeline);
                pass.set_bind_group(0, &planes.bind, &[]);
                pass.set_viewport(x, y, w.min(width - x), h.min(height - y), 0.0, 1.0);
                pass.draw(0..3, 0..1);
            };
            if self.dimmed
                && let Some(dim) = &self.dim
            {
                rgba(
                    dim,
                    (
                        0.0,
                        0.0,
                        self.config.width as f32,
                        self.config.height as f32,
                    ),
                );
            }
            for layer in self.chrome.iter().flatten().filter(|layer| layer.visible) {
                rgba(&layer.planes, layer.rect);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        true
    }
}

const WHOLE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
pub(crate) type Rect = (f32, f32, f32, f32);
type Placement = (Rect, [f32; 4]);

/// Where the host's pointer goes on `picture`, which shows the part `visible` of the stream.
fn pointer_rect(spot: Spot, picture: Rect, visible: [f32; 4]) -> Rect {
    let axis =
        |start: f32, length: f32, from: f32, part: f32, at: i32, of: u32, spot: i32, size| {
            let scale = length / (part * of as f32);
            let hotspot = start + (at as f32 / of as f32 - from) / part * length;
            (hotspot - spot as f32 * scale, size as f32 * scale)
        };
    let (x, w) = axis(
        picture.0,
        picture.2,
        visible[0],
        visible[2],
        spot.at.0,
        spot.source.0,
        spot.hotspot.0,
        spot.size.0,
    );
    let (y, h) = axis(
        picture.1,
        picture.3,
        visible[1],
        visible[3],
        spot.at.1,
        spot.source.1,
        spot.hotspot.1,
        spot.size.1,
    );
    (x, y, w, h)
}

/// `picture` in whole pixels of a window, or `None` when it has none there.
fn clip((x, y, w, h): Rect, window: (u32, u32)) -> Option<[u32; 4]> {
    let axis = |start: f32, length: f32, window: u32| {
        let from = start.max(0.0) as u32;
        let to = ((start + length).max(0.0) as u32).min(window);
        (from < to).then(|| (from, to - from))
    };
    let ((x, w), (y, h)) = (axis(x, w, window.0)?, axis(y, h, window.1)?);
    Some([x, y, w, h])
}

/// Where `video` goes in `window`, and which part of it shows.
fn place(video: (u32, u32), window: (u32, u32), scaling: Scaling) -> Placement {
    let ratio = |video: u32, window: u32| window.max(1) as f32 / video.max(1) as f32;
    let scale = match scaling {
        Scaling::Fit => return (fit(video, window), WHOLE),
        Scaling::Fill => ratio(video.0, window.0).max(ratio(video.1, window.1)),
        Scaling::Actual => 1.0,
    };
    // One axis: start and length in the window, then in the picture.
    let axis = |video: u32, window: u32| {
        let (size, window) = ((video.max(1) as f32 * scale).round(), window.max(1) as f32);
        if size <= window {
            (((window - size) / 2.0).floor(), size, 0.0, 1.0)
        } else {
            // Whole pixels, so that actual size stays sharp.
            let cut = ((size - window) / 2.0).floor();
            (0.0, window, cut / size, window / size)
        }
    };
    let (x, w, left, across) = axis(video.0, window.0);
    let (y, h, top, down) = axis(video.1, window.1);
    ((x, y, w, h), [left, top, across, down])
}

/// `video` fitted inside `window`, centred: `(x, y, w, h)`.
pub fn fit(video: (u32, u32), window: (u32, u32)) -> (f32, f32, f32, f32) {
    let (vw, vh) = (video.0.max(1) as f32, video.1.max(1) as f32);
    let (ww, wh) = (window.0.max(1) as f32, window.1.max(1) as f32);
    let scale = (ww / vw).min(wh / vh);
    let (w, h) = ((vw * scale).round(), (vh * scale).round());
    (((ww - w) / 2.0).floor(), ((wh - h) / 2.0).floor(), w, h)
}

#[cfg(test)]
mod tests {
    use super::{Scaling, Vsync, WHOLE, fit, place, select_present_mode};

    #[test]
    fn filling_and_actual_size_cut_the_edges_evenly() {
        assert_eq!(
            place((1920, 1080), (1000, 1000), Scaling::Fit),
            ((0.0, 218.0, 1000.0, 563.0), WHOLE)
        );
        let (rect, [x, y, w, h]) = place((2000, 1000), (1000, 1000), Scaling::Fill);
        assert_eq!(rect, (0.0, 0.0, 1000.0, 1000.0));
        assert_eq!([x, y, w, h], [0.25, 0.0, 0.5, 1.0]);
        // Smaller than the window one way, larger the other.
        let (rect, part) = place((800, 2000), (1000, 1000), Scaling::Actual);
        assert_eq!(rect, (100.0, 0.0, 800.0, 1000.0));
        assert_eq!(part, [0.0, 0.25, 1.0, 0.5]);
    }

    #[test]
    fn explicit_sync_overrides_the_profile_and_respects_surface_support() {
        use wgpu::PresentMode::{Fifo, Immediate, Mailbox};
        let available = [Fifo, Immediate, Mailbox];
        assert_eq!(select_present_mode(&available, true, Some(Vsync::On)), Fifo);
        assert_eq!(
            select_present_mode(&available, true, Some(Vsync::Vrr)),
            Fifo
        );
        assert_eq!(
            select_present_mode(&available, false, Some(Vsync::Off)),
            Immediate
        );
        assert_eq!(
            select_present_mode(&[Fifo, Mailbox], true, Some(Vsync::Off)),
            Mailbox
        );
    }

    #[test]
    fn the_host_pointer_keeps_its_place_and_scale() {
        use super::*;
        let spot = Spot {
            size: (32, 32),
            hotspot: (4, 8),
            at: (960, 540),
            source: (1920, 1080),
        };
        // Half size, letterboxed.
        let half = (0.0, 30.0, 960.0, 540.0);
        assert_eq!(pointer_rect(spot, half, WHOLE), (478.0, 296.0, 16.0, 16.0));
        // Only the right half of the picture shows, at full size.
        let right = pointer_rect(spot, (0.0, 0.0, 960.0, 1080.0), [0.5, 0.0, 0.5, 1.0]);
        assert_eq!(right, (-4.0, 532.0, 32.0, 32.0));
        assert_eq!(clip(half, (960, 600)), Some([0, 30, 960, 540]));
        assert_eq!(clip((-4.0, 0.0, 4.0, 9.0), (960, 600)), None);
    }

    #[test]
    fn shader_parses_and_validates() {
        let module = wgpu::naga::front::wgsl::parse_str(super::SHADER)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(super::SHADER)));
        wgpu::naga::valid::Validator::new(
            Default::default(),
            wgpu::naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn letterboxes_and_pillarboxes() {
        assert_eq!(fit((1920, 1080), (1920, 1200)), (0.0, 60.0, 1920.0, 1080.0));
        assert_eq!(fit((1920, 1080), (1000, 1080)), (0.0, 258.0, 1000.0, 563.0));
        assert_eq!(fit((1280, 720), (2560, 1440)), (0.0, 0.0, 2560.0, 1440.0));
    }

    #[test]
    fn hdr_requires_a_matching_surface_format_and_color_space() {
        use super::*;
        use wgpu::{SurfaceColorSpaces as Colors, TextureFormat as Format};

        let mut caps = wgpu::SurfaceCapabilities {
            formats: vec![Format::Bgra8UnormSrgb],
            format_capabilities: vec![wgpu::SurfaceFormatCapabilities {
                format: Format::Bgra8UnormSrgb,
                color_spaces: Colors::SRGB,
            }],
            ..Default::default()
        };
        assert!(hdr_target(&caps, &Default::default()).is_err());
        // Explicit HDR pairs are reported separately from the `Auto` formats.
        caps.format_capabilities
            .push(wgpu::SurfaceFormatCapabilities {
                format: Format::Rgb10a2Unorm,
                color_spaces: Colors::BT2100_PQ,
            });
        let target = hdr_target(&caps, &Default::default()).unwrap();
        assert_eq!(
            target,
            (
                Format::Rgb10a2Unorm,
                wgpu::SurfaceColorSpace::Bt2100Pq,
                OutputEncoding::Pq
            )
        );
    }

    #[test]
    #[ignore = "requires a native wgpu adapter"]
    fn the_host_pointer_blends_over_the_picture() -> anyhow::Result<()> {
        use super::*;
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let texture = |size, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: size,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        use wgpu::TextureUsages as Usage;
        // Opaque red, half-clear white, and nothing, over grey: 64 pixels make one 256-byte row.
        let shape = texture(64, Usage::TEXTURE_BINDING | Usage::COPY_DST);
        let mut pixels = Vec::new();
        for x in 0..64 {
            pixels.extend_from_slice(match x {
                0..20 => &[255, 0, 0, 255],
                20..40 => &[128, 128, 128, 128],
                _ => &[0, 0, 0, 0],
            });
        }
        write_plane(&queue, &shape, &pixels);
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: PARAMS_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let one = 1.0f32.to_bits();
        let values = [4, 0, 0, 0, 0, 0, one, one, 0, 0, 0, 0];
        queue.write_buffer(&params, 0, bytemuck::cast_slice(&values));
        let layout = plane_layout(&device);
        let sampler = device.create_sampler(&Default::default());
        let view = shape.create_view(&Default::default());
        let bind = bind_planes(&device, &layout, &sampler, &params, [&view; 3]);
        let blend = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let pipeline = yuv_pipeline(&device, &layout, format, blend);
        let target = texture(64, Usage::RENDER_ATTACHMENT | Usage::COPY_SRC);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut commands = device.create_command_encoder(&Default::default());
        {
            let grey = wgpu::Color {
                r: 0.2,
                g: 0.2,
                b: 0.2,
                a: 1.0,
            };
            let mut pass = commands.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.create_view(&Default::default()),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(grey),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
        commands.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(1),
                },
            },
            target.size(),
        );
        queue.submit([commands.finish()]);
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |result| result.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely())?;
        let data = slice.get_mapped_range()?;
        for (x, want) in [(5, [255, 0, 0]), (30, [153, 153, 153]), (60, [51, 51, 51])] {
            for (got, want) in data[x * 4..].iter().zip(want) {
                assert!(got.abs_diff(want) <= 2, "at {x}: {got}, not {want}");
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires a native wgpu adapter"]
    fn p010_gradient_preserves_each_luma_step_and_dithers_eight_bit_output() -> anyhow::Result<()> {
        use super::*;
        use wgpu::TextureFormat;

        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
        let mut decoder = crate::decode::Decoder::new(streetlight_client_core::Codec::Hevc, false)?;
        let picture = decoder
            .decode(include_bytes!("../tests/fixtures/gradient-10bit.hevc"))?
            .context("the Main10 fixture did not decode")?;
        assert_eq!(picture.layout, Layout::P010);
        let (width, height) = (picture.width, picture.height);
        let pitch = ((width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT))
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let layout = plane_layout(&device);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: PARAMS_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let render =
            |picture: &Picture, format: TextureFormat, output| -> anyhow::Result<Vec<u8>> {
                let (width, height) = (picture.width, picture.height);
                let size = wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                };
                let planes = make_planes(
                    &device,
                    &layout,
                    &sampler,
                    &params,
                    (width, height),
                    picture.layout,
                );
                upload_planes(&queue, &planes, picture);
                set_params(
                    &queue,
                    &params,
                    picture.layout,
                    format,
                    [0.0, 0.0, 1.0, 1.0],
                    output,
                    picture.hdr_luminance,
                );
                let row_bytes = width * format.block_copy_size(None).unwrap();
                let pitch = row_bytes.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
                    * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
                let target = device.create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                let view = target.create_view(&Default::default());
                let readback = device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size: u64::from(pitch * height),
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let pipeline = yuv_pipeline(&device, &layout, format, None);
                let mut commands = device.create_command_encoder(&Default::default());
                {
                    let mut pass = commands.begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    });
                    pass.set_pipeline(&pipeline);
                    pass.set_bind_group(0, &planes.bind, &[]);
                    pass.draw(0..3, 0..1);
                }
                commands.copy_texture_to_buffer(
                    target.as_image_copy(),
                    wgpu::TexelCopyBufferInfo {
                        buffer: &readback,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(pitch),
                            rows_per_image: Some(height),
                        },
                    },
                    size,
                );
                queue.submit([commands.finish()]);
                let (send, recv) = std::sync::mpsc::channel();
                let slice = readback.slice(..);
                slice.map_async(wgpu::MapMode::Read, move |result| {
                    let _ = send.send(result);
                });
                device.poll(wgpu::PollType::wait_indefinitely())?;
                recv.recv()??;
                Ok(slice.get_mapped_range()?.to_vec())
            };
        let rgb10 = render(&picture, TextureFormat::Rgb10a2Unorm, OutputEncoding::Sdr)?;
        let mut previous = None;
        for (step, rgba) in rgb10[..(width * 4) as usize]
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
        {
            let packed = u32::from_le_bytes(*rgba);
            let red = packed & 1023;
            let expected = step.min(876) as f32 * 1023.0 / 876.0;
            for channel in [red, (packed >> 10) & 1023, (packed >> 20) & 1023] {
                // Allow one output code of sampler and render-target rounding error.
                assert!(
                    (channel as f32 - expected).abs() <= 1.0,
                    "luma step {step}: expected {expected}, read {channel}"
                );
            }
            if step <= 876 {
                assert!(
                    previous.is_none_or(|previous| red > previous),
                    "luma step {step} was lost: previous {previous:?}, read {red}"
                );
            }
            previous = Some(red);
        }
        let rgb8 = render(&picture, TextureFormat::Rgba8Unorm, OutputEncoding::Sdr)?;
        assert!(
            (0..width as usize).any(|x| rgb8[x * 4] != rgb8[pitch as usize + x * 4]),
            "8-bit output should dither P010 gradients"
        );
        // Replace the neutral gradient with a saturated BT.2020 red. The
        // SDR matrix would incorrectly leave a visible green component.
        let y = (294u16 << 6).to_le_bytes();
        let cb = (387u16 << 6).to_le_bytes();
        let cr = (960u16 << 6).to_le_bytes();
        let mut red = Picture {
            width,
            height,
            layout: Layout::P010,
            planes: vec![
                y.repeat((width * height) as usize),
                [cb, cr].concat().repeat((width / 2 * height / 2) as usize),
            ],
            hdr_luminance: HdrLuminance::default(),
            decoded_us: 0,
            capture_us: 0,
        };
        let pq = render(&red, TextureFormat::Rgb10a2Unorm, OutputEncoding::Pq)?;
        let pixel = u32::from_le_bytes(pq[..4].try_into().unwrap());
        assert!(pixel & 1023 >= 1021 && (pixel >> 10) & 1023 <= 2 && (pixel >> 20) & 1023 <= 2);

        // 723 is the legal-range PQ code for roughly 1,000 cd/m². In an
        // RGBA16F scRGB target that's roughly 12.5, which encodes as 0x4a40.
        let neutral = (512u16 << 6).to_le_bytes();
        red.planes[0] = (723u16 << 6)
            .to_le_bytes()
            .repeat((width * height) as usize);
        red.planes[1] = neutral.repeat((width * height / 2) as usize);
        let linear = render(&red, TextureFormat::Rgba16Float, OutputEncoding::ScRgb)?;
        for channel in linear[..6].as_chunks::<2>().0 {
            let value = u16::from_le_bytes(*channel);
            assert!(
                value.abs_diff(0x4a40) <= 12,
                "unexpected scRGB highlight {value:#06x}"
            );
        }
        let mut decoder = crate::decode::Decoder::new(streetlight_client_core::Codec::Hevc, false)?;
        let pattern = decoder
            .decode(include_bytes!("../tests/fixtures/hdr10-pattern.hevc"))?
            .context("the HDR10 test pattern did not decode")?;
        assert_eq!(pattern.hdr_luminance.content_peak, Some(1000.0));
        assert_eq!(pattern.hdr_luminance.mastering_peak, Some(1000.0));
        assert_eq!(pattern.hdr_luminance.mastering_black, Some(0.005));
        let width = pattern.width as usize;
        let pitch = (pattern.width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        for format in [TextureFormat::Rgba8Unorm, TextureFormat::Rgba8UnormSrgb] {
            let sdr = render(&pattern, format, OutputEncoding::ToneMapped)?;
            for (i, expected) in [0, 217, 252, 255].into_iter().enumerate() {
                let x = (2 * i + 1) * width / 8;
                let offset = (pattern.height as usize / 2) * pitch as usize + 4 * x;
                let rgb = &sdr[offset..offset + 3];
                assert!(
                    rgb.iter().all(|&channel| channel.abs_diff(expected) <= 2),
                    "BT.2390 bar {i}: {format:?} {rgb:?}, expected {expected}"
                );
            }
        }
        Ok(())
    }
}
