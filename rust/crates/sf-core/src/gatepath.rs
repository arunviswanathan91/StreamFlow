//! A cluster as a short sequence of 2-D gates (plan G1): the populations a clustering finds are turned into gates a
//! sorter or another lab can draw. Our own greedy method in the spirit of ConvexGating (Lambert et al.; GPL code not
//! used): at each step every pair of markers is tried; on that pair the target's events still in play are trimmed of
//! their outermost `trim` share (robust distance from their median, scaled by MAD) and wrapped in their convex hull;
//! the pair whose hull gives the best F1 against the WHOLE target (so a gate that loses target events is penalised
//! at every later step) is kept, and the next step works inside it. It stops when F1 reaches `good`, when a step
//! improves F1 by less than 0.01, or after `max_steps`.

/// One gate of the path.
#[derive(Debug, Clone)]
pub struct GateStep {
    /// Columns of the two markers.
    pub x: usize,
    pub y: usize,
    /// Convex polygon (counter-clockwise), in the coordinates of the data given.
    pub polygon: Vec<(f64, f64)>,
    /// Against the whole target, for the events inside this gate and every gate before it.
    pub precision: f64,
    pub recall: f64,
    pub f1: f64,
    /// Events inside this gate and every gate before it.
    pub kept: usize,
}

/// Andrew's monotone chain: the convex hull, counter-clockwise, without repeated end point.
pub fn convex_hull(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut p: Vec<(f64, f64)> = points.iter().copied().filter(|q| q.0.is_finite() && q.1.is_finite()).collect();
    p.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let cross = |o: (f64, f64), a: (f64, f64), b: (f64, f64)| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
    let mut lower: Vec<(f64, f64)> = Vec::new();
    for &q in &p {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], q) <= 0.0 {
            lower.pop();
        }
        lower.push(q);
    }
    let mut upper: Vec<(f64, f64)> = Vec::new();
    for &q in p.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], q) <= 0.0 {
            upper.pop();
        }
        upper.push(q);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// Inside a convex counter-clockwise polygon (edges included).
pub fn in_convex(poly: &[(f64, f64)], p: (f64, f64)) -> bool {
    if poly.len() < 3 {
        return false;
    }
    (0..poly.len()).all(|i| {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0) >= 0.0
    })
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    let m = v.len() / 2;
    if v.len() % 2 == 1 { v[m] } else { 0.5 * (v[m - 1] + v[m]) }
}

/// The hull of the target points after dropping the outermost `trim` share (robust distance from the median).
pub fn trimmed_hull(pts: &[(f64, f64)], trim: f64) -> Vec<(f64, f64)> {
    if pts.len() < 3 {
        return vec![];
    }
    let (mut xs, mut ys): (Vec<f64>, Vec<f64>) = pts.iter().copied().unzip();
    let (mx, my) = (median(&mut xs), median(&mut ys));
    let mut dx: Vec<f64> = pts.iter().map(|p| (p.0 - mx).abs()).collect();
    let mut dy: Vec<f64> = pts.iter().map(|p| (p.1 - my).abs()).collect();
    let (sx, sy) = ((1.4826 * median(&mut dx)).max(1e-9), (1.4826 * median(&mut dy)).max(1e-9));
    let mut r: Vec<(f64, usize)> = pts.iter().enumerate().map(|(i, p)| (((p.0 - mx) / sx).powi(2) + ((p.1 - my) / sy).powi(2), i)).collect();
    r.sort_by(|a, b| a.0.total_cmp(&b.0));
    let keep = ((pts.len() as f64) * (1.0 - trim)).ceil().max(3.0) as usize;
    convex_hull(&r[..keep.min(r.len())].iter().map(|&(_, i)| pts[i]).collect::<Vec<_>>())
}

/// The gate path for `target` (one flag per event) on `x` (`n x d`, display coordinates), trying the columns in
/// `markers` (all when empty).
#[allow(clippy::too_many_arguments)]
pub fn gate_path(x: &[f64], n: usize, d: usize, target: &[bool], markers: &[usize], max_steps: usize, trim: f64, good: f64) -> Result<Vec<GateStep>, String> {
    if x.len() != n * d || target.len() != n {
        return Err("the events and the target do not match".into());
    }
    let cols: Vec<usize> = if markers.is_empty() { (0..d).collect() } else { markers.to_vec() };
    if cols.len() < 2 || cols.iter().any(|&c| c >= d) {
        return Err("at least two markers are needed".into());
    }
    let total_t = target.iter().filter(|&&t| t).count();
    if total_t < 3 {
        return Err("the target has fewer than 3 events".into());
    }
    let mut alive: Vec<bool> = vec![true; n];
    let mut steps: Vec<GateStep> = Vec::new();
    let mut last_f1 = 0.0;
    for _ in 0..max_steps {
        let mut best: Option<(GateStep, Vec<bool>)> = None;
        for (ai, &a) in cols.iter().enumerate() {
            for &b in &cols[ai + 1..] {
                let pts: Vec<(f64, f64)> = (0..n).filter(|&i| alive[i] && target[i]).map(|i| (x[i * d + a], x[i * d + b])).collect();
                let hull = trimmed_hull(&pts, trim);
                if hull.len() < 3 {
                    continue;
                }
                let inside: Vec<bool> = (0..n).map(|i| alive[i] && in_convex(&hull, (x[i * d + a], x[i * d + b]))).collect();
                let kept = inside.iter().filter(|&&v| v).count();
                let tp = (0..n).filter(|&i| inside[i] && target[i]).count();
                let (p, r) = (tp as f64 / kept.max(1) as f64, tp as f64 / total_t as f64);
                let f1 = if p + r > 0.0 { 2.0 * p * r / (p + r) } else { 0.0 };
                if best.as_ref().is_none_or(|(s, _)| f1 > s.f1) {
                    best = Some((GateStep { x: a, y: b, polygon: hull, precision: p, recall: r, f1, kept }, inside));
                }
            }
        }
        let Some((step, inside)) = best else { break };
        if step.f1 < last_f1 + 0.01 {
            break;
        }
        last_f1 = step.f1;
        alive = inside;
        let done = step.f1 >= good;
        steps.push(step);
        if done {
            break;
        }
    }
    if steps.is_empty() {
        return Err("no pair of markers separates the target".into());
    }
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    #[test]
    fn the_hull_and_the_inside_test_agree_with_a_square() {
        let h = convex_hull(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.5, 0.5), (0.2, 0.9)]);
        assert_eq!(h.len(), 4);
        assert!(in_convex(&h, (0.5, 0.5)) && in_convex(&h, (1.0, 0.5)) && !in_convex(&h, (1.1, 0.5)));
    }

    #[test]
    fn a_population_defined_on_four_markers_takes_two_gates_on_the_right_pairs() {
        // target = A+ B+ C- D+ ; decoys are positive for some but not all; markers E, F are noise
        let mut r = Rng::new(8);
        let mut g = move || r.next_f64() - 0.5;
        let (n, d) = (8000, 6);
        let mut x = Vec::with_capacity(n * d);
        let mut target = Vec::with_capacity(n);
        for i in 0..n {
            let kind = i % 8;
            // kind 0: target; 1-6: each differs from the target on one or two markers; 7: all negative
            let pat: [bool; 4] = match kind {
                0 => [true, true, false, true],
                1 => [true, true, true, true],
                2 => [true, false, false, true],
                3 => [false, true, false, true],
                4 => [true, true, false, false],
                5 => [true, true, true, false],
                6 => [false, false, false, true],
                _ => [false, false, false, false],
            };
            for &p in &pat {
                x.push(if p { 5.0 } else { 1.0 } + g());
            }
            x.push(3.0 + 2.0 * g());
            x.push(3.0 + 2.0 * g());
            target.push(kind == 0);
        }
        let path = gate_path(&x, n, d, &target, &[], 4, 0.02, 0.95).unwrap();
        let last = path.last().unwrap();
        assert!(last.f1 >= 0.95, "{path:?}");
        assert!(path.len() <= 3, "{} steps", path.len());
        let used: std::collections::BTreeSet<usize> = path.iter().flat_map(|s| [s.x, s.y]).collect();
        assert!([0, 1, 2, 3].iter().all(|c| used.contains(c)), "every defining marker is gated on: {used:?}");
        assert!(!used.contains(&4) && !used.contains(&5), "the noise markers are not: {used:?}");
        // F1 rises step by step
        assert!(path.windows(2).all(|w| w[1].f1 > w[0].f1));
        assert!(gate_path(&x, n, d, &vec![false; n], &[], 3, 0.02, 0.95).is_err());
    }
}
