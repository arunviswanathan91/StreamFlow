//! Per-event image features for imaging flow cytometry (plan I3, and the classical route of I7). Clean-room, written
//! from textbook formulas, never from another program's code:
//!
//! * the mask: Otsu's threshold (Otsu, IEEE Trans. SMC 9:62, 1979; [`crate::threshold`]) or a fixed level, a pixel
//!   being in the mask when it is ABOVE the level;
//! * background: the median of the pixels outside the mask, subtracted before anything is summed (as image
//!   cytometers report background-corrected intensity); moments weigh each pixel by its corrected value clipped at 0;
//! * shape from image moments (Hu, IRE Trans. Inf. Theory 8:179, 1962): area, total and mean intensity, the
//!   intensity-weighted centre of mass, the radial moment (intensity-weighted mean distance to the centre: `2r/3` for
//!   a uniform disc of radius `r`), eccentricity `sqrt(1 - l2/l1)` from the eigenvalues `l1 >= l2` of the second
//!   central moments (`sqrt(1 - b²/a²)` for a uniform ellipse of semi-axes `a >= b`);
//! * diffusivity (StreamFLOW's definition, not BD's undisclosed one): the intensity-weighted RMS distance to the
//!   centre of mass divided by the mask's own RMS distance to its centroid. 1 for an even stain over the cell; below 1
//!   for a signal gathered in a spot, above 1 for a rim (membrane) stain;
//! * between two channels, inside the union of their masks: Pearson's correlation of the pixel values, and the
//!   distance between the two centres of mass (delta centre of mass, in pixels);
//! * texture: the grey-level co-occurrence matrix (Haralick, Shanmugam & Dinstein, IEEE Trans. SMC 3:610, 1973) of the
//!   masked pixels quantised to `levels` grey levels between their own minimum and maximum, at distance 1 in the four
//!   directions 0°, 45°, 90° and 135°, counted both ways (symmetric) and normalised; angular second moment (energy),
//!   contrast, correlation (1 when a grey level is constant, as is usual), homogeneity (inverse difference moment
//!   `sum P/(1+(i-j)²)`) and entropy (natural log), each averaged over the directions that have pixel pairs;
//! * Zernike moments (Teague, J. Opt. Soc. Am. 70:920, 1980; Khotanzad & Hong, IEEE PAMI 12:489, 1990) of the masked,
//!   background-corrected image on the unit disc centred on the centre of mass, with a radius that just holds the
//!   mask. `Z_nm = (n+1) * sum w R_nm(rho) e^{-i m theta} / sum w`: invariant to position, size and brightness, and
//!   its magnitude to rotation. For a uniform disc `|Z_20| = |Z_40| = 0`; for a uniform ellipse of semi-axes `a >= b`
//!   on the disc of radius `a`, `|Z_22| = 3(a²-b²)/(4a²)` and `|Z_20| = 3(1 - (a²+b²)/(2a²))`.
//!
//! An event whose mask is empty (no pixel above the level) has no defined feature: every value is NaN, so it sits in
//! no gate and is left out of statistics, never counted as zero.

use crate::threshold::{threshold, ThresholdMethod};

/// One channel of one event's image, row-major (`px[y * w + x]`).
#[derive(Debug, Clone, PartialEq)]
pub struct Plane {
    pub w: usize,
    pub h: usize,
    pub px: Vec<f32>,
}

impl Plane {
    pub fn new(w: usize, h: usize, px: Vec<f32>) -> Result<Plane, String> {
        if w == 0 || h == 0 || px.len() != w * h {
            return Err(format!("an image of {w} x {h} pixels cannot hold {} values", px.len()));
        }
        Ok(Plane { w, h, px })
    }

    /// The same image with dark and bright swapped (`max - v`): for brightfield or light-loss channels, where the
    /// cell is darker than the background.
    pub fn inverted(&self) -> Plane {
        let top = self.px.iter().copied().filter(|v| v.is_finite()).fold(f32::NEG_INFINITY, f32::max);
        Plane { w: self.w, h: self.h, px: self.px.iter().map(|v| top - v).collect() }
    }
}

/// How the mask of a channel is found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MaskRule {
    Otsu,
    /// Pixels above this raw value.
    Fixed(f64),
}

impl MaskRule {
    pub fn label(&self) -> String {
        match self {
            MaskRule::Otsu => "Otsu threshold per image".into(),
            MaskRule::Fixed(t) => format!("fixed threshold {t}"),
        }
    }
}

/// The mask (pixels above the level) and the level used.
pub fn mask(p: &Plane, rule: MaskRule) -> Result<(Vec<bool>, f64), String> {
    let t = match rule {
        MaskRule::Fixed(t) => t,
        MaskRule::Otsu => {
            let t = threshold(&p.px.iter().map(|&v| v as f64).collect::<Vec<_>>(), ThresholdMethod::Otsu)?;
            if separation(p, t) < MIN_SEPARATION {
                // no object: Otsu always splits, even pure noise (into its two halves)
                return Ok((vec![false; p.px.len()], t));
            }
            t
        }
    };
    Ok((p.px.iter().map(|&v| (v as f64) > t).collect(), t))
}

/// The smallest gap between the mean above and the mean below an Otsu threshold, in units of the frame's pixel
/// noise, for the part above to count as an object. Otsu splits a frame of pure Gaussian noise into its halves, whose
/// means differ by 2·sqrt(2/π)·σ ≈ 1.6σ; a real object over a noisy background stands far higher (the dimmest cells
/// in the test frames are 7σ above it). 4σ leaves room on both sides.
pub const MIN_SEPARATION: f64 = 4.0;

/// The frame's pixel noise σ, from neighbouring pixels: their differences are N(0, 2σ²) wherever the scene is flat,
/// so the median absolute difference is 0.6745·sqrt(2)·σ (the first-difference estimator, Rice 1984, with the MAD
/// scale of a normal). Object edges touch few pairs and the median ignores them. 0 for a noise-free frame.
pub fn noise_sd(p: &Plane) -> f64 {
    let mut d: Vec<f64> = Vec::with_capacity(p.px.len());
    for y in 0..p.h {
        for x in 0..p.w.saturating_sub(1) {
            let (a, b) = (p.px[y * p.w + x], p.px[y * p.w + x + 1]);
            if a.is_finite() && b.is_finite() {
                d.push((a - b).abs() as f64);
            }
        }
    }
    if d.is_empty() {
        return 0.0;
    }
    crate::stats::median(&d) / (0.674_489_75 * std::f64::consts::SQRT_2)
}

/// How far the pixels above `t` stand above those at or below it, in noise SDs (infinite on a noise-free frame
/// with two levels, 0 when nothing is above `t`).
pub fn separation(p: &Plane, t: f64) -> f64 {
    let (mut s0, mut n0, mut s1, mut n1) = (0.0, 0usize, 0.0, 0usize);
    for &v in &p.px {
        if !v.is_finite() {
            continue;
        }
        if v as f64 > t {
            s1 += v as f64;
            n1 += 1;
        } else {
            s0 += v as f64;
            n0 += 1;
        }
    }
    if n0 == 0 || n1 == 0 {
        return 0.0;
    }
    let gap = s1 / n1 as f64 - s0 / n0 as f64;
    let sd = noise_sd(p);
    if sd > 0.0 {
        gap / sd
    } else if gap > 0.0 {
        f64::INFINITY
    } else {
        0.0
    }
}

/// The median of the pixels outside the mask (0 when the mask covers the whole image).
pub fn background(p: &Plane, m: &[bool]) -> f64 {
    let out: Vec<f64> = p.px.iter().zip(m).filter(|&(ref v, &inm)| !inm && v.is_finite()).map(|(&v, _)| v as f64).collect();
    if out.is_empty() {
        0.0
    } else {
        crate::stats::median(&out)
    }
}

/// Shape and intensity of one channel inside its mask.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    /// Pixels in the mask.
    pub area: f64,
    /// Sum of the background-corrected values in the mask.
    pub total: f64,
    pub mean: f64,
    /// Intensity-weighted centre of mass, in pixels from the top-left pixel's centre.
    pub cx: f64,
    pub cy: f64,
    pub radial: f64,
    pub eccentricity: f64,
    pub diffusivity: f64,
    pub background: f64,
}

impl Shape {
    fn undefined(bg: f64) -> Shape {
        let n = f64::NAN;
        Shape { area: 0.0, total: n, mean: n, cx: n, cy: n, radial: n, eccentricity: n, diffusivity: n, background: bg }
    }
}

/// Second central moments `(m20, m02, m11)` and centre of pixels with weights `wt`.
fn moments(p: &Plane, m: &[bool], wt: &dyn Fn(usize) -> f64) -> Option<(f64, f64, f64, f64, f64, f64)> {
    let (mut s, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for i in (0..p.px.len()).filter(|&i| m[i]) {
        let w = wt(i);
        s += w;
        sx += w * (i % p.w) as f64;
        sy += w * (i / p.w) as f64;
    }
    if s <= 0.0 {
        return None;
    }
    let (cx, cy) = (sx / s, sy / s);
    let (mut a, mut b, mut c) = (0.0, 0.0, 0.0);
    for i in (0..p.px.len()).filter(|&i| m[i]) {
        let w = wt(i);
        let (dx, dy) = ((i % p.w) as f64 - cx, (i / p.w) as f64 - cy);
        a += w * dx * dx;
        b += w * dy * dy;
        c += w * dx * dy;
    }
    Some((a / s, b / s, c / s, cx, cy, s))
}

/// Shape features of one channel with mask `m` and background `bg` (see the module notes).
pub fn shape(p: &Plane, m: &[bool], bg: f64) -> Shape {
    let area = m.iter().filter(|&&b| b).count() as f64;
    if area == 0.0 {
        return Shape::undefined(bg);
    }
    let total: f64 = p.px.iter().zip(m).filter(|&(_, &b)| b).map(|(&v, _)| v as f64 - bg).sum();
    let corrected = |i: usize| (p.px[i] as f64 - bg).max(0.0);
    let Some((m20, m02, m11, cx, cy, _)) = moments(p, m, &corrected) else {
        return Shape { area, total, mean: total / area, ..Shape::undefined(bg) };
    };
    let half = (m20 + m02) / 2.0;
    let root = (((m20 - m02) / 2.0).powi(2) + m11 * m11).sqrt();
    let (l1, l2) = (half + root, (half - root).max(0.0));
    let eccentricity = if l1 > 0.0 { (1.0 - l2 / l1).max(0.0).sqrt() } else { 0.0 };
    let (mut rs, mut ws) = (0.0, 0.0);
    for i in (0..p.px.len()).filter(|&i| m[i]) {
        let w = corrected(i);
        rs += w * (((i % p.w) as f64 - cx).powi(2) + ((i / p.w) as f64 - cy).powi(2)).sqrt();
        ws += w;
    }
    let flat = moments(p, m, &|_| 1.0).map(|(a, b, ..)| a + b).unwrap_or(0.0);
    let diffusivity = if flat > 0.0 { ((m20 + m02) / flat).sqrt() } else { f64::NAN };
    Shape { area, total, mean: total / area, cx, cy, radial: rs / ws, eccentricity, diffusivity, background: bg }
}

/// Pearson's correlation of two channels over the pixels where `m` is set (NaN when fewer than 2 pixels or a channel
/// is constant there).
pub fn pearson_in_mask(a: &Plane, b: &Plane, m: &[bool]) -> f64 {
    let idx: Vec<usize> = (0..a.px.len().min(b.px.len())).filter(|&i| m[i]).collect();
    if idx.len() < 2 {
        return f64::NAN;
    }
    let n = idx.len() as f64;
    let ma = idx.iter().map(|&i| a.px[i] as f64).sum::<f64>() / n;
    let mb = idx.iter().map(|&i| b.px[i] as f64).sum::<f64>() / n;
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for &i in &idx {
        let (x, y) = (a.px[i] as f64 - ma, b.px[i] as f64 - mb);
        sab += x * y;
        saa += x * x;
        sbb += y * y;
    }
    if saa <= 0.0 || sbb <= 0.0 {
        f64::NAN
    } else {
        sab / (saa * sbb).sqrt()
    }
}

/// Names of the Haralick features, in the order [`haralick`] returns them.
pub const HARALICK: [&str; 5] = ["ASM", "Contrast", "Correlation", "Homogeneity", "Entropy"];

/// Haralick texture features of the masked pixels (see the module notes). NaN when no two neighbouring pixels are
/// both in the mask.
pub fn haralick(p: &Plane, m: &[bool], levels: usize) -> [f64; 5] {
    let levels = levels.max(2);
    let inside: Vec<f32> = p.px.iter().zip(m).filter(|&(ref v, &b)| b && v.is_finite()).map(|(&v, _)| v).collect();
    if inside.is_empty() {
        return [f64::NAN; 5];
    }
    let lo = inside.iter().copied().fold(f32::INFINITY, f32::min) as f64;
    let hi = inside.iter().copied().fold(f32::NEG_INFINITY, f32::max) as f64;
    let q = |v: f32| -> usize {
        if hi <= lo {
            0
        } else {
            (((v as f64 - lo) / (hi - lo) * levels as f64).floor() as usize).min(levels - 1)
        }
    };
    let (w, h) = (p.w as i64, p.h as i64);
    let mut sums = [0.0; 5];
    let mut used = 0usize;
    for (dx, dy) in [(1i64, 0i64), (1, -1), (0, -1), (-1, -1)] {
        let mut g = vec![0.0f64; levels * levels];
        let mut total = 0.0;
        for y in 0..h {
            for x in 0..w {
                let (x2, y2) = (x + dx, y + dy);
                if x2 < 0 || y2 < 0 || x2 >= w || y2 >= h {
                    continue;
                }
                let (i1, i2) = ((y * w + x) as usize, (y2 * w + x2) as usize);
                if !m[i1] || !m[i2] || !p.px[i1].is_finite() || !p.px[i2].is_finite() {
                    continue;
                }
                let (a, b) = (q(p.px[i1]), q(p.px[i2]));
                g[a * levels + b] += 1.0;
                g[b * levels + a] += 1.0;
                total += 2.0;
            }
        }
        if total == 0.0 {
            continue;
        }
        g.iter_mut().for_each(|v| *v /= total);
        let (mut asm, mut contrast, mut homog, mut entropy, mut mi, mut mj) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        for i in 0..levels {
            for j in 0..levels {
                let v = g[i * levels + j];
                if v == 0.0 {
                    continue;
                }
                let d = i as f64 - j as f64;
                asm += v * v;
                contrast += v * d * d;
                homog += v / (1.0 + d * d);
                entropy -= v * v.ln();
                mi += v * i as f64;
                mj += v * j as f64;
            }
        }
        let (mut si, mut sj, mut cov) = (0.0, 0.0, 0.0);
        for i in 0..levels {
            for j in 0..levels {
                let v = g[i * levels + j];
                si += v * (i as f64 - mi).powi(2);
                sj += v * (j as f64 - mj).powi(2);
                cov += v * (i as f64 - mi) * (j as f64 - mj);
            }
        }
        let corr = if si > 0.0 && sj > 0.0 { cov / (si * sj).sqrt() } else { 1.0 };
        for (s, v) in sums.iter_mut().zip([asm, contrast, corr, homog, entropy]) {
            *s += v;
        }
        used += 1;
    }
    if used == 0 {
        return [f64::NAN; 5];
    }
    sums.map(|s| s / used as f64)
}

fn factorial(n: usize) -> f64 {
    (1..=n).map(|k| k as f64).product()
}

/// Zernike radial polynomial `R_nm(rho)` (`n - |m|` even).
pub fn zernike_radial(n: usize, m: usize, rho: f64) -> f64 {
    if m > n || (n - m) % 2 != 0 {
        return 0.0;
    }
    (0..=(n - m) / 2)
        .map(|s| {
            let sign = if s % 2 == 0 { 1.0 } else { -1.0 };
            sign * factorial(n - s) / (factorial(s) * factorial((n + m) / 2 - s) * factorial((n - m) / 2 - s)) * rho.powi((n - 2 * s) as i32)
        })
        .sum()
}

/// The `(n, m)` pairs reported as texture-of-shape features: every order up to 4 with `m >= 0`, without `(0,0)`
/// (always 1 after normalising) and `(1,1)` (always 0 about the centre of mass).
pub const ZERNIKE_ORDERS: [(usize, usize); 7] = [(2, 0), (2, 2), (3, 1), (3, 3), (4, 0), (4, 2), (4, 4)];

/// Zernike moment magnitudes `|Z_nm|` for `orders`, on the disc of `radius` pixels centred on `(cx, cy)`, of the
/// masked background-corrected image (see the module notes). `radius = None`: just large enough to hold the mask.
pub fn zernike(p: &Plane, m: &[bool], bg: f64, centre: (f64, f64), radius: Option<f64>, orders: &[(usize, usize)]) -> Vec<f64> {
    let (cx, cy) = centre;
    if !cx.is_finite() || !cy.is_finite() {
        return vec![f64::NAN; orders.len()];
    }
    let pix: Vec<(f64, f64, f64)> = (0..p.px.len())
        .filter(|&i| m[i])
        .map(|i| ((i % p.w) as f64 - cx, (i / p.w) as f64 - cy, (p.px[i] as f64 - bg).max(0.0)))
        .collect();
    let r = radius.unwrap_or_else(|| pix.iter().map(|&(x, y, _)| (x * x + y * y).sqrt()).fold(0.0, f64::max) + 0.5);
    let inside: Vec<(f64, f64, f64)> = pix.into_iter().filter(|&(x, y, w)| w > 0.0 && (x * x + y * y).sqrt() <= r).map(|(x, y, w)| ((x * x + y * y).sqrt() / r, y.atan2(x), w)).collect();
    let sw: f64 = inside.iter().map(|t| t.2).sum();
    if r <= 0.0 || sw <= 0.0 {
        return vec![f64::NAN; orders.len()];
    }
    orders
        .iter()
        .map(|&(n, mm)| {
            let (mut re, mut im) = (0.0, 0.0);
            for &(rho, th, w) in &inside {
                let rad = zernike_radial(n, mm, rho);
                re += w * rad * (mm as f64 * th).cos();
                im -= w * rad * (mm as f64 * th).sin();
            }
            (n as f64 + 1.0) * (re * re + im * im).sqrt() / sw
        })
        .collect()
}

/// What to compute per event.
#[derive(Debug, Clone, PartialEq)]
pub struct FeatureSpec {
    pub rule: MaskRule,
    /// Haralick texture and Zernike moments as well as shape.
    pub texture: bool,
    /// Grey levels of the co-occurrence matrix.
    pub levels: usize,
    /// Channels (by position) whose cell is darker than the background: inverted before masking.
    pub dark: Vec<bool>,
}

impl Default for FeatureSpec {
    fn default() -> Self {
        FeatureSpec { rule: MaskRule::Otsu, texture: false, levels: 8, dark: vec![] }
    }
}

const SHAPE: [&str; 8] = ["Area", "Intensity", "Mean", "CenterX", "CenterY", "Radial", "Eccentricity", "Diffusivity"];

/// True for a feature that says where the object sits in the image frame (`<ch>-CenterX`, `<ch>-CenterY`), not
/// what it looks like. Useful to gate on (an object cut by the frame edge); a classifier must not learn from it: it
/// follows how the instrument framed each run, so it can tell donors or batches apart rather than cell types
/// (2026-12-20, VCU epithelial cells: Ch4-CenterY was among the eight most useful features).
pub fn is_position_feature(name: &str) -> bool {
    name.ends_with("-CenterX") || name.ends_with("-CenterY")
}

/// Feature names for images with these channel names (without any prefix): `<ch>-Area`, ... then `Corr-<a>-<b>` and
/// `dCOM-<a>-<b>` for every pair of channels.
pub fn feature_names(channels: &[String], spec: &FeatureSpec) -> Vec<String> {
    let mut out = Vec::new();
    for c in channels {
        out.extend(SHAPE.iter().map(|f| format!("{c}-{f}")));
        if spec.texture {
            out.extend(HARALICK.iter().map(|f| format!("{c}-{f}")));
            out.extend(ZERNIKE_ORDERS.iter().map(|(n, m)| format!("{c}-Zernike{n}{m}")));
        }
    }
    for i in 0..channels.len() {
        for j in i + 1..channels.len() {
            out.push(format!("Corr-{}-{}", channels[i], channels[j]));
            out.push(format!("dCOM-{}-{}", channels[i], channels[j]));
        }
    }
    out
}

/// Which channels of one event's features (in [`feature_names`] order) have an object, i.e. a non-empty mask.
pub fn objects(features: &[f64], n_channels: usize, spec: &FeatureSpec) -> Vec<bool> {
    let per = SHAPE.len() + if spec.texture { HARALICK.len() + ZERNIKE_ORDERS.len() } else { 0 };
    (0..n_channels).map(|c| features.get(c * per).is_some_and(|a| a.is_finite() && *a > 0.0)).collect()
}

/// Every feature of one event's image (`planes`: one per channel, all the same size), in [`feature_names`] order.
pub fn event_features(planes: &[Plane], spec: &FeatureSpec) -> Result<Vec<f64>, String> {
    if let Some(p) = planes.iter().find(|p| p.w != planes[0].w || p.h != planes[0].h) {
        return Err(format!("the channels of one image differ in size ({} x {} and {} x {})", planes[0].w, planes[0].h, p.w, p.h));
    }
    let shown: Vec<Plane> = planes.iter().enumerate().map(|(k, p)| if spec.dark.get(k).copied().unwrap_or(false) { p.inverted() } else { p.clone() }).collect();
    let mut out = Vec::new();
    let mut masks = Vec::with_capacity(shown.len());
    let mut shapes = Vec::with_capacity(shown.len());
    for p in &shown {
        let (m, _) = mask(p, spec.rule)?;
        let bg = background(p, &m);
        let s = shape(p, &m, bg);
        out.extend([s.area, s.total, s.mean, s.cx, s.cy, s.radial, s.eccentricity, s.diffusivity]);
        if spec.texture {
            if s.area > 0.0 {
                out.extend(haralick(p, &m, spec.levels));
                out.extend(zernike(p, &m, bg, (s.cx, s.cy), None, &ZERNIKE_ORDERS));
            } else {
                out.extend(std::iter::repeat(f64::NAN).take(HARALICK.len() + ZERNIKE_ORDERS.len()));
            }
        }
        masks.push(m);
        shapes.push(s);
    }
    for i in 0..shown.len() {
        for j in i + 1..shown.len() {
            let union: Vec<bool> = masks[i].iter().zip(&masks[j]).map(|(a, b)| *a || *b).collect();
            out.push(pearson_in_mask(&shown[i], &shown[j], &union));
            out.push(((shapes[i].cx - shapes[j].cx).powi(2) + (shapes[i].cy - shapes[j].cy).powi(2)).sqrt());
        }
    }
    Ok(out)
}

/// Standardise the columns of an `n x p` matrix (mean 0, population SD 1; a constant or empty column gets SD 1).
/// NaN cells are set to the column mean (0 after standardising). Returns the matrix, means and SDs.
pub fn standardize(x: &[f64], n: usize, p: usize) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let mut means = vec![0.0; p];
    let mut sds = vec![1.0; p];
    for c in 0..p {
        let col: Vec<f64> = (0..n).map(|r| x[r * p + c]).filter(|v| v.is_finite()).collect();
        if col.is_empty() {
            continue;
        }
        let m = col.iter().sum::<f64>() / col.len() as f64;
        let sd = (col.iter().map(|v| (v - m).powi(2)).sum::<f64>() / col.len() as f64).sqrt();
        means[c] = m;
        sds[c] = if sd > 0.0 { sd } else { 1.0 };
    }
    let z = (0..n * p).map(|k| if x[k].is_finite() { (x[k] - means[k % p]) / sds[k % p] } else { 0.0 }).collect();
    (z, means, sds)
}

/// The `k` rows of `z` (`n x p`, already standardised) nearest to `query` by Euclidean distance, nearest first, ties
/// by row number; `exclude` is left out (the query's own row).
pub fn nearest(z: &[f64], n: usize, p: usize, query: &[f64], k: usize, exclude: Option<usize>) -> Vec<(usize, f64)> {
    let mut d: Vec<(usize, f64)> = (0..n).filter(|&r| Some(r) != exclude).map(|r| (r, (0..p).map(|c| (z[r * p + c] - query[c]).powi(2)).sum::<f64>().sqrt())).collect();
    d.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    d.truncate(k);
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A uniform ellipse (semi-axes a along x, b along y) of value `v` on background `bg`, centred at (cx, cy).
    fn ellipse(w: usize, h: usize, cx: f64, cy: f64, a: f64, b: f64, v: f32, bg: f32) -> Plane {
        let px = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f64 - cx, (i / w) as f64 - cy);
                if (x / a).powi(2) + (y / b).powi(2) <= 1.0 {
                    v + bg
                } else {
                    bg
                }
            })
            .collect();
        Plane::new(w, h, px).unwrap()
    }

    fn close(a: f64, b: f64, rel: f64) -> bool {
        (a - b).abs() <= rel * b.abs().max(1e-9)
    }

    #[test]
    fn a_uniform_disc_has_its_closed_form_area_intensity_centre_radial_moment_and_no_eccentricity() {
        let (r, v) = (20.0, 500.0f32);
        let p = ellipse(64, 64, 31.5, 30.0, r, r, v, 100.0);
        let (m, t) = mask(&p, MaskRule::Otsu).unwrap();
        assert!(t >= 100.0 && t < 600.0, "Otsu between background and cell: {t}");
        let bg = background(&p, &m);
        assert_eq!(bg, 100.0);
        let s = shape(&p, &m, bg);
        let n_inside = p.px.iter().filter(|&&x| x > 100.0).count() as f64;
        assert_eq!(s.area, n_inside);
        assert!(close(s.area, std::f64::consts::PI * r * r, 0.01), "area {} vs pi r² {}", s.area, std::f64::consts::PI * r * r);
        assert!(close(s.total, v as f64 * n_inside, 1e-9), "background-corrected total");
        assert!(close(s.mean, v as f64, 1e-9));
        assert!((s.cx - 31.5).abs() < 1e-9 && (s.cy - 30.0).abs() < 1e-9, "centre {} {}", s.cx, s.cy);
        assert!(close(s.radial, 2.0 * r / 3.0, 0.01), "radial {} vs 2r/3", s.radial);
        // pixels make the disc's two second moments differ by about 1% here; sqrt(1 - l2/l1) is steep near 1, so a
        // drawn disc reads up to ~0.15, not 0 (a real ellipse of 2:1 reads 0.866 within 0.01, see below)
        assert!(s.eccentricity < 0.2, "a disc is round: {}", s.eccentricity);
        assert!(close(s.diffusivity, 1.0, 1e-9), "an even stain has diffusivity 1: {}", s.diffusivity);
    }

    #[test]
    fn an_ellipse_has_eccentricity_sqrt_1_minus_b2_over_a2_whatever_its_brightness() {
        for (a, b) in [(24.0, 12.0), (20.0, 16.0), (18.0, 6.0)] {
            for v in [50.0f32, 5000.0] {
                let p = ellipse(64, 64, 32.0, 32.0, a, b, v, 0.0);
                let (m, _) = mask(&p, MaskRule::Fixed(v as f64 / 2.0)).unwrap();
                let s = shape(&p, &m, background(&p, &m));
                let want = (1.0 - b * b / (a * a)).sqrt();
                assert!((s.eccentricity - want).abs() < 0.01, "a {a} b {b}: {} vs {want}", s.eccentricity);
            }
        }
        // turned by 90 degrees: the same eccentricity
        let p = ellipse(64, 64, 32.0, 32.0, 10.0, 25.0, 1.0, 0.0);
        let (m, _) = mask(&p, MaskRule::Fixed(0.5)).unwrap();
        assert!((shape(&p, &m, 0.0).eccentricity - (1.0f64 - 0.16).sqrt()).abs() < 0.01);
    }

    #[test]
    fn diffusivity_is_below_one_for_a_spot_and_above_one_for_a_rim() {
        // the cell (mask) is a disc of radius 20 at 1 count; a bright central spot of radius 5 (expected about
        // 0.28), or a bright rim from radius 17 to 20 (about 1.31)
        let base = ellipse(64, 64, 32.0, 32.0, 20.0, 20.0, 1.0, 0.0);
        let spot = ellipse(64, 64, 32.0, 32.0, 5.0, 5.0, 1000.0, 0.0);
        let p = Plane::new(64, 64, base.px.iter().zip(&spot.px).map(|(a, b)| a + b).collect()).unwrap();
        let (m, _) = mask(&p, MaskRule::Fixed(0.5)).unwrap();
        let s = shape(&p, &m, 0.0);
        assert!(s.diffusivity < 0.4, "spot: {}", s.diffusivity);
        let rim: Vec<f32> = base.px.iter().enumerate().map(|(i, &v)| {
            let d = (((i % 64) as f64 - 32.0).powi(2) + ((i / 64) as f64 - 32.0).powi(2)).sqrt();
            if v > 0.0 && d > 17.0 { 1000.0 } else { v }
        }).collect();
        let p = Plane::new(64, 64, rim).unwrap();
        let s = shape(&p, &m, 0.0);
        assert!(s.diffusivity > 1.15, "rim: {}", s.diffusivity);
    }

    #[test]
    fn pearson_and_delta_centre_of_mass_between_channels_have_their_exact_values() {
        // a gradient inside a full mask, against a linear copy, its negative, and an orthogonal pattern
        let g = Plane::new(8, 8, (0..64).map(|i| (i % 8) as f32).collect()).unwrap();
        let full = vec![true; 64];
        let lin = Plane::new(8, 8, g.px.iter().map(|v| 2.0 * v + 5.0).collect()).unwrap();
        let neg = Plane::new(8, 8, g.px.iter().map(|v| -v).collect()).unwrap();
        let orth = Plane::new(8, 8, (0..64).map(|i| if (i / 8) % 2 == 0 { 1.0 } else { -1.0 }).collect()).unwrap();
        assert!((pearson_in_mask(&g, &lin, &full) - 1.0).abs() < 1e-12);
        assert!((pearson_in_mask(&g, &neg, &full) + 1.0).abs() < 1e-12);
        assert!(pearson_in_mask(&g, &orth, &full).abs() < 1e-12);
        // two discs 3 right and 4 down of each other: delta centre of mass 5
        let c1 = ellipse(48, 48, 20.0, 20.0, 8.0, 8.0, 100.0, 0.0);
        let c2 = ellipse(48, 48, 23.0, 24.0, 8.0, 8.0, 300.0, 0.0);
        let spec = FeatureSpec::default();
        let f = event_features(&[c1, c2], &spec).unwrap();
        let names = feature_names(&["A".into(), "B".into()], &spec);
        assert_eq!(f.len(), names.len());
        let at = |n: &str| f[names.iter().position(|x| x == n).unwrap()];
        assert!((at("dCOM-A-B") - 5.0).abs() < 1e-9, "{}", at("dCOM-A-B"));
        assert!((at("A-CenterX") - 20.0).abs() < 1e-9 && (at("B-CenterY") - 24.0).abs() < 1e-9);
        assert!(is_position_feature("A-CenterX") && is_position_feature("Ch4-CenterY"));
        assert!(!is_position_feature("A-Area") && !is_position_feature("dCOM-A-B") && !is_position_feature("Corr-A-B"));
    }

    #[test]
    fn haralick_features_of_a_flat_image_and_a_checkerboard_are_the_textbook_values() {
        let flat = Plane::new(8, 8, vec![3.0; 64]).unwrap();
        let all = vec![true; 64];
        let h = haralick(&flat, &all, 8);
        assert_eq!(h, [1.0, 0.0, 1.0, 1.0, 0.0], "flat: energy 1, no contrast, homogeneous, no entropy");
        let cb = Plane::new(8, 8, (0..64).map(|i| ((i % 8 + i / 8) % 2) as f32).collect()).unwrap();
        let h = haralick(&cb, &all, 8);
        // levels 0 and 7: across rows and columns every pair differs by 7 (contrast 49, correlation -1, homogeneity
        // 1/50); along both diagonals every pair is equal (contrast 0, correlation 1, homogeneity 1)
        assert!((h[1] - 24.5).abs() < 1e-12, "contrast {}", h[1]);
        assert!(h[2].abs() < 1e-12, "correlation {}", h[2]);
        assert!((h[3] - 0.51).abs() < 1e-12, "homogeneity {}", h[3]);
        assert!((h[4] - 2f64.ln()).abs() < 1e-3, "entropy {}", h[4]);
    }

    #[test]
    fn zernike_moments_match_their_closed_forms_and_are_rotation_invariant() {
        // the radial polynomials themselves
        assert!((zernike_radial(4, 0, 0.5) - (6.0 * 0.0625 - 6.0 * 0.25 + 1.0)).abs() < 1e-12);
        assert!((zernike_radial(2, 2, 0.7) - 0.49).abs() < 1e-12);
        assert!((zernike_radial(3, 1, 0.6) - (3.0 * 0.216 - 2.0 * 0.6)).abs() < 1e-12);
        // a uniform disc: every moment with m = 0 and n > 0 vanishes
        let disc = ellipse(96, 96, 48.0, 48.0, 40.0, 40.0, 1.0, 0.0);
        let (m, _) = mask(&disc, MaskRule::Fixed(0.5)).unwrap();
        let z = zernike(&disc, &m, 0.0, (48.0, 48.0), Some(40.0), &[(0, 0), (2, 0), (4, 0), (2, 2)]);
        assert!((z[0] - 1.0).abs() < 1e-12, "Z00 = 1 after normalising: {}", z[0]);
        assert!(z[1] < 0.01 && z[2] < 0.01 && z[3] < 0.01, "{z:?}");
        // a uniform ellipse on the disc of radius a
        let (a, b) = (40.0, 20.0);
        let e = ellipse(96, 96, 48.0, 48.0, a, b, 1.0, 0.0);
        let (m, _) = mask(&e, MaskRule::Fixed(0.5)).unwrap();
        let z = zernike(&e, &m, 0.0, (48.0, 48.0), Some(a), &[(2, 2), (2, 0)]);
        let z22 = 3.0 * (a * a - b * b) / (4.0 * a * a);
        let z20 = 3.0 * (1.0 - (a * a + b * b) / (2.0 * a * a));
        assert!(close(z[0], z22, 0.02), "|Z22| {} vs {z22}", z[0]);
        assert!(close(z[1], z20.abs(), 0.02), "|Z20| {} vs {}", z[1], z20.abs());
        // an asymmetric image turned by 90 degrees (an exact pixel rotation) keeps every magnitude
        let w = 40;
        let asym: Vec<f32> = (0..w * w).map(|i| {
            let (x, y) = ((i % w) as f64, (i / w) as f64);
            let d1 = ((x - 15.0).powi(2) + (y - 20.0).powi(2)).sqrt();
            let d2 = ((x - 26.0).powi(2) + (y - 14.0).powi(2)).sqrt();
            (if d1 < 9.0 { 100.0 } else { 0.0 }) + (if d2 < 5.0 { 260.0 } else { 0.0 })
        }).collect();
        let rot: Vec<f32> = (0..w * w).map(|i| { let (x, y) = (i % w, i / w); asym[(w - 1 - x) * w + y] }).collect();
        let fa = event_features(&[Plane::new(w, w, asym).unwrap()], &FeatureSpec { rule: MaskRule::Fixed(1.0), texture: true, ..Default::default() }).unwrap();
        let fr = event_features(&[Plane::new(w, w, rot).unwrap()], &FeatureSpec { rule: MaskRule::Fixed(1.0), texture: true, ..Default::default() }).unwrap();
        let names = feature_names(&["X".into()], &FeatureSpec { texture: true, ..Default::default() });
        for (k, n) in names.iter().enumerate() {
            if n.contains("Zernike") || n.ends_with("Eccentricity") || n.ends_with("Radial") || n.ends_with("Area") || n.ends_with("Intensity") || n.ends_with("Diffusivity") {
                assert!(close(fa[k], fr[k], 1e-6), "{n}: {} vs {}", fa[k], fr[k]);
            }
        }
    }

    #[test]
    fn an_empty_mask_gives_no_feature_at_all_rather_than_zeros() {
        let p = Plane::new(16, 16, vec![7.0; 256]).unwrap();
        let spec = FeatureSpec { texture: true, ..Default::default() };
        let f = event_features(&[p.clone(), p], &spec).unwrap();
        let names = feature_names(&["A".into(), "B".into()], &spec);
        for (n, v) in names.iter().zip(&f) {
            if n.ends_with("-Area") {
                assert_eq!(*v, 0.0, "{n}");
            } else {
                assert!(v.is_nan(), "{n} = {v}");
            }
        }
        assert!(event_features(&[Plane::new(2, 2, vec![0.0; 4]).unwrap(), Plane::new(3, 1, vec![0.0; 3]).unwrap()], &spec).unwrap_err().contains("differ in size"));
    }

    #[test]
    fn nearest_neighbours_rank_by_standardised_distance() {
        // column 2 is 1000 times larger: without standardising it alone would decide
        let x = vec![0.0, 0.0, 1.0, 1000.0, 0.1, 5000.0, 5.0, 0.0];
        let (z, _, _) = standardize(&x, 4, 2);
        let q = [z[0], z[1]];
        let nn = nearest(&z, 4, 2, &q, 2, Some(0));
        assert_eq!(nn[0].0, 1, "{nn:?}");
        assert_eq!(nn.len(), 2);
        assert!(nn[0].1 <= nn[1].1);
    }

    /// Seeded Gaussian noise of SD `sd` added to a plane (Box-Muller).
    fn noisy(p: &Plane, sd: f64, seed: u64) -> Plane {
        let mut r = crate::rng::Rng::new(seed);
        let px = p
            .px
            .iter()
            .map(|&v| {
                let (u1, u2) = (r.next_f64().max(1e-12), r.next_f64());
                v + (sd * (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()) as f32
            })
            .collect();
        Plane::new(p.w, p.h, px).unwrap()
    }

    #[test]
    fn a_frame_without_contrast_has_no_mask_and_a_dim_cell_keeps_its_own() {
        let blank = ellipse(80, 80, 40.0, 40.0, 1.0, 1.0, 0.0, 100.0);
        for seed in 1..=20 {
            let f = noisy(&blank, 6.0, seed);
            // the noise estimate recovers the noise
            assert!((noise_sd(&f) - 6.0).abs() < 0.5, "seed {seed}: {}", noise_sd(&f));
            // Otsu alone splits pure noise into halves about 1.6 sigma apart; that is no object
            let t = threshold(&f.px.iter().map(|&v| v as f64).collect::<Vec<_>>(), ThresholdMethod::Otsu).unwrap();
            let s = separation(&f, t);
            assert!(s > 1.2 && s < 2.2, "seed {seed}: {s}");
            let (m, _) = mask(&f, MaskRule::Otsu).unwrap();
            assert!(m.iter().all(|&x| !x), "seed {seed}: a blank frame has an empty mask");
            let feats = event_features(&[f.clone()], &FeatureSpec::default()).unwrap();
            assert_eq!(feats[0], 0.0);
            assert!(feats[1..].iter().all(|v| v.is_nan()));
            assert_eq!(objects(&feats, 1, &FeatureSpec::default()), vec![false]);
        }
        // a dim cell, 7 sigma over the background (the dimmest test cells): masked, close to its true area
        let dim = noisy(&ellipse(80, 80, 40.0, 40.0, 12.0, 12.0, 42.0, 100.0), 6.0, 7);
        let (m, _) = mask(&dim, MaskRule::Otsu).unwrap();
        let area = m.iter().filter(|&&x| x).count() as f64;
        let truth = ellipse(80, 80, 40.0, 40.0, 12.0, 12.0, 1.0, 0.0).px.iter().filter(|&&v| v > 0.5).count() as f64;
        assert!((area - truth).abs() < 0.15 * truth, "{area} vs {truth}");
        // one small bright spot on noise (40 px of 6400) is an object too
        let spot = noisy(&ellipse(80, 80, 30.0, 50.0, 3.5, 3.5, 600.0, 100.0), 6.0, 9);
        let (m, _) = mask(&spot, MaskRule::Otsu).unwrap();
        let n = m.iter().filter(|&&x| x).count();
        assert!((30..=50).contains(&n), "{n}");
        // a fixed level is the user's own: it is not second-guessed
        assert!(mask(&noisy(&blank, 6.0, 3), MaskRule::Fixed(100.0)).unwrap().0.iter().any(|&x| x));
    }
}
