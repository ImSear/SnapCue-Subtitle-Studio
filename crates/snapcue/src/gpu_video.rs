//! Video on the GPU: the frame arrives as YUV (8-bit NV12 or 10-bit P010) and a shader converts it to RGB as it is
//! drawn, without going through the CPU. This is what video players do: at 4K it uploads 12 MB per frame instead of 33 MB.
//!
//! Pieces:
//! - [`YuvFrame`]: planes in RAM (what the decoder delivers), or the decoder's shared textures that never left the GPU
//!   (zero copy, see [`crate::gpu_share`]).
//! - [`YuvRenderer`]: pipelines and textures; a frame is uploaded with [`YuvRenderer::upload`] and drawn in any
//!   `RenderPass` with [`YuvRenderer::draw`]. The test uses it on an off-screen texture; the interface
//!   through `egui_wgpu::CallbackTrait` (see [`YuvCallback`]).
//!
//! Planes from RAM go to integer textures (`R8Uint/Rg8Uint` and `R16Uint/Rg16Uint`) read with `textureLoad`, so no
//! optional wgpu feature is required. Shared planes are the decoder's own R8/RG8 or R16/RG16 unorm textures; their
//! shader recovers the stored integer, so both paths draw exactly the same picture. Chroma is bilinearly interpolated
//! inside the shader.

use crate::gpu_share::GpuSurface;
use eframe::egui_wgpu;
use std::collections::VecDeque;
use std::sync::Arc;

/// Plane format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YuvFormat {
    /// 8 bits: Y plane and interleaved UV plane (one byte per sample).
    Nv12,
    /// 10 bits in 16: the 10 useful bits are the high bits of each 16-bit sample (little endian).
    P010,
}

impl YuvFormat {
    fn bytes_per_sample(self) -> usize {
        match self {
            YuvFormat::Nv12 => 1,
            YuvFormat::P010 => 2,
        }
    }
}

/// Primaries of the YUV→RGB matrix.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum YuvMatrix {
    Bt601,
    Bt709,
    Bt2020,
}

impl YuvMatrix {
    /// `(Kr, Kb)` of the matrix.
    fn coefficients(self) -> (f32, f32) {
        match self {
            YuvMatrix::Bt601 => (0.299, 0.114),
            YuvMatrix::Bt709 => (0.2126, 0.0722),
            YuvMatrix::Bt2020 => (0.2627, 0.0593),
        }
    }

    /// The one that corresponds to the height when the file declares none (like `ColorMatrix::for_frame_height`).
    pub fn for_frame_height(height: u32) -> Self {
        if (1..720).contains(&height) {
            YuvMatrix::Bt601
        } else {
            YuvMatrix::Bt709
        }
    }
}

/// YUV 4:2:0 frame, in RAM or (with `gpu`) in the decoder's shared textures.
#[derive(Debug, Clone)]
pub struct YuvFrame {
    pub format: YuvFormat,
    pub width: u32,
    pub height: u32,
    /// Planes in RAM; empty when the frame lives on the GPU.
    pub y: Arc<Vec<u8>>,
    pub y_stride: usize,
    /// Interleaved UV plane (U, V, U, V…), of `width/2 × height/2` samples.
    pub uv: Arc<Vec<u8>>,
    pub uv_stride: usize,
    pub matrix: YuvMatrix,
    pub full_range: bool,
    /// The frame stayed on the GPU, in these shared textures (zero copy); `y`/`uv` are then empty.
    pub gpu: Option<Arc<GpuSurface>>,
}

impl YuvFrame {
    fn chroma_size(&self) -> (u32, u32) {
        (self.width.div_ceil(2), self.height.div_ceil(2))
    }

    /// `true` if the planes have the size they declare.
    pub fn is_consistent(&self) -> bool {
        if let Some(surface) = &self.gpu {
            let (tw, th) = surface.texture_size();
            return self.width > 0 && self.height > 0 && tw >= self.width && th >= self.height;
        }
        let bps = self.format.bytes_per_sample();
        let (cw, ch) = self.chroma_size();
        self.width > 0
            && self.height > 0
            && self.y_stride >= self.width as usize * bps
            && self.uv_stride >= cw as usize * 2 * bps
            && self.y.len() >= self.y_stride * (self.height as usize - 1) + self.width as usize * bps
            && self.uv.len() >= self.uv_stride * (ch as usize - 1) + cw as usize * 2 * bps
    }
}

/// Uniforms, vertex stage and colour math shared by both pipelines. Each pipeline adds how it reads its planes:
/// `code_y` / `code_uv` return the stored sample codes (0..=maxcode).
const SHADER_COMMON: &str = r#"
struct Params {
    size: vec2<f32>,
    shift: u32,
    srgb_out: u32,
    maxcode: f32,
    kr: f32,
    kb: f32,
    unorm_max: f32,     // largest value of a stored sample (255 or 65535): shared planes are read as unorm
    luma: vec2<f32>,    // offset and scale of the luma
    chroma: vec2<f32>,  // offset and scale of the chroma
    crop: vec4<f32>,    // visible part of the image (x, y, width, height) in 0..1: with zoom only a piece is seen
};
@group(0) @binding(0) var<uniform> p: Params;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var xy = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var o: VOut;
    o.pos = vec4<f32>(xy[i], 0.0, 1.0);
    o.uv = vec2<f32>((xy[i].x + 1.0) * 0.5, (1.0 - xy[i].y) * 0.5);
    return o;
}

fn load_y(x: i32, y: i32) -> f32 {
    let d = vec2<i32>(textureDimensions(tex_y));
    let c = vec2<i32>(clamp(x, 0, d.x - 1), clamp(y, 0, d.y - 1));
    return code_y(c) / p.maxcode;
}

fn load_uv(x: i32, y: i32) -> vec2<f32> {
    let d = vec2<i32>(textureDimensions(tex_uv));
    let c = vec2<i32>(clamp(x, 0, d.x - 1), clamp(y, 0, d.y - 1));
    return code_uv(c) / p.maxcode;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let px = (p.crop.xy + in.uv * p.crop.zw) * p.size;
    let ix = i32(floor(px.x));
    let iy = i32(floor(px.y));
    let y = load_y(ix, iy);
    // Half-resolution chroma, interpolated between the four nearest samples.
    let cp = px * 0.5 - vec2<f32>(0.5);
    let base = floor(cp);
    let f = cp - base;
    let b = vec2<i32>(base);
    let c00 = load_uv(b.x, b.y);
    let c10 = load_uv(b.x + 1, b.y);
    let c01 = load_uv(b.x, b.y + 1);
    let c11 = load_uv(b.x + 1, b.y + 1);
    let c = mix(mix(c00, c10, f.x), mix(c01, c11, f.x), f.y);
    let yy = (y - p.luma.x) * p.luma.y;
    let u = (c.x - p.chroma.x) * p.chroma.y;
    let v = (c.y - p.chroma.x) * p.chroma.y;
    let r = yy + 2.0 * (1.0 - p.kr) * v;
    let bl = yy + 2.0 * (1.0 - p.kb) * u;
    let g = (yy - p.kr * r - p.kb * bl) / (1.0 - p.kr - p.kb);
    var rgb = clamp(vec3<f32>(r, g, bl), vec3<f32>(0.0), vec3<f32>(1.0));
    if (p.srgb_out != 0u) {
        rgb = srgb_to_linear(rgb);
    }
    return vec4<f32>(rgb, 1.0);
}
"#;

/// Planes uploaded from RAM: integer textures.
const SHADER_RAM: &str = r#"
@group(0) @binding(1) var tex_y: texture_2d<u32>;
@group(0) @binding(2) var tex_uv: texture_2d<u32>;

fn code_y(c: vec2<i32>) -> f32 {
    return f32(textureLoad(tex_y, c, 0).x >> p.shift);
}

fn code_uv(c: vec2<i32>) -> vec2<f32> {
    let t = textureLoad(tex_uv, c, 0);
    return vec2<f32>(f32(t.x >> p.shift), f32(t.y >> p.shift));
}
"#;

/// Shared decoder planes, R8/RG8 (NV12) or R16/RG16 (P010) unorm textures: the stored integer is recovered exactly,
/// so the picture is the same as through RAM.
const SHADER_SHARED: &str = r#"
@group(0) @binding(1) var tex_y: texture_2d<f32>;
@group(0) @binding(2) var tex_uv: texture_2d<f32>;

fn stored(v: f32) -> f32 {
    return f32(u32(v * p.unorm_max + 0.5) >> p.shift);
}

fn code_y(c: vec2<i32>) -> f32 {
    return stored(textureLoad(tex_y, c, 0).x);
}

fn code_uv(c: vec2<i32>) -> vec2<f32> {
    let t = textureLoad(tex_uv, c, 0);
    return vec2<f32>(stored(t.x), stored(t.y));
}
"#;

/// Size of the uniform block (`Params`): 16 four-byte floats/integers.
const PARAMS_BYTES: usize = 16 * 4;

/// Planes uploaded from RAM into textures of the renderer (reused while format and size stay the same).
struct RamTextures {
    format: YuvFormat,
    size: (u32, u32),
    tex_y: wgpu::Texture,
    tex_uv: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

/// Shared frames whose slot stays reserved after they were last drawn: the decoder writes the next frames into free
/// slots, and the GPU may still be reading the previous ones.
const RECENT_SHARED: usize = 3;

/// YUV→RGB pipelines and the textures of the current frame.
pub struct YuvRenderer {
    ram_pipeline: wgpu::RenderPipeline,
    ram_layout: wgpu::BindGroupLayout,
    shared_pipeline: wgpu::RenderPipeline,
    shared_layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    srgb_target: bool,
    ram: Option<RamTextures>,
    /// Bind group of the current frame when it lives in shared textures (it is drawn instead of `ram`).
    shared: Option<wgpu::BindGroup>,
    recent: VecDeque<Arc<GpuSurface>>,
    /// Serial number of the last uploaded frame (the same frame is not uploaded again).
    uploaded: Option<u64>,
}

impl YuvRenderer {
    pub fn new(device: &wgpu::Device, target: wgpu::TextureFormat) -> Self {
        let tex_entry = |binding, sample_type| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let make = |label: &str, source: &str, sample_type: wgpu::TextureSampleType| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(format!("{source}{SHADER_COMMON}").into()),
            });
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    tex_entry(1, sample_type),
                    tex_entry(2, sample_type),
                ],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[&layout],
                push_constant_ranges: &[],
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            });
            (pipeline, layout)
        };
        let (ram_pipeline, ram_layout) = make("snapcue-yuv", SHADER_RAM, wgpu::TextureSampleType::Uint);
        let (shared_pipeline, shared_layout) =
            make("snapcue-yuv-shared", SHADER_SHARED, wgpu::TextureSampleType::Float { filterable: false });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapcue-yuv-params"),
            size: PARAMS_BYTES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            ram_pipeline,
            ram_layout,
            shared_pipeline,
            shared_layout,
            params,
            srgb_target: target.is_srgb(),
            ram: None,
            shared: None,
            recent: VecDeque::new(),
            uploaded: None,
        }
    }

    /// Uploads a frame: binds its shared textures, or copies its planes from RAM (creating the textures if the size or
    /// the format changed).
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, frame: &YuvFrame) {
        if !frame.is_consistent() {
            return;
        }
        if let Some(surface) = frame.gpu.as_ref() {
            self.shared = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("snapcue-yuv-shared-bind"),
                layout: &self.shared_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.params.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&surface.y_view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&surface.uv_view) },
                ],
            }));
            // While frames come shared the RAM textures (up to 25 MB at 4K) are not needed.
            self.ram = None;
            self.recent.push_back(Arc::clone(surface));
            while self.recent.len() > RECENT_SHARED {
                self.recent.pop_front();
            }
            queue.write_buffer(&self.params, 0, &self.params_bytes(frame));
            return;
        }
        // Shared frames are over (another video, or zero copy turned off): their slots go back to their decoders (wgpu
        // keeps each texture alive until the GPU has finished with it).
        self.shared = None;
        self.recent.clear();
        let (cw, ch) = frame.chroma_size();
        let recreate = !matches!(&self.ram, Some(c) if c.format == frame.format && c.size == (frame.width, frame.height));
        if recreate {
            let (y_fmt, uv_fmt) = match frame.format {
                YuvFormat::Nv12 => (wgpu::TextureFormat::R8Uint, wgpu::TextureFormat::Rg8Uint),
                YuvFormat::P010 => (wgpu::TextureFormat::R16Uint, wgpu::TextureFormat::Rg16Uint),
            };
            let make = |label, w, h, format| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
            };
            let tex_y = make("snapcue-yuv-y", frame.width, frame.height, y_fmt);
            let tex_uv = make("snapcue-yuv-uv", cw, ch, uv_fmt);
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("snapcue-yuv-bind"),
                layout: &self.ram_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.params.as_entire_binding() },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&tex_y.create_view(&Default::default())),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&tex_uv.create_view(&Default::default())),
                    },
                ],
            });
            self.ram = Some(RamTextures { format: frame.format, size: (frame.width, frame.height), tex_y, tex_uv, bind_group });
        }
        let Some(current) = self.ram.as_ref() else {
            return;
        };
        let write = |texture: &wgpu::Texture, data: &[u8], stride: usize, w: u32, h: u32| {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride as u32), rows_per_image: Some(h) },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
        };
        write(&current.tex_y, &frame.y, frame.y_stride, frame.width, frame.height);
        write(&current.tex_uv, &frame.uv, frame.uv_stride, cw, ch);
        queue.write_buffer(&self.params, 0, &self.params_bytes(frame));
    }

    /// Uniform block values for a frame.
    fn params_bytes(&self, frame: &YuvFrame) -> [u8; PARAMS_BYTES] {
        let (bits, shift, unorm_max): (f32, u32, f32) = match frame.format {
            YuvFormat::Nv12 => (8.0, 0, 255.0),
            YuvFormat::P010 => (10.0, 6, 65535.0),
        };
        let maxcode = (1u32 << bits as u32) as f32 - 1.0;
        let scale = |bits_below: f32| (1u32 << (bits as u32 - 8)) as f32 * bits_below / maxcode;
        let (luma, chroma) = if frame.full_range {
            ([0.0, 1.0], [0.5 * (maxcode + 1.0) / maxcode, 1.0])
        } else {
            (
                [scale(16.0), maxcode / (scale(235.0) * maxcode - scale(16.0) * maxcode)],
                [scale(128.0), maxcode / (scale(240.0) * maxcode - scale(16.0) * maxcode)],
            )
        };
        let (kr, kb) = frame.matrix.coefficients();
        let values: [u32; 16] = [
            (frame.width as f32).to_bits(),
            (frame.height as f32).to_bits(),
            shift,
            self.srgb_target as u32,
            maxcode.to_bits(),
            kr.to_bits(),
            kb.to_bits(),
            unorm_max.to_bits(),
            luma[0].to_bits(),
            luma[1].to_bits(),
            chroma[0].to_bits(),
            chroma[1].to_bits(),
            0.0f32.to_bits(),
            0.0f32.to_bits(),
            1.0f32.to_bits(),
            1.0f32.to_bits(),
        ];
        let mut out = [0u8; PARAMS_BYTES];
        for (i, value) in values.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&value.to_ne_bytes());
        }
        out
    }

    /// `true` if a frame has already been uploaded.
    pub fn has_frame(&self) -> bool {
        self.shared.is_some() || self.ram.is_some()
    }

    /// Visible part of the image `(x, y, width, height)` in 0..1 (all = `[0, 0, 1, 1]`); applied to the next draw.
    pub fn set_crop(&self, queue: &wgpu::Queue, crop: [f32; 4]) {
        let mut bytes = [0u8; 16];
        for (i, value) in crop.iter().enumerate() {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&value.to_ne_bytes());
        }
        queue.write_buffer(&self.params, 48, &bytes);
    }

    /// Draws the current frame covering the whole viewport of the `RenderPass`.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(bind_group) = self.shared.as_ref() {
            pass.set_pipeline(&self.shared_pipeline);
            pass.set_bind_group(0, bind_group, &[]);
        } else if let Some(ram) = self.ram.as_ref() {
            pass.set_pipeline(&self.ram_pipeline);
            pass.set_bind_group(0, &ram.bind_group, &[]);
        } else {
            return;
        }
        pass.draw(0..3, 0..1);
    }
}

/// Draws `frame` at its own size into an RGBA8 texture and reads the pixels back (`width × height × 4` bytes). It is
/// how frames that live on the GPU reach the OCR, and how a shared frame is checked against its RAM copy. Slow (a whole
/// frame goes to RAM): never per played frame.
pub fn render_rgba(device: &wgpu::Device, queue: &wgpu::Queue, frame: &YuvFrame) -> Option<Vec<u8>> {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut renderer = YuvRenderer::new(device, format);
    renderer.upload(device, queue, frame);
    if !renderer.has_frame() {
        return None;
    }
    let (w, h) = (frame.width, frame.height);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("snapcue-yuv-readback"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let row = w as usize * 4;
    let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("snapcue-yuv-readback"),
        size: (padded * h as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let view = target.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("snapcue-yuv-readback"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        renderer.draw(&mut pass);
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded as u32), rows_per_image: Some(h) },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    let submission = queue.submit(Some(encoder.finish()));
    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result.is_ok());
    });
    device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None }).ok()?;
    if !rx.recv().unwrap_or(false) {
        return None;
    }
    let mapped = slice.get_mapped_range();
    let mut out = Vec::with_capacity(row * h as usize);
    for line in mapped.chunks(padded).take(h as usize) {
        out.extend_from_slice(&line[..row]);
    }
    drop(mapped);
    readback.unmap();
    Some(out)
}

impl YuvFrame {
    /// Nearest-neighbour RGBA thumbnail of `out_w × out_h` pixels (cheap: one colour conversion per output pixel).
    pub fn sample_rgba(&self, out_w: u32, out_h: u32) -> Vec<u8> {
        if self.gpu.is_some() {
            // Read the whole picture back once and pick the samples from it.
            let full = self.to_rgba();
            let (w, h) = (self.width as usize, self.height as usize);
            let mut out = vec![255u8; (out_w * out_h * 4) as usize];
            for oy in 0..out_h as usize {
                let y = (oy * h / out_h as usize).min(h - 1);
                for ox in 0..out_w as usize {
                    let x = (ox * w / out_w as usize).min(w - 1);
                    let (i, j) = ((oy * out_w as usize + ox) * 4, (y * w + x) * 4);
                    out[i..i + 3].copy_from_slice(&full[j..j + 3]);
                }
            }
            return out;
        }
        let (bits, shift) = match self.format {
            YuvFormat::Nv12 => (8u32, 0u32),
            YuvFormat::P010 => (10, 6),
        };
        let maxcode = ((1u32 << bits) - 1) as f32;
        let bps = self.format.bytes_per_sample();
        let sample = |data: &[u8], index: usize| -> f32 {
            match self.format {
                YuvFormat::Nv12 => data[index] as f32,
                YuvFormat::P010 => (u16::from_le_bytes([data[index * 2], data[index * 2 + 1]]) >> shift) as f32,
            }
        };
        let scale = |code: f32| (1u32 << (bits - 8)) as f32 * code / maxcode;
        let (luma, chroma) = if self.full_range {
            ([0.0, 1.0], [0.5 * (maxcode + 1.0) / maxcode, 1.0])
        } else {
            (
                [scale(16.0), maxcode / (scale(235.0) * maxcode - scale(16.0) * maxcode)],
                [scale(128.0), maxcode / (scale(240.0) * maxcode - scale(16.0) * maxcode)],
            )
        };
        let (kr, kb) = self.matrix.coefficients();
        let (cw, ch) = self.chroma_size();
        let mut out = vec![255u8; (out_w * out_h * 4) as usize];
        for oy in 0..out_h as usize {
            let y = (oy * self.height as usize / out_h as usize).min(self.height as usize - 1);
            for ox in 0..out_w as usize {
                let x = (ox * self.width as usize / out_w as usize).min(self.width as usize - 1);
                let yy = (sample(&self.y, y * self.y_stride / bps + x) / maxcode - luma[0]) * luma[1];
                let cx = (x / 2).min(cw as usize - 1);
                let cy = (y / 2).min(ch as usize - 1);
                let base = cy * self.uv_stride / bps + cx * 2;
                let u = (sample(&self.uv, base) / maxcode - chroma[0]) * chroma[1];
                let v = (sample(&self.uv, base + 1) / maxcode - chroma[0]) * chroma[1];
                let r = yy + 2.0 * (1.0 - kr) * v;
                let bl = yy + 2.0 * (1.0 - kb) * u;
                let g = (yy - kr * r - kb * bl) / (1.0 - kr - kb);
                let i = (oy * out_w as usize + ox) * 4;
                out[i] = (r.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                out[i + 1] = (g.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                out[i + 2] = (bl.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        }
        out
    }

    /// Converts the frame to 8-bit RGBA on the CPU (with the same math as the shader, interpolating the chroma
    /// bilinearly). It is slow at 4K: only for the OCR and the captures, which request it from time to time. A frame
    /// that lives on the GPU is converted there by the shader and read back.
    pub fn to_rgba(&self) -> Vec<u8> {
        if let Some(surface) = self.gpu.as_ref() {
            return render_rgba(&surface.device, &surface.queue, self)
                .unwrap_or_else(|| vec![0; self.width as usize * self.height as usize * 4]);
        }
        let (w, h) = (self.width as usize, self.height as usize);
        let (cw, ch) = (self.chroma_size().0 as usize, self.chroma_size().1 as usize);
        let (bits, shift) = match self.format {
            YuvFormat::Nv12 => (8u32, 0u32),
            YuvFormat::P010 => (10, 6),
        };
        let maxcode = ((1u32 << bits) - 1) as f32;
        let sample = |data: &[u8], index: usize| -> f32 {
            match self.format {
                YuvFormat::Nv12 => data[index] as f32,
                YuvFormat::P010 => (u16::from_le_bytes([data[index * 2], data[index * 2 + 1]]) >> shift) as f32,
            }
        };
        let scale = |code: f32| (1u32 << (bits - 8)) as f32 * code / maxcode;
        let (luma, chroma) = if self.full_range {
            ([0.0, 1.0], [0.5 * (maxcode + 1.0) / maxcode, 1.0])
        } else {
            (
                [scale(16.0), maxcode / (scale(235.0) * maxcode - scale(16.0) * maxcode)],
                [scale(128.0), maxcode / (scale(240.0) * maxcode - scale(16.0) * maxcode)],
            )
        };
        let (kr, kb) = self.matrix.coefficients();
        let y_at = |x: usize, y: usize| sample(&self.y, y * self.y_stride / self.format.bytes_per_sample() + x) / maxcode;
        let uv_at = |x: i64, y: i64| -> (f32, f32) {
            let x = x.clamp(0, cw as i64 - 1) as usize;
            let y = y.clamp(0, ch as i64 - 1) as usize;
            let base = y * self.uv_stride / self.format.bytes_per_sample() + x * 2;
            (sample(&self.uv, base) / maxcode, sample(&self.uv, base + 1) / maxcode)
        };
        let mut out = vec![255u8; w * h * 4];
        for y in 0..h {
            let cy = (y as f32 + 0.5) * 0.5 - 0.5;
            let fy = cy - cy.floor();
            for x in 0..w {
                let cx = (x as f32 + 0.5) * 0.5 - 0.5;
                let fx = cx - cx.floor();
                let (x0, y0) = (cx.floor() as i64, cy.floor() as i64);
                let (a, b, c, d) = (uv_at(x0, y0), uv_at(x0 + 1, y0), uv_at(x0, y0 + 1), uv_at(x0 + 1, y0 + 1));
                let mix = |p: f32, q: f32, t: f32| p + (q - p) * t;
                let u = mix(mix(a.0, b.0, fx), mix(c.0, d.0, fx), fy);
                let v = mix(mix(a.1, b.1, fx), mix(c.1, d.1, fx), fy);
                let yy = (y_at(x, y) - luma[0]) * luma[1];
                let u = (u - chroma[0]) * chroma[1];
                let v = (v - chroma[0]) * chroma[1];
                let r = yy + 2.0 * (1.0 - kr) * v;
                let bl = yy + 2.0 * (1.0 - kb) * u;
                let g = (yy - kr * r - kb * bl) / (1.0 - kr - kb);
                let i = (y * w + x) * 4;
                out[i] = (r.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                out[i + 1] = (g.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                out[i + 2] = (bl.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        }
        out
    }
}

/// Video drawing inside egui: the new frame (if any) is uploaded in `prepare` and painted in `paint`.
pub struct YuvCallback {
    pub frame: Option<Arc<YuvFrame>>,
    /// Serial number of the frame: while it does not change, it is not uploaded to the GPU again.
    pub serial: u64,
    /// Visible part of the image (see [`YuvRenderer::set_crop`]).
    pub crop: [f32; 4],
}

impl egui_wgpu::CallbackTrait for YuvCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(renderer) = resources.get_mut::<YuvRenderer>() {
            if let Some(frame) = self.frame.as_ref() {
                if renderer.uploaded != Some(self.serial) {
                    renderer.upload(device, queue, frame);
                    renderer.uploaded = Some(self.serial);
                }
            }
            renderer.set_crop(queue, self.crop);
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: eframe::egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        if let Some(renderer) = resources.get::<YuvRenderer>() {
            renderer.draw(pass);
        }
    }
}

/// Registers the renderer in egui's resources (once, when the window is created) and checks whether the direct player
/// can hand its frames over without copies (see [`crate::gpu_share`]).
pub fn install(render_state: &egui_wgpu::RenderState) {
    let renderer = YuvRenderer::new(&render_state.device, render_state.target_format);
    render_state.renderer.write().callback_resources.insert(renderer);
    crate::gpu_share::install(&render_state.adapter, &render_state.device, &render_state.queue);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test device: `None` if the machine has no usable GPU.
    fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
    }

    /// Draws `frame` into an RGBA8 texture and returns its pixels.
    fn render(device: &wgpu::Device, queue: &wgpu::Queue, frame: &YuvFrame) -> Vec<u8> {
        render_rgba(device, queue, frame).expect("render")
    }

    /// Uniform 64×8 frame with the given (Y, U, V) values.
    fn flat(format: YuvFormat, y: u16, u: u16, v: u16, matrix: YuvMatrix, full: bool) -> YuvFrame {
        let (w, h) = (64u32, 8u32);
        let bps = format.bytes_per_sample();
        let put = |value: u16, out: &mut Vec<u8>| match format {
            YuvFormat::Nv12 => out.push(value as u8),
            YuvFormat::P010 => out.extend_from_slice(&(value << 6).to_le_bytes()),
        };
        let mut yp = Vec::new();
        for _ in 0..w * h {
            put(y, &mut yp);
        }
        let mut uvp = Vec::new();
        for _ in 0..(w / 2) * (h / 2) {
            put(u, &mut uvp);
            put(v, &mut uvp);
        }
        YuvFrame {
            format,
            width: w,
            height: h,
            y: yp.into(),
            y_stride: w as usize * bps,
            uv: uvp.into(),
            uv_stride: (w / 2) as usize * 2 * bps,
            matrix,
            full_range: full,
            gpu: None,
        }
    }

    fn pixel(rgba: &[u8], x: usize, y: usize) -> [u8; 3] {
        let i = (y * 64 + x) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2]]
    }

    fn assert_close(got: [u8; 3], want: [u8; 3], what: &str) {
        for c in 0..3 {
            assert!((got[c] as i32 - want[c] as i32).abs() <= 2, "{what}: obtuve {got:?}, esperaba {want:?}");
        }
    }

    #[test]
    fn nv12_de_rango_limitado_da_negro_blanco_y_color() {
        let Some((device, queue)) = device() else {
            eprintln!("sin GPU: se omite la prueba del shader YUV");
            return;
        };
        // Black and white in limited range.
        let black = render(&device, &queue, &flat(YuvFormat::Nv12, 16, 128, 128, YuvMatrix::Bt709, false));
        assert_close(pixel(&black, 10, 3), [0, 0, 0], "negro");
        let white = render(&device, &queue, &flat(YuvFormat::Nv12, 235, 128, 128, YuvMatrix::Bt709, false));
        assert_close(pixel(&white, 10, 3), [255, 255, 255], "blanco");
        // BT.709 red in limited range: (Y,U,V) = (63, 102, 240).
        let red = render(&device, &queue, &flat(YuvFormat::Nv12, 63, 102, 240, YuvMatrix::Bt709, false));
        assert_close(pixel(&red, 20, 4), [255, 0, 0], "rojo 709");
        // The same (63,102,240) with the 601 matrix is NOT pure red: the matrix matters.
        let other = render(&device, &queue, &flat(YuvFormat::Nv12, 63, 102, 240, YuvMatrix::Bt601, false));
        assert_ne!(pixel(&red, 20, 4), pixel(&other, 20, 4));
    }

    #[test]
    fn p010_de_diez_bits_coincide_con_el_de_ocho() {
        let Some((device, queue)) = device() else {
            eprintln!("sin GPU: se omite la prueba del shader YUV");
            return;
        };
        // The same colors with 10-bit codes (×4).
        let eight = render(&device, &queue, &flat(YuvFormat::Nv12, 63, 102, 240, YuvMatrix::Bt709, false));
        let ten = render(&device, &queue, &flat(YuvFormat::P010, 63 * 4, 102 * 4, 240 * 4, YuvMatrix::Bt709, false));
        assert_close(pixel(&ten, 20, 4), pixel(&eight, 20, 4), "10 bits frente a 8");
        let white = render(&device, &queue, &flat(YuvFormat::P010, 940, 512, 512, YuvMatrix::Bt709, false));
        assert_close(pixel(&white, 5, 1), [255, 255, 255], "blanco de 10 bits");
    }

    #[test]
    fn el_rango_completo_no_estira_la_luma() {
        let Some((device, queue)) = device() else {
            eprintln!("sin GPU: se omite la prueba del shader YUV");
            return;
        };
        let grey = render(&device, &queue, &flat(YuvFormat::Nv12, 128, 128, 128, YuvMatrix::Bt709, true));
        assert_close(pixel(&grey, 8, 2), [128, 128, 128], "gris de rango completo");
    }

    #[test]
    fn la_conversion_en_cpu_coincide_con_la_del_shader() {
        let Some((device, queue)) = device() else {
            eprintln!("sin GPU: se omite la prueba del shader YUV");
            return;
        };
        for (format, y, u, v) in [(YuvFormat::Nv12, 63, 102, 240), (YuvFormat::P010, 400, 300, 700), (YuvFormat::Nv12, 180, 90, 60)] {
            let frame = flat(format, y, u, v, YuvMatrix::Bt709, false);
            let gpu = render(&device, &queue, &frame);
            let cpu = frame.to_rgba();
            let worst = gpu.iter().zip(cpu.iter()).enumerate().filter(|(i, _)| i % 4 != 3).map(|(_, (a, b))| (*a as i32 - *b as i32).abs()).max().unwrap();
            assert!(worst <= 2, "{format:?}: la CPU y la GPU difieren en {worst} niveles");
        }
    }

    #[test]
    fn el_recorte_muestra_solo_un_trozo_de_la_imagen() {
        let Some((device, queue)) = device() else {
            eprintln!("sin GPU: se omite la prueba del shader YUV");
            return;
        };
        // Left half black, right half white: cropping the right side leaves everything white.
        let (w, h) = (64u32, 8u32);
        let mut yp = vec![16u8; (w * h) as usize];
        for row in 0..h as usize {
            for x in (w as usize / 2)..w as usize {
                yp[row * w as usize + x] = 235;
            }
        }
        let uv = vec![128u8; (w / 2 * (h / 2) * 2) as usize];
        let frame = YuvFrame { format: YuvFormat::Nv12, width: w, height: h, y: yp.into(), y_stride: w as usize, uv: uv.into(), uv_stride: w as usize, matrix: YuvMatrix::Bt709, full_range: false, gpu: None };
        let mut renderer = YuvRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        renderer.upload(&device, &queue, &frame);
        renderer.set_crop(&queue, [0.5, 0.0, 0.5, 1.0]);
        // Manual drawing onto a texture (same as `render`, but with the crop already set).
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("destino"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor { label: Some("lectura"), size: (w * 4 * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let view = target.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("yuv"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, resolve_target: None, depth_slice: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            renderer.draw(&mut pass);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &readback, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
        let data = slice.get_mapped_range().to_vec();
        assert_close(pixel(&data, 2, 3), [255, 255, 255], "borde izquierdo del recorte");
        assert_close(pixel(&data, 60, 3), [255, 255, 255], "borde derecho del recorte");
    }

    #[test]
    fn un_fotograma_incoherente_se_ignora() {
        let mut frame = flat(YuvFormat::Nv12, 16, 128, 128, YuvMatrix::Bt709, false);
        frame.y = vec![0u8; 10].into();
        assert!(!frame.is_consistent());
    }
}
