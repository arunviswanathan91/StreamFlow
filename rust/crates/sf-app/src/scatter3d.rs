//! 3-D scatter: three channels of one population as a point cloud that can be turned and zoomed. Each channel is
//! shown on the scale a graph window would give it (logicle for fluorescence, linear for scatter and time) and then
//! normalised to its 0.5th–99.5th percentile, so the cube is filled whatever the units. Points are coloured by Z.

use crate::session::{default_scale, Session};
use sf_gating::NodeId;

/// A cloud in the unit cube centred on the origin (each coordinate in about -0.5..0.5).
#[derive(Debug, Clone, PartialEq)]
pub struct Cloud {
    pub pts: Vec<[f64; 3]>,
    /// Events of the population, and how many are drawn.
    pub total: usize,
}

/// Evenly spaced rows, at most `max` (no randomness: the same cloud every time).
fn thin(n: usize, max: usize) -> Vec<usize> {
    if n <= max { (0..n).collect() } else { (0..max).map(|k| k * n / max).collect() }
}

pub fn cloud(session: &mut Session, sample: usize, node: NodeId, chans: [&str; 3], max: usize) -> Result<Cloud, String> {
    let mut cols = Vec::with_capacity(3);
    for c in chans {
        let range = session.sample(sample).channel_index(c).and_then(|i| session.sample(sample).ranges.get(i).copied()).unwrap_or(262_144.0);
        let tf = default_scale(c, range).build()?;
        let v: Vec<f64> = session.population_values(sample, node, c)?.into_iter().map(|x| tf.forward(x)).collect();
        cols.push(v);
    }
    let total = cols[0].len();
    if total == 0 {
        return Err("the population has no events".into());
    }
    let rows = thin(total, max);
    let mut norm = Vec::with_capacity(3);
    for v in &cols {
        let finite: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
        if finite.is_empty() {
            return Err("a channel has no finite value".into());
        }
        let (lo, hi) = (sf_core::stats::percentile(&finite, 0.5), sf_core::stats::percentile(&finite, 99.5));
        norm.push((lo, if hi > lo { hi - lo } else { 1.0 }));
    }
    let pts = rows
        .into_iter()
        .filter_map(|r| {
            let p = [0, 1, 2].map(|j| ((cols[j][r] - norm[j].0) / norm[j].1).clamp(-0.05, 1.05) - 0.5);
            p.iter().all(|x| x.is_finite()).then_some(p)
        })
        .collect();
    Ok(Cloud { pts, total })
}

/// Turn a point by `yaw` (about the vertical axis) then `pitch` (about the horizontal one), both in radians, and
/// project it orthographically: (screen x, screen y up, depth towards the viewer).
pub fn project(p: [f64; 3], yaw: f64, pitch: f64) -> (f64, f64, f64) {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    // in the rotation's frame: x = X channel (across), y = Z channel (depth), z = Y channel (up), so yaw turns the
    // cube about the vertical Y axis and pitch tips it towards the viewer
    let (x, y, z) = (p[0], p[2], p[1]);
    let x1 = cy * x + sy * y;
    let y1 = -sy * x + cy * y;
    let z1 = z;
    let y2 = cp * y1 - sp * z1;
    let z2 = sp * y1 + cp * z1;
    (x1, z2, y2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_projection_is_a_rotation_lengths_are_kept_and_the_front_view_shows_x_and_y() {
        for &(yaw, pitch) in &[(0.0, 0.0), (0.7, 0.3), (2.0, -1.1)] {
            for p in [[0.3, -0.2, 0.1], [0.5, 0.5, 0.5], [-0.4, 0.0, 0.25]] {
                let (a, b, c) = project(p, yaw, pitch);
                let (l0, l1) = (p.iter().map(|v| v * v).sum::<f64>(), a * a + b * b + c * c);
                assert!((l0 - l1).abs() < 1e-12, "a rotation keeps lengths");
            }
        }
        // unturned: X across, Y (the second channel) up, Z (the third) is depth
        let (sx, sy, depth) = project([0.3, 0.2, 0.1], 0.0, 0.0);
        assert!((sx - 0.3).abs() < 1e-12 && (sy - 0.2).abs() < 1e-12 && (depth - 0.1).abs() < 1e-12, "{sx} {sy} {depth}");
    }

    #[test]
    fn thinning_is_even_and_bounded() {
        assert_eq!(thin(10, 20), (0..10).collect::<Vec<_>>());
        let t = thin(1000, 100);
        assert_eq!(t.len(), 100);
        assert_eq!((t[0], t[99]), (0, 990));
    }
}
