//! How much a dye really widens the other colours after unmixing, measured on its own single-stain tube.
//!
//! What the unmixing cannot explain in a single-stain tube (the residual of every detector) is looked at along the
//! dye's own brightness: the covariance of the residuals between every two detectors grows as a straight line,
//! `covariance = intercept + slope x amount`. The intercept is what an unstained cell has, the slope what each unit of
//! the dye adds. Put through the unmixing matrix of ANY panel on the same detectors, the lines give the width of every
//! colour at any brightness, before that panel is stained: photon noise and the difference between a cell's emission
//! and the average spectrum are both in it ([`crate::panel::predict_spread`] knows only the first).
//!
//! Method and mathematics: Cai X, Garcia-Garcia S, Kuhnen L, Gianniou M, Garcia Vallejo JJ, "Unmixing Spread Estimation
//! Based on Residual Model in Spectral Flow Cytometry", bioRxiv 2026.01.27.701929, and the authors' R package USERM
//! 1.1.1 (GPL-3 or later, github.com/xiangmingcai/USERM), which this follows step by step and is checked against
//! (`tests/residspread_reference.rs`). The straight lines are MASS's `rlm` (Venables & Ripley): Huber's M-estimate,
//! k = 1.345, the scale by MAD.
//!
//! Layout as in [`crate::spectral`]: events `n x d`, signatures `f x d`, both row-major.

use crate::panel::svd;
use crate::stats::percentile_sorted;

/// How the brightness is cut into bins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Bins {
    /// The same number of events in each.
    #[default]
    Percentile,
    /// The same width, each reaching one width into both neighbours.
    Absolute,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    pub bins: usize,
    pub how: Bins,
    /// Events further than this many SDs from the mean are left out, of the brightness and of each residual.
    pub z: f64,
    /// A bin counts only with more events than this; `None`: the number of detectors.
    pub min_events: Option<usize>,
}

impl Default for Options {
    fn default() -> Self {
        Options { bins: 30, how: Bins::Percentile, z: 3.0, min_events: None }
    }
}

/// The residual model of one dye.
#[derive(Debug, Clone, PartialEq)]
pub struct ResidualModel {
    pub d: usize,
    /// `d x d`: covariance of the residuals with none of the dye.
    pub intercept: Vec<f64>,
    /// `d x d`: covariance added per unit of the dye's unmixed amount.
    pub slope: Vec<f64>,
    /// Brightness at the middle of each bin; `None` where the bin had too few events.
    pub mids: Vec<Option<f64>>,
    pub counts: Vec<usize>,
    /// `d x d` per bin (zeros in an unused bin).
    pub cov: Vec<Vec<f64>>,
}

impl ResidualModel {
    /// One detector pair along the brightness: the points the line was drawn through.
    pub fn points(&self, i: usize, j: usize) -> Vec<(f64, f64)> {
        self.mids.iter().zip(&self.cov).filter_map(|(m, c)| m.map(|m| (m, c[i * self.d + j]))).collect()
    }
}

/// Moore-Penrose inverse (`f x d` signatures in, `d x f` out: `amounts = event x result`), dropping directions below
/// `sqrt(eps)` of the largest, as MASS's `ginv` does.
pub fn pseudo_inverse(sigs: &[f64], f: usize, d: usize) -> Result<Vec<f64>, String> {
    if f == 0 || d == 0 || sigs.len() != f * d {
        return Err(format!("the signature matrix has {} values, not {f} dyes x {d} detectors", sigs.len()));
    }
    if f > d {
        return Err(format!("{f} dyes on {d} detectors cannot be unmixed"));
    }
    let tall: Vec<f64> = (0..d).flat_map(|j| (0..f).map(move |k| sigs[k * d + j])).collect();
    let (u, s, v) = svd(&tall, d, f).map_err(|e| e.0)?;
    let tol = (f64::EPSILON.sqrt() * s[0]).max(0.0);
    let kept: Vec<usize> = (0..f).filter(|&k| s[k] > tol).collect();
    Ok((0..d).flat_map(|j| (0..f).map(move |i| (i, j))).map(|(i, j)| kept.iter().map(|&k| v[i * f + k] * u[j * f + k] / s[k]).sum()).collect())
}

fn mean_sd(x: &[f64]) -> (f64, f64) {
    let n = x.len() as f64;
    let m = x.iter().sum::<f64>() / n;
    (m, (x.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (n - 1.0)).sqrt())
}

/// Covariance of every two columns, each pair without the events that are outliers in either.
/// `cols`: one vector per detector.
fn pairwise_cov(cols: &[Vec<f64>], z: f64) -> Vec<f64> {
    let d = cols.len();
    let keep: Vec<Vec<bool>> = cols
        .iter()
        .map(|c| {
            let (m, s) = mean_sd(c);
            c.iter().map(|v| ((v - m) / s).abs() <= z).collect()
        })
        .collect();
    let mut out = vec![0.0; d * d];
    for i in 0..d {
        for j in i..d {
            let (mut n, mut sx, mut sy) = (0usize, 0.0, 0.0);
            for e in 0..cols[i].len() {
                if keep[i][e] && keep[j][e] {
                    n += 1;
                    sx += cols[i][e];
                    sy += cols[j][e];
                }
            }
            let (mx, my) = (sx / n as f64, sy / n as f64);
            let mut s = 0.0;
            for e in 0..cols[i].len() {
                if keep[i][e] && keep[j][e] {
                    s += (cols[i][e] - mx) * (cols[j][e] - my);
                }
            }
            let c = s / (n as f64 - 1.0);
            out[i * d + j] = c;
            out[j * d + i] = c;
        }
    }
    out
}

/// A straight line by Huber's M-estimate, as `MASS::rlm(y ~ x)` with its defaults: least squares first, then weights
/// `min(1, 1.345 s / |r|)` with `s` the median absolute residual / 0.6745, until the residuals move by less than
/// 1e-4 of themselves (20 rounds at most). Returns (intercept, slope).
pub fn robust_line(x: &[f64], y: &[f64]) -> Option<(f64, f64)> {
    let n = x.len();
    if n < 2 || y.len() != n {
        return None;
    }
    let fit = |w: &[f64]| -> Option<(f64, f64)> {
        let sw: f64 = w.iter().sum();
        let mx = w.iter().zip(x).map(|(w, x)| w * x).sum::<f64>() / sw;
        let my = w.iter().zip(y).map(|(w, y)| w * y).sum::<f64>() / sw;
        let sxx: f64 = w.iter().zip(x).map(|(w, x)| w * (x - mx).powi(2)).sum();
        let sxy: f64 = (0..n).map(|i| w[i] * (x[i] - mx) * (y[i] - my)).sum();
        (sxx > 0.0).then(|| (my - sxy / sxx * mx, sxy / sxx))
    };
    let resid = |(a, b): (f64, f64)| -> Vec<f64> { (0..n).map(|i| y[i] - a - b * x[i]).collect() };
    let mut line = fit(&vec![1.0; n])?;
    let mut r = resid(line);
    for _ in 0..20 {
        let s = crate::stats::median(&r.iter().map(|v| v.abs()).collect::<Vec<_>>()) / 0.6745;
        if s == 0.0 {
            break;
        }
        let w: Vec<f64> = r.iter().map(|v| (1.345 / (v / s).abs()).min(1.0)).collect();
        line = fit(&w)?;
        let new = resid(line);
        let moved = (r.iter().zip(&new).map(|(a, b)| (a - b).powi(2)).sum::<f64>() / r.iter().map(|a| a * a).sum::<f64>().max(1e-20)).sqrt();
        r = new;
        if moved <= 1e-4 {
            break;
        }
    }
    Some(line)
}

/// The residual model of the dye in row 0 of `sigs` (`f x d`; the other rows are what the tube's cells also carry,
/// their autofluorescence) from the events of its single-stain tube, dim and bright ones together.
pub fn fit(events: &[f64], n: usize, d: usize, sigs: &[f64], f: usize, opt: Options) -> Result<ResidualModel, String> {
    if events.len() != n * d || n == 0 {
        return Err(format!("{} values for {n} events x {d} detectors", events.len()));
    }
    if opt.bins < 2 {
        return Err("at least 2 brightness bins are needed for a line".into());
    }
    let pinv = pseudo_inverse(sigs, f, d)?;
    let mut amount = Vec::with_capacity(n);
    let mut resid = Vec::with_capacity(n * d);
    let mut a = vec![0.0; f];
    for e in events.chunks_exact(d) {
        for (k, a) in a.iter_mut().enumerate() {
            *a = (0..d).map(|j| e[j] * pinv[j * f + k]).sum();
        }
        amount.push(a[0]);
        resid.extend((0..d).map(|j| e[j] - (0..f).map(|k| a[k] * sigs[k * d + j]).sum::<f64>()));
    }
    let (m, s) = mean_sd(&amount);
    let rows: Vec<usize> = (0..n).filter(|&i| ((amount[i] - m) / s).abs() <= opt.z).collect();
    if rows.is_empty() {
        return Err("every event has the same brightness".into());
    }
    let mut order: Vec<f64> = rows.iter().map(|&i| amount[i]).collect();
    order.sort_by(f64::total_cmp);
    let (lo, hi) = (order[0], order[order.len() - 1]);
    let width = (hi - lo) / opt.bins as f64;
    let q = |p: f64| percentile_sorted(&order, 100.0 * p);
    let step = 1.0 / opt.bins as f64;
    let edges: Vec<(f64, f64, f64)> = (0..opt.bins)
        .map(|b| match opt.how {
            Bins::Percentile => (q(b as f64 * step), q((b + 1) as f64 * step), q((b as f64 + 0.5) * step)),
            Bins::Absolute => {
                let from = lo + b as f64 * width - width;
                let to = from + width + width; // in the package's order: an event can sit on the last digit of an edge
                (from, to, (from + to) / 2.0)
            }
        })
        .collect();
    let need = opt.min_events.unwrap_or(d);
    let bin = |b: usize| -> (usize, Option<Vec<f64>>) {
        let inside: Vec<usize> = rows.iter().copied().filter(|&i| amount[i] >= edges[b].0 && amount[i] < edges[b].1).collect();
        let cov = (inside.len() > need).then(|| pairwise_cov(&(0..d).map(|j| inside.iter().map(|&i| resid[i * d + j]).collect()).collect::<Vec<Vec<f64>>>(), opt.z));
        (inside.len(), cov)
    };
    let threads = std::thread::available_parallelism().map_or(1, |x| x.get()).min(opt.bins);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut done: Vec<(usize, (usize, Option<Vec<f64>>))> = std::thread::scope(|s| {
        let hands: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let b = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if b >= opt.bins {
                            return mine;
                        }
                        mine.push((b, bin(b)));
                    }
                })
            })
            .collect();
        hands.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    done.sort_by_key(|x| x.0);
    if done.len() != opt.bins {
        return Err("a brightness bin could not be computed".into());
    }
    let mut model = ResidualModel { d, intercept: vec![0.0; d * d], slope: vec![0.0; d * d], mids: Vec::new(), counts: Vec::new(), cov: Vec::new() };
    for (b, (count, cov)) in done {
        model.counts.push(count);
        model.mids.push(cov.is_some().then_some(edges[b].2));
        model.cov.push(cov.unwrap_or_else(|| vec![0.0; d * d]));
    }
    let used: Vec<usize> = (0..opt.bins).filter(|&b| model.mids[b].is_some()).collect();
    if used.len() < 3 {
        return Err(format!("only {} of {} brightness bins hold more than {need} events; the tube needs more cells", used.len(), opt.bins));
    }
    let x: Vec<f64> = used.iter().filter_map(|&b| model.mids[b]).collect();
    for i in 0..d {
        for j in i..d {
            let y: Vec<f64> = used.iter().map(|&b| model.cov[b][i * d + j]).collect();
            let (a, s) = robust_line(&x, &y).ok_or("the tube's cells are all equally bright, so no line can be drawn")?;
            for at in [i * d + j, j * d + i] {
                model.intercept[at] = a;
                model.slope[at] = s;
            }
        }
    }
    Ok(model)
}

/// What a panel does to each dye's residual lines: `f x f`, row = the dye that is on the cell, column = the colour it
/// widens; the variance in that colour with none of the dye (`intercept`) and added per unit of it (`slope`).
#[derive(Debug, Clone, PartialEq)]
pub struct PanelSpread {
    pub f: usize,
    pub intercept: Vec<f64>,
    pub slope: Vec<f64>,
}

/// `models[k]` belongs to row `k` of `sigs`, the panel's whole signature matrix (autofluorescence too, if it is unmixed).
pub fn panel_spread(models: &[&ResidualModel], sigs: &[f64], f: usize, d: usize) -> Result<PanelSpread, String> {
    if models.len() != f || models.iter().any(|m| m.d != d) {
        return Err(format!("{} residual models for {f} dyes on {d} detectors", models.len()));
    }
    panel_spread_through(models, &pseudo_inverse(sigs, f, d)?, f, d)
}

/// [`panel_spread`] for any unmixing `amounts = event x p` (`p` is `d x f`), such as a weighted one.
pub fn panel_spread_through(models: &[&ResidualModel], p: &[f64], f: usize, d: usize) -> Result<PanelSpread, String> {
    if models.len() != f || models.iter().any(|m| m.d != d) || p.len() != d * f {
        return Err(format!("{} residual models for {f} dyes on {d} detectors", models.len()));
    }
    let through = |c: &[f64], i: usize| -> f64 { (0..d).map(|a| p[a * f + i] * (0..d).map(|b| c[a * d + b] * p[b * f + i]).sum::<f64>()).sum() };
    let all = |of: fn(&ResidualModel) -> &Vec<f64>| -> Vec<f64> { models.iter().flat_map(|m| (0..f).map(move |i| (m, i))).map(|(m, i)| through(of(m), i)).collect() };
    Ok(PanelSpread { f, intercept: all(|m| &m.intercept), slope: all(|m| &m.slope) })
}

impl PanelSpread {
    /// SD added to colour `i` per square root of dye `k`'s amount, 0 on the diagonal (the model says nothing about a
    /// dye's own colour). Below 0: the colour gets narrower as the dye gets brighter.
    pub fn coefficients(&self) -> Vec<f64> {
        (0..self.f * self.f).map(|x| if x / self.f == x % self.f { 0.0 } else { self.slope[x].signum() * self.slope[x].abs().sqrt() }).collect()
    }

    /// Variance of every colour on cells carrying these amounts: the median of the dyes' intercepts, plus what each dye
    /// adds. Can come out below 0 for a dye with falling lines; [`PanelSpread::sd`] gives 0 there.
    pub fn variance(&self, amounts: &[f64]) -> Vec<f64> {
        (0..self.f)
            .map(|i| {
                let base: Vec<f64> = (0..self.f).map(|k| self.intercept[k * self.f + i]).collect();
                crate::stats::median(&base) + (0..self.f).map(|k| self.slope[k * self.f + i] * amounts[k]).sum::<f64>()
            })
            .collect()
    }

    pub fn sd(&self, amounts: &[f64]) -> Vec<f64> {
        self.variance(amounts).into_iter().map(|v| v.max(0.0).sqrt()).collect()
    }
}

/// How far apart two populations stay on the plot of colours `x` and `y`: the distance of their centres over the
/// two half-widths of their 95 % ellipses along the line between them. Below 1 they touch.
/// (USERM draws that line upright when the first population's own x and y are equal; it is upright when the two
/// populations have the same x, which is what is done here.)
pub fn separation(c1: [f64; 2], sd1: [f64; 2], c2: [f64; 2], sd2: [f64; 2]) -> f64 {
    let (dx, dy) = (c2[0] - c1[0], c2[1] - c1[1]);
    let far = dx.hypot(dy);
    let reach = |sd: [f64; 2]| -> f64 {
        let r = [1.96 * sd[0], 1.96 * sd[1]];
        if dx == 0.0 {
            return r[1]; // also when both centres are the same point
        }
        if r[0] == 0.0 || (r[1] == 0.0 && dy != 0.0) {
            return 0.0;
        }
        let m = dy / dx;
        let x = (1.0 / (1.0 / r[0].powi(2) + if dy == 0.0 { 0.0 } else { m * m / r[1].powi(2) })).sqrt();
        x * 1f64.hypot(m)
    };
    (far + 0.01) / (reach(sd1) + reach(sd2) + 0.01)
}

/// Spillover spreading as measured on the tube's stained and unstained cells (Nguyen, Perfetto, Mahnke, Chattopadhyay &
/// Roederer, Cytometry A 2013; cleaned as USERM does: 5 MADs around the median of the receiving colour, the slope of the
/// stained cells taken out). `pos` and `neg`: (own colour, receiving colour) of each cell. `None` when the two are
/// equally bright.
pub fn spreading_error(pos: &[(f64, f64)], neg: &[(f64, f64)]) -> Option<f64> {
    let clean = |v: &[(f64, f64)]| -> Vec<(f64, f64)> {
        let med = crate::stats::median(&v.iter().map(|p| p.1).collect::<Vec<_>>());
        let mad = crate::stats::median(&v.iter().map(|p| (p.1 - med).abs()).collect::<Vec<_>>());
        v.iter().copied().filter(|p| p.1 >= med - 5.0 * mad && p.1 <= med + 5.0 * mad).collect()
    };
    let (pos, neg) = (clean(pos), clean(neg));
    if pos.len() < 3 || neg.len() < 3 {
        return None;
    }
    let n = pos.len() as f64;
    let (mx, my) = (pos.iter().map(|p| p.0).sum::<f64>() / n, pos.iter().map(|p| p.1).sum::<f64>() / n);
    let sxx: f64 = pos.iter().map(|p| (p.0 - mx).powi(2)).sum();
    let b = if sxx > 0.0 { pos.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>() / sxx } else { 0.0 };
    let upper = |v: Vec<f64>| -> f64 {
        let s = crate::stats::sorted(&v);
        percentile_sorted(&s, 84.0) - percentile_sorted(&s, 50.0)
    };
    let s = upper(pos.iter().map(|p| p.1 - b * (p.0 - mx)).collect());
    let r = upper(neg.iter().map(|p| p.1).collect());
    let brighter = crate::stats::median(&pos.iter().map(|p| p.0).collect::<Vec<_>>()) - crate::stats::median(&neg.iter().map(|p| p.0).collect::<Vec<_>>());
    if brighter == 0.0 {
        return None;
    }
    let ss = (s * s - r * r) / brighter;
    Some(ss.signum() * ss.abs().sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    /// Two dyes on five detectors, noise variance `4 + 0.5 x light` in every detector: the lines must find it.
    #[test]
    fn the_lines_find_the_noise_that_was_put_in_and_the_panel_width_follows() {
        let (n, d) = (60_000, 5);
        let sig = [1.0, 0.6, 0.2, 0.05, 0.0, 0.0, 0.1, 0.5, 1.0, 0.4];
        let mut rng = Rng::new(7);
        let mut g = |sd: f64| -> f64 { sd * (-2.0f64 * (1.0 - rng.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * rng.next_f64()).cos() };
        let ev: Vec<f64> = (0..n)
            .flat_map(|i| {
                let a = 2000.0 * (i as f64 / n as f64);
                (0..d).map(|j| a * sig[j] + g((4.0 + 0.5 * a * sig[j]).sqrt())).collect::<Vec<_>>()
            })
            .collect();
        let m = fit(&ev, n, d, &sig[..5], 1, Options::default()).unwrap();
        // the residual keeps what is orthogonal to the dye: detector 5 carries no light of it, so its line is flat
        assert!((m.intercept[24] - 4.0).abs() < 0.3 && m.slope[24].abs() < 2e-4, "{} {}", m.intercept[24], m.slope[24]);
        assert!(m.slope[6] > 0.05, "{}", m.slope[6]);
        // dye 2's width on cells with 1000 of dye 1, against the truth U Sigma U'
        let p = pseudo_inverse(&sig, 2, d).unwrap();
        let truth: f64 = (0..d).map(|j| p[j * 2 + 1].powi(2) * 0.5 * sig[j]).sum();
        let s = panel_spread(&[&m, &m], &sig, 2, d).unwrap();
        // what lies along the dye itself is not in the residual, so the prediction can only be a little smaller
        assert!(s.slope[1] < truth * 1.05 && s.slope[1] > truth * 0.6, "{} against {truth}", s.slope[1]);
        assert!(s.sd(&[1000.0, 0.0])[1] > s.sd(&[0.0, 0.0])[1]);
        assert_eq!(s.coefficients()[0], 0.0);
    }

    #[test]
    fn a_line_ignores_one_wild_bin() {
        let x: Vec<f64> = (0..20).map(|i| i as f64).collect();
        let mut y: Vec<f64> = x.iter().map(|v| 3.0 + 2.0 * v + 0.1 * (v * 1.7).sin()).collect();
        y[19] = 400.0;
        let (a, b) = robust_line(&x, &y).unwrap();
        assert!((a - 3.0).abs() < 0.2 && (b - 2.0).abs() < 0.03, "{a} {b}");
    }

    #[test]
    fn separation_is_one_where_the_ellipses_touch_whatever_the_direction() {
        let w = 1.96;
        for (c, r) in [([2.0 * w, 0.0], 1.0), ([0.0, 2.0 * w], 1.0), ([0.0, 4.0 * w], 2.0)] {
            assert!((separation([0.0, 0.0], [1.0, 1.0], c, [1.0, 1.0]) - r).abs() < 0.01, "{c:?}");
        }
        let s = 2.0 * w / 2f64.sqrt();
        assert!((separation([5.0, 5.0], [1.0, 1.0], [5.0 + s, 5.0 + s], [1.0, 1.0]) - 1.0).abs() < 0.01);
    }

    #[test]
    fn a_tube_with_too_few_cells_says_so() {
        let e: Vec<f64> = (0..60).map(|i| i as f64).collect();
        assert!(fit(&e, 20, 3, &[1.0, 0.5, 0.1], 1, Options::default()).unwrap_err().contains("more cells"));
    }
}
