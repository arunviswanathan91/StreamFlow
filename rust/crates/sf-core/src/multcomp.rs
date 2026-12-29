//! Comparisons after a one-way ANOVA, chosen before looking at the data:
//!
//! * [`tukey`]: every pair of groups (Tukey 1949; unequal sizes as Kramer 1956), from the studentized range;
//! * [`dunnett`]: every group against one control (Dunnett 1955, two-sided, single step), from the multivariate t;
//! * [`holm_sidak`]: chosen pairs by the pooled t test, stepping down (Holm 1979 with Sidak's 1967 bound).
//!
//! All three use one common spread for all groups (the ANOVA's residual). Written from those papers; checked against
//! scipy 1.16 (`tests/multcomp_reference.rs`).

use crate::distrib::{chi2_ppf, t_two_sided};
use crate::htest::{ln_gamma, normal_sf};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pair {
    pub a: usize,
    pub b: usize,
    /// Mean of `a` minus mean of `b`.
    pub difference: f64,
    /// Interval that holds for all the comparisons together (`None` where the method defines none).
    pub ci: Option<(f64, f64)>,
    /// Adjusted for all the comparisons made.
    pub p: f64,
}

struct Pooled {
    mean: Vec<f64>,
    n: Vec<f64>,
    s: f64,
    df: f64,
}

fn pooled(groups: &[&[f64]]) -> Result<Pooled, String> {
    if groups.len() < 2 || groups.iter().any(|g| g.is_empty() || g.iter().any(|v| !v.is_finite())) {
        return Err("two or more groups with finite values are needed".into());
    }
    let n: Vec<f64> = groups.iter().map(|g| g.len() as f64).collect();
    let mean: Vec<f64> = groups.iter().zip(&n).map(|(g, n)| g.iter().sum::<f64>() / n).collect();
    let df = n.iter().sum::<f64>() - n.len() as f64;
    let ss: f64 = groups.iter().zip(&mean).flat_map(|(g, m)| g.iter().map(move |v| (v - m).powi(2))).sum();
    if df < 1.0 {
        return Err("there are no repeats to measure the spread from".into());
    }
    if ss <= 0.0 {
        return Err("the values within the groups do not differ at all, so there is no spread to compare with".into());
    }
    Ok(Pooled { mean, n, s: (ss / df).sqrt(), df })
}

/// Gauss-Legendre, 10 points.
const GL: [(f64, f64); 5] = [(0.148_874_338_981_631_2, 0.295_524_224_714_752_87), (0.433_395_394_129_247_2, 0.269_266_719_309_996_35), (0.679_409_568_299_024_4, 0.219_086_362_515_982_04), (0.865_063_366_688_984_5, 0.149_451_349_150_580_6), (0.973_906_528_517_171_7, 0.066_671_344_308_688_14)];

fn integrate(lo: f64, hi: f64, panels: usize, mut f: impl FnMut(f64) -> f64) -> f64 {
    let h = (hi - lo) / panels as f64 / 2.0;
    (0..panels).map(|k| {
        let c = lo + (2 * k + 1) as f64 * h;
        GL.iter().map(|(x, w)| w * (f(c - h * x) + f(c + h * x))).sum::<f64>() * h
    }).sum()
}

fn phi(z: f64) -> f64 {
    (-0.5 * z * z).exp() / (2.0 * std::f64::consts::PI).sqrt()
}

fn cdf(z: f64) -> f64 {
    if z < 0.0 { normal_sf(-z) } else { 1.0 - normal_sf(z) }
}

/// Average of `f(s)` over the spread estimate `s` (true spread 1) of `df` degrees of freedom.
fn over_s(df: f64, mut f: impl FnMut(f64) -> f64) -> f64 {
    if df > 20_000.0 {
        return f(1.0);
    }
    let ln_c = std::f64::consts::LN_2 + 0.5 * df * (0.5 * df).ln() - ln_gamma(0.5 * df);
    let (lo, hi) = ((chi2_ppf(1e-13, df) / df).sqrt(), (chi2_ppf(1.0 - 1e-13, df) / df).sqrt());
    // in steps of ln s: far out in the tail everything comes from small spreads, which even steps of s pass over
    integrate(lo.max(1e-12).ln(), hi.ln(), 24, |u| {
        let s = u.exp();
        (ln_c + df * u - 0.5 * df * s * s).exp() * f(s)
    }).clamp(0.0, 1.0)
}

/// P(studentized range of `k` means with `df` degrees of freedom > `q`).
pub fn studentized_range_sf(q: f64, k: usize, df: f64) -> f64 {
    if !(q > 0.0) {
        return 1.0;
    }
    let kf = k as f64;
    // the tail itself is averaged, so a small p is not lost in 1 - (nearly 1)
    over_s(df, |s| {
        let w = q * s;
        (1.0 - integrate(-8.5, 8.5, 14, |z| kf * phi(z) * (cdf(z) - cdf(z - w)).max(0.0).powf(kf - 1.0))).max(0.0)
    })
}

/// P(the largest |t| of the comparisons with one control > `t`); `lambda` = sqrt(n_i / (n_i + n_control)) per group.
pub fn dunnett_sf(t: f64, lambda: &[f64], df: f64) -> f64 {
    if !(t > 0.0) {
        return 1.0;
    }
    over_s(df, |s| {
        let w = t * s;
        (1.0 - integrate(-8.5, 8.5, 14, |z| {
            phi(z) * lambda.iter().map(|l| {
                let r = (1.0 - l * l).sqrt();
                (cdf((l * z + w) / r) - cdf((l * z - w) / r)).max(0.0)
            }).product::<f64>()
        })).max(0.0)
    })
}

/// The value whose tail is `alpha`, for a falling tail function.
fn critical(alpha: f64, sf: impl Fn(f64) -> f64) -> f64 {
    let (mut lo, mut hi) = (0.0, 4.0);
    while sf(hi) > alpha && hi < 1e4 {
        lo = hi;
        hi *= 2.0;
    }
    for _ in 0..40 {
        let m = (lo + hi) / 2.0;
        if sf(m) > alpha { lo = m } else { hi = m }
        if hi - lo < 1e-7 * hi {
            break;
        }
    }
    (lo + hi) / 2.0
}

/// Every pair of groups, with 95 % (`level`) intervals that hold together.
pub fn tukey(groups: &[&[f64]], level: f64) -> Result<Vec<Pair>, String> {
    let g = pooled(groups)?;
    let k = groups.len();
    let q = critical(1.0 - level, |q| studentized_range_sf(q, k, g.df));
    let mut out = Vec::new();
    for a in 0..k {
        for b in a + 1..k {
            let se = g.s * (0.5 * (1.0 / g.n[a] + 1.0 / g.n[b])).sqrt();
            let d = g.mean[a] - g.mean[b];
            out.push(Pair { a, b, difference: d, ci: Some((d - q * se, d + q * se)), p: studentized_range_sf(d.abs() / se, k, g.df).min(1.0) });
        }
    }
    Ok(out)
}

/// Every other group against `control`, two-sided, with intervals that hold together.
pub fn dunnett(groups: &[&[f64]], control: usize, level: f64) -> Result<Vec<Pair>, String> {
    let g = pooled(groups)?;
    if control >= groups.len() {
        return Err("the control is not one of the groups".into());
    }
    let others: Vec<usize> = (0..groups.len()).filter(|&i| i != control).collect();
    let lambda: Vec<f64> = others.iter().map(|&i| (g.n[i] / (g.n[i] + g.n[control])).sqrt()).collect();
    let c = critical(1.0 - level, |t| dunnett_sf(t, &lambda, g.df));
    Ok(others.iter().map(|&i| {
        let se = g.s * (1.0 / g.n[i] + 1.0 / g.n[control]).sqrt();
        let d = g.mean[i] - g.mean[control];
        Pair { a: i, b: control, difference: d, ci: Some((d - c * se, d + c * se)), p: dunnett_sf(d.abs() / se, &lambda, g.df).min(1.0) }
    }).collect())
}

/// Every pair, or every group against `control`, by the pooled t test with Holm-Sidak adjustment.
pub fn holm_sidak(groups: &[&[f64]], control: Option<usize>) -> Result<Vec<Pair>, String> {
    let g = pooled(groups)?;
    let k = groups.len();
    let pairs: Vec<(usize, usize)> = match control {
        Some(c) if c >= k => return Err("the control is not one of the groups".into()),
        Some(c) => (0..k).filter(|&i| i != c).map(|i| (i, c)).collect(),
        None => (0..k).flat_map(|a| (a + 1..k).map(move |b| (a, b))).collect(),
    };
    let mut out: Vec<Pair> = pairs.into_iter().map(|(a, b)| {
        let d = g.mean[a] - g.mean[b];
        Pair { a, b, difference: d, ci: None, p: t_two_sided(d / (g.s * (1.0 / g.n[a] + 1.0 / g.n[b]).sqrt()), g.df) }
    }).collect();
    let mut order: Vec<usize> = (0..out.len()).collect();
    order.sort_by(|&i, &j| out[i].p.total_cmp(&out[j].p));
    let (m, mut top) = (out.len(), 0.0f64);
    for (rank, &i) in order.iter().enumerate() {
        // 1 - (1 - p)^(left), exact for a tiny p too
        top = top.max(-((m - rank) as f64 * (-out[i].p).ln_1p()).exp_m1());
        out[i].p = top.min(1.0);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_groups_give_the_plain_t_test() {
        let (a, b) = ([1.0, 2.0, 3.0, 4.5], [2.5, 4.0, 5.0, 6.0, 7.0]);
        let g: [&[f64]; 2] = [&a, &b];
        let p = crate::ptest::student_t(&a, &b, 0.95).unwrap().p;
        for q in [tukey(&g, 0.95).unwrap()[0].p, dunnett(&g, 1, 0.95).unwrap()[0].p, holm_sidak(&g, None).unwrap()[0].p] {
            assert!((q - p).abs() < 1e-7, "{q} {p}");
        }
    }

    #[test]
    fn an_interval_leaves_out_zero_exactly_when_p_is_below_five_percent() {
        let g: Vec<Vec<f64>> = (0..5).map(|i| (0..4).map(|j| i as f64 * 0.8 + [0.0, 0.7, -0.6, 0.4][j]).collect()).collect();
        let r: Vec<&[f64]> = g.iter().map(Vec::as_slice).collect();
        for p in tukey(&r, 0.95).unwrap().into_iter().chain(dunnett(&r, 0, 0.95).unwrap()) {
            let (lo, hi) = p.ci.unwrap();
            assert_eq!(p.p < 0.05, lo > 0.0 || hi < 0.0, "{p:?}");
        }
    }

    #[test]
    fn what_cannot_be_tested_is_refused() {
        assert!(tukey(&[&[1.0], &[2.0]], 0.95).is_err());
        assert!(tukey(&[&[1.0, 1.0], &[2.0, 2.0]], 0.95).is_err());
        assert!(dunnett(&[&[1.0, 2.0], &[2.0, 3.0]], 5, 0.95).is_err());
        assert!(holm_sidak(&[&[1.0, f64::NAN], &[2.0, 3.0]], None).is_err());
    }

    #[test]
    fn the_studentized_range_matches_scipy_far_out_too() {
        for (q, k, df, want) in [
            (40.0, 10, 3.0, 0.0007543294474167128),
            (40.0, 20, 3.0, 0.0012443099326229223),
            (12.0, 5, 10.0, 5.348296428375754e-05),
            (3.5, 3, 10.0, 0.07710331083841049),
            (5.0, 20, 60.0, 0.07853608560867065),
            (8.0, 10, 10.0, 0.004745753312469514),
            (2.0, 3, 1000.0, 0.3339007688468001),
        ] {
            let p = studentized_range_sf(q, k, df);
            assert!((p - want).abs() < 1e-9 + 1e-6 * want, "q {q} k {k} df {df}: {p} {want}");
        }
        assert!(studentized_range_sf(40.0, 20, 1000.0) < 1e-9);
    }
}
