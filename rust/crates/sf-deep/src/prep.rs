//! Preprocessing of per-event images for the network, after the method of deepometry (Broad Institute, BSD-3;
//! Doan et al.): each channel is clipped at its own 0.5th and 99.5th percentiles and scaled to 0..1, then the image
//! is cropped about its centre or padded to a fixed square. Padding draws from a normal distribution with the mean
//! and SD of the image's own border, as deepometry pads with noise, but SEEDED (per event) so a run is reproducible.
//! Written for StreamFLOW from that description; no deepometry code is copied.
//!
//! Prepared images are kept as 8-bit values (0..255 for 0..1), a quarter of the memory of `f32`.

use sf_core::imgfeat::Plane;
use sf_core::rng::Rng;

/// Images ready for the network: `n` images of `c` channels, `size` x `size` pixels, row-major per channel.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub n: usize,
    pub c: usize,
    pub size: usize,
    pub px: Vec<u8>,
}

impl Prepared {
    pub fn new(c: usize, size: usize) -> Prepared {
        Prepared { n: 0, c, size, px: Vec::new() }
    }

    /// Make room for `more` images at once, so a buffer whose final size is known is allocated once and exactly
    /// (growing it image by image would leave up to half of it as spare capacity).
    pub fn reserve_exact(&mut self, more: usize) {
        self.px.reserve_exact(more * self.per_image());
    }

    fn per_image(&self) -> usize {
        self.c * self.size * self.size
    }

    /// Append one event's planes (one per channel; all the same size). `key` seeds the padding noise of this
    /// image (use the event number), so the same event always gets the same padding.
    pub fn push(&mut self, planes: &[&Plane], seed: u64, key: u64) -> Result<(), String> {
        if planes.len() != self.c {
            return Err(format!("the image has {} channels; the network reads {}", planes.len(), self.c));
        }
        let mut rng = Rng::new(seed ^ key.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03);
        for p in planes {
            let out = square(&clip_unit(p), self.size, &mut rng);
            self.px.extend(out.iter().map(|&v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
        }
        self.n += 1;
        Ok(())
    }

    /// Image `i` as `f32` in 0..1, channel after channel.
    pub fn image(&self, i: usize) -> Vec<f32> {
        let k = self.per_image();
        self.px[i * k..(i + 1) * k].iter().map(|&b| b as f32 / 255.0).collect()
    }

    /// A batch of images (by index) as one flat `f32` buffer `[b, c, size, size]`, each image turned by its
    /// `aug` code: bit 0 flips left-right, bits 1-2 rotate by quarter turns (images from a flow cell have no
    /// preferred orientation, so the network should not learn one).
    pub fn batch(&self, idx: &[usize], aug: Option<&[u8]>) -> Vec<f32> {
        let s = self.size;
        let mut out = Vec::with_capacity(idx.len() * self.per_image());
        for (b, &i) in idx.iter().enumerate() {
            let img = self.image(i);
            let code = aug.map_or(0, |a| a[b]);
            for ch in 0..self.c {
                let plane = &img[ch * s * s..(ch + 1) * s * s];
                for y in 0..s {
                    for x in 0..s {
                        let (sx, sy) = turn(x, y, s, code);
                        out.push(plane[sy * s + sx]);
                    }
                }
            }
        }
        out
    }
}

/// Where output pixel `(x, y)` reads from under augmentation `code`.
fn turn(x: usize, y: usize, s: usize, code: u8) -> (usize, usize) {
    let m = s - 1;
    let (mut x, mut y) = (x, y);
    for _ in 0..((code >> 1) & 3) {
        let (nx, ny) = (y, m - x);
        x = nx;
        y = ny;
    }
    if code & 1 == 1 {
        x = m - x;
    }
    (x, y)
}

/// Clip a plane at its own 0.5th and 99.5th percentiles and scale it to 0..1 (a flat plane gives all zeros).
pub fn clip_unit(p: &Plane) -> Plane {
    let mut v: Vec<f32> = p.px.iter().copied().filter(|x| x.is_finite()).collect();
    if v.is_empty() {
        return Plane { w: p.w, h: p.h, px: vec![0.0; p.w * p.h] };
    }
    v.sort_by(f32::total_cmp);
    // type-7 percentile, as everywhere in StreamFLOW
    let q = |f: f64| -> f64 {
        let h = (v.len() - 1) as f64 * f;
        let lo = h.floor() as usize;
        let hi = (lo + 1).min(v.len() - 1);
        v[lo] as f64 + (h - lo as f64) * (v[hi] as f64 - v[lo] as f64)
    };
    let (lo, hi) = (q(0.005), q(0.995));
    let px = if hi > lo { p.px.iter().map(|&x| if x.is_finite() { (((x as f64).clamp(lo, hi) - lo) / (hi - lo)) as f32 } else { 0.0 }).collect() } else { vec![0.0; p.w * p.h] };
    Plane { w: p.w, h: p.h, px }
}

/// The mean and SD of a plane's outermost ring of pixels.
fn border_stats(p: &Plane) -> (f64, f64) {
    let mut v = Vec::new();
    for y in 0..p.h {
        for x in 0..p.w {
            if x == 0 || y == 0 || x + 1 == p.w || y + 1 == p.h {
                v.push(p.px[y * p.w + x] as f64);
            }
        }
    }
    let n = v.len().max(1) as f64;
    let m = v.iter().sum::<f64>() / n;
    let sd = (v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / n).sqrt();
    (m, sd)
}

/// A standard normal draw (Box-Muller).
fn normal(rng: &mut Rng) -> f64 {
    let u1 = rng.next_f64().max(1e-300);
    let u2 = rng.next_f64();
    (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
}

/// Crop about the centre, or pad with noise drawn like the border, to `size` x `size`.
pub fn square(p: &Plane, size: usize, rng: &mut Rng) -> Vec<f32> {
    let (m, sd) = border_stats(p);
    let mut out = vec![0f32; size * size];
    // offset of the source in the output (negative: the source is cropped)
    let ox = (size as isize - p.w as isize) / 2;
    let oy = (size as isize - p.h as isize) / 2;
    for y in 0..size {
        for x in 0..size {
            let sx = x as isize - ox;
            let sy = y as isize - oy;
            out[y * size + x] = if sx >= 0 && sy >= 0 && (sx as usize) < p.w && (sy as usize) < p.h { p.px[sy as usize * p.w + sx as usize] } else { (m + sd * normal(rng)).clamp(0.0, 1.0) as f32 };
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plane(w: usize, h: usize, f: impl Fn(usize, usize) -> f32) -> Plane {
        Plane::new(w, h, (0..w * h).map(|i| f(i % w, i / w)).collect()).unwrap()
    }

    #[test]
    fn clipping_maps_the_percentiles_to_zero_and_one() {
        let p = plane(20, 10, |x, y| (y * 20 + x) as f32);
        let c = clip_unit(&p);
        let lo = c.px.iter().copied().fold(f32::INFINITY, f32::min);
        let hi = c.px.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert_eq!((lo, hi), (0.0, 1.0));
        // a value in the middle lands in the middle
        assert!((c.px[100] - (100.0 - 0.995) / (198.005 - 0.995)).abs() < 1e-5, "{}", c.px[100]);
        // a flat image is all zeros, not NaN
        assert!(clip_unit(&plane(5, 5, |_, _| 7.0)).px.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn crop_keeps_the_centre_and_pad_is_seeded_noise_like_the_border() {
        let p = plane(9, 9, |x, y| (y * 9 + x) as f32);
        let mut r = Rng::new(1);
        let c = square(&p, 3, &mut r);
        assert_eq!(c, vec![30.0, 31.0, 32.0, 39.0, 40.0, 41.0, 48.0, 49.0, 50.0]);
        let small = plane(4, 4, |_, _| 0.5);
        let a = square(&small, 8, &mut Rng::new(7));
        let b = square(&small, 8, &mut Rng::new(7));
        assert_eq!(a, b, "same seed, same padding");
        // a flat border: noise SD 0, so the padding equals the border
        assert!(a.iter().all(|&v| (v - 0.5).abs() < 1e-6));
        assert_eq!(a[2 * 8 + 2], 0.5);
    }

    #[test]
    fn augmentation_codes_are_the_eight_symmetries_of_the_square() {
        let s = 3;
        let mut seen = std::collections::HashSet::new();
        for code in 0..8u8 {
            let map: Vec<(usize, usize)> = (0..s * s).map(|i| turn(i % s, i / s, s, code)).collect();
            // a permutation of the pixels
            let mut sorted = map.clone();
            sorted.sort();
            sorted.dedup();
            assert_eq!(sorted.len(), 9);
            seen.insert(map);
        }
        assert_eq!(seen.len(), 8);
        assert_eq!(turn(0, 0, 3, 0), (0, 0));
        assert_eq!(turn(0, 0, 3, 1), (2, 0));
    }

    #[test]
    fn prepared_round_trips_through_bytes() {
        let mut pr = Prepared::new(2, 4);
        let a = plane(4, 4, |x, _| x as f32);
        let b = plane(4, 4, |_, y| y as f32);
        pr.push(&[&a, &b], 1, 0).unwrap();
        assert_eq!(pr.n, 1);
        let img = pr.image(0);
        assert_eq!(img.len(), 32);
        assert!((img[3] - 1.0).abs() < 1e-6 && img[0] == 0.0);
        assert!(pr.push(&[&a], 1, 1).is_err());
        let bt = pr.batch(&[0, 0], Some(&[0, 1]));
        assert_eq!(bt.len(), 64);
        assert!((bt[32] - 1.0).abs() < 1e-6, "flipped copy starts at the bright side");
    }
}
