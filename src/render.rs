//! Native wgpu 30 renderer: one backdrop pass, one instanced rounded-rect
//! pass per layer, and one instanced textured-quad pass for icons and shaped
//! glyphs. All colours are converted from sRGB tokens to linear for blending
//! and encoded by an sRGB surface.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use cosmic_text::{CacheKey, SwashCache, SwashContent};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::Window;

use crate::icons::{ICON_ATLAS_HEIGHT, ICON_ATLAS_WIDTH, ICON_COUNT, IconAtlas};
use crate::scene::{Fill, ImageTexture, Scene};
use crate::text::TextEngine;

/// Owning wrapper around winit's boxed window trait object so it can be
/// shared with wgpu as a `'static` surface target.
#[derive(Debug)]
pub struct WindowShell {
    pub window: Box<dyn Window>,
}

impl HasWindowHandle for WindowShell {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        self.window.window_handle()
    }
}

impl HasDisplayHandle for WindowShell {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        self.window.display_handle()
    }
}

/// CPU-side timing of one presented frame. `acquire_ms` includes waiting for
/// a swapchain image (vsync pacing); `prepare_ms` covers scene instancing and
/// glyph atlas uploads; `submit_ms` covers encoding, submission and present.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderTiming {
    pub acquire_ms: f64,
    pub prepare_ms: f64,
    pub submit_ms: f64,
}

impl RenderTiming {
    pub fn cpu_ms(&self) -> f64 {
        self.prepare_ms + self.submit_ms
    }
    pub fn total_ms(&self) -> f64 {
        self.acquire_ms + self.prepare_ms + self.submit_ms
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderOutcome {
    Presented,
    Skipped,
    Reconfigured,
}

// ---------------------------------------------------------------------------
// Instance structs (CPU side)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RectInstance {
    rect: [f32; 4],
    params: [f32; 4],
    color1: [f32; 4],
    color2: [f32; 4],
    border_color: [f32; 4],
    glow_color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TexInstance {
    rect: [f32; 4],
    uv: [f32; 4],
    color: [f32; 4],
    /// Physical-pixel clip rectangle; all zeros disables clipping.
    clip: [f32; 4],
    mode: f32,
    _pad: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FrameUniform {
    viewport: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BackdropUniform {
    base: [f32; 4],
    glow_a: [f32; 4],
    glow_b: [f32; 4],
    glow_c: [f32; 4],
    params: [f32; 4],
}

const RECT_ATTRS: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![
    0 => Float32x4,
    1 => Float32x4,
    2 => Float32x4,
    3 => Float32x4,
    4 => Float32x4,
    5 => Float32x4,
];

const TEX_ATTRS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
    0 => Float32x4,
    1 => Float32x4,
    2 => Float32x4,
    3 => Float32x4,
    4 => Float32,
];

const RECT_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<RectInstance>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &RECT_ATTRS,
};

const TEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<TexInstance>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &TEX_ATTRS,
};

// ---------------------------------------------------------------------------
// Pipelines
// ---------------------------------------------------------------------------

struct PipelineSet {
    backdrop: wgpu::RenderPipeline,
    rect: wgpu::RenderPipeline,
    texture: wgpu::RenderPipeline,
}

fn create_pipelines(
    device: &wgpu::Device,
    frame_bgl: &wgpu::BindGroupLayout,
    atlas_bgl: &wgpu::BindGroupLayout,
    backdrop_bgl: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> PipelineSet {
    let backdrop_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("backdrop shader"),
        source: wgpu::ShaderSource::Wgsl(include_str!("shaders/backdrop.wgsl").into()),
    });
    let rect_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("rect shader"),
        source: wgpu::ShaderSource::Wgsl(include_str!("shaders/rect.wgsl").into()),
    });
    let texture_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("texture shader"),
        source: wgpu::ShaderSource::Wgsl(include_str!("shaders/texture.wgsl").into()),
    });

    let backdrop_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("backdrop layout"),
        bind_group_layouts: &[Some(backdrop_bgl)],
        immediate_size: 0,
    });
    let rect_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("rect layout"),
        bind_group_layouts: &[Some(frame_bgl)],
        immediate_size: 0,
    });
    let texture_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("texture layout"),
        bind_group_layouts: &[Some(frame_bgl), Some(atlas_bgl)],
        immediate_size: 0,
    });

    let target = [Some(wgpu::ColorTargetState {
        format,
        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let primitive = wgpu::PrimitiveState {
        topology: wgpu::PrimitiveTopology::TriangleList,
        strip_index_format: None,
        front_face: wgpu::FrontFace::Ccw,
        cull_mode: None,
        unclipped_depth: false,
        polygon_mode: wgpu::PolygonMode::Fill,
        conservative: false,
    };
    let multisample = wgpu::MultisampleState::default();

    let backdrop = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("backdrop pipeline"),
        layout: Some(&backdrop_layout),
        vertex: wgpu::VertexState {
            module: &backdrop_shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive,
        depth_stencil: None,
        multisample,
        fragment: Some(wgpu::FragmentState {
            module: &backdrop_shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &target,
        }),
        multiview_mask: None,
        cache: None,
    });

    let rect = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("rect pipeline"),
        layout: Some(&rect_layout),
        vertex: wgpu::VertexState {
            module: &rect_shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(RECT_LAYOUT)],
        },
        primitive,
        depth_stencil: None,
        multisample,
        fragment: Some(wgpu::FragmentState {
            module: &rect_shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &target,
        }),
        multiview_mask: None,
        cache: None,
    });

    let texture = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("texture pipeline"),
        layout: Some(&texture_layout),
        vertex: wgpu::VertexState {
            module: &texture_shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(TEX_LAYOUT)],
        },
        primitive,
        depth_stencil: None,
        multisample,
        fragment: Some(wgpu::FragmentState {
            module: &texture_shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &target,
        }),
        multiview_mask: None,
        cache: None,
    });

    PipelineSet {
        backdrop,
        rect,
        texture,
    }
}

struct InstanceStore {
    buffer: wgpu::Buffer,
    capacity_instances: usize,
}

impl InstanceStore {
    fn new(device: &wgpu::Device, label: &str, initial_instances: usize, stride: usize) -> Self {
        let capacity_instances = initial_instances.max(16);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (capacity_instances * stride) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            capacity_instances,
        }
    }

    fn ensure(&mut self, device: &wgpu::Device, label: &str, needed: usize, stride: usize) {
        if needed <= self.capacity_instances {
            return;
        }
        let new_capacity = (self.capacity_instances * 2)
            .max(needed)
            .next_power_of_two();
        self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (new_capacity * stride) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.capacity_instances = new_capacity;
    }
}

// ---------------------------------------------------------------------------
// Glyph atlas
// ---------------------------------------------------------------------------

const GLYPH_ATLAS_SIZE: u32 = 2048;
const GLYPH_PADDING: u32 = 1;

#[derive(Clone, Copy)]
struct GlyphSlot {
    uv: [f32; 4],
    width: u32,
    height: u32,
    left: i32,
    top: i32,
    color: bool,
}

struct ShelfPacker {
    size: u32,
    x: u32,
    y: u32,
    row_height: u32,
}

impl ShelfPacker {
    fn new(size: u32) -> Self {
        Self {
            size,
            x: 0,
            y: 0,
            row_height: 0,
        }
    }

    fn alloc(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        if width + GLYPH_PADDING * 2 > self.size || height + GLYPH_PADDING * 2 > self.size {
            return None;
        }
        if self.x + width + GLYPH_PADDING > self.size {
            self.x = 0;
            self.y += self.row_height + GLYPH_PADDING;
            self.row_height = 0;
        }
        if self.y + height + GLYPH_PADDING > self.size {
            return None;
        }
        let pos = (self.x, self.y);
        self.x += width + GLYPH_PADDING;
        self.row_height = self.row_height.max(height);
        Some(pos)
    }
}

// ---------------------------------------------------------------------------
// Renderer
// ---------------------------------------------------------------------------

pub struct Renderer {
    pub window: Arc<WindowShell>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    adapter_summary: String,
    surface_format: wgpu::TextureFormat,
    present_mode: wgpu::PresentMode,
    pipelines: PipelineSet,
    offscreen_pipelines: Option<PipelineSet>,
    frame_buffer: wgpu::Buffer,
    frame_bind_group: wgpu::BindGroup,
    backdrop_buffer: wgpu::Buffer,
    backdrop_bind_group: wgpu::BindGroup,
    atlas_bgl: wgpu::BindGroupLayout,
    mip_pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    glyph_texture: wgpu::Texture,
    glyph_bind_group: wgpu::BindGroup,
    glyph_slots: HashMap<CacheKey, Option<GlyphSlot>>,
    swash: SwashCache,
    shelf: ShelfPacker,
    icon_texture: Option<wgpu::Texture>,
    icon_bind_group: Option<wgpu::BindGroup>,
    icon_uvs: [[f32; 4]; ICON_COUNT],
    image_textures: HashMap<u64, GpuImage>,
    image_texture_bytes: usize,
    rect_store: InstanceStore,
    tex_store: InstanceStore,
    frames_presented: u64,
}

#[derive(Clone)]
struct PreparedLayer {
    rect_offset: u64,
    rect_count: u32,
    tex_offset: u64,
    tex_count: u32,
    icon_count: u32,
    /// `(image texture id, instance offset relative to tex_offset, count)`.
    image_chunks: Vec<(u64, u32, u32)>,
    /// First glyph instance relative to tex_offset.
    glyph_start: u32,
}

struct GpuImage {
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    last_used_frame: u64,
    bytes: usize,
}

impl Renderer {
    pub fn new(window: Arc<WindowShell>) -> Result<Self, String> {
        let instance = wgpu::Instance::new(
            wgpu::InstanceDescriptor::new_without_display_handle_from_env()
                .with_display_handle(Box::new(window.clone())),
        );
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::from_window_without_display(
                window.clone(),
            ))
            .map_err(|err| format!("create Wayland surface: {err}"))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .map_err(|err| format!("request GPU adapter: {err}"))?;
        let info = adapter.get_info();
        let adapter_summary = format!(
            "{:?} / {:?} / {} / {} / {:?}",
            info.backend, info.device_type, info.name, info.driver, info.driver_info
        );
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("zet-files device"),
            ..Default::default()
        }))
        .map_err(|err| format!("request GPU device: {err}"))?;

        let caps = surface.get_capabilities(&adapter);
        if caps.formats.is_empty() {
            return Err("surface reports no supported formats".to_string());
        }
        let surface_format = if caps.formats.contains(&wgpu::TextureFormat::Rgba8UnormSrgb) {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            caps.formats[0]
        };
        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            caps.alpha_modes[0]
        };
        let size = window.window.surface_size();
        // Prefer Mailbox when the compositor offers it: ZET Files presents
        // only on state changes, so dropping stale frames keeps input and
        // background-scan updates responsive without vsync queue stalls.
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let backdrop_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("backdrop layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let atlas_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("atlas layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame uniform"),
            size: std::mem::size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame bind group"),
            layout: &frame_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_buffer.as_entire_binding(),
            }],
        });
        let backdrop_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("backdrop uniform"),
            size: std::mem::size_of::<BackdropUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let backdrop_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("backdrop bind group"),
            layout: &backdrop_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: backdrop_buffer.as_entire_binding(),
            }],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear clamp sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            lod_min_clamp: 0.0,
            lod_max_clamp: 32.0,
            compare: None,
            anisotropy_clamp: 1,
            border_color: None,
        });

        let pipelines = create_pipelines(
            &device,
            &frame_bgl,
            &atlas_bgl,
            &backdrop_bgl,
            surface_format,
        );
        let offscreen_pipelines = if surface_format == wgpu::TextureFormat::Rgba8UnormSrgb {
            None
        } else {
            Some(create_pipelines(
                &device,
                &frame_bgl,
                &atlas_bgl,
                &backdrop_bgl,
                wgpu::TextureFormat::Rgba8UnormSrgb,
            ))
        };

        let glyph_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glyph atlas"),
            size: wgpu::Extent3d {
                width: GLYPH_ATLAS_SIZE,
                height: GLYPH_ATLAS_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let glyph_view = glyph_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let glyph_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glyph atlas bind group"),
            layout: &atlas_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&glyph_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        let mip_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mipmap shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/mipmap.wgsl").into()),
        });
        let mip_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mipmap layout"),
            bind_group_layouts: &[Some(&atlas_bgl)],
            immediate_size: 0,
        });
        let mip_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mipmap pipeline"),
            layout: Some(&mip_layout),
            vertex: wgpu::VertexState {
                module: &mip_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &mip_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let rect_store = InstanceStore::new(
            &device,
            "rect instances",
            256,
            std::mem::size_of::<RectInstance>(),
        );
        let tex_store = InstanceStore::new(
            &device,
            "texture instances",
            512,
            std::mem::size_of::<TexInstance>(),
        );
        Ok(Self {
            window,
            surface,
            device,
            queue,
            config,
            adapter_summary,
            surface_format,
            present_mode,
            pipelines,
            offscreen_pipelines,
            frame_buffer,
            frame_bind_group,
            backdrop_buffer,
            backdrop_bind_group,
            atlas_bgl,
            mip_pipeline,
            sampler,
            glyph_texture,
            glyph_bind_group,
            glyph_slots: HashMap::new(),
            swash: SwashCache::new(),
            shelf: ShelfPacker::new(GLYPH_ATLAS_SIZE),
            icon_texture: None,
            icon_bind_group: None,
            icon_uvs: [[0.0; 4]; ICON_COUNT],
            image_textures: HashMap::new(),
            image_texture_bytes: 0,
            rect_store,
            tex_store,
            frames_presented: 0,
        })
    }

    pub fn adapter_summary(&self) -> &str {
        &self.adapter_summary
    }

    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.surface_format
    }

    pub fn present_mode(&self) -> wgpu::PresentMode {
        self.present_mode
    }

    pub fn frames_presented(&self) -> u64 {
        self.frames_presented
    }

    pub fn surface_size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.config.width && height == self.config.height {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    /// Upload a freshly rasterized icon atlas, generate its mip chain and
    /// bind it for drawing.
    pub fn set_icon_atlas(&mut self, atlas: &IconAtlas) {
        debug_assert_eq!(atlas.width, ICON_ATLAS_WIDTH);
        debug_assert_eq!(atlas.height, ICON_ATLAS_HEIGHT);
        let max_dim = atlas.width.max(atlas.height);
        let levels = 1 + max_dim.ilog2();
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("icon atlas"),
            size: wgpu::Extent3d {
                width: atlas.width,
                height: atlas.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &atlas.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(atlas.width * 4),
                rows_per_image: Some(atlas.height),
            },
            wgpu::Extent3d {
                width: atlas.width,
                height: atlas.height,
                depth_or_array_layers: 1,
            },
        );
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("icon mip generator"),
            });
        for level in 1..levels {
            let src_view = texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("mip src"),
                base_mip_level: level - 1,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let dst_view = texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("mip dst"),
                base_mip_level: level,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mip bind group"),
                layout: &self.atlas_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mip pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &dst_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.mip_pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit(std::iter::once(encoder.finish()));

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("icon atlas bind group"),
            layout: &self.atlas_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.icon_uvs = *atlas.all_uvs();
        self.icon_texture = Some(texture);
        self.icon_bind_group = Some(bind_group);
    }

    fn ensure_glyph(
        &mut self,
        key: CacheKey,
        font_system: &mut cosmic_text::FontSystem,
    ) -> Option<GlyphSlot> {
        if let Some(found) = self.glyph_slots.get(&key) {
            return *found;
        }
        let fetched = {
            let image = self.swash.get_image(font_system, key);
            image.as_ref().and_then(|image| {
                let placement = image.placement;
                if placement.width == 0 || placement.height == 0 {
                    return None;
                }
                let width = placement.width;
                let height = placement.height;
                let pixels: Vec<u8> = match image.content {
                    SwashContent::Mask => {
                        let mut rgba = vec![255u8; (width * height * 4) as usize];
                        for (i, alpha) in image
                            .data
                            .iter()
                            .take((width * height) as usize)
                            .enumerate()
                        {
                            rgba[i * 4 + 3] = *alpha;
                        }
                        rgba
                    }
                    SwashContent::Color => image.data.to_vec(),
                    _ => return None,
                };
                Some((
                    placement.left,
                    placement.top,
                    width,
                    height,
                    matches!(image.content, SwashContent::Color),
                    pixels,
                ))
            })
        };
        let Some((left, top, width, height, color, pixels)) = fetched else {
            self.glyph_slots.insert(key, None);
            return None;
        };
        let mut pos = self.shelf.alloc(width, height);
        if pos.is_none() {
            log::warn!("glyph atlas full; resetting glyph cache");
            self.glyph_slots.clear();
            self.shelf = ShelfPacker::new(GLYPH_ATLAS_SIZE);
            pos = self.shelf.alloc(width, height);
        }
        let (x, y) = pos?;
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.glyph_texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let size = GLYPH_ATLAS_SIZE as f32;
        let slot = GlyphSlot {
            uv: [
                x as f32 / size,
                y as f32 / size,
                (x + width) as f32 / size,
                (y + height) as f32 / size,
            ],
            width,
            height,
            left,
            top,
            color,
        };
        self.glyph_slots.insert(key, Some(slot));
        Some(slot)
    }

    fn ensure_image_texture(&mut self, image: &Arc<ImageTexture>, frame_id: u64) {
        if let Some(existing) = self.image_textures.get_mut(&image.id) {
            existing.last_used_frame = frame_id;
            return;
        }
        let width = image.width.max(1);
        let height = image.height.max(1);
        let expected = width as usize * height as usize * 4;
        if image.rgba.len() < expected || width > 8192 || height > 8192 {
            log::warn!(
                "skipping invalid preview texture {}x{} ({} bytes)",
                width,
                height,
                image.rgba.len()
            );
            return;
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("image texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let data_len = width as usize * height as usize * 4;
        let bytes = image.rgba.len();
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &image.rgba[..data_len],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("image texture bind group"),
            layout: &self.atlas_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.image_textures.insert(
            image.id,
            GpuImage {
                _texture: texture,
                bind_group,
                last_used_frame: frame_id,
                bytes,
            },
        );
        self.image_texture_bytes = self.image_texture_bytes.saturating_add(bytes);
        self.evict_image_textures(frame_id);
    }

    fn evict_image_textures(&mut self, current_frame: u64) {
        const MAX_TEXTURES: usize = 48;
        const MAX_BYTES: usize = 96 * 1024 * 1024;
        while self.image_textures.len() > MAX_TEXTURES || self.image_texture_bytes > MAX_BYTES {
            let candidate = self
                .image_textures
                .iter()
                .filter(|(_, gpu)| gpu.last_used_frame < current_frame)
                .min_by_key(|(_, gpu)| gpu.last_used_frame)
                .map(|(id, _)| *id);
            let Some(id) = candidate else {
                break;
            };
            if let Some(removed) = self.image_textures.remove(&id) {
                self.image_texture_bytes = self.image_texture_bytes.saturating_sub(removed.bytes);
                drop(removed);
            }
        }
    }

    /// Build GPU instance data for every layer, grow the instance buffers to
    /// fit the whole frame, then upload. Returns offsets/counts for draws.
    fn prepare_frame(
        &mut self,
        scene: &Scene,
        scale: f32,
        target_size: (u32, u32),
        text_engine: &mut TextEngine,
    ) -> Vec<PreparedLayer> {
        let (width, height) = (target_size.0.max(1) as f32, target_size.1.max(1) as f32);
        self.queue.write_buffer(
            &self.frame_buffer,
            0,
            bytemuck::bytes_of(&FrameUniform {
                viewport: [width, height, scale, 0.0],
            }),
        );
        let [base, glow_a, glow_b, glow_c] = scene.backdrop;
        let intensity = scene.backdrop_intensity;
        self.queue.write_buffer(
            &self.backdrop_buffer,
            0,
            bytemuck::bytes_of(&BackdropUniform {
                base: base.to_linear_rgba(1.0),
                glow_a: glow_a.to_linear_rgba(intensity),
                glow_b: glow_b.to_linear_rgba(intensity),
                glow_c: glow_c.to_linear_rgba(intensity),
                params: [width / height, 1.0, 0.0, 0.0],
            }),
        );

        let frame_id = self.frames_presented + 1;
        let mut rect_layers: Vec<Vec<RectInstance>> = Vec::with_capacity(scene.layers.len());
        let mut tex_layers: Vec<Vec<TexInstance>> = Vec::with_capacity(scene.layers.len());
        let mut icon_counts: Vec<u32> = Vec::with_capacity(scene.layers.len());
        let mut layer_images: Vec<Vec<(u64, u32, u32)>> = Vec::with_capacity(scene.layers.len());
        let mut layer_glyph_starts: Vec<u32> = Vec::with_capacity(scene.layers.len());
        let mut rect_total = 0usize;
        let mut tex_total = 0usize;
        {
            let font_system = text_engine.font_system_mut();
            for layer in &scene.layers {
                let mut rects: Vec<RectInstance> = Vec::with_capacity(layer.rects.len());
                for prim in &layer.rects {
                    let r = prim.rect;
                    let hw = (r.w * 0.5 * scale).max(0.01);
                    let hh = (r.h * 0.5 * scale).max(0.01);
                    let (c1, c2, grad) = match prim.fill {
                        Fill::Solid(c) => (c, c, 0.0),
                        Fill::Horizontal(a, b) => (a, b, 1.0),
                        Fill::Vertical(a, b) => (a, b, 2.0),
                    };
                    rects.push(RectInstance {
                        rect: [(r.x + r.w * 0.5) * scale, (r.y + r.h * 0.5) * scale, hw, hh],
                        params: [
                            (prim.radius * scale).min(hw).min(hh).max(0.0),
                            prim.border_width * scale,
                            prim.glow_size * scale,
                            grad,
                        ],
                        color1: c1.rgb.to_linear_rgba(c1.a),
                        color2: c2.rgb.to_linear_rgba(c2.a),
                        border_color: prim.border_color.rgb.to_linear_rgba(prim.border_color.a),
                        glow_color: prim.glow_color.rgb.to_linear_rgba(prim.glow_color.a),
                    });
                }
                rect_total += rects.len();

                let mut texs: Vec<TexInstance> =
                    Vec::with_capacity(layer.icons.len() + layer.texts.len() * 8);
                for icon in &layer.icons {
                    if icon.tint.a <= 0.0 {
                        continue;
                    }
                    let r = icon.rect;
                    let hw = r.w * 0.5 * scale;
                    let hh = r.h * 0.5 * scale;
                    if hw <= 0.0 || hh <= 0.0 {
                        continue;
                    }
                    texs.push(TexInstance {
                        rect: [(r.x + r.w * 0.5) * scale, (r.y + r.h * 0.5) * scale, hw, hh],
                        uv: self.icon_uvs[icon.icon.index()],
                        color: icon.tint.rgb.to_linear_rgba(icon.tint.a),
                        clip: [0.0; 4],
                        mode: 1.0,
                        _pad: [0.0; 3],
                    });
                }
                let icon_count = texs.len() as u32;
                let mut image_chunks: Vec<(u64, u32, u32)> = Vec::new();
                for image in &layer.images {
                    if image.opacity <= 0.0 {
                        continue;
                    }
                    let r = image.rect;
                    let hw = r.w * 0.5 * scale;
                    let hh = r.h * 0.5 * scale;
                    if hw <= 0.0 || hh <= 0.0 {
                        continue;
                    }
                    let image_id = image.image.id;
                    self.ensure_image_texture(&image.image, frame_id);
                    let clip = match image.clip {
                        Some(rect) => [
                            rect.x * scale,
                            rect.y * scale,
                            rect.right() * scale,
                            rect.bottom() * scale,
                        ],
                        None => [0.0; 4],
                    };
                    let rel = texs.len() as u32;
                    if let Some((last_id, _, count)) = image_chunks.last_mut()
                        && *last_id == image_id
                    {
                        *count += 1;
                    } else {
                        image_chunks.push((image_id, rel, 1));
                    }
                    texs.push(TexInstance {
                        rect: [(r.x + r.w * 0.5) * scale, (r.y + r.h * 0.5) * scale, hw, hh],
                        uv: [0.0, 0.0, 1.0, 1.0],
                        color: [1.0, 1.0, 1.0, image.opacity],
                        clip,
                        mode: 2.0,
                        _pad: [0.0; 3],
                    });
                }
                let glyph_start = texs.len() as u32;
                for text in &layer.texts {
                    if text.color.a <= 0.0 {
                        continue;
                    }
                    let origin = (text.x * scale, text.y * scale);
                    let base_color = text.color.rgb.to_linear_rgba(text.color.a);
                    let clip = match text.clip {
                        Some(rect) => [
                            rect.x * scale,
                            rect.y * scale,
                            rect.right() * scale,
                            rect.bottom() * scale,
                        ],
                        None => [0.0; 4],
                    };
                    for glyph in &text.shaped.glyphs {
                        let (key, px, py) = glyph.physical(origin, scale);
                        let Some(slot) = self.ensure_glyph(key, font_system) else {
                            continue;
                        };
                        let x = px + slot.left;
                        let y = py - slot.top;
                        let color = if slot.color {
                            [1.0, 1.0, 1.0, base_color[3]]
                        } else {
                            base_color
                        };
                        texs.push(TexInstance {
                            rect: [
                                x as f32 + slot.width as f32 * 0.5,
                                y as f32 + slot.height as f32 * 0.5,
                                slot.width as f32 * 0.5,
                                slot.height as f32 * 0.5,
                            ],
                            uv: slot.uv,
                            color,
                            clip,
                            mode: if slot.color { 1.0 } else { 0.0 },
                            _pad: [0.0; 3],
                        });
                    }
                }
                tex_total += texs.len();
                rect_layers.push(rects);
                tex_layers.push(texs);
                icon_counts.push(icon_count);
                layer_images.push(image_chunks);
                layer_glyph_starts.push(glyph_start);
            }
        }

        let rect_stride = std::mem::size_of::<RectInstance>();
        let tex_stride = std::mem::size_of::<TexInstance>();
        self.rect_store
            .ensure(&self.device, "rect instances", rect_total, rect_stride);
        self.tex_store
            .ensure(&self.device, "texture instances", tex_total, tex_stride);

        let mut prepared = Vec::with_capacity(scene.layers.len());
        let mut rect_cursor = 0usize;
        let mut tex_cursor = 0usize;
        for index in 0..rect_layers.len() {
            let rects = &rect_layers[index];
            let texs = &tex_layers[index];
            let icon_count = icon_counts[index];
            let image_chunks = layer_images[index].clone();
            let glyph_start = layer_glyph_starts[index];
            let rect_start = rect_cursor;
            if !rects.is_empty() {
                let offset = (rect_cursor * rect_stride) as u64;
                self.queue.write_buffer(
                    &self.rect_store.buffer,
                    offset,
                    bytemuck::cast_slice(rects),
                );
                rect_cursor += rects.len();
            }
            let tex_start = tex_cursor;
            if !texs.is_empty() {
                let offset = (tex_cursor * tex_stride) as u64;
                self.queue
                    .write_buffer(&self.tex_store.buffer, offset, bytemuck::cast_slice(texs));
                tex_cursor += texs.len();
            }
            prepared.push(PreparedLayer {
                rect_offset: (rect_start * rect_stride) as u64,
                rect_count: (rect_cursor - rect_start) as u32,
                tex_offset: (tex_start * tex_stride) as u64,
                tex_count: (tex_cursor - tex_start) as u32,
                icon_count,
                image_chunks,
                glyph_start,
            });
        }
        prepared
    }

    fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        pipelines: &PipelineSet,
        prepared: &[PreparedLayer],
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipelines.backdrop);
        pass.set_bind_group(0, &self.backdrop_bind_group, &[]);
        pass.draw(0..3, 0..1);

        let rect_stride = std::mem::size_of::<RectInstance>() as u64;
        let tex_stride = std::mem::size_of::<TexInstance>() as u64;
        for layer in prepared {
            if layer.rect_count > 0 {
                let start = layer.rect_offset;
                let end = start + layer.rect_count as u64 * rect_stride;
                pass.set_pipeline(&pipelines.rect);
                pass.set_bind_group(0, &self.frame_bind_group, &[]);
                pass.set_vertex_buffer(0, self.rect_store.buffer.slice(start..end));
                pass.draw(0..6, 0..layer.rect_count);
            }
            if layer.tex_count > 0 {
                pass.set_pipeline(&pipelines.texture);
                pass.set_bind_group(0, &self.frame_bind_group, &[]);
                if layer.icon_count > 0
                    && let Some(icon_bg) = &self.icon_bind_group
                {
                    let start = layer.tex_offset;
                    let end = start + layer.icon_count as u64 * tex_stride;
                    pass.set_bind_group(1, icon_bg, &[]);
                    pass.set_vertex_buffer(0, self.tex_store.buffer.slice(start..end));
                    pass.draw(0..6, 0..layer.icon_count);
                }
                for (image_id, rel, count) in &layer.image_chunks {
                    if let Some(gpu) = self.image_textures.get(image_id) {
                        let start = layer.tex_offset + *rel as u64 * tex_stride;
                        let end = start + *count as u64 * tex_stride;
                        pass.set_bind_group(1, &gpu.bind_group, &[]);
                        pass.set_vertex_buffer(0, self.tex_store.buffer.slice(start..end));
                        pass.draw(0..6, 0..*count);
                    }
                }
                let glyph_count = layer.tex_count.saturating_sub(layer.glyph_start);
                if glyph_count > 0 {
                    let start = layer.tex_offset + layer.glyph_start as u64 * tex_stride;
                    let end = start + glyph_count as u64 * tex_stride;
                    pass.set_bind_group(1, &self.glyph_bind_group, &[]);
                    pass.set_vertex_buffer(0, self.tex_store.buffer.slice(start..end));
                    pass.draw(0..6, 0..glyph_count);
                }
            }
        }
    }

    pub fn render_surface(
        &mut self,
        scene: &Scene,
        scale: f32,
        text_engine: &mut TextEngine,
    ) -> (RenderOutcome, RenderTiming) {
        self.window.window.pre_present_notify();
        let t0 = Instant::now();
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return (RenderOutcome::Reconfigured, RenderTiming::default());
            }
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => {
                return (RenderOutcome::Skipped, RenderTiming::default());
            }
        };
        let t1 = Instant::now();
        let size = (self.config.width, self.config.height);
        let prepared = self.prepare_frame(scene, scale, size, text_engine);
        let t2 = Instant::now();
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame encoder"),
            });
        let pipelines = &self.pipelines;
        self.encode(&mut encoder, &view, pipelines, &prepared);
        self.queue.submit(std::iter::once(encoder.finish()));
        self.queue.present(frame);
        self.frames_presented += 1;
        let t3 = Instant::now();
        (
            RenderOutcome::Presented,
            RenderTiming {
                acquire_ms: (t1 - t0).as_secs_f64() * 1000.0,
                prepare_ms: (t2 - t1).as_secs_f64() * 1000.0,
                submit_ms: (t3 - t2).as_secs_f64() * 1000.0,
            },
        )
    }

    /// Render the current scene into an offscreen RGBA8 sRGB target and read
    /// the pixels back. Used for exact-size/scale native captures independent
    /// of the monitor's logical resolution.
    pub fn capture(
        &mut self,
        scene: &Scene,
        scale: f32,
        text_engine: &mut TextEngine,
        pixel_width: u32,
        pixel_height: u32,
    ) -> Result<Vec<u8>, String> {
        let pixel_width = pixel_width.max(1);
        let pixel_height = pixel_height.max(1);
        let prepared = self.prepare_frame(scene, scale, (pixel_width, pixel_height), text_engine);
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("capture target"),
            size: wgpu::Extent3d {
                width: pixel_width,
                height: pixel_height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bytes_per_row = (pixel_width * 4).div_ceil(256) * 256;
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("capture readback"),
            size: (bytes_per_row * pixel_height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("capture encoder"),
            });
        {
            let pipelines = match (&self.offscreen_pipelines, self.surface_format) {
                (Some(pipelines), _) => pipelines,
                (None, _) => &self.pipelines,
            };
            self.encode(&mut encoder, &view, pipelines, &prepared);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(pixel_height),
                },
            },
            wgpu::Extent3d {
                width: pixel_width,
                height: pixel_height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(std::iter::once(encoder.finish()));
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|err| format!("poll GPU for capture: {err}"))?;
        rx.recv()
            .map_err(|err| format!("capture map callback: {err}"))?
            .map_err(|err| format!("capture map: {err}"))?;
        let mapped = slice
            .get_mapped_range()
            .map_err(|err| format!("capture mapped range: {err}"))?;
        let mut pixels = vec![0u8; (pixel_width * pixel_height * 4) as usize];
        for row in 0..pixel_height as usize {
            let src = row * bytes_per_row as usize;
            let dst = row * pixel_width as usize * 4;
            pixels[dst..dst + pixel_width as usize * 4]
                .copy_from_slice(&mapped[src..src + pixel_width as usize * 4]);
        }
        drop(mapped);
        readback.unmap();
        Ok(pixels)
    }
}
