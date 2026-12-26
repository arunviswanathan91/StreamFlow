//! Conditional differential analysis of markers inside one cell type (the bootstrapped-GLM strategy of Seiler et
//! al., "CytoGLMM: conditional differential analysis for flow and mass cytometry experiments", BMC Bioinformatics
//! 2021;22:137, doi:10.1186/s12859-021-04067-x; written from the paper).
//!
//! Each cell's condition (0 or 1) is regressed on all its markers at once by logistic regression, so a marker's
//! coefficient is its association with the condition given the other markers (a marker that only follows a
//! correlated marker gets little). Cells of one subject are not independent evidence, so the uncertainty comes from a
//! two-stage bootstrap: subjects are drawn with replacement within strata of the conditions they were measured in
//! (unpaired subjects within their condition, paired subjects among themselves), then cells within each drawn
//! subject. Markers are standardised, so a coefficient is the change in log-odds per SD of the transformed marker.
//!
//! With few subjects a bootstrap understates the spread (8 donors per condition: the bootstrap SE was 20% below the
//! true SD in a null simulation, and 13% of null markers reached p < 0.05). So the bootstrap SE is inflated by
//! `sqrt(G / (G - 1))` (G the smallest stratum) and the interval and p use a t reference with `subjects - strata`
//! degrees of freedom, as in cluster-robust inference (Cameron & Miller, J Hum Resour 2015;50(2):317-72). Measured
//! on 200 null data sets (8 donors per condition, `cytoglm_null_rate`): the corrected SE matches the true SD of the
//! estimate (0.299 vs 0.297), and p < 0.05 for 8.0% of a donor-shifted marker (binomial 95% CI 4.6-12.6%) and 0% of
//! plain noise. Few subjects stay the limit: the paper too finds unpaired designs need many.

use crate::ptest::{p_adjust, Adjust};
use crate::rng::Rng;

#[derive(Debug, Clone, PartialEq)]
pub struct MarkerEffect {
    /// Log-odds of the second condition per SD of the marker, given the other markers.
    pub beta: f64,
    /// 95% interval: `beta +/- t(df) x corrected bootstrap SE`.
    pub lo: f64,
    pub hi: f64,
    /// Two-sided p from `beta / SE` on t(df), and its Benjamini-Hochberg q over the markers.
    pub p: f64,
    pub q: f64,
    /// The naive Wald SE that treats every cell as independent (for comparison: usually far too small).
    pub naive_se: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CytoGlm {
    pub effects: Vec<MarkerEffect>,
    pub n_cells: usize,
    pub n_subjects: usize,
    /// Degrees of freedom of the t reference: subjects minus strata.
    pub df: f64,
    pub boots: usize,
    /// Bootstrap refits that did not converge (left out).
    pub failed: usize,
}

/// Logistic regression with an intercept by IRLS (a tiny ridge on the slopes keeps separated data finite). `x` is
/// `n x p` standardised, `rows` the cells used. Returns the coefficients (intercept first) and the inverse of X'WX.
fn logistic(x: &[f64], p: usize, y: &[f64], rows: &[usize], start: Option<&[f64]>) -> Option<(Vec<f64>, Vec<f64>)> {
    let k = p + 1;
    let mut b = start.map_or_else(|| vec![0.0; k], |s| s.to_vec());
    let ridge = 1e-6 * rows.len() as f64;
    for _ in 0..50 {
        let mut h = vec![0.0; k * k];
        let mut g = vec![0.0; k];
        for &i in rows {
            let row = &x[i * p..(i + 1) * p];
            let eta = b[0] + row.iter().zip(&b[1..]).map(|(a, c)| a * c).sum::<f64>();
            let mu = 1.0 / (1.0 + (-eta).exp());
            let w = (mu * (1.0 - mu)).max(1e-10);
            let r = y[i] - mu;
            let xi = |j: usize| if j == 0 { 1.0 } else { row[j - 1] };
            for a in 0..k {
                g[a] += xi(a) * r;
                for c in a..k {
                    h[a * k + c] += w * xi(a) * xi(c);
                }
            }
        }
        for a in 0..k {
            for c in 0..a {
                h[a * k + c] = h[c * k + a];
            }
        }
        for a in 1..k {
            h[a * k + a] += ridge;
            g[a] -= ridge * b[a];
        }
        let step = crate::linalg::solve(&h, k, &g, 1).ok()?;
        let size = step.iter().map(|s| s.abs()).fold(0.0, f64::max);
        for a in 0..k {
            b[a] += step[a];
        }
        if !b.iter().all(|v| v.is_finite()) {
            return None;
        }
        if size < 1e-8 {
            let inv = crate::linalg::invert(&h, k).ok()?;
            return Some((b, inv));
        }
    }
    None
}

/// `x`: `n x p` marker values (already transformed, e.g. arcsinh); `y`: 0/1 condition per cell; `subject`: the
/// subject of each cell. `boots` bootstrap refits with `seed`.
pub fn cytoglm(x: &[f64], n: usize, p: usize, y: &[f64], subject: &[usize], boots: usize, seed: u64) -> Result<CytoGlm, String> {
    if x.len() != n * p || y.len() != n || subject.len() != n {
        return Err("every cell needs its markers, its condition and its subject".into());
    }
    if p == 0 {
        return Err("give at least one marker".into());
    }
    if y.iter().any(|v| *v != 0.0 && *v != 1.0) {
        return Err("the condition of a cell must be 0 or 1".into());
    }
    let ones = y.iter().filter(|v| **v == 1.0).count();
    if ones == 0 || ones == n {
        return Err("both conditions need cells".into());
    }
    // standardise
    let mut z = x.to_vec();
    for j in 0..p {
        let m = (0..n).map(|i| x[i * p + j]).sum::<f64>() / n as f64;
        let sd = ((0..n).map(|i| (x[i * p + j] - m).powi(2)).sum::<f64>() / (n as f64 - 1.0)).sqrt();
        if sd.is_nan() || sd <= 0.0 {
            return Err(format!("marker {} has no spread", j + 1));
        }
        for i in 0..n {
            z[i * p + j] = (x[i * p + j] - m) / sd;
        }
    }
    let all: Vec<usize> = (0..n).collect();
    let (b0, inv) = logistic(&z, p, y, &all, None).ok_or("the logistic regression did not converge")?;
    // subjects, their cells and their stratum (which conditions they were measured in)
    let mut ids: Vec<usize> = subject.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let cells: Vec<Vec<usize>> = ids.iter().map(|s| (0..n).filter(|&i| subject[i] == *s).collect()).collect();
    let stratum: Vec<u8> = cells.iter().map(|c| c.iter().fold(0u8, |m, &i| m | if y[i] == 1.0 { 2 } else { 1 })).collect();
    let mut strata: Vec<Vec<usize>> = Vec::new();
    for code in 1..=3u8 {
        let members: Vec<usize> = (0..ids.len()).filter(|&s| stratum[s] == code).collect();
        if !members.is_empty() {
            strata.push(members);
        }
    }
    let g_min = strata.iter().map(|s| s.len()).min().unwrap_or(0);
    if g_min < 2 {
        return Err("each kind of subject (only the first condition, only the second, or both) needs two or more subjects".into());
    }
    let df = (ids.len() - strata.len()) as f64;
    let inflate = (g_min as f64 / (g_min as f64 - 1.0)).sqrt();
    let t_crit = crate::distrib::t_ppf(0.975, df);
    let mut rng = Rng::new(seed);
    let mut draws: Vec<Vec<f64>> = vec![Vec::with_capacity(boots); p];
    let mut failed = 0;
    for _ in 0..boots {
        let mut rows = Vec::with_capacity(n);
        for st in &strata {
            for _ in 0..st.len() {
                let c = &cells[st[rng.below(st.len())]];
                for _ in 0..c.len() {
                    rows.push(c[rng.below(c.len())]);
                }
            }
        }
        match logistic(&z, p, y, &rows, Some(&b0)) {
            Some((b, _)) => {
                for j in 0..p {
                    draws[j].push(b[j + 1]);
                }
            }
            None => failed += 1,
        }
    }
    let ok = boots - failed;
    if ok < 20.min(boots).max(2) {
        return Err(format!("only {ok} of {boots} bootstrap refits converged"));
    }
    let mut effects = Vec::with_capacity(p);
    let mut ps = Vec::with_capacity(p);
    for j in 0..p {
        let d = &draws[j];
        let m = d.iter().sum::<f64>() / d.len() as f64;
        let se = inflate * (d.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (d.len() as f64 - 1.0)).sqrt();
        let beta = b0[j + 1];
        let pv = if se > 0.0 { (2.0 * crate::distrib::t_sf((beta / se).abs(), df)).min(1.0) } else { 1.0 };
        ps.push(pv);
        effects.push(MarkerEffect { beta, lo: beta - t_crit * se, hi: beta + t_crit * se, p: pv, q: f64::NAN, naive_se: inv[(j + 1) * (p + 1) + j + 1].sqrt() });
    }
    for (e, q) in effects.iter_mut().zip(p_adjust(&ps, Adjust::BH)) {
        e.q = q;
    }
    Ok(CytoGlm { effects, n_cells: n, n_subjects: ids.len(), df, boots: ok, failed })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normal(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    #[test]
    fn a_real_shift_is_found_and_a_follower_or_a_donor_effect_is_not() {
        // 8 donors per condition, 400 cells each. Marker 0 shifts +0.6 in condition 1 for every donor; marker 1
        // follows marker 0 (r ~ 0.8) with no effect of its own; marker 2 carries donor-to-donor shifts (SD 0.6) only;
        // marker 3 is noise.
        let mut r = Rng::new(21);
        let (donors, per, p) = (16, 400, 4);
        let (mut x, mut y, mut s) = (Vec::new(), Vec::new(), Vec::new());
        for d in 0..donors {
            let cond = if d < 8 { 0.0 } else { 1.0 };
            let donor_shift = 0.6 * normal(&mut r);
            for _ in 0..per {
                let m0 = 0.6 * cond + normal(&mut r);
                let m1 = 0.8 * m0 + 0.6 * normal(&mut r);
                x.extend_from_slice(&[m0, m1, donor_shift + normal(&mut r), normal(&mut r)]);
                y.push(cond);
                s.push(d);
            }
        }
        let n = y.len();
        let g = cytoglm(&x, n, p, &y, &s, 200, 3).unwrap();
        assert_eq!((g.n_cells, g.n_subjects, g.failed), (n, 16, 0));
        let e = &g.effects;
        assert!(e[0].beta > 0.3 && e[0].lo > 0.0 && e[0].q < 0.05, "the real shift: {:?}", e[0]);
        assert!(e[1].lo < 0.0 && e[1].hi > 0.0 && e[1].beta.abs() < e[0].beta / 3.0, "the follower, given marker 0: {:?}", e[1]);
        assert!(e[3].lo < 0.0 && e[3].hi > 0.0, "noise: {:?}", e[3]);
        // the donor effect: cells of one donor are not independent, so its interval is much wider than the naive one
        assert!((e[2].hi - e[2].lo) > 4.0 * 1.96 * e[2].naive_se, "donor-aware width {} vs naive {}", e[2].hi - e[2].lo, 2.0 * 1.96 * e[2].naive_se);
        // same seed, same answer
        assert_eq!(cytoglm(&x, n, p, &y, &s, 50, 9).unwrap(), cytoglm(&x, n, p, &y, &s, 50, 9).unwrap());
        assert!(cytoglm(&x, n, p, &vec![0.0; n], &s, 10, 1).is_err());
    }

    #[test]
    fn paired_subjects_are_resampled_together() {
        // 6 donors measured before (0) and after (1); marker 0 rises by 0.5 after in every donor; donors differ a lot
        let mut r = Rng::new(5);
        let (mut x, mut y, mut s) = (Vec::new(), Vec::new(), Vec::new());
        for d in 0..6 {
            let base = 1.5 * normal(&mut r);
            for cond in [0.0, 1.0] {
                for _ in 0..300 {
                    x.extend_from_slice(&[base + 0.5 * cond + normal(&mut r), normal(&mut r)]);
                    y.push(cond);
                    s.push(d);
                }
            }
        }
        let g = cytoglm(&x, y.len(), 2, &y, &s, 200, 1).unwrap();
        assert!(g.effects[0].lo > 0.0, "within-donor rise found: {:?}", g.effects[0]);
        assert!(g.effects[1].lo < 0.0 && g.effects[1].hi > 0.0);
    }
}

#[cfg(test)]
mod calibration {
    use super::*;

    fn normal(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    /// False-positive rate under the null (no marker differs; marker 0 has donor-to-donor shifts): run with
    /// `cargo test --release -p sf-core cytoglm_null_rate -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn cytoglm_null_rate() {
        let (sets, donors_per) = (200, 8);
        let mut hits = [0usize; 2];
        let (mut betas, mut ses) = (Vec::new(), Vec::new());
        for k in 0..sets {
            let mut r = Rng::new(1000 + k);
            let (mut x, mut y, mut s) = (Vec::new(), Vec::new(), Vec::new());
            for d in 0..2 * donors_per {
                let cond = if d < donors_per { 0.0 } else { 1.0 };
                let shift = 0.6 * normal(&mut r);
                for _ in 0..300 {
                    x.extend_from_slice(&[shift + normal(&mut r), normal(&mut r)]);
                    y.push(cond);
                    s.push(d);
                }
            }
            let g = cytoglm(&x, y.len(), 2, &y, &s, 200, k).unwrap();
            betas.push(g.effects[0].beta);
            ses.push((g.effects[0].hi - g.effects[0].lo) / 3.92);
            for (h, e) in hits.iter_mut().zip(&g.effects) {
                if e.p < 0.05 {
                    *h += 1;
                }
            }
        }
        println!("null rate at p < 0.05: donor-shifted marker {:.3}, plain noise {:.3}", hits[0] as f64 / sets as f64, hits[1] as f64 / sets as f64);
        let m = betas.iter().sum::<f64>() / sets as f64;
        let sd = (betas.iter().map(|b| (b - m).powi(2)).sum::<f64>() / (sets as f64 - 1.0)).sqrt();
        println!("donor-shifted marker: true SD of the estimate {sd:.4}, mean bootstrap SE {:.4}", ses.iter().sum::<f64>() / sets as f64);
    }
}
