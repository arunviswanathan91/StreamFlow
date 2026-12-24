//! A double stain rehearsed from two single stains: the stained cells of each tube, read for the pair (compensated
//! between the two dyes' own detectors, or unmixed over all of them), dimmed to the brightness the real marker will
//! have, and added cell by cell. It says how far the cut-off of one colour moves up beside the other, and down to
//! which brightness a marker can still be seen there.
//!
//! Dimming keeps an unstained cell's background whole, scales the dye's light, and adds the light noise the smaller
//! signal has (variance proportional to the signal, measured per detector from the tube itself). On ten-dye mouse
//! spleen stains (Mendeley Data 10.17632/ws9jwvbfmj.1) the bright half of a stain dimmed to its dim half gave the
//! width of the other colours within 1.5x in 98 % of 552 pairs, and in 79 % of the 33 pairs that really widen.

use crate::rng::Rng;
use crate::stats::{median, percentile, percentile_sorted, sorted};

/// Events read per tube, evenly spaced over it: enough for the middles and widths taken here.
const READ: usize = 30_000;
/// Stained cells kept per tube, and unstained ones.
const KEEP: usize = 1200;
/// Fewer stained cells than this say little about a cut-off.
const LEAST: usize = 100;
/// A marker is seen when this share of its cells clear the cut-off.
pub const SEEN: f64 = 0.9;
/// The dimmest a tube is rehearsed at, as a share of its signal.
pub const DIMMEST: f64 = 0.003;

/// A single-stain tube: its events over the shared detectors (`n x d`), and its own detector when the name tells it.
pub struct Tube {
    pub name: String,
    pub events: Vec<f64>,
    pub detector: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Stain {
    pub name: String,
    pub detector: usize,
    /// Light per detector, its own detector = 1.
    signature: Vec<f64>,
    /// Stained cells over the unstained median, `n x d`.
    cells: Vec<f64>,
    /// Extra variance per unit of signal, by detector.
    noise: Vec<f64>,
}

/// The single stains of one instrument at one setting.
#[derive(Debug, Clone)]
pub struct Set {
    pub stains: Vec<Stain>,
    /// Tubes not used, and why.
    pub left: Vec<String>,
    /// The background comes from an unstained tube, not from the tubes' own negatives.
    pub unstained: bool,
    /// Read over every detector (a spectral cytometer); else between the two dyes' own detectors.
    pub all_detectors: bool,
    d: usize,
    blank: Vec<f64>,
    /// Fixed draws: the same cells move while a colour is dimmed.
    z: std::sync::Arc<Vec<f64>>,
}

/// Half the distance between the 16th and the 84th percentile: a standard deviation that strays do not move.
fn rsd(v: &[f64]) -> f64 {
    (percentile(v, 84.13) - percentile(v, 15.87)) / 2.0
}

/// The cut-off with 1 % of the negatives above it, from their middle and width: the 99th percentile of a few hundred
/// cells is set by two or three strays.
fn cutoff(v: &[f64]) -> f64 {
    let s = sorted(v);
    percentile_sorted(&s, 50.0) + 2.33 * (percentile_sorted(&s, 84.13) - percentile_sorted(&s, 15.87)) / 2.0
}

/// At most `k` rows of `x` (`n x d`), evenly spaced.
fn thin(x: &[f64], d: usize, k: usize) -> Vec<f64> {
    let n = x.len() / d;
    if n <= k {
        return x.to_vec();
    }
    (0..k).flat_map(|i| x[(i * n / k) * d..(i * n / k + 1) * d].iter().copied()).collect()
}

fn column(x: &[f64], d: usize, j: usize) -> Vec<f64> {
    x.iter().skip(j).step_by(d).copied().collect()
}

/// Stained and unstained rows of one detector, by two means on the asinh scale with the threshold halfway.
fn split(v: &[f64], unit: f64) -> (Vec<usize>, Vec<usize>) {
    let a: Vec<f64> = v.iter().map(|x| (x / (5.0 * unit)).asinh()).collect();
    let (mut lo, mut hi) = (percentile(&a, 5.0), percentile(&a, 99.5));
    for _ in 0..40 {
        let t = (lo + hi) / 2.0;
        let (p, n): (Vec<f64>, Vec<f64>) = a.iter().partition(|x| **x > t);
        if p.is_empty() || n.is_empty() {
            break;
        }
        let next = (median(&n), median(&p));
        if next == (lo, hi) {
            break;
        }
        (lo, hi) = next;
    }
    let rows = |f: &dyn Fn(f64) -> bool| (0..a.len()).filter(|&i| f(a[i])).collect();
    (rows(&|x| x > (lo + hi) / 2.0), rows(&|x| x < lo + 0.35 * (hi - lo)))
}

impl Set {
    /// `top`: each detector's maximum (0 when unknown); cells at it are left out, their true signal is not known.
    pub fn build(tubes: &[Tube], unstained: Option<&[f64]>, d: usize, top: &[f64], all_detectors: bool) -> Result<Set, String> {
        if d < 2 {
            return Err("two detectors are needed".into());
        }
        let ok = |r: &[f64]| r.iter().enumerate().all(|(j, v)| v.is_finite() && top.get(j).is_none_or(|t| *t <= 0.0 || *v < 0.999 * t));
        let clean = |x: &[f64]| -> Vec<f64> { thin(x, d, READ).chunks_exact(d).filter(|r| ok(r)).flatten().copied().collect() };
        let events: Vec<Vec<f64>> = tubes.iter().map(|t| clean(&t.events)).collect();
        // without an unstained tube: the cells of every tube that are not stained in its own detector
        let raw = match unstained.map(clean).filter(|u| u.len() >= 50 * d) {
            Some(u) => (thin(&u, d, KEEP), true),
            None => {
                let mut pool = Vec::new();
                for (t, x) in tubes.iter().zip(&events).filter(|(_, x)| x.len() >= LEAST * d) {
                    let j = t.detector.unwrap_or_else(|| {
                        let up: Vec<f64> = (0..d).map(|j| { let c = sorted(&column(x, d, j)); percentile_sorted(&c, 99.0) - percentile_sorted(&c, 50.0) }).collect();
                        (0..d).max_by(|&a, &b| up[a].total_cmp(&up[b])).unwrap_or(0)
                    });
                    let c = column(x, d, j);
                    let unit = (median(&c) - percentile(&c, 5.0)).abs().max(1e-6);
                    let neg: Vec<f64> = split(&c, unit).1.into_iter().flat_map(|r| x[r * d..(r + 1) * d].iter().copied()).collect();
                    pool.extend(thin(&neg, d, KEEP / tubes.len().max(1) + 1));
                }
                (pool, false)
            }
        };
        let (mut blank, from_tube) = raw;
        if blank.len() < 50 * d {
            return Err("no unstained cells: load an unstained tube, or single stains that keep some negative cells".into());
        }
        let base: Vec<f64> = (0..d).map(|j| median(&column(&blank, d, j))).collect();
        let sd: Vec<f64> = (0..d).map(|j| rsd(&column(&blank, d, j)).max(1e-9)).collect();
        blank.iter_mut().enumerate().for_each(|(i, v)| *v -= base[i % d]);
        let (mut stains, mut left): (Vec<Stain>, Vec<String>) = (Vec::new(), Vec::new());
        for (t, mut x) in tubes.iter().zip(events) {
            if x.len() < LEAST * d {
                left.push(format!("{}: fewer than {LEAST} cells on scale", t.name));
                continue;
            }
            x.iter_mut().enumerate().for_each(|(i, v)| *v -= base[i % d]);
            let own = t.detector.unwrap_or_else(|| {
                let up: Vec<f64> = (0..d).map(|j| percentile(&column(&x, d, j), 99.5) / sd[j]).collect();
                (0..d).max_by(|&a, &b| up[a].total_cmp(&up[b])).unwrap_or(0)
            });
            let (pos, neg) = split(&column(&x, d, own), sd[own]);
            if pos.len() < LEAST {
                left.push(format!("{}: {} stained cells, {LEAST} are needed", t.name, pos.len()));
                continue;
            }
            let mid = |rows: &[usize], j: usize| median(&rows.iter().map(|&r| x[r * d + j]).collect::<Vec<_>>());
            let light: Vec<f64> = (0..d).map(|j| mid(&pos, j) - if neg.len() >= 50 { mid(&neg, j) } else { 0.0 }).collect();
            if light[own] < 10.0 * sd[own] {
                left.push(format!("{}: its stained cells do not stand off the unstained ones", t.name));
                continue;
            }
            let signature: Vec<f64> = light.iter().map(|v| (v / light[own]).max(0.0)).collect();
            let cells = thin(&pos.iter().flat_map(|&r| x[r * d..(r + 1) * d].iter().copied()).collect::<Vec<_>>(), d, KEEP);
            let ss: f64 = signature.iter().map(|v| v * v).sum();
            let much: Vec<f64> = cells.chunks_exact(d).map(|r| r.iter().zip(&signature).map(|(a, b)| a * b).sum::<f64>() / ss).collect();
            let typical = median(&much).max(1e-9);
            let noise = (0..d)
                .map(|j| {
                    let r: Vec<f64> = cells.chunks_exact(d).zip(&much).map(|(c, i)| c[j] - i * signature[j]).collect();
                    (rsd(&r).powi(2) - sd[j] * sd[j]).max(0.0) / typical
                })
                .collect();
            stains.push(Stain { name: t.name.clone(), detector: own, signature, cells, noise });
        }
        let mut rng = Rng::new(7);
        let z = (0..4 * KEEP + 8).map(|_| (-2.0 * (1.0 - rng.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * rng.next_f64()).cos()).collect();
        Ok(Set { stains, left, unstained: from_tube, all_detectors, d, blank, z: std::sync::Arc::new(z) })
    }

    /// Per detector, what it adds to each of the two colours (least squares); `None` when they cannot be told apart.
    fn weights(&self, a: usize, b: usize) -> Option<Vec<[f64; 2]>> {
        let (s, t, d) = (self.stains.get(a)?, self.stains.get(b)?, self.d);
        if a == b {
            return None;
        }
        let dets: Vec<usize> = if self.all_detectors { (0..d).collect() } else { vec![s.detector, t.detector] };
        let dot = |x: &[f64], y: &[f64]| dets.iter().map(|&j| x[j] * y[j]).sum::<f64>();
        let (ss, st, tt) = (dot(&s.signature, &s.signature), dot(&s.signature, &t.signature), dot(&t.signature, &t.signature));
        let det = ss * tt - st * st;
        if !(det > 1e-4 * ss * tt) || (!self.all_detectors && s.detector == t.detector) {
            return None;
        }
        let mut w = vec![[0.0; 2]; d];
        for &j in &dets {
            w[j] = [(tt * s.signature[j] - st * t.signature[j]) / det, (ss * t.signature[j] - st * s.signature[j]) / det];
        }
        Some(w)
    }

    /// The two tubes read for the pair; `None` when they are the same or cannot be told apart (one detector).
    pub fn pair(&self, a: usize, b: usize) -> Option<Pair> {
        let (s, t, d) = (self.stains.get(a)?, self.stains.get(b)?, self.d);
        let w = self.weights(a, b)?;
        let read = |x: &[f64]| -> Vec<[f64; 2]> { x.chunks_exact(d).map(|r| r.iter().zip(&w).fold([0.0; 2], |a, (v, w)| [a[0] + v * w[0], a[1] + v * w[1]])).collect() };
        let var = |k: &[f64], p: usize, q: usize| k.iter().zip(&w).map(|(k, w)| k * w[p] * w[q]).sum::<f64>();
        let noise = |k: &[f64]| [var(k, 0, 0), var(k, 0, 1), var(k, 1, 1)];
        let (blank, ca, cb) = (read(&self.blank), read(&s.cells), read(&t.cells));
        let mids = [median(&ca.iter().map(|e| e[0]).collect::<Vec<_>>()), median(&cb.iter().map(|e| e[1]).collect::<Vec<_>>())];
        Some(Pair { noise: [noise(&s.noise), noise(&t.noise)], blank, cells: [ca, cb], z: self.z.clone(), mids })
    }

    /// How many times higher the cut-off of `a` must be on cells carrying `b` at a share `f` of its tube's signal.
    pub fn lift(&self, a: usize, b: usize, f: f64) -> Option<f64> {
        // the first colour only, as `Pair::cuts` reads it: a grid of these is made at once
        let (w, d, t) = (self.weights(a, b)?, self.d, self.stains.get(b)?);
        let read = |x: &[f64], k: usize| -> Vec<f64> { x.chunks_exact(d).map(|r| r.iter().zip(&w).map(|(v, w)| v * w[k]).sum()).collect() };
        let blank = read(&self.blank, 0);
        let mut cells = read(&t.cells, 0);
        if f < 0.999 {
            let own = read(&t.cells, 1);
            let l = t.noise.iter().zip(&w).map(|(k, w)| k * w[0] * w[0]).sum::<f64>().max(1e-12).sqrt();
            for (i, v) in cells.iter_mut().enumerate() {
                *v = f * *v + l * self.z[2 * i + 2 * KEEP] * (f * (1.0 - f) * own[i].max(0.0)).sqrt() + blank[(i * 7 + 31) % blank.len()];
            }
        }
        let alone = cutoff(&blank).max(1e-9);
        let beside = cutoff(&cells).max(alone);
        Some(beside / alone)
    }
}

/// Two single stains in the plane of their two colours: `[first, second]` per cell.
#[derive(Debug, Clone)]
pub struct Pair {
    pub blank: Vec<[f64; 2]>,
    cells: [Vec<[f64; 2]>; 2],
    /// Light noise per unit of signal in the plane, by tube: variance of the first, covariance, variance of the second.
    noise: [[f64; 3]; 2],
    z: std::sync::Arc<Vec<f64>>,
    /// The middle of each tube's stained cells in its own colour.
    pub mids: [f64; 2],
}

/// The rehearsed double stain at one brightness of each colour.
#[derive(Debug, Clone)]
pub struct Seen {
    /// Cells with the first colour only, the second only, and both.
    pub only: [Vec<[f64; 2]>; 2],
    pub both: Vec<[f64; 2]>,
    /// Each colour's cut-off on cells without the other, and on cells with it.
    pub cut: [f64; 2],
    pub beside: [f64; 2],
    /// Each colour's share of positive cells over its cut-off, without the other and with it.
    pub alone: [f64; 2],
    pub next: [f64; 2],
}

impl Pair {
    /// The dye's part of the stained cells of tube `k` at a share `f` of their signal, without a background of its own.
    fn dimmed(&self, k: usize, f: f64) -> Vec<[f64; 2]> {
        let [aa, ab, bb] = self.noise[k];
        let l = aa.max(1e-12).sqrt();
        let (m, o) = (ab / l, (bb - ab * ab / aa.max(1e-12)).max(0.0).sqrt());
        self.cells[k]
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let s = (f * (1.0 - f) * e[k].max(0.0)).sqrt();
                let (z, w) = (self.z[2 * i + k * 2 * KEEP] * s, self.z[2 * i + 1 + k * 2 * KEEP] * s);
                [f * e[0] + l * z, f * e[1] + m * z + o * w]
            })
            .collect()
    }

    /// The same on cells: at full brightness the tube's own, else with an unstained cell's background under the light.
    fn with_background(&self, k: usize, f: f64) -> Vec<[f64; 2]> {
        if f >= 0.999 {
            return self.cells[k].clone();
        }
        let n = self.blank.len();
        self.dimmed(k, f).into_iter().enumerate().map(|(i, e)| { let u = self.blank[(i * 7 + 31 * k) % n]; [e[0] + u[0], e[1] + u[1]] }).collect()
    }

    /// Colour `k`'s cut-off on unstained cells, and on `other`: cells that carry only the other colour.
    fn cuts(&self, k: usize, other: &[[f64; 2]]) -> (f64, f64) {
        let of = |v: &[[f64; 2]]| cutoff(&v.iter().map(|e| e[k]).collect::<Vec<_>>());
        let alone = of(&self.blank).max(1e-9);
        (alone, of(other).max(alone))
    }

    /// The double stain with each colour at a share of its tube's signal (1: as bright as the tube).
    pub fn seen(&self, f: [f64; 2]) -> Seen {
        let only = [self.with_background(0, f[0]), self.with_background(1, f[1])];
        let light = self.dimmed(0, f[0]);
        let n = light.len().min(only[1].len());
        let both: Vec<[f64; 2]> = (0..n).map(|i| [light[i][0] + only[1][i][0], light[i][1] + only[1][i][1]]).collect();
        let over = |v: &[[f64; 2]], k: usize, c: f64| v.iter().filter(|e| e[k] > c).count() as f64 / v.len().max(1) as f64;
        let (c0, c1) = (self.cuts(0, &only[1]), self.cuts(1, &only[0]));
        Seen { alone: [over(&only[0], 0, c0.0), over(&only[1], 1, c1.0)], next: [over(&both, 0, c0.1), over(&both, 1, c1.1)], cut: [c0.0, c1.0], beside: [c0.1, c1.1], only, both }
    }

    /// The dimmest share of tube `k`'s signal at which [`SEEN`] of its cells still clear the cut-off beside the other
    /// colour at `other`; `None` when they do not even at the tube's own brightness.
    pub fn dimmest(&self, k: usize, other: f64) -> Option<f64> {
        // everything but the colour asked about stands still
        let (carries, light) = (self.with_background(1 - k, other), self.dimmed(1 - k, other));
        let cut = self.cuts(k, &carries).1;
        let at = |f: f64| {
            // as in `seen`: the first colour's light on cells of the second tube
            let v: Vec<f64> = if k == 0 {
                self.dimmed(0, f).iter().zip(&carries).map(|(e, c)| e[0] + c[0]).collect()
            } else {
                self.with_background(1, f).iter().zip(&light).map(|(e, l)| e[1] + l[1]).collect()
            };
            v.iter().filter(|x| **x > cut).count() as f64 / v.len().max(1) as f64 >= SEEN
        };
        if !at(1.0) {
            return None;
        }
        let (mut lo, mut hi) = (DIMMEST, 1.0f64);
        if at(lo) {
            return Some(lo);
        }
        for _ in 0..9 {
            let m = (lo * hi).sqrt();
            if at(m) {
                hi = m;
            } else {
                lo = m;
            }
        }
        Some(hi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The short ways give what the whole pair gives.
    #[test]
    fn the_grid_and_the_band_agree_with_the_pair() {
        let s = set(true);
        for f in [1.0, 0.2] {
            let p = s.pair(0, 1).unwrap();
            let (alone, beside) = p.cuts(0, &p.with_background(1, f));
            assert!((s.lift(0, 1, f).unwrap() - beside / alone).abs() < 1e-9);
            for k in 0..2 {
                if let Some(d) = p.dimmest(k, f) {
                    let g = if k == 0 { [d, f] } else { [f, d] };
                    assert!(p.seen(g).next[k] >= SEEN);
                }
            }
        }
    }

    /// A tube on three detectors: photon-like noise, `bright` units of a dye with this spectrum on half of the cells.
    fn tube(name: &str, spec: [f64; 3], bright: f64, seed: u64, per_photon: f64) -> Tube {
        let mut r = Rng::new(seed);
        let mut g = move || (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos();
        let mut events = Vec::new();
        for i in 0..4000 {
            let amount = if i % 2 == 0 && bright > 0.0 { bright * (0.25 * g()).exp() } else { 0.0 };
            for s in spec {
                let m = amount * s;
                events.push(100.0 + m + g() * (400.0 + per_photon * m).sqrt());
            }
        }
        Tube { name: name.into(), events, detector: None }
    }
    const A: [f64; 3] = [1.0, 0.1, 0.0];
    const NEAR: [f64; 3] = [0.8, 1.0, 0.1];
    const FAR: [f64; 3] = [0.0, 0.02, 1.0];

    fn set(all: bool) -> Set {
        let blank = tube("u", A, 0.0, 1, 4.0).events;
        Set::build(&[tube("A", A, 2e4, 2, 4.0), tube("near", NEAR, 5e4, 3, 4.0), tube("far", FAR, 5e4, 4, 4.0)], Some(&blank), 3, &[], all).unwrap()
    }

    #[test]
    fn a_neighbour_that_shines_in_moves_the_cut_off_and_a_far_one_does_not() {
        for all in [true, false] {
            let s = set(all);
            assert_eq!(s.stains.iter().map(|x| x.detector).collect::<Vec<_>>(), [0, 1, 2]);
            let (near, far) = (s.lift(0, 1, 1.0).unwrap(), s.lift(0, 2, 1.0).unwrap());
            // light noise of the neighbour in the first colour: about sqrt(4 * 0.8 * 5e4) = 400 over a background of 20
            assert!(near > 8.0 && far < 1.4, "{near} {far}");
            // a dimmer neighbour moves it less, by about the root of its light
            let dim = s.lift(0, 1, 0.1).unwrap();
            assert!((dim / near - 0.1f64.sqrt()).abs() < 0.12, "{dim} {near}");
        }
    }

    #[test]
    fn dimming_a_stain_gives_what_a_dimmer_tube_shows() {
        let blank = tube("u", A, 0.0, 1, 4.0).events;
        let s = Set::build(&[tube("A", A, 2e4, 2, 4.0), tube("bright", NEAR, 5e4, 3, 4.0), tube("dim", NEAR, 5e3, 5, 4.0)], Some(&blank), 3, &[], true).unwrap();
        let (told, real) = (s.lift(0, 1, 0.1).unwrap(), s.lift(0, 2, 1.0).unwrap());
        assert!((told / real).ln().abs() < 1.15f64.ln(), "{told} {real}");
    }

    #[test]
    fn the_dimmest_marker_seen_is_brighter_beside_a_neighbour() {
        let s = set(true);
        let (near, far) = (s.pair(0, 1).unwrap(), s.pair(0, 2).unwrap());
        let (n, f) = (near.dimmest(0, 1.0).unwrap(), far.dimmest(0, 1.0).unwrap());
        assert!(n > 4.0 * f, "{n} {f}");
        assert!(near.seen([n, 1.0]).next[0] >= SEEN && near.seen([0.5 * n, 1.0]).next[0] < SEEN);
        // nothing is random between two looks
        assert_eq!(near.seen([0.1, 0.5]).both, s.pair(0, 1).unwrap().seen([0.1, 0.5]).both);
        // turned round, the same cells
        let r = s.pair(1, 0).unwrap();
        assert!((r.mids[1] - near.mids[0]).abs() < 1e-6 * near.mids[0]);
    }

    #[test]
    fn a_few_strays_do_not_set_the_cut_off() {
        let mut v: Vec<f64> = (0..300).map(|i| (i % 21) as f64 - 10.0).collect();
        let c = cutoff(&v);
        v[..4].iter_mut().for_each(|x| *x = 1e5);
        assert!((cutoff(&v) - c).abs() < 1.5);
    }

    #[test]
    fn tubes_that_cannot_be_used_say_why() {
        let blank = tube("u", A, 0.0, 1, 4.0).events;
        let s = Set::build(&[tube("A", A, 2e4, 2, 4.0), tube("empty", FAR, 0.0, 3, 4.0), Tube { name: "few".into(), events: vec![1.0; 30], detector: None }], Some(&blank), 3, &[], true).unwrap();
        assert_eq!(s.stains.len(), 1);
        assert!(s.left[0].starts_with("empty: ") && s.left[1].starts_with("few: fewer"), "{:?}", s.left);
        // without an unstained tube the tubes' own negatives serve
        let s = Set::build(&[tube("A", A, 2e4, 2, 4.0), tube("far", FAR, 5e4, 4, 4.0)], None, 3, &[], true).unwrap();
        assert!(!s.unstained && s.stains.len() == 2, "{:?}", s.left);
        assert!(s.lift(0, 1, 1.0).unwrap() < 1.4);
        // two dyes read in one detector of a conventional cytometer
        let s = Set::build(&[tube("A", A, 2e4, 2, 4.0), tube("A2", [1.0, 0.3, 0.0], 2e4, 4, 4.0)], Some(&blank), 3, &[], false).unwrap();
        assert!(s.pair(0, 1).is_none() && s.pair(0, 0).is_none());
    }
}
