//! Distribution functions for the parametric tests and the exact intervals: the regularised incomplete beta and
//! gamma functions, Student t, F and chi-square tails, and their inverses.
//!
//! The incomplete beta uses the continued fraction for `I_x(a, b)` evaluated by the modified Lentz method on the
//! side of the symmetry point where it converges fast (Abramowitz & Stegun 26.5.8; Didonato & Morris 1992 discuss
//! the same split). The incomplete gamma uses the series for `P` below `x = a + 1` and the continued fraction for
//! `Q` above it, each computed directly so that a small tail never comes from `1 - (something close to 1)`.
//! Inverses are found by bisection on the monotone CDF (slow but unconditionally robust; they are used for
//! confidence limits, never in a hot loop). All are pinned to SciPy in `tests/ptest_reference.rs`.

use crate::htest::ln_gamma;

fn ln_beta(a: f64, b: f64) -> f64 {
    ln_gamma(a) + ln_gamma(b) - ln_gamma(a + b)
}

/// Continued fraction for the incomplete beta (modified Lentz).
fn beta_cf(a: f64, b: f64, x: f64) -> f64 {
    const TINY: f64 = 1e-300;
    let (qab, qap, qam) = (a + b, a + 1.0, a - 1.0);
    let mut c = 1.0;
    let mut d = 1.0 - qab * x / qap;
    if d.abs() < TINY {
        d = TINY;
    }
    d = 1.0 / d;
    let mut h = d;
    for m in 1..10_000 {
        let m = m as f64;
        let m2 = 2.0 * m;
        // even step
        let aa = m * (b - m) * x / ((qam + m2) * (a + m2));
        d = 1.0 + aa * d;
        if d.abs() < TINY {
            d = TINY;
        }
        c = 1.0 + aa / c;
        if c.abs() < TINY {
            c = TINY;
        }
        d = 1.0 / d;
        h *= d * c;
        // odd step
        let aa = -(a + m) * (qab + m) * x / ((a + m2) * (qap + m2));
        d = 1.0 + aa * d;
        if d.abs() < TINY {
            d = TINY;
        }
        c = 1.0 + aa / c;
        if c.abs() < TINY {
            c = TINY;
        }
        d = 1.0 / d;
        let del = d * c;
        h *= del;
        if (del - 1.0).abs() < 1e-16 {
            break;
        }
    }
    h
}

/// `(I_x(a, b), 1 - I_x(a, b))`, each computed without cancellation.
fn beta_inc_pair(a: f64, b: f64, x: f64) -> (f64, f64) {
    beta_inc_xy(a, b, x, 1.0 - x)
}

/// [`beta_inc_pair`] with `y = 1 - x` given, for callers that know it more exactly than `1 - x` can say.
fn beta_inc_xy(a: f64, b: f64, x: f64, y: f64) -> (f64, f64) {
    if x <= 0.0 {
        return (0.0, 1.0);
    }
    if y <= 0.0 {
        return (1.0, 0.0);
    }
    let ln_x = if y < 0.5 { (-y).ln_1p() } else { x.ln() };
    let ln_y = if x < 0.5 { (-x).ln_1p() } else { y.ln() };
    let ln_front = a * ln_x + b * ln_y - ln_beta(a, b);
    if x < (a + 1.0) / (a + b + 2.0) {
        let lo = (ln_front.exp() * beta_cf(a, b, x) / a).clamp(0.0, 1.0);
        (lo, 1.0 - lo)
    } else {
        let hi = (ln_front.exp() * beta_cf(b, a, y) / b).clamp(0.0, 1.0);
        (1.0 - hi, hi)
    }
}

/// Regularised incomplete beta `I_x(a, b)`.
pub fn beta_inc(a: f64, b: f64, x: f64) -> f64 {
    beta_inc_pair(a, b, x).0
}

/// `1 - I_x(a, b)`, accurate when it is small.
pub fn beta_inc_c(a: f64, b: f64, x: f64) -> f64 {
    beta_inc_pair(a, b, x).1
}

/// `(P(a, x), Q(a, x))`: regularised lower and upper incomplete gamma, each without cancellation.
pub fn gamma_pq(a: f64, x: f64) -> (f64, f64) {
    if x <= 0.0 {
        return (0.0, 1.0);
    }
    if x == f64::INFINITY {
        return (1.0, 0.0);
    }
    let ln_pref = -x + a * x.ln() - ln_gamma(a);
    if x < a + 1.0 {
        let (mut ap, mut sum) = (a, 1.0 / a);
        let mut term = sum;
        for _ in 0..100_000 {
            ap += 1.0;
            term *= x / ap;
            sum += term;
            if term.abs() < sum.abs() * 1e-17 {
                break;
            }
        }
        let p = (sum * ln_pref.exp()).clamp(0.0, 1.0);
        (p, 1.0 - p)
    } else {
        const TINY: f64 = 1e-300;
        let mut b = x + 1.0 - a;
        let mut c = 1.0 / TINY;
        let mut d = 1.0 / b;
        let mut h = d;
        for i in 1..100_000 {
            let an = -(i as f64) * (i as f64 - a);
            b += 2.0;
            d = an * d + b;
            if d.abs() < TINY {
                d = TINY;
            }
            c = b + an / c;
            if c.abs() < TINY {
                c = TINY;
            }
            d = 1.0 / d;
            let del = d * c;
            h *= del;
            if (del - 1.0).abs() < 1e-16 {
                break;
            }
        }
        let q = (ln_pref.exp() * h).clamp(0.0, 1.0);
        (1.0 - q, q)
    }
}

// ---- Student t ----------------------------------------------------------------------------------------------------

/// Upper tail `P(T > t)` of Student's t with `df` degrees of freedom.
pub fn t_sf(t: f64, df: f64) -> f64 {
    if t.is_nan() || !(df > 0.0) {
        return f64::NAN;
    }
    if t.is_infinite() {
        return if t > 0.0 { 0.0 } else { 1.0 };
    }
    let tail = if df > 1e6 {
        // practically normal: t is moved to its normal score (off by about 1/df^2), where the beta function would lose
        // its digits
        let z = t * (1.0 - 0.25 / df) / (1.0 + t * t / (2.0 * df)).sqrt();
        0.5 * chi2_sf(z * z, 1.0)
    } else {
        let den = df + t * t;
        0.5 * beta_inc_xy(df / 2.0, 0.5, df / den, t * t / den).0 // P(|T| > |t|) / 2
    };
    if t >= 0.0 {
        tail
    } else {
        1.0 - tail
    }
}

/// `P(T <= t)`.
pub fn t_cdf(t: f64, df: f64) -> f64 {
    t_sf(-t, df)
}

/// Quantile of Student's t: the `t` with `P(T <= t) = p`.
pub fn t_ppf(p: f64, df: f64) -> f64 {
    if !(0.0..=1.0).contains(&p) || !(df > 0.0) {
        return f64::NAN;
    }
    if p == 0.0 {
        return f64::NEG_INFINITY;
    }
    if p == 1.0 {
        return f64::INFINITY;
    }
    if p == 0.5 {
        return 0.0;
    }
    // |t| solves I_{df/(df+t^2)}(df/2, 1/2) = 2 min(p, 1-p)
    let tail = 2.0 * p.min(1.0 - p);
    let t = if tail > 0.5 {
        // near the middle x is close to 1: solve for 1 - x instead
        let y = beta_inv((1.0 - 2.0 * p).abs(), 0.5, df / 2.0);
        (df * y / (1.0 - y)).sqrt()
    } else {
        let x = beta_inv(tail, df / 2.0, 0.5);
        (df * (1.0 - x) / x).sqrt()
    };
    if p < 0.5 {
        -t
    } else {
        t
    }
}

/// Two-sided p of a t statistic.
pub fn t_two_sided(t: f64, df: f64) -> f64 {
    if t.is_nan() {
        return f64::NAN;
    }
    (2.0 * t_sf(t.abs(), df)).min(1.0)
}

// ---- F and chi-square -----------------------------------------------------------------------------------------------

/// Upper tail of the F distribution with `(d1, d2)` degrees of freedom.
pub fn f_sf(f: f64, d1: f64, d2: f64) -> f64 {
    if f.is_nan() || !(d1 > 0.0 && d2 > 0.0) {
        return f64::NAN;
    }
    if f <= 0.0 {
        return 1.0;
    }
    if f.is_infinite() {
        return 0.0;
    }
    if d2 > 1e9 {
        return chi2_sf(d1 * f, d1); // its limit
    }
    let den = d2 + d1 * f;
    beta_inc_xy(d2 / 2.0, d1 / 2.0, d2 / den, d1 * f / den).0
}

/// `P(X <= x)` for chi-square with `k` degrees of freedom.
pub fn chi2_cdf(x: f64, k: f64) -> f64 {
    gamma_pq(k / 2.0, x / 2.0).0
}

/// Upper tail for chi-square.
pub fn chi2_sf(x: f64, k: f64) -> f64 {
    gamma_pq(k / 2.0, x / 2.0).1
}

/// Quantile of chi-square: the `x` with `P(X <= x) = p`.
pub fn chi2_ppf(p: f64, k: f64) -> f64 {
    if !(0.0..=1.0).contains(&p) || !(k > 0.0) {
        return f64::NAN;
    }
    if p == 0.0 {
        return 0.0;
    }
    if p == 1.0 {
        return f64::INFINITY;
    }
    let mut hi = k.max(1.0);
    while chi2_cdf(hi, k) < p {
        hi *= 2.0;
        if hi > 1e300 {
            return f64::INFINITY;
        }
    }
    // solve on the side whose tail is small, so the comparison is made where the number is accurate
    let use_upper = p > 0.5;
    let q = 1.0 - p;
    bisect(0.0, hi, |x| if use_upper { chi2_sf(x, k) > q } else { chi2_cdf(x, k) < p })
}

/// Inverse of the regularised incomplete beta: the `x` with `I_x(a, b) = p`.
pub fn beta_inv(p: f64, a: f64, b: f64) -> f64 {
    if !(0.0..=1.0).contains(&p) || !(a > 0.0 && b > 0.0) {
        return f64::NAN;
    }
    if p == 0.0 {
        return 0.0;
    }
    if p == 1.0 {
        return 1.0;
    }
    if p > 0.5 {
        // Upper tail: solve for y = 1 - x, since 1 - I_x(a, b) = I_{1-x}(b, a); the bisection is precise near zero,
        // so a root close to 1 keeps every digit a double can hold.
        let q = 1.0 - p;
        return 1.0 - bisect(0.0, 1.0, |y| beta_inc(b, a, y) < q);
    }
    bisect(0.0, 1.0, |x| beta_inc(a, b, x) < p)
}

/// Bisection for a monotone predicate `below(x)` that is true left of the root. Works in a geometric midpoint
/// near zero so tiny roots (1e-12 and below) are found to full relative precision.
fn bisect(mut lo: f64, mut hi: f64, below: impl Fn(f64) -> bool) -> f64 {
    for _ in 0..2000 {
        let mid = if lo > 0.0 && hi / lo > 4.0 { (lo * hi).sqrt() } else if lo == 0.0 && hi > 1e-300 { if hi > 1e-3 { hi / 2.0 } else { hi * 1e-3 } } else { 0.5 * (lo + hi) };
        if mid <= lo || mid >= hi {
            break;
        }
        if below(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
        if hi - lo <= hi.abs() * 1e-15 {
            break;
        }
    }
    0.5 * (lo + hi)
}

/// Quantile of the standard normal (via chi-square with 1 df: `z^2 ~ chi2(1)`).
pub fn norm_ppf(p: f64) -> f64 {
    if !(0.0..=1.0).contains(&p) {
        return f64::NAN;
    }
    if p == 0.5 {
        return 0.0;
    }
    let tail = 2.0 * p.min(1.0 - p);
    // a small tail is solved on the tail itself: 1 - tail would round to 1
    let z = if tail < 0.5 { gamma_inv_upper_sqrt(tail) } else { chi2_ppf(1.0 - tail, 1.0).sqrt() };
    if p < 0.5 {
        -z
    } else {
        z
    }
}

/// `sqrt(x)` with `Q(1/2, x/2) = tail`, solved on the upper tail directly (accurate for small tails).
fn gamma_inv_upper_sqrt(tail: f64) -> f64 {
    let mut hi = 1.0;
    while chi2_sf(hi, 1.0) > tail {
        hi *= 2.0;
    }
    bisect(0.0, hi, |x| chi2_sf(x, 1.0) > tail).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_tails_and_quantiles_are_inverse_and_symmetric() {
        for &df in &[1.0, 2.5, 7.0, 30.0, 300.0] {
            for &p in &[1e-9, 0.001, 0.025, 0.3, 0.5, 0.8, 0.975, 0.999999] {
                let t = t_ppf(p, df);
                assert!((t_cdf(t, df) - p).abs() <= 1e-12 * p.max(1e-3), "df {df} p {p}: t {t} cdf {}", t_cdf(t, df));
            }
            assert!((t_sf(1.3, df) + t_sf(-1.3, df) - 1.0).abs() < 1e-14);
        }
        // Cauchy (df 1): P(T > 1) = 1/4
        assert!((t_sf(1.0, 1.0) - 0.25).abs() < 1e-14);
    }

    #[test]
    fn chi2_and_beta_inverses_round_trip_in_both_tails() {
        for &k in &[1.0, 2.0, 5.0, 40.0] {
            for &p in &[1e-12, 0.025, 0.5, 0.975, 1.0 - 1e-10] {
                let x = chi2_ppf(p, k);
                let back = if p > 0.5 { 1.0 - chi2_sf(x, k) } else { chi2_cdf(x, k) };
                assert!((back - p).abs() <= 1e-12 * p.max(1e-6), "k {k} p {p}");
            }
        }
        for &(a, b) in &[(0.5, 0.5), (2.0, 9.0), (30.0, 1.0), (1.0, 1.0)] {
            for &p in &[1e-10, 0.1, 0.9, 1.0 - 1e-9] {
                let x = beta_inv(p, a, b);
                // Near x = 1 the answer can need more precision than a double holds (a = b = 0.5, p = 1 - 1e-9 puts x
                // within 3e-18 of 1): there p must lie between the values at x's neighbouring doubles.
                let (lo, hi) = (f64::from_bits(x.to_bits() - 1), f64::from_bits(x.to_bits() + 1).min(1.0));
                let ok = (beta_inc(a, b, x) - p).abs() <= 1e-12 || (beta_inc(a, b, lo) - 1e-12 <= p && p <= beta_inc(a, b, hi) + 1e-12);
                assert!(ok, "a {a} b {b} p {p} x {x:e}");
            }
        }
        assert!((beta_inc(1.0, 1.0, 0.37) - 0.37).abs() < 1e-15); // uniform
    }

    #[test]
    fn normal_quantile_matches_known_values() {
        assert!((norm_ppf(0.975) - 1.959_963_984_540_054).abs() < 1e-9);
        assert!((norm_ppf(0.025) + 1.959_963_984_540_054).abs() < 1e-9);
        assert!((norm_ppf(1e-10) + 6.361_340_902_404_056).abs() < 1e-7);
    }
}
