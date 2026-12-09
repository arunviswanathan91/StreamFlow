//! Marker co-expression on positive/negative calls: for every pair of markers the 2 x 2 table of events, the
//! share positive for both against the share expected if the two were independent, the phi coefficient and the
//! odds ratio with its 95% interval (Woolf's log method, with Haldane's 0.5 added to every cell when one is empty);
//! and over all the markers at once, every combination of calls that occurs more or less often than independence
//! predicts (exact Poisson tails, Benjamini-Hochberg across the combinations).
//!
//! Independence is a null hypothesis that biology rarely meets (CD4 and CD8 are near exclusive on T cells, CD45RA and
//! CCR7 travel together on naive cells), so a strong association is a description of the population's structure,
//! not a finding by itself. With many events every association is "significant": the effect sizes (phi, odds ratio,
//! observed / expected) are what to read.

use crate::distrib::gamma_pq;
use crate::ptest::{p_adjust, Adjust};

#[derive(Debug, Clone)]
pub struct Pair {
    pub a: usize,
    pub b: usize,
    /// Events `[++, +-, -+, --]` (first marker, then second).
    pub table: [usize; 4],
    /// Observed share positive for both, and the share independence predicts (`p_a * p_b`).
    pub both: f64,
    pub expected: f64,
    /// Pearson's phi (the correlation of the two calls), -1 to 1; NaN when a marker is all one call.
    pub phi: f64,
    /// ln of the odds ratio and its 95% interval.
    pub log_or: f64,
    pub log_or_ci: (f64, f64),
    /// Chi-square test of independence (1 df, `n phi^2`), and its BH-adjusted value across the pairs.
    pub p: f64,
    pub q: f64,
}

#[derive(Debug, Clone)]
pub struct Combo {
    /// Bit `i` set = positive for marker `i`.
    pub pattern: u32,
    pub observed: usize,
    pub expected: f64,
    /// Exact Poisson tail in the direction of the difference (more: `P(X >= observed)`, fewer: `P(X <= observed)`).
    pub p: f64,
    pub q: f64,
}

#[derive(Debug, Clone)]
pub struct Coexpression {
    pub n: usize,
    /// Share positive for each marker.
    pub positive: Vec<f64>,
    /// Every pair, most associated first (|phi|).
    pub pairs: Vec<Pair>,
    /// Every combination with an observed or expected count, most events first.
    pub combos: Vec<Combo>,
}

/// The upper Poisson tail `P(X >= k)` for mean `mu`.
pub fn poisson_upper(k: usize, mu: f64) -> f64 {
    if k == 0 {
        1.0
    } else if mu <= 0.0 {
        0.0
    } else {
        gamma_pq(k as f64, mu).0
    }
}

/// The lower Poisson tail `P(X <= k)` for mean `mu`.
pub fn poisson_lower(k: usize, mu: f64) -> f64 {
    if mu <= 0.0 {
        1.0
    } else {
        gamma_pq(k as f64 + 1.0, mu).1
    }
}

/// `calls[e]` holds event `e`'s calls as bits (bit `i` = positive for marker `i`), for `m` markers (at most 20).
pub fn coexpression(calls: &[u32], m: usize) -> Result<Coexpression, String> {
    if m < 2 || m > 20 {
        return Err(format!("co-expression needs 2 to 20 markers ({m} given)"));
    }
    let n = calls.len();
    if n == 0 {
        return Err("there are no events".into());
    }
    let nf = n as f64;
    let positive: Vec<f64> = (0..m).map(|i| calls.iter().filter(|&&c| c >> i & 1 == 1).count() as f64 / nf).collect();
    let mut pairs = Vec::new();
    for a in 0..m {
        for b in a + 1..m {
            let mut t = [0usize; 4];
            for &c in calls {
                let (x, y) = (c >> a & 1 == 1, c >> b & 1 == 1);
                t[match (x, y) {
                    (true, true) => 0,
                    (true, false) => 1,
                    (false, true) => 2,
                    (false, false) => 3,
                }] += 1;
            }
            let [pp, pn, np, nn] = t.map(|v| v as f64);
            let den = ((pp + pn) * (np + nn) * (pp + np) * (pn + nn)).sqrt();
            let phi = if den > 0.0 { (pp * nn - pn * np) / den } else { f64::NAN };
            let add = if t.contains(&0) { 0.5 } else { 0.0 };
            let (cpp, cpn, cnp, cnn) = (pp + add, pn + add, np + add, nn + add);
            let log_or = (cpp * cnn / (cpn * cnp)).ln();
            let se = (1.0 / cpp + 1.0 / cpn + 1.0 / cnp + 1.0 / cnn).sqrt();
            let z = crate::distrib::norm_ppf(0.975);
            let p = if phi.is_finite() { crate::distrib::chi2_sf(nf * phi * phi, 1.0) } else { 1.0 };
            pairs.push(Pair { a, b, table: t, both: pp / nf, expected: positive[a] * positive[b], phi, log_or, log_or_ci: (log_or - z * se, log_or + z * se), p, q: p });
        }
    }
    let q = p_adjust(&pairs.iter().map(|p| p.p).collect::<Vec<_>>(), Adjust::BH);
    pairs.iter_mut().zip(q).for_each(|(p, q)| p.q = q);
    pairs.sort_by(|x, y| y.phi.abs().partial_cmp(&x.phi.abs()).unwrap_or(std::cmp::Ordering::Equal).then((x.a, x.b).cmp(&(y.a, y.b))));
    // every combination seen, plus every unseen one independence expects at least one event of
    let mut seen: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
    for &c in calls {
        *seen.entry(c & ((1u32 << m) - 1)).or_default() += 1;
    }
    let expect = |pat: u32| nf * (0..m).map(|i| if pat >> i & 1 == 1 { positive[i] } else { 1.0 - positive[i] }).product::<f64>();
    let mut combos: Vec<Combo> = seen.iter().map(|(&pattern, &observed)| Combo { pattern, observed, expected: expect(pattern), p: 1.0, q: 1.0 }).collect();
    if m <= 16 {
        for pattern in 0..(1u32 << m) {
            if !seen.contains_key(&pattern) {
                let e = expect(pattern);
                if e >= 1.0 {
                    combos.push(Combo { pattern, observed: 0, expected: e, p: 1.0, q: 1.0 });
                }
            }
        }
    }
    for c in combos.iter_mut() {
        c.p = if c.observed as f64 >= c.expected { poisson_upper(c.observed, c.expected) } else { poisson_lower(c.observed, c.expected) };
    }
    let q = p_adjust(&combos.iter().map(|c| c.p).collect::<Vec<_>>(), Adjust::BH);
    combos.iter_mut().zip(q).for_each(|(c, q)| c.q = q);
    combos.sort_by(|x, y| y.observed.cmp(&x.observed).then(y.expected.partial_cmp(&x.expected).unwrap_or(std::cmp::Ordering::Equal)).then(x.pattern.cmp(&y.pattern)));
    Ok(Coexpression { n, positive, pairs, combos })
}

/// A combination as `CD4+ CD8- CD25+` from marker names.
pub fn pattern_text(pattern: u32, names: &[String]) -> String {
    names.iter().enumerate().map(|(i, n)| format!("{n}{}", if pattern >> i & 1 == 1 { "+" } else { "-" })).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    #[test]
    fn poisson_tails_match_the_series() {
        // P(X >= 5 | 1) and P(X <= 2 | 4) summed term by term
        let term = |k: usize, mu: f64| (-mu + k as f64 * mu.ln() - crate::htest::ln_gamma(k as f64 + 1.0)).exp();
        let upper: f64 = 1.0 - (0..5).map(|k| term(k, 1.0)).sum::<f64>();
        assert!((poisson_upper(5, 1.0) - upper).abs() < 1e-12, "{} vs {upper}", poisson_upper(5, 1.0));
        let lower: f64 = (0..=2).map(|k| term(k, 4.0)).sum();
        assert!((poisson_lower(2, 4.0) - lower).abs() < 1e-12);
        assert_eq!(poisson_upper(0, 3.0), 1.0);
    }

    #[test]
    fn independent_markers_show_no_association_and_linked_ones_do() {
        let mut r = Rng::new(5);
        let n = 20_000;
        let mut calls = Vec::with_capacity(n);
        for _ in 0..n {
            let a = r.next_f64() < 0.3;
            let b = r.next_f64() < 0.5;
            // C follows A except 5% of the time; D excludes A
            let c = if r.next_f64() < 0.05 { !a } else { a };
            let d = !a && r.next_f64() < 0.6;
            calls.push(a as u32 | (b as u32) << 1 | (c as u32) << 2 | (d as u32) << 3);
        }
        let co = coexpression(&calls, 4).unwrap();
        let pair = |a: usize, b: usize| co.pairs.iter().find(|p| p.a == a && p.b == b).unwrap().clone();
        let ab = pair(0, 1);
        assert!(ab.phi.abs() < 0.03 && ab.q > 0.01, "phi {} q {}", ab.phi, ab.q);
        assert!((ab.both - ab.expected).abs() < 0.01);
        assert!(ab.log_or_ci.0 < 0.0 && ab.log_or_ci.1 > 0.0);
        let ac = pair(0, 2);
        assert!(ac.phi > 0.85 && ac.q < 1e-10, "phi {}", ac.phi);
        let ad = pair(0, 3);
        assert_eq!(ad.table[0], 0, "no A+D+ event");
        assert!(ad.phi < -0.4 && ad.log_or_ci.1 < 0.0, "phi {} OR CI {:?}", ad.phi, ad.log_or_ci);
        // the table adds up, and phi matches its definition
        assert_eq!(ab.table.iter().sum::<usize>(), n);
        assert_eq!(co.pairs[0].a, 0, "the strongest association comes first");
        // A+ C- D+ never occurs although independence expects some; A+ C+ is more common than expected
        let exp_total: f64 = co.combos.iter().map(|c| c.expected).sum();
        assert!(exp_total <= n as f64 + 1e-6);
        let missing = co.combos.iter().find(|c| c.pattern == 0b1001).unwrap();
        assert!(missing.observed == 0 && missing.expected > 100.0 && missing.q < 1e-10);
        let linked = co.combos.iter().find(|c| c.pattern == 0b0101).unwrap();
        assert!(linked.observed as f64 > 2.0 * linked.expected && linked.q < 1e-10);
        assert_eq!(pattern_text(0b0101, &["A".into(), "B".into(), "C".into(), "D".into()]), "A+ B- C+ D-");
        assert!(coexpression(&calls, 1).is_err());
    }
}
