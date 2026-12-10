//! Test-only: paint what egui produced in a frame into a PNG, without a window or a GPU.
//!
//! egui turns every frame into triangles (`Context::tessellate`) plus texture updates (the font atlas, plot
//! images). This keeps the textures across frames, rasterises the triangles in software with premultiplied-alpha
//! blending in gamma space (what egui's own renderers do), clips to each primitive's scissor rectangle, and writes
//! the result. It lets headless UI tests save a real picture of a screen for review.

use eframe::egui::{self, epaint, Color32, TextureId};
use std::collections::HashMap;

#[derive(Default)]
pub struct Snapshotter {
    textures: HashMap<TextureId, (usize, usize, Vec<Color32>)>,
    /// Each texture's filtering, so a nearest-filtered picture (the Image Wall) is drawn as the GPU draws it.
    options: HashMap<TextureId, egui::TextureOptions>,
}

impl Snapshotter {
    /// Apply a frame's texture changes. Call for EVERY frame (textures are uploaded once and reused).
    pub fn update(&mut self, delta: &egui::TexturesDelta) {
        for (id, d) in &delta.set {
            let (w, h, px): (usize, usize, Vec<Color32>) = match &d.image {
                egui::ImageData::Color(img) => (img.size[0], img.size[1], img.pixels.clone()),
                egui::ImageData::Font(f) => (f.size[0], f.size[1], f.srgba_pixels(None).collect()),
            };
            match d.pos {
                None => {
                    self.textures.insert(*id, (w, h, px));
                    self.options.insert(*id, d.options);
                }
                Some([x0, y0]) => {
                    if let Some((tw, _, tex)) = self.textures.get_mut(id) {
                        for y in 0..h {
                            for x in 0..w {
                                let i = (y0 + y) * *tw + x0 + x;
                                if i < tex.len() {
                                    tex[i] = px[y * w + x];
                                }
                            }
                        }
                    }
                }
            }
        }
        for id in &delta.free {
            self.textures.remove(id);
            self.options.remove(id);
        }
    }

    fn sample(&self, id: TextureId, u: f32, v: f32, magnified: bool) -> [f32; 4] {
        let Some((w, h, px)) = self.textures.get(&id) else { return [1.0; 4] };
        let filter = self.options.get(&id).map_or(egui::TextureFilter::Linear, |o| if magnified { o.magnification } else { o.minification });
        if filter == egui::TextureFilter::Nearest {
            let (x, y) = (((u * *w as f32).floor().max(0.0) as usize).min(w - 1), ((v * *h as f32).floor().max(0.0) as usize).min(h - 1));
            let c = px[y * w + x];
            return [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0, c.a() as f32 / 255.0];
        }
        // bilinear
        let x = (u * *w as f32 - 0.5).clamp(0.0, (*w - 1) as f32);
        let y = (v * *h as f32 - 0.5).clamp(0.0, (*h - 1) as f32);
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let get = |xx: usize, yy: usize| {
            let c = px[yy * w + xx];
            [c.r() as f32, c.g() as f32, c.b() as f32, c.a() as f32]
        };
        let (a, b, c, d) = (get(x0, y0), get(x1, y0), get(x0, y1), get(x1, y1));
        let mut o = [0.0; 4];
        for k in 0..4 {
            o[k] = (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy;
            o[k] /= 255.0;
        }
        o
    }

    /// Rasterise one frame's shapes into straight RGBA (row 0 at the top), `w` x `h` pixels at `ppp`.
    pub fn render(&self, ctx: &egui::Context, out: &egui::FullOutput, w: usize, h: usize) -> Vec<u8> {
        let ppp = out.pixels_per_point;
        let prims = ctx.tessellate(out.shapes.clone(), ppp);
        let mut buf = vec![[0.0f32; 4]; w * h]; // premultiplied, 0..255
        for p in &prims {
            let epaint::Primitive::Mesh(mesh) = &p.primitive else { continue };
            let clip = p.clip_rect;
            let (cx0, cy0) = (((clip.min.x * ppp).floor().max(0.0)) as i64, ((clip.min.y * ppp).floor().max(0.0)) as i64);
            let (cx1, cy1) = ((((clip.max.x * ppp).ceil()) as i64).min(w as i64), (((clip.max.y * ppp).ceil()) as i64).min(h as i64));
            for t in mesh.indices.chunks_exact(3) {
                let v = [&mesh.vertices[t[0] as usize], &mesh.vertices[t[1] as usize], &mesh.vertices[t[2] as usize]];
                let pts = v.map(|v| (v.pos.x * ppp, v.pos.y * ppp));
                // more screen pixels than texels across the triangle: the texture is enlarged
                let tw = self.textures.get(&mesh.texture_id).map_or(1.0, |t| t.0 as f32);
                let du = v.iter().map(|v| v.uv.x).fold(f32::NEG_INFINITY, f32::max) - v.iter().map(|v| v.uv.x).fold(f32::INFINITY, f32::min);
                let dx = pts.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max) - pts.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
                let magnified = du * tw <= dx + 1e-3;
                let area = (pts[1].0 - pts[0].0) * (pts[2].1 - pts[0].1) - (pts[2].0 - pts[0].0) * (pts[1].1 - pts[0].1);
                if area.abs() < 1e-6 {
                    continue;
                }
                let minx = pts.iter().map(|p| p.0).fold(f32::INFINITY, f32::min).floor().max(cx0 as f32) as i64;
                let maxx = pts.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max).ceil().min(cx1 as f32) as i64;
                let miny = pts.iter().map(|p| p.1).fold(f32::INFINITY, f32::min).floor().max(cy0 as f32) as i64;
                let maxy = pts.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max).ceil().min(cy1 as f32) as i64;
                for py in miny..maxy {
                    for px in minx..maxx {
                        let (sx, sy) = (px as f32 + 0.5, py as f32 + 0.5);
                        let w0 = ((pts[1].0 - sx) * (pts[2].1 - sy) - (pts[2].0 - sx) * (pts[1].1 - sy)) / area;
                        let w1 = ((pts[2].0 - sx) * (pts[0].1 - sy) - (pts[0].0 - sx) * (pts[2].1 - sy)) / area;
                        let w2 = 1.0 - w0 - w1;
                        if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                            continue;
                        }
                        let col = |k: usize| v[0].color.to_array()[k] as f32 * w0 + v[1].color.to_array()[k] as f32 * w1 + v[2].color.to_array()[k] as f32 * w2;
                        let (u, vv) = (v[0].uv.x * w0 + v[1].uv.x * w1 + v[2].uv.x * w2, v[0].uv.y * w0 + v[1].uv.y * w1 + v[2].uv.y * w2);
                        let tex = self.sample(mesh.texture_id, u, vv, magnified);
                        let src = [col(0) * tex[0], col(1) * tex[1], col(2) * tex[2], col(3) * tex[3]];
                        let d = &mut buf[py as usize * w + px as usize];
                        let ia = 1.0 - src[3] / 255.0;
                        for k in 0..4 {
                            d[k] = src[k] + d[k] * ia;
                        }
                    }
                }
            }
        }
        let mut rgba = Vec::with_capacity(w * h * 4);
        for p in buf {
            let a = p[3].clamp(0.0, 255.0);
            // the window is opaque: composite over black like a real swap chain would
            rgba.extend_from_slice(&[p[0].clamp(0.0, 255.0) as u8, p[1].clamp(0.0, 255.0) as u8, p[2].clamp(0.0, 255.0) as u8, if a > 0.0 { 255 } else { 255 }]);
        }
        rgba
    }
}

/// Write straight RGBA as a PNG.
pub fn write_png(path: &std::path::Path, w: usize, h: usize, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(rgba).map_err(|e| e.to_string())
}
