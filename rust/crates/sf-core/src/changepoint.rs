//! Exact multiple changepoint detection by PELT (Killick, Fearnhead & Eckley, "Optimal detection of changepoints
//! with a linear computational cost", JASA 107:1590-1598, 2012), written from the paper.
//!
//! The series `x[0..n]` is split into segments minimising `sum cost(segment) + penalty * (number of changepoints)`.
//! Optimal partitioning (Jackson et al. 2005) solves this exactly with `F(t) = min_s F(s) + cost(s..t) + penalty`;
//! PELT gives the same optimum and drops every candidate `s` with `F(s) + cost(s..t) > F(t)` (valid because the costs
//! below satisfy `cost(a..b) + cost(b..c) <= cost(a..c)`, the paper's condition with K = 0).
//!
//! Costs (twice the negative Gaussian log-likelihood, constants dropped):
//! - [`Cost::Mean`]: change in mean, variance known: `sum (x - mean)^2 / sigma^2`; `sigma` is estimated robustly from
//!   the first differences (MAD of diff / sqrt 2), so a step does not inflate it.
//! - [`Cost::MeanSigma`]: the same with a noise SD given by the caller.
//! - [`Cost::MeanVar`]: change in mean and variance: `m * ln(var)` with the segment's ML variance (floored).
//!
//! Penalties: [`Penalty::Bic`] (`p ln n`, p = parameters per segment), [`Penalty::Mbic`] (Zhang & Siegmund 2007, as
//! the changepoint literature uses it: `(p + 1) ln n` per change plus the segment-length term, here approximated by
//! its per-change bound), or a [`Penalty::Manual`] value. Segments shorter than `min_seg` are not allowed.

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cost {
    Mean,
    /// Change in mean with the given, known noise SD (1.0 is the changepoint literature's "Normal" mean test on
    /// unscaled data).
    MeanSigma(f64),
    MeanVar,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Penalty {
    Bic,
    Mbic,
    Manual(f64),
}

struct Sums {
    s: Vec<f64>,
    q: Vec<f64>,
}

impl Sums {
    fn new(x: &[f64]) -> Self {
        let mut s = vec![0.0; x.len() + 1];
        let mut q = vec![0.0; x.len() + 1];
        // about the series' own mean: a large offset would leave no digits for the differences
        let mean = x.iter().sum::<f64>() / x.len().max(1) as f64;
        for (i, v) in x.iter().map(|v| v - mean).enumerate() {
            s[i + 1] = s[i] + v;
            q[i + 1] = q[i] + v * v;
        }
        Self { s, q }
    }
    /// Sum of squared deviations from the mean over `a..b`.
    fn ss(&self, a: usize, b: usize) -> f64 {
        let m = (b - a) as f64;
        let s = self.s[b] - self.s[a];
        (self.q[b] - self.q[a] - s * s / m).max(0.0)
    }
}

/// The cost of one segment `a..b` of a series.
struct SegCost {
    sums: Sums,
    cost: Cost,
    sigma2: f64,
    var_floor: f64,
}

impl SegCost {
    fn new(x: &[f64], cost: Cost) -> Self {
        let s = diff_sigma(x);
        // a variance floor for MeanVar: a segment of identical values would otherwise cost -infinity.
        // It is added, not taken as a minimum: then splitting a segment never costs more, which PELT's pruning needs
        Self { sums: Sums::new(x), cost, sigma2: s * s, var_floor: (s * s * 1e-4).max(1e-12) }
    }
    fn c(&self, a: usize, b: usize) -> f64 {
        let m = (b - a) as f64;
        match self.cost {
            Cost::Mean => self.sums.ss(a, b) / self.sigma2,
            Cost::MeanSigma(sd) => self.sums.ss(a, b) / (sd * sd),
            Cost::MeanVar => m * (self.sums.ss(a, b) / m + self.var_floor).ln(),
        }
    }
}

fn beta_of(penalty: Penalty, cost: Cost, n: usize) -> f64 {
    let params = if cost == Cost::MeanVar { 2.0 } else { 1.0 };
    let ln_n = (n as f64).ln();
    match penalty {
        Penalty::Bic => params * ln_n,
        Penalty::Mbic => (params + 1.0) * ln_n + ln_n,
        Penalty::Manual(v) => v,
    }
}

fn check(x: &[f64], penalty: Penalty, cost: Cost) -> Result<(), String> {
    if let Cost::MeanSigma(sd) = cost {
        if !(sd.is_finite() && sd > 0.0) {
            return Err("the noise SD must be a positive number".into());
        }
    }
    if x.iter().any(|v| !v.is_finite()) {
        return Err("the series holds a value that is not a finite number".into());
    }
    if let Penalty::Manual(v) = penalty {
        if !(v.is_finite() && v >= 0.0) {
            return Err("the penalty must be a non-negative number".into());
        }
    }
    Ok(())
}

/// Changepoints (increasing, excluding 0) found by binary segmentation (Scott & Knott 1974; the method flowAI's
/// paper names): the single split of any current segment that lowers the total cost most is taken while that drop
/// exceeds the penalty, up to `max_cpts` changepoints. Approximate where [`pelt`] is exact; kept because flowAI's
/// signal check is defined with it.
pub fn binseg(x: &[f64], cost: Cost, penalty: Penalty, min_seg: usize, max_cpts: usize) -> Result<Vec<usize>, String> {
    check(x, penalty, cost)?;
    let n = x.len();
    let min_seg = min_seg.max(if cost == Cost::MeanVar { 2 } else { 1 });
    let sc = SegCost::new(x, cost);
    let beta = beta_of(penalty, cost, n);
    // the best split of a..b: (drop in cost, position)
    let best = |a: usize, b: usize| -> Option<(f64, usize)> {
        if b - a < 2 * min_seg {
            return None;
        }
        let whole = sc.c(a, b);
        (a + min_seg..=b - min_seg).map(|k| (whole - sc.c(a, k) - sc.c(k, b), k)).max_by(|p, q| p.0.total_cmp(&q.0).then(q.1.cmp(&p.1)))
    };
    let mut segs: Vec<(usize, usize)> = vec![(0, n)];
    let mut cps = Vec::new();
    while cps.len() < max_cpts {
        let cand = segs.iter().enumerate().filter_map(|(i, &(a, b))| best(a, b).map(|(d, k)| (d, k, i))).max_by(|p, q| p.0.total_cmp(&q.0));
        match cand {
            Some((d, k, i)) if d > beta => {
                let (a, b) = segs.swap_remove(i);
                segs.push((a, k));
                segs.push((k, b));
                cps.push(k);
            }
            _ => break,
        }
    }
    cps.sort_unstable();
    Ok(cps)
}

/// Robust noise scale of a series: MAD of the first differences / sqrt 2 (normal-consistent).
pub fn diff_sigma(x: &[f64]) -> f64 {
    if x.len() < 3 {
        return 1.0;
    }
    let d: Vec<f64> = x.windows(2).map(|w| w[1] - w[0]).collect();
    let m = crate::stats::median(&d);
    let mad = crate::stats::median(&d.iter().map(|v| (v - m).abs()).collect::<Vec<_>>());
    let s = 1.4826 * mad / std::f64::consts::SQRT_2;
    if s > 0.0 && s.is_finite() {
        s
    } else {
        // all differences equal (a constant or a perfectly linear series): any positive scale gives the same answer
        // for a constant series; fall back to the SD of the differences, then 1
        let sd = crate::stats::sd(&d);
        if sd > 0.0 { sd / std::f64::consts::SQRT_2 } else { 1.0 }
    }
}

/// Changepoints (segment starts, increasing, excluding 0) of `x` that minimise the penalised cost, found by PELT.
/// `min_seg` >= 1 (>= 2 for `MeanVar`). Non-finite values are an error.
pub fn pelt(x: &[f64], cost: Cost, penalty: Penalty, min_seg: usize) -> Result<Vec<usize>, String> {
    let n = x.len();
    check(x, penalty, cost)?;
    let min_seg = min_seg.max(if cost == Cost::MeanVar { 2 } else { 1 });
    if n < 2 * min_seg {
        return Ok(Vec::new());
    }
    let sc = SegCost::new(x, cost);
    let seg_cost = |a: usize, b: usize| sc.c(a, b);
    let beta = beta_of(penalty, cost, n);
    // F[t]: best penalised cost of x[0..t]; last[t]: start of the last segment in that solution
    let mut f = vec![f64::INFINITY; n + 1];
    let mut last = vec![0usize; n + 1];
    f[0] = -beta;
    // candidate starts, each with the first end point it is no longer needed for
    let mut cands: Vec<(usize, usize)> = vec![(0, usize::MAX)];
    for t in min_seg..=n {
        // a candidate s is usable when the last segment s..t is long enough
        let mut best = f64::INFINITY;
        let mut arg = 0;
        let mut vals = Vec::with_capacity(cands.len());
        for &(s, _) in &cands {
            if t - s < min_seg {
                vals.push(f64::NAN);
                continue;
            }
            let v = f[s] + seg_cost(s, t) + beta;
            vals.push(v);
            if v < best {
                best = v;
                arg = s;
            }
        }
        f[t] = best;
        last[t] = arg;
        // prune: when F(s) + C(s..t) > F(t) (K = 0), a change at t beats s for every end point that leaves room for a
        // segment from t, so from t + min_seg on; until then s is still needed
        let mut kept = Vec::with_capacity(cands.len() + 1);
        for (k, &(s, until)) in cands.iter().enumerate() {
            let v = vals[k];
            let until = if v.is_nan() || v - beta <= f[t] { until } else { until.min(t + min_seg) };
            if until > t + 1 {
                kept.push((s, until));
            }
        }
        // t becomes a candidate start once a segment from it can end at a later point
        if t + min_seg <= n && f[t].is_finite() {
            kept.push((t, usize::MAX));
        }
        cands = kept;
    }
    let mut cps = Vec::new();
    let mut t = n;
    while t > 0 {
        let s = last[t];
        if s > 0 {
            cps.push(s);
        }
        t = s;
    }
    cps.reverse();
    Ok(cps)
}

/// Optimal partitioning without pruning: the same optimum as [`pelt`] in O(n^2). Kept for the tests.
#[cfg(test)]
fn optimal_partitioning(x: &[f64], cost: Cost, beta: f64, min_seg: usize) -> (Vec<usize>, f64) {
    let n = x.len();
    let sums = Sums::new(x);
    let sigma2 = diff_sigma(x).powi(2);
    let var_floor = (diff_sigma(x).powi(2) * 1e-4).max(1e-12);
    let c = |a: usize, b: usize| {
        let m = (b - a) as f64;
        match cost {
            Cost::Mean => sums.ss(a, b) / sigma2,
            Cost::MeanSigma(sd) => sums.ss(a, b) / (sd * sd),
            Cost::MeanVar => m * ((sums.ss(a, b) / m).max(var_floor)).ln(),
        }
    };
    let mut f = vec![f64::INFINITY; n + 1];
    let mut last = vec![0; n + 1];
    f[0] = -beta;
    for t in min_seg..=n {
        for s in 0..=t - min_seg {
            if s != 0 && s < min_seg {
                continue;
            }
            if !f[s].is_finite() {
                continue;
            }
            let v = f[s] + c(s, t) + beta;
            if v < f[t] {
                f[t] = v;
                last[t] = s;
            }
        }
    }
    let mut cps = Vec::new();
    let mut t = n;
    while t > 0 {
        let s = last[t];
        if s > 0 {
            cps.push(s);
        }
        t = s;
    }
    cps.reverse();
    (cps, f[n])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn normal(r: &mut Rng) -> f64 {
        // Box-Muller
        let u = r.next_f64().max(1e-300);
        let v = r.next_f64();
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
    }
    fn noise(r: &mut Rng, n: usize, mean: f64, sd: f64) -> Vec<f64> {
        (0..n).map(|_| mean + sd * normal(r)).collect()
    }

    #[test]
    fn finds_steps_in_mean() {
        let mut r = Rng::new(7);
        let mut x = noise(&mut r, 200, 0.0, 1.0);
        x.extend(noise(&mut r, 150, 4.0, 1.0));
        x.extend(noise(&mut r, 200, -1.0, 1.0));
        let cps = pelt(&x, Cost::Mean, Penalty::Mbic, 5).unwrap();
        assert_eq!(cps.len(), 2, "{cps:?}");
        assert!((cps[0] as i64 - 200).abs() <= 3 && (cps[1] as i64 - 350).abs() <= 3, "{cps:?}");
    }

    #[test]
    fn no_change_in_pure_noise() {
        for seed in 1..20 {
            let mut r = Rng::new(seed);
            let x = noise(&mut r, 500, 3.0, 2.0);
            assert!(pelt(&x, Cost::Mean, Penalty::Mbic, 5).unwrap().is_empty(), "seed {seed}");
            assert!(pelt(&x, Cost::MeanVar, Penalty::Mbic, 5).unwrap().is_empty(), "seed {seed}");
        }
    }

    #[test]
    fn finds_change_in_variance() {
        let mut r = Rng::new(3);
        let mut x = noise(&mut r, 300, 0.0, 1.0);
        x.extend(noise(&mut r, 300, 0.0, 5.0));
        let cps = pelt(&x, Cost::MeanVar, Penalty::Mbic, 5).unwrap();
        assert_eq!(cps.len(), 1, "{cps:?}");
        assert!((cps[0] as i64 - 300).abs() <= 15, "{cps:?}");
    }

    #[test]
    fn equals_optimal_partitioning() {
        for seed in 1..40u64 {
            let mut r = Rng::new(seed);
            let n = 40 + (seed as usize * 7) % 80;
            let mut x = Vec::new();
            let mut level = 0.0;
            while x.len() < n {
                let len = 5 + (r.next_f64() * 30.0) as usize;
                level += (r.next_f64() - 0.5) * 6.0;
                x.extend(noise(&mut r, len, level, 1.0));
            }
            x.truncate(n);
            for &(cost, min_seg) in &[(Cost::Mean, 1usize), (Cost::Mean, 4), (Cost::Mean, 12), (Cost::MeanVar, 3)] {
                let beta = 2.0 * (n as f64).ln();
                let got = pelt(&x, cost, Penalty::Manual(beta), min_seg).unwrap();
                let (want, _) = optimal_partitioning(&x, cost, beta, min_seg.max(if cost == Cost::MeanVar { 2 } else { 1 }));
                assert_eq!(got, want, "seed {seed} {cost:?} min_seg {min_seg}");
            }
        }
    }

    #[test]
    fn rejects_bad_input_and_short_series() {
        assert!(pelt(&[1.0, f64::NAN, 2.0], Cost::Mean, Penalty::Bic, 1).is_err());
        assert!(pelt(&[1.0, 2.0], Cost::Mean, Penalty::Manual(-1.0), 1).is_err());
        assert!(pelt(&[1.0, 2.0, 3.0], Cost::Mean, Penalty::Bic, 2).unwrap().is_empty()); // too short to split
        assert!(pelt(&[1.0; 50], Cost::Mean, Penalty::Manual(-1.0), 1).is_err());
        assert!(pelt(&[5.0; 50], Cost::MeanVar, Penalty::Mbic, 2).unwrap().is_empty());
    }

    #[test]
    fn binary_segmentation_finds_clear_steps_and_stops_at_its_limit() {
        let mut r = Rng::new(9);
        let x: Vec<f64> = (0..600).map(|i| if (200..350).contains(&i) { 3.0 } else { 0.0 } + normal(&mut r)).collect();
        let c = binseg(&x, Cost::MeanVar, Penalty::Manual(40.0), 5, 3).unwrap();
        assert_eq!(c.len(), 2, "{c:?}");
        assert!((c[0] as i64 - 200).abs() <= 6 && (c[1] as i64 - 350).abs() <= 6, "{c:?}");
        assert_eq!(binseg(&x, Cost::MeanVar, Penalty::Manual(40.0), 5, 1).unwrap().len(), 1);
        let noise: Vec<f64> = (0..600).map(|_| normal(&mut r)).collect();
        assert!(binseg(&noise, Cost::MeanVar, Penalty::Manual(40.0), 5, 3).unwrap().is_empty());
        assert!(binseg(&[1.0, f64::NAN], Cost::Mean, Penalty::Bic, 1, 3).is_err());
    }

    #[test]
    fn a_start_is_kept_until_the_better_one_has_room_for_a_segment() {
        let x = [3.0, 2.0, 3.0, -5.0, -1.0, -6.0, 3.0, 3.0, 0.0, 1.0, -8.0, 4.0];
        assert_eq!(pelt(&x, Cost::MeanSigma(1.0), Penalty::Manual(2.0), 5).unwrap(), vec![6]);
        let mut r = Rng::new(5);
        for _ in 0..400 {
            let x: Vec<f64> = (0..12 + (r.next_f64() * 40.0) as usize).map(|_| r.next_f64() * 14.0 - 7.0).collect();
            for min_seg in [1, 2, 5] {
                assert_eq!(pelt(&x, Cost::MeanSigma(1.0), Penalty::Manual(8.0), min_seg).unwrap(), optimal_partitioning(&x, Cost::MeanSigma(1.0), 8.0, min_seg).0, "min_seg {min_seg} {x:?}");
            }
        }
    }
}
