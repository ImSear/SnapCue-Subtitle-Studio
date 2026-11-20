//! Video on the GPU: the frame arrives as YUV (8-bit NV12 or 10-bit P010) and a shader converts it to RGB as it is
//! drawn, without going through the CPU. This is what video players do: at 4K it uploads 12 MB per frame instead of 33 MB.
//!
//! Pieces:
//! - [`YuvFrame`]: planes in RAM (what the decoder delivers).
//! - [`YuvRenderer`]: pipeline and textures; a frame is uploaded with [`YuvRenderer::upload`] and drawn in any
//!   `RenderPass` with [`YuvRenderer::draw`]. The test uses it on an off-screen texture; the interface
//!   through `egui_wgpu::CallbackTrait` (see [`YuvCallback`]).
//!
//! The textures are integer (`R8Uint/Rg8Uint` and `R16Uint/Rg16Uint`) and are read with `textureLoad`, so no
//! optional wgpu feature is required. Chroma is bilinearly interpolated inside the shader.

use eframe::egui_wgpu;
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

/// YUV 4:2:0 frame in RAM.
#[derive(Debug, Clone)]
pub struct YuvFrame {
    pub format: YuvFormat,
    pub width: u32,
    pub height: u32,
    pub y: Arc<Vec<u8>>,
    pub y_stride: usize,
    /// Interleaved UV plane (U, V, U, V…), of `width/2 × height/2` samples.
    pub uv: Arc<Vec<u8>>,
    pub uv_stride: usize,
    pub matrix: YuvMatrix,
    pub full_range: bool,
}

impl YuvFrame {
    fn chroma_size(&self) -> (u32, u32) {
        (self.width.div_ceil(2), self.height.div_ceil(2))
    }

    /// `true` if the planes have the size they declare.
    pub fn is_consistent(&self) -> bool {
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

const SHADER: &str = r#"
struct Params {
    size: vec2<f32>,
    shift: u32,
    srgb_out: u32,
    maxcode: f32,
    kr: f32,
    kb: f32,
    pad: f32,
    luma: vec2<f32>,    // desplazamiento y escala de la luma
    chroma: vec2<f32>,  // desplazamiento y escala del croma
    crop: vec4<f32>,    // parte visible de la imagen (x, y, ancho, alto) en 0..1: con zoom solo se ve un trozo
};
@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var tex_y: texture_2d<u32>;
@group(0) @binding(2) var tex_uv: texture_2d<u32>;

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
    return f32(textureLoad(tex_y, c, 0).x >> p.shift) / p.maxcode;
}

fn load_uv(x: i32, y: i32) -> vec2<f32> {
    let d = vec2<i32>(textureDimensions(tex_uv));
    let c = vec2<i32>(clamp(x, 0, d.x - 1), clamp(y, 0, d.y - 1));
    let t = textureLoad(tex_uv, c, 0);
    return vec2<f32>(f32(t.x >> p.shift), f32(t.y >> p.shift)) / p.maxcode;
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
    // Croma a media resolución, interpolado entre las cuatro muestras más cercanas.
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

/// Size of the uniform block (`Params`): 16 four-byte floats/integers.
const PARAMS_BYTES: usize = 16 * 4;

struct GpuFrame {
    format: YuvFormat,
    size: (u32, u32),
    tex_y: wgpu::Texture,
    tex_uv: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

/// YUV→RGB pipeline and the texture of the current frame.
pub struct YuvRenderer {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    srgb_target: bool,
    current: Option<GpuFrame>,
    /// Serial number of the last uploaded frame (the same frame is not uploaded again).
    uploaded: Option<u64>,
}

impl YuvRenderer {
    pub fn new(device: &wgpu::Device, target: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("snapcue-yuv"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let uint_tex = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Uint,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("snapcue-yuv-layout"),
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
                uint_tex(1),
                uint_tex(2),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("snapcue-yuv-pipeline-layout"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("snapcue-yuv-pipeline"),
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
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapcue-yuv-params"),
            size: PARAMS_BYTES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { pipeline, layout, params, srgb_target: target.is_srgb(), current: None, uploaded: None }
    }

    /// Uploads a frame (creates the textures if the size or the format changed).
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, frame: &YuvFrame) {
        if !frame.is_consistent() {
            return;
        }
        let (cw, ch) = frame.chroma_size();
        let recreate = !matches!(&self.current, Some(c) if c.format == frame.format && c.size == (frame.width, frame.height));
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
                layout: &self.layout,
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
            self.current = Some(GpuFrame { format: frame.format, size: (frame.width, frame.height), tex_y, tex_uv, bind_group });
        }
        let Some(current) = self.current.as_ref() else {
            return;
        };
        let bps = frame.format.bytes_per_sample();
        let write = |texture: &wgpu::Texture, data: &[u8], stride: usize, w: u32, h: u32, samples: usize| {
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
            let _ = samples;
        };
        write(&current.tex_y, &frame.y, frame.y_stride, frame.width, frame.height, bps);
        write(&current.tex_uv, &frame.uv, frame.uv_stride, cw, ch, 2 * bps);
        queue.write_buffer(&self.params, 0, &self.params_bytes(frame));
    }

    /// Uniform block values for a frame.
    fn params_bytes(&self, frame: &YuvFrame) -> [u8; PARAMS_BYTES] {
        let (bits, shift): (f32, u32) = match frame.format {
            YuvFormat::Nv12 => (8.0, 0),
            YuvFormat::P010 => (10.0, 6),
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
            0,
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
        self.current.is_some()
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
        let Some(current) = self.current.as_ref() else {
            return;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &current.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

impl YuvFrame {
    /// Nearest-neighbour RGBA thumbnail of `out_w × out_h` pixels (cheap: one colour conversion per output pixel).
    pub fn sample_rgba(&self, out_w: u32, out_h: u32) -> Vec<u8> {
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
    /// bilinearly). It is slow at 4K: only for the OCR and the captures, which request it from time to time.
    pub fn to_rgba(&self) -> Vec<u8> {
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

/// Registers the renderer in egui's resources (once, when the window is created).
pub fn install(render_state: &egui_wgpu::RenderState) {
    let renderer = YuvRenderer::new(&render_state.device, render_state.target_format);
    render_state.renderer.write().callback_resources.insert(renderer);
}

