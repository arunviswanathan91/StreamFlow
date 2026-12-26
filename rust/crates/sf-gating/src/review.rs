//! How much a gate's count depends on exactly where its edge was drawn.
//!
//! Every event of the parent population gets a signed distance to the gate's edge, in fractions of the axis span
//! (positive inside). From those: the count if the edge moved in or out by 1, 2 or 4% of the axis, and how many
//! events sit right at the edge. A gate drawn through an empty valley barely changes; a gate cutting through a
//! dense population changes a lot, and its count is as much the drawer's choice as the data's.
//!
//! The distance is generic over every gate shape (rectangles, intervals, ellipses, polygons, quadrants, inverted
//! gates): it is found by probing 16 directions around the event, so for a margin `m` the error is under 2% of `m`.

use crate::gate::{Gate, GateKind};

/// Probe directions on the unit circle (16 for 2-D gates, 2 for 1-D).
fn directions(two_d: bool) -> Vec<(f64, f64)> {
    if !two_d {
        return vec![(1.0, 0.0), (-1.0, 0.0)];
    }
    (0..16).map(|k| (k as f64 * std::f64::consts::PI / 8.0).sin_cos()).map(|(s, c)| (c, s)).collect()
}

/// One event's distance to the edge as a fraction of the axis spans, positive inside, capped at `cap` either way.
fn signed_distance(member: &dyn Fn(f64, f64) -> bool, x: f64, y: f64, span: (f64, f64), dirs: &[(f64, f64)], cap: f64) -> f64 {
    let inside = member(x, y);
    // inside: the largest r where every probe is still in; outside: the smallest r where some probe is in
    let reached = |r: f64| -> bool {
        if inside {
            dirs.iter().any(|&(c, s)| !member(x + r * c * span.0, y + r * s * span.1))
        } else {
            dirs.iter().any(|&(c, s)| member(x + r * c * span.0, y + r * s * span.1))
        }
    };
    if !reached(cap) {
        return if inside { cap } else { -cap };
    }
    let (mut lo, mut hi) = (0.0, cap);
    for _ in 0..14 {
        let mid = 0.5 * (lo + hi);
        if reached(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let r = 0.5 * (lo + hi);
    if inside { r } else { -r }
}

/// What [`review`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct GateReview {
    /// Parent events looked at (all of them, or a seeded sample of at most `max_events`).
    pub looked_at: usize,
    pub parent_events: usize,
    /// Of `looked_at`, how many are in the gate.
    pub inside: usize,
    /// (margin, count): the count, scaled to the whole parent, with the edge moved out (+) or in (-) by `margin`
    /// of the axis span.
    pub moved: Vec<(f64, f64)>,
    /// Gated events within 1% of the axis span of the edge, and parent events just outside within 1%.
    pub edge_inside: usize,
    pub edge_outside: usize,
}

/// Review `gate` on its parent's events, given in the gate's own coordinate space (the scale it was drawn on): `xs`,
/// and `ys` for 2-D gates. `span`: the axis spans the margins are fractions of (e.g. the 0.5th-99.5th percentile
/// range of the parent on each axis, in the same space).
pub fn review(gate: &Gate, xs: &[f64], ys: Option<&[f64]>, span: (f64, f64), margins: &[f64], max_events: usize, seed: u64) -> Result<GateReview, String> {
    if matches!(gate.kind, GateKind::Indexed(_)) {
        return Err("this population is a set of events (drawn on a map or approved from clusters), not a shape: it has no edge to move".into());
    }
    let two_d = gate.y_chan.is_some();
    if two_d && ys.map(|y| y.len()) != Some(xs.len()) {
        return Err("a 2-D gate needs both axes' values for every event".into());
    }
    if !(span.0 > 0.0) || (two_d && !(span.1 > 0.0)) {
        return Err("the parent population has no spread on an axis: nothing to measure the edge against".into());
    }
    let n = xs.len();
    if n == 0 {
        return Err("the parent population has no events".into());
    }
    if margins.iter().any(|m| !m.is_finite()) {
        return Err("a margin is not a number".into());
    }
    let max_events = max_events.max(100);
    // a seeded sample keeps a review of a million-event parent quick; counts are scaled back to the whole parent
    let rows: Vec<usize> = if n > max_events {
        let mut rng = sf_core::rng::Rng::new(seed);
        let mut idx: Vec<usize> = (0..n).collect();
        for i in 0..max_events {
            let j = i + (rng.next_f64() * (n - i) as f64) as usize;
            idx.swap(i, j.min(n - 1));
        }
        idx.truncate(max_events);
        idx
    } else {
        (0..n).collect()
    };
    let member = |x: f64, y: f64| gate.contains(x, y) != gate.invert;
    let dirs = directions(two_d);
    let cap = margins.iter().fold(0.01f64, |a, m| a.max(m.abs())) * 1.05;
    let span = (span.0, if two_d { span.1 } else { 1.0 });
    let d: Vec<f64> = rows.iter().map(|&i| signed_distance(&member, xs[i], ys.map_or(0.0, |y| y[i]), span, &dirs, cap)).collect();
    let scale = n as f64 / rows.len() as f64;
    let inside = d.iter().filter(|&&v| v > 0.0).count();
    let moved = margins
        .iter()
        .map(|&m| {
            let c = d.iter().filter(|&&v| if m >= 0.0 { v > -m } else { v > -m && v > 0.0 }).count();
            (m, c as f64 * scale)
        })
        .collect();
    let edge_inside = d.iter().filter(|&&v| v > 0.0 && v <= 0.01).count();
    let edge_outside = d.iter().filter(|&&v| v <= 0.0 && v >= -0.01).count();
    Ok(GateReview { looked_at: rows.len(), parent_events: n, inside, moved, edge_inside, edge_outside })
}

/// Plain words for how much the count moves when the edge moves by 1% of the axis.
pub fn verdict(r: &GateReview) -> String {
    let at = |m: f64| r.moved.iter().find(|(x, _)| (x - m).abs() < 1e-12).map(|&(_, c)| c);
    let base = r.inside as f64 * r.parent_events as f64 / r.looked_at.max(1) as f64;
    let (Some(out1), Some(in1)) = (at(0.01), at(-0.01)) else { return String::new() };
    if base <= 0.0 {
        return "the gate holds no events".into();
    }
    let change = 100.0 * (out1 - in1) / (2.0 * base);
    let word = if change < 1.0 {
        "robust: the edge sits where there are few events"
    } else if change < 5.0 {
        "moderately sensitive: some events sit along the edge"
    } else {
        "SENSITIVE: the edge cuts through a dense region, so the count depends on exactly where the line is drawn"
    };
    format!("moving the edge by 1% of the axis changes the count by about {change:.1}% ({word})")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cloud(n: usize, cx: f64, cy: f64, sd: f64, seed: u64) -> (Vec<f64>, Vec<f64>) {
        let mut r = sf_core::rng::Rng::new(seed);
        let mut g = || (-2.0 * r.next_f64().max(1e-12).ln()).sqrt() * (2.0 * std::f64::consts::PI * r.next_f64()).cos();
        (0..n).map(|_| (cx + sd * g(), cy + sd * g())).unzip()
    }

    #[test]
    fn distances_are_exact_for_a_rectangle_and_an_interval() {
        let g = Gate::rectangle("X", "Y", 0.0, 10.0, 0.0, 10.0).unwrap();
        let member = |x: f64, y: f64| g.contains(x, y);
        let dirs = directions(true);
        // inside, 2 units from the nearest side, axis spans 100 -> 0.02
        assert!((signed_distance(&member, 2.0, 5.0, (100.0, 100.0), &dirs, 0.05) - 0.02).abs() < 0.0005);
        // outside, 3 units to the right of the right side -> -0.03
        assert!((signed_distance(&member, 13.0, 5.0, (100.0, 100.0), &dirs, 0.05) + 0.03).abs() < 0.0008);
        let i = Gate::interval("X", 0.0, 10.0).unwrap();
        let m1 = |x: f64, y: f64| i.contains(x, y);
        assert!((signed_distance(&m1, 9.0, 0.0, (50.0, 1.0), &directions(false), 0.05) - 0.02).abs() < 1e-4);
    }

    #[test]
    fn a_gate_in_a_valley_is_robust_and_one_through_a_population_is_sensitive() {
        // two clouds at x=20 and x=80 (sd 4); axis span 100
        let (mut x, mut y) = cloud(4000, 20.0, 50.0, 4.0, 1);
        let (x2, y2) = cloud(4000, 80.0, 50.0, 4.0, 2);
        x.extend(x2);
        y.extend(y2);
        let margins = [-0.04, -0.02, -0.01, 0.01, 0.02, 0.04];
        let valley = Gate::rectangle("X", "Y", 50.0, 120.0, 0.0, 100.0).unwrap();
        let r = review(&valley, &x, Some(&y), (100.0, 100.0), &margins, 100_000, 1).unwrap();
        assert!(verdict(&r).contains("robust"), "{}", verdict(&r));
        assert!(r.edge_inside + r.edge_outside < 10, "{r:?}");
        let through = Gate::rectangle("X", "Y", 80.0, 120.0, 0.0, 100.0).unwrap();
        let r = review(&through, &x, Some(&y), (100.0, 100.0), &margins, 100_000, 1).unwrap();
        assert!(verdict(&r).contains("SENSITIVE"), "{}", verdict(&r));
        // moving the edge out can only add events, in can only remove
        let c: Vec<f64> = r.moved.iter().map(|m| m.1).collect();
        assert!(c.windows(2).all(|w| w[0] <= w[1]), "{c:?}");
        // an inverted gate is reviewed as its complement
        let inv = through.clone().inverted();
        let ri = review(&inv, &x, Some(&y), (100.0, 100.0), &margins, 100_000, 1).unwrap();
        assert_eq!(ri.inside + r.inside, x.len());
    }

    #[test]
    fn sampling_keeps_the_scale_and_shapeless_gates_are_refused() {
        let (x, y) = cloud(20_000, 50.0, 50.0, 10.0, 3);
        let g = Gate::ellipse("X", "Y", 50.0, 50.0, 10.0, 10.0, 0.0).unwrap();
        let full = review(&g, &x, Some(&y), (100.0, 100.0), &[0.01], 100_000, 1).unwrap();
        let part = review(&g, &x, Some(&y), (100.0, 100.0), &[0.01], 5_000, 1).unwrap();
        assert_eq!(part.looked_at, 5_000);
        assert!((part.moved[0].1 - full.moved[0].1).abs() / full.moved[0].1 < 0.05, "{part:?} {full:?}");
        assert!(review(&Gate::indexed(vec![1, 2]), &x, Some(&y), (1.0, 1.0), &[0.01], 10, 1).is_err());
    }
}
