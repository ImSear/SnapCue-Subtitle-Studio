//! CPU painter for egui meshes. The video texture borrows the full RGBA
//! frame until presentation. Only the visible viewport is rasterized.
use super::{VIDEO, Window, egui};
use egui::{
    Color32, TextureId,
    epaint::{ClippedPrimitive, Primitive, Vertex},
};
use egui_winit::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use snapcue_contracts::VideoFrame;
use std::collections::HashMap;
use windows_hal::Win32::{Foundation::HWND, Graphics::Gdi::*};

#[derive(Default)]
pub(super) struct Canvas {
    size: [usize; 2],
    pixels: Vec<u32>,
    textures: HashMap<TextureId, Image>,
}

struct Image {
    size: [usize; 2],
    pixels: Vec<[u8; 4]>,
    nearest: bool,
}

struct Texture<'a> {
    size: [usize; 2],
    pixels: &'a [[u8; 4]],
    nearest: bool,
}

// Interpolate four channels at once. Each has a dedicated 16-bit lane,
// including room for both the 8-bit weight and round-to-nearest bias.
const LANES: u64 = 0x00ff_00ff_00ff_00ff;

#[inline(always)]
fn wide(rgba: [u8; 4]) -> u64 {
    let p = u64::from(u32::from_le_bytes(rgba));
    (p | (p << 24)) & LANES
}

#[inline(always)]
fn blend(a: u64, b: u64, weight: u64) -> u64 {
    ((a * (256 - weight) + b * weight + 0x0080_0080_0080_0080) >> 8) & LANES
}

#[inline(always)]
fn dib(p: u64) -> u32 {
    pack(((p as u32 & 0x00ff_00ff) | ((p >> 24) as u32 & 0xff00_ff00)).to_le_bytes())
}

#[inline]
fn sample_pair(pos: f32, size: usize) -> (usize, u64) {
    let pos = pos.clamp(0.0, (size - 1) as f32);
    let base = (pos as usize).min(size - 2);
    (base, ((pos - base as f32) * 256.0 + 0.5) as u64)
}

/// The editor submits an opaque video as a single, axis-aligned egui quad.
/// Compute sample positions once per column/row instead of interpolating two
/// triangles, UVs and colors separately for every visible pixel.
fn video_rect(
    pixels: &mut [u32],
    stride: usize,
    [left, top, right, bottom]: [usize; 4],
    scale: f32,
    tex: &Texture<'_>,
    mesh: &egui::Mesh,
) -> bool {
    let [a, b, c, d] = mesh.vertices.as_slice() else {
        return false;
    };
    let [w, h] = tex.size;
    if w < 2
        || h < 2
        || mesh.indices != [0, 1, 2, 2, 1, 3]
        || a.pos.x != c.pos.x
        || a.pos.y != b.pos.y
        || b.pos.x != d.pos.x
        || c.pos.y != d.pos.y
        || a.pos.x >= d.pos.x
        || a.pos.y >= d.pos.y
        || mesh.vertices.iter().any(|v| v.color != Color32::WHITE)
        || [a.uv, b.uv, c.uv, d.uv]
            != [
                egui::Pos2::ZERO,
                egui::pos2(1.0, 0.0),
                egui::pos2(0.0, 1.0),
                egui::pos2(1.0, 1.0),
            ]
    {
        return false;
    }
    let start = a.pos * scale;
    let end = d.pos * scale;
    let step = egui::vec2(w as f32, h as f32) / (end - start);
    let edge = |v: f32| (v - 0.5).ceil() as usize;
    let x0 = edge(start.x).max(left);
    let x1 = edge(end.x).min(right);
    let y0 = edge(start.y).max(top);
    let y1 = edge(end.y).min(bottom);
    if x0 >= x1 || y0 >= y1 {
        return true;
    }
    // A native, pixel-aligned window only needs a channel swap.
    if step == egui::Vec2::splat(1.0) && start == start.round() {
        for y in y0..y1 {
            let offset = (y as f32 - start.y) as usize * w + (x0 as f32 - start.x) as usize;
            let dst = &mut pixels[y * stride + x0..y * stride + x1];
            for (p, &rgba) in dst.iter_mut().zip(&tex.pixels[offset..offset + x1 - x0]) {
                *p = pack(rgba);
            }
        }
        return true;
    }
    let columns: Vec<_> = (x0..x1)
        .map(|x| sample_pair((x as f32 + 0.5 - start.x) * step.x - 0.5, w))
        .collect();
    for y in y0..y1 {
        let (row, fy) = sample_pair((y as f32 + 0.5 - start.y) * step.y - 0.5, h);
        let rows = &tex.pixels[row * w..(row + 2) * w];
        let dst = &mut pixels[y * stride + x0..y * stride + x1];
        for (p, &(x, fx)) in dst.iter_mut().zip(&columns) {
            let horizontal = |i| blend(wide(rows[i]), wide(rows[i + 1]), fx);
            *p = dib(blend(horizontal(x), horizontal(w + x), fy));
        }
    }
    true
}

// Premultiplied colors as little-endian BGRA, ready for a top-down 32-bit DIB.
#[inline]
fn pack(rgba: [u8; 4]) -> u32 {
    u32::from_le_bytes(rgba).swap_bytes().rotate_right(8)
}

#[inline]
fn unpack(pixel: u32) -> [u8; 4] {
    pixel.rotate_left(8).swap_bytes().to_le_bytes()
}

#[inline]
fn mix(a: u32, b: u32, weight: u32) -> u32 {
    const M: u32 = 0x00ff00ff;
    let pair =
        |a: u32, b: u32| (((a & M) * (256 - weight) + (b & M) * weight + 0x00800080) >> 8) & M;
    pair(a, b) | (pair(a >> 8, b >> 8) << 8)
}

#[inline]
fn over(dst: &mut u32, src: u32) {
    let alpha = src >> 24;
    if alpha == 255 {
        *dst = src;
    } else if src != 0 {
        let bg = mix(*dst, 0, alpha + (alpha >> 7)).to_le_bytes();
        let fg = src.to_le_bytes();
        *dst = u32::from_le_bytes(std::array::from_fn(|i| fg[i].saturating_add(bg[i])));
    }
}

#[inline]
fn tint(a: u32, b: u32) -> u32 {
    if b == u32::MAX {
        return a;
    }
    let (a, b) = (a.to_le_bytes(), b.to_le_bytes());
    u32::from_le_bytes(std::array::from_fn(|i| {
        ((u16::from(a[i]) * u16::from(b[i]) + 127) / 255) as u8
    }))
}

impl Texture<'_> {
    #[inline]
    fn sample(&self, u: f32, v: f32) -> u32 {
        let [w, h] = self.size;
        let u = u.clamp(0.0, (w - 1) as f32);
        let v = v.clamp(0.0, (h - 1) as f32);
        if self.nearest {
            return pack(self.pixels[v.round() as usize * w + u.round() as usize]);
        }
        let (x, y) = (u as usize, v as usize);
        let fx = ((u - x as f32) * 256.0 + 0.5) as u32;
        let fy = ((v - y as f32) * 256.0 + 0.5) as u32;
        let right = (x + 1).min(w - 1);
        let horizontal = |row: usize| {
            mix(
                pack(self.pixels[row * w + x]),
                pack(self.pixels[row * w + right]),
                fx,
            )
        };
        let top = horizontal(y);
        if fy == 0 {
            top
        } else {
            mix(top, horizontal((y + 1).min(h - 1)), fy)
        }
    }
}

#[derive(Clone, Copy)]
struct Point {
    x: f32,
    y: f32,
    uv: egui::Vec2,
    color: [f32; 4],
}

impl Point {
    fn vertex(v: Vertex, scale: f32, [w, h]: [usize; 2]) -> Self {
        Self {
            x: v.pos.x * scale,
            y: v.pos.y * scale,
            uv: egui::vec2(v.uv.x * w as f32 - 0.5, v.uv.y * h as f32 - 0.5),
            color: v.color.to_array().map(f32::from),
        }
    }
    #[inline]
    fn at(self, other: Self, y: f32) -> Self {
        let f = (y - self.y) / (other.y - self.y);
        Self {
            x: self.x + (other.x - self.x) * f,
            y,
            uv: self.uv + (other.uv - self.uv) * f,
            color: std::array::from_fn(|i| self.color[i] + (other.color[i] - self.color[i]) * f),
        }
    }
}

fn span(
    dst: &mut [u32],
    x: usize,
    a: Point,
    b: Point,
    texture: &Texture<'_>,
    solid: bool,
    color: Option<u32>,
) {
    if let Some(value) = color
        && solid
    {
        if value >> 24 == 255 {
            dst.fill(value);
        } else {
            for p in dst {
                over(p, value);
            }
        }
        return;
    }
    let inv = (b.x - a.x).recip();
    let offset = x as f32 + 0.5 - a.x;
    let step = (b.uv - a.uv) * inv;
    let first = a.uv + step * offset;
    if let Some(value) = color {
        for (i, p) in dst.iter_mut().enumerate() {
            let uv = first + step * i as f32;
            over(p, tint(texture.sample(uv.x, uv.y), value));
        }
        return;
    }
    for (i, p) in dst.iter_mut().enumerate() {
        let f = (offset + i as f32) * inv;
        let shade = pack(std::array::from_fn(|k| {
            (a.color[k] + (b.color[k] - a.color[k]) * f + 0.5) as u8
        }));
        let uv = first + step * i as f32;
        let value = if solid {
            shade
        } else {
            tint(texture.sample(uv.x, uv.y), shade)
        };
        over(p, value);
    }
}

fn triangle(
    pixels: &mut [u32],
    width: usize,
    [left, top, right, bottom]: [usize; 4],
    scale: f32,
    tex: &Texture<'_>,
    v: [Vertex; 3],
) {
    let solid = v.iter().all(|p| p.uv == egui::epaint::WHITE_UV);
    let color =
        (v[0].color == v[1].color && v[0].color == v[2].color).then(|| pack(v[0].color.to_array()));
    let mut points = v.map(|p| Point::vertex(p, scale, tex.size));
    points.sort_unstable_by(|a, b| a.y.total_cmp(&b.y));
    let [p, q, r] = points;
    let row = |y: f32| ((y - 0.5).ceil() as usize).clamp(top, bottom);
    let col = |x: f32| ((x - 0.5).ceil() as usize).clamp(left, right);
    // Half-open spans give adjacent triangles exactly one owner for each pixel.
    for (start, end) in [(p, q), (q, r)] {
        for y in row(start.y)..row(end.y) {
            let line = y as f32 + 0.5;
            let mut a = p.at(r, line);
            let mut b = start.at(end, line);
            if b.x < a.x {
                std::mem::swap(&mut a, &mut b);
            }
            let (x1, x2) = (col(a.x), col(b.x));
            if x1 < x2 {
                span(
                    &mut pixels[y * width + x1..y * width + x2],
                    x1,
                    a,
                    b,
                    tex,
                    solid,
                    color,
                );
            }
        }
    }
}

impl Canvas {
    fn update(&mut self, id: TextureId, delta: egui::epaint::ImageDelta) {
        let egui::ImageData::Color(image) = delta.image;
        let [w, h] = image.size;
        let nearest = delta.options.magnification == egui::TextureFilter::Nearest;
        if let Some([x, y]) = delta.pos {
            let Some(old) = self.textures.get_mut(&id) else {
                return;
            };
            let [stride, height] = old.size;
            if x + w > stride || y + h > height || w == 0 {
                return;
            }
            old.nearest = nearest;
            for (r, src) in image.pixels.chunks_exact(w).enumerate() {
                let begin = (r + y) * stride + x;
                for (dst, p) in old.pixels[begin..begin + w].iter_mut().zip(src) {
                    *dst = p.to_array();
                }
            }
        } else {
            self.textures.insert(
                id,
                Image {
                    size: image.size,
                    nearest,
                    pixels: image.pixels.iter().map(|p| p.to_array()).collect(),
                },
            );
        }
    }

    pub(super) fn draw(
        &mut self,
        size: [usize; 2],
        scale: f32,
        clear: Color32,
        changes: egui::TexturesDelta,
        jobs: &[ClippedPrimitive],
        frame: Option<&VideoFrame>,
    ) {
        let [w, h] = size;
        self.size = size;
        self.pixels.resize(w * h, 0);
        self.pixels.fill(pack(clear.to_array()));
        for (id, delta) in changes.set {
            self.update(id, delta);
        }
        for job in jobs {
            let Primitive::Mesh(mesh) = &job.primitive else {
                continue;
            };
            let tex = if mesh.texture_id == VIDEO {
                let Some(frame) = frame else { continue };
                Texture {
                    size: [frame.width as usize, frame.height as usize],
                    pixels: frame.rgba.as_chunks::<4>().0,
                    nearest: false,
                }
            } else {
                let Some(image) = self.textures.get(&mesh.texture_id) else {
                    continue;
                };
                Texture {
                    size: image.size,
                    pixels: &image.pixels,
                    nearest: image.nearest,
                }
            };
            if tex.size.contains(&0) || tex.size[0] * tex.size[1] > tex.pixels.len() {
                continue;
            }
            let rect = job.clip_rect;
            let clip = [rect.left(), rect.top(), rect.right(), rect.bottom()]
                .map(|n| (n * scale).round() as usize);
            let clip = [
                clip[0].min(w),
                clip[1].min(h),
                clip[2].min(w),
                clip[3].min(h),
            ];
            if clip[0] >= clip[2] || clip[1] >= clip[3] {
                continue;
            }
            if mesh.texture_id == VIDEO && video_rect(&mut self.pixels, w, clip, scale, &tex, mesh)
            {
                continue;
            }
            for ids in mesh.indices.as_chunks::<3>().0 {
                let [Some(a), Some(b), Some(c)] =
                    ids.map(|i| mesh.vertices.get(i as usize).copied())
                else {
                    continue;
                };
                triangle(&mut self.pixels, w, clip, scale, &tex, [a, b, c]);
            }
        }
        for id in changes.free {
            self.textures.remove(&id);
        }
    }

    pub(super) fn image(&self) -> egui::ColorImage {
        egui::ColorImage::new(
            self.size,
            self.pixels
                .iter()
                .map(|&p| {
                    let [r, g, b, a] = unpack(p);
                    Color32::from_rgba_premultiplied(r, g, b, a)
                })
                .collect(),
        )
    }

    pub(super) fn present(&self, window: &Window) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        let hwnd = HWND(handle.hwnd.get() as *mut _);
        let [w, h] = self.size.map(|v| v as u32);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: this UI thread holds the window for the whole call. The top-down
        // DIB is tightly packed and the slice contains exactly w*h BGRA pixels.
        unsafe {
            let dc = GetDC(hwnd);
            if !dc.is_invalid() {
                SetDIBitsToDevice(
                    dc,
                    0,
                    0,
                    w,
                    h,
                    0,
                    0,
                    0,
                    h,
                    self.pixels.as_ptr().cast(),
                    &info,
                    DIB_RGB_COLORS,
                );
                ReleaseDC(hwnd, dc);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(id: TextureId, clip: egui::Rect) -> ClippedPrimitive {
        let mut mesh = egui::Mesh::with_texture(id);
        mesh.add_rect_with_uv(
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(4.0, 2.0)),
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        ClippedPrimitive {
            clip_rect: clip,
            primitive: Primitive::Mesh(mesh),
        }
    }

    #[test]
    fn scaled_video_filters_every_channel_like_the_triangle_sampler() {
        let src: Vec<_> = (0..8u8)
            .map(|n| [n * 36, 240 - n * 33, n * 27, 255])
            .collect();
        let tex = Texture {
            size: [4, 2],
            pixels: &src,
            nearest: false,
        };
        let Primitive::Mesh(mesh) = patch(VIDEO, egui::Rect::EVERYTHING).primitive else {
            unreachable!()
        };
        for (width, height) in [(2, 1), (6, 3), (8, 4), (14, 7)] {
            let mut out = vec![0; width * height];
            let scale = width as f32 / 4.0;
            assert!(video_rect(
                &mut out,
                width,
                [0, 0, width, height],
                scale,
                &tex,
                &mesh
            ));
            for (i, &pixel) in out.iter().enumerate() {
                let uv = |n: usize| (n as f32 + 0.5) / scale - 0.5;
                assert_eq!(pixel, tex.sample(uv(i % width), uv(i / width)));
            }
        }
    }

    #[test]
    fn video_is_borrowed_with_correct_channels_and_clip_edges() {
        let rgba: Vec<u8> = (0..8).flat_map(|v| [v * 27, 220 - v, 84, 255]).collect();
        let frame = VideoFrame {
            number: 2,
            pts: snapcue_contracts::Time(0),
            width: 4,
            height: 2,
            stride: 16,
            rgba: rgba.clone().into(),
        };
        let mut canvas = Canvas::default();
        let area = egui::Rect::from_min_max(egui::pos2(1.0, 0.0), egui::pos2(4.0, 2.0));
        canvas.draw(
            [4, 2],
            1.0,
            Color32::BLACK,
            Default::default(),
            &[patch(VIDEO, area)],
            Some(&frame),
        );
        let screenshot = canvas.image();
        assert!(canvas.textures.is_empty());
        for (i, color) in screenshot.pixels.iter().enumerate() {
            if i % 4 == 0 {
                assert_eq!(*color, Color32::BLACK);
            } else {
                assert_eq!(color.to_array(), rgba[i * 4..i * 4 + 4]);
            }
        }
    }

    #[test]
    fn premultiplied_textures_update_and_retire_without_color_leaks() {
        use egui::{ColorImage, TextureOptions, epaint::ImageDelta};
        let id = TextureId::Managed(3);
        let mut canvas = Canvas::default();
        let mut changes = egui::TexturesDelta::default();
        let half = Color32::from_rgba_premultiplied(128, 0, 0, 128);
        changes.set.push((
            id,
            ImageDelta::full(ColorImage::filled([4, 2], half), TextureOptions::LINEAR),
        ));
        changes.set.push((
            id,
            ImageDelta::partial(
                [3, 1],
                ColorImage::filled([1, 1], Color32::BLUE),
                TextureOptions::LINEAR,
            ),
        ));
        changes.free.push(id);
        canvas.draw(
            [4, 2],
            1.0,
            Color32::WHITE,
            changes,
            &[patch(id, egui::Rect::EVERYTHING)],
            None,
        );
        assert!(canvas.textures.is_empty());
        assert_eq!(canvas.image().pixels[7], Color32::BLUE);
        for c in &canvas.image().pixels[..7] {
            assert_eq!(*c, Color32::from_rgb(255, 127, 127));
        }
    }
}
