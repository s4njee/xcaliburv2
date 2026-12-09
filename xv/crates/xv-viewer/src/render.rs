//! Drawing decoded pictures with wgpu (XV-801): the planes are uploaded as textures and one shader
//! converts BT.709 limited-range YUV to RGB, fitted to the window with black bars.

use std::sync::Arc;

use anyhow::{Context, Result};
use winit::window::Window;

use crate::decode::{Layout, Picture};

const SHADER: &str = r#"
struct Params { planar: u32, linearize: u32, pad0: u32, pad1: u32 };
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

@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    let y = textureSample(y_tex, samp, in.uv).r;
    var cb: f32;
    var cr: f32;
    if (params.planar == 0u) {
        let uv = textureSample(u_tex, samp, in.uv).rg;
        cb = uv.r;
        cr = uv.g;
    } else {
        cb = textureSample(u_tex, samp, in.uv).r;
        cr = textureSample(v_tex, samp, in.uv).r;
    }
    // BT.709, limited range.
    let yy = (y - 16.0 / 255.0) * (255.0 / 219.0);
    let pb = (cb - 128.0 / 255.0) * (255.0 / 224.0);
    let pr = (cr - 128.0 / 255.0) * (255.0 / 224.0);
    var rgb = clamp(vec3<f32>(yy + 1.5748 * pr, yy - 0.1873 * pb - 0.4681 * pr, yy + 1.8556 * pb), vec3<f32>(0.0), vec3<f32>(1.0));
    if (params.linearize == 1u) {
        rgb = to_linear(rgb);
    }
    return vec4<f32>(rgb, 1.0);
}
"#;

struct Planes {
    size: (u32, u32),
    layout: Layout,
    textures: Vec<wgpu::Texture>,
    bind: wgpu::BindGroup,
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
    linearize: bool,
    planes: Option<Planes>,
    pub description: String,
}

impl Renderer {
    pub fn new(window: Arc<Window>) -> Result<Self> {
        let instance = wgpu::Instance::new(
            wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(window.clone())),
        );
        let surface = instance
            .create_surface(window.clone())
            .context("cannot draw into the window")?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .context("no GPU adapter can draw this window")?;
        let info = adapter.get_info();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("xv"),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .context("cannot open the GPU")?;
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.has_srgb_suffix())
            .unwrap_or(caps.formats[0]);
        let present_mode = [wgpu::PresentMode::Mailbox, wgpu::PresentMode::Fifo]
            .into_iter()
            .find(|m| caps.present_modes.contains(m))
            .unwrap_or(caps.present_modes[0]);
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            desired_maximum_frame_latency: 1,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
        };
        surface.configure(&device, &config);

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
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("yuv"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("yuv"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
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
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("params"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let description = format!(
            "{} ({:?}), {:?}, {format:?}",
            info.name, info.backend, present_mode
        );
        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            layout,
            sampler,
            params,
            linearize: format.has_srgb_suffix(),
            planes: None,
            description,
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    /// The rectangle the picture fills, in window pixels: `(x, y, w, h)`.
    pub fn video_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let planes = self.planes.as_ref()?;
        Some(fit(planes.size, (self.config.width, self.config.height)))
    }

    /// Uploads `picture` as the one to draw.
    pub fn upload(&mut self, picture: &Picture) {
        let size = (picture.width, picture.height);
        if self
            .planes
            .as_ref()
            .is_none_or(|p| p.size != size || p.layout != picture.layout)
        {
            self.planes = Some(self.make_planes(size, picture.layout));
        }
        let planes = self.planes.as_ref().unwrap();
        let (cw, ch) = (size.0.div_ceil(2), size.1.div_ceil(2));
        for (i, (texture, data)) in planes.textures.iter().zip(&picture.planes).enumerate() {
            let (w, h, bpp) = match (i, picture.layout) {
                (0, _) => (size.0, size.1, 1),
                (_, Layout::Nv12) => (cw, ch, 2),
                (_, Layout::I420) => (cw, ch, 1),
            };
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * bpp),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        }
        let params: [u32; 4] = [
            if picture.layout == Layout::Nv12 { 0 } else { 1 },
            self.linearize as u32,
            0,
            0,
        ];
        self.queue
            .write_buffer(&self.params, 0, bytemuck::cast_slice(&params));
    }

    fn make_planes(&self, size: (u32, u32), layout: Layout) -> Planes {
        let (cw, ch) = (size.0.div_ceil(2), size.1.div_ceil(2));
        let texture = |label, w, h, format| {
            self.device.create_texture(&wgpu::TextureDescriptor {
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
            Layout::I420 => vec![
                texture("y", size.0, size.1, wgpu::TextureFormat::R8Unorm),
                texture("u", cw, ch, wgpu::TextureFormat::R8Unorm),
                texture("v", cw, ch, wgpu::TextureFormat::R8Unorm),
            ],
        };
        let views: Vec<_> = textures
            .iter()
            .map(|t| t.create_view(&Default::default()))
            .collect();
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("planes"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&views[0]),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&views[1]),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&views[2]),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.params.as_entire_binding(),
                },
            ],
        });
        // Only the planes in use are written; layout Nv12 never reads the third.
        Planes {
            size,
            layout,
            textures: textures
                .into_iter()
                .take(if layout == Layout::Nv12 { 2 } else { 3 })
                .collect(),
            bind,
        }
    }

    /// Draws the current picture (or black). False when the surface needs another try.
    pub fn draw(&mut self) -> bool {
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
            if let (Some(planes), Some((x, y, w, h))) = (&self.planes, self.video_rect()) {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &planes.bind, &[]);
                pass.set_viewport(x, y, w, h, 0.0, 1.0);
                pass.draw(0..3, 0..1);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        true
    }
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
    use super::fit;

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
}
