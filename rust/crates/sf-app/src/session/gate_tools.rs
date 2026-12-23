//! FlowJo gate tools beyond the drawn shapes (FlowJo parity, master list §3): curly quads, merged and automatic
//! quadrants, percentile and tethered (anchored) range gates, gates on histogram peaks, and synchronising
//! same-named gates within one sample ("clone gates"). Each change is ONE undo step and all-or-none.

use super::Session;
use sf_core::scale::ScaleSpec;
use sf_gating::{Gate, GateKind, NodeId, NodeKind, Quad};

/// What a curly quad was made with: the curliness used and whether it was fitted from the data.
#[derive(Debug, Clone, PartialEq)]
pub struct CurlyMade {
    pub nodes: Vec<NodeId>,
    pub kx: f64,
    pub ky: f64,
    /// `Some(slices used for x, for y)` when the curliness was fitted; `None` when it was given.
    pub fitted: Option<(usize, usize)>,
}

/// The four quadrant names of a channel pair (the same as the straight quadrant's).
fn quad_names(x: &str, y: &str) -> [(Quad, String); 4] {
    [(Quad::Q1, format!("{x}+ {y}+")), (Quad::Q2, format!("{x}- {y}+")), (Quad::Q3, format!("{x}- {y}-")), (Quad::Q4, format!("{x}+ {y}-"))]
}

impl Session {
    /// Add `gates` under `parent` as one undo step: refused (nothing changed) when a name is taken or a gate is bad.
    pub fn add_gate_set(&mut self, sample: usize, parent: NodeId, gates: Vec<(String, Gate)>) -> Result<Vec<NodeId>, String> {
        self.as_one_step(|s| s.add_gate_set_step(sample, parent, gates))
    }

    fn add_gate_set_step(&mut self, sample: usize, parent: NodeId, gates: Vec<(String, Gate)>) -> Result<Vec<NodeId>, String> {
        if sample >= self.states.len() || !self.states[sample].tree.is_alive(parent) {
            return Err("that population no longer exists".into());
        }
        let t = &self.states[sample].tree;
        let taken: Vec<String> = t.children(parent).map_err(|e| e.to_string())?.iter().filter_map(|&c| t.name(c).ok().map(str::to_string)).collect();
        if let Some((n, _)) = gates.iter().find(|(n, _)| taken.contains(n)) {
            return Err(format!("'{n}' already exists at this level"));
        }
        let have = &self.samples[sample].channels;
        for (_, g) in &gates {
            if let Some(c) = std::iter::once(&g.x_chan).chain(g.y_chan.iter()).find(|c| !have.contains(c)) {
                return Err(format!("this sample has no channel '{c}'"));
            }
        }
        self.snapshot(sample);
        let mut ids = Vec::new();
        for (name, g) in gates {
            match self.states[sample].tree.add_gate(parent, &name, g) {
                Ok(n) => ids.push(n),
                Err(e) => {
                    self.undo(sample);
                    self.states[sample].redo.clear();
                    return Err(e.to_string());
                }
            }
        }
        self.touch(sample);
        self.apply_new_gates(sample, &ids);
        Ok(ids)
    }

    /// Four curly-quad populations under `parent`, centred at `(cx, cy)` in the axes' display space. The curliness of
    /// the upper and right arms is fitted from the parent's events when not given (`sf_gating::curly`).
    #[allow(clippy::too_many_arguments)]
    pub fn add_curly_quads(&mut self, sample: usize, parent: NodeId, xa: (&str, &ScaleSpec), ya: (&str, &ScaleSpec), cx: f64, cy: f64, kx: Option<f64>, ky: Option<f64>) -> Result<CurlyMade, String> {
        let (tx, ty) = (xa.1.build()?, ya.1.build()?);
        let (rcx, rcy) = (tx.inverse(cx), ty.inverse(cy));
        let (kx, ky, fitted) = match (kx, ky) {
            (Some(a), Some(b)) => (a, b, None),
            (a, b) => {
                let xv = self.population_values(sample, parent, xa.0)?;
                let yv = self.population_values(sample, parent, ya.0)?;
                let f = sf_gating::curly::fit_curliness(&xv, &yv, rcx, rcy);
                (a.unwrap_or(f.kx), b.unwrap_or(f.ky), Some((f.slices_x, f.slices_y)))
            }
        };
        let (x, y) = (self.gate_word(xa.0), self.gate_word(ya.0));
        let gates = quad_names(&x, &y)
            .into_iter()
            .map(|(q, name)| Gate::curly_quad(xa.0, ya.0, q, cx, cy, kx, ky, xa.1.clone(), ya.1.clone()).map(|g| (name, g)).map_err(|e| e.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let nodes = self.add_gate_set(sample, parent, gates)?;
        Ok(CurlyMade { nodes, kx, ky, fitted })
    }

    /// The populations made together with `node` by one curly quad (itself included).
    pub fn curly_set(&self, sample: usize, node: NodeId) -> Vec<NodeId> {
        let t = &self.states[sample].tree;
        let Some(g) = self.gate_of(sample, node).filter(|g| matches!(g.kind, GateKind::CurlyQuad(_))) else { return vec![] };
        let Some(parent) = t.parent(node).ok().flatten() else { return vec![] };
        t.children(parent)
            .map(|c| c.to_vec())
            .unwrap_or_default()
            .into_iter()
            .filter(|&k| matches!(t.kind(k), Ok(NodeKind::Gate(h)) if matches!(h.kind, GateKind::CurlyQuad(_)) && h.x_chan == g.x_chan && h.y_chan == g.y_chan && h.x_scale == g.x_scale && h.y_scale == g.y_scale && h.xs == g.xs && h.ys == g.ys))
            .collect()
    }

    /// Move / re-bend a curly quad: its four populations change together (one undo step). `None` keeps a value.
    pub fn edit_curly_quads(&mut self, sample: usize, node: NodeId, cx: Option<f64>, cy: Option<f64>, kx: Option<f64>, ky: Option<f64>) -> Result<usize, String> {
        self.as_one_step(|s| s.edit_curly_quads_step(sample, node, cx, cy, kx, ky))
    }

    fn edit_curly_quads_step(&mut self, sample: usize, node: NodeId, cx: Option<f64>, cy: Option<f64>, kx: Option<f64>, ky: Option<f64>) -> Result<usize, String> {
        let set = self.curly_set(sample, node);
        if set.is_empty() {
            return Err("That population is not part of a curly quad".into());
        }
        if [cx, cy, kx, ky].iter().flatten().any(|v| !v.is_finite()) || kx.map_or(false, |k| k < 0.0) || ky.map_or(false, |k| k < 0.0) {
            return Err("the centre must be finite numbers and the curliness 0 or more".into());
        }
        self.snapshot(sample);
        for &k in &set {
            let Some(mut g) = self.gate_of(sample, k) else { continue };
            g.xs = vec![cx.unwrap_or(g.xs[0]), kx.unwrap_or(g.xs[1])];
            g.ys = vec![cy.unwrap_or(g.ys[0]), ky.unwrap_or(g.ys[1])];
            if let Err(e) = self.states[sample].tree.set_gate(k, g) {
                self.undo(sample);
                self.states[sample].redo.clear();
                return Err(e.to_string());
            }
        }
        self.touch(sample);
        // a synced group follows, as it does for a moved quadrant
        for &k in &set {
            self.propagate_if_synced(sample, k);
        }
        Ok(set.len())
    }

    /// A percentile range gate on `chan` (FlowJo's "by percentile" bounds), from the parent's own events.
    pub fn add_percentile_gate(&mut self, sample: usize, parent: NodeId, chan: &str, scale: &ScaleSpec, lo: f64, hi: f64, name: &str) -> Result<NodeId, String> {
        let v = self.population_values(sample, parent, chan)?;
        let g = Gate::percentile(chan, lo, hi, scale.clone(), &v).map_err(|e| e.to_string())?;
        Ok(self.add_gate_set(sample, parent, vec![(name.to_string(), g)])?[0])
    }

    /// A tethered (anchored) range gate: from `factor` x the parent's `pct`-th percentile upwards.
    #[allow(clippy::too_many_arguments)]
    pub fn add_tethered_gate(&mut self, sample: usize, parent: NodeId, chan: &str, scale: &ScaleSpec, pct: f64, factor: f64, name: &str) -> Result<NodeId, String> {
        let v = self.population_values(sample, parent, chan)?;
        let g = Gate::tethered(chan, pct, factor, scale.clone(), &v).map_err(|e| e.to_string())?;
        Ok(self.add_gate_set(sample, parent, vec![(name.to_string(), g)])?[0])
    }

    /// One range gate per histogram peak of `chan` in the parent ("Create gates on peaks"), split at the valleys,
    /// named "<marker> peak 1", "peak 2", ... left to right. Returns the populations and the peak positions (data).
    pub fn add_peak_gates(&mut self, sample: usize, parent: NodeId, chan: &str, scale: &ScaleSpec, max_peaks: usize) -> Result<(Vec<NodeId>, Vec<f64>), String> {
        let t = scale.build()?;
        let shown: Vec<f64> = self.population_values(sample, parent, chan)?.into_iter().map(|v| t.forward(v)).collect();
        let pg = sf_core::peakgates::gates_on_peaks(&shown, max_peaks, sf_core::peakgates::MIN_SHARE)?;
        let word = self.gate_word(chan);
        let gates = (0..pg.peaks.len())
            .map(|i| Gate::interval(chan, pg.edges[i], pg.edges[i + 1]).map(|g| (format!("{word} peak {}", i + 1), g.with_scales(scale.clone(), ScaleSpec::Identity))).map_err(|e| e.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let nodes = self.add_gate_set(sample, parent, gates)?;
        Ok((nodes, pg.peaks.iter().map(|&p| t.inverse(p)).collect()))
    }

    /// The split of a bisector half (a one-channel interval with one open edge): `(channel, scale, split)` in
    /// display space.
    fn bisector_split(&self, sample: usize, node: NodeId) -> Option<(String, ScaleSpec, f64)> {
        let g = self.gate_of(sample, node)?;
        if !matches!(g.kind, GateKind::Interval) || g.y_chan.is_some() || g.xs.len() != 2 {
            return None;
        }
        let (a, b) = (g.xs[0].min(g.xs[1]), g.xs[0].max(g.xs[1]));
        let split = match (a <= -1e250, b >= 1e250) {
            (true, false) => b,
            (false, true) => a,
            _ => return None,
        };
        Some((g.x_chan, g.x_scale, split))
    }

    /// FlowJo's "merged quad": a quadrant (or curly quad) from a pair of bisectors on two channels under the same
    /// parent, crossing at their splits. The bisectors stay.
    pub fn merge_bisectors(&mut self, sample: usize, a: NodeId, b: NodeId, curly: bool) -> Result<(Vec<NodeId>, Option<CurlyMade>), String> {
        let t = &self.states[sample].tree;
        let (pa, pb) = (t.parent(a).ok().flatten(), t.parent(b).ok().flatten());
        let parent = match (pa, pb) {
            (Some(p), Some(q)) if p == q => p,
            _ => return Err("the two bisectors must split the same population".into()),
        };
        let (Some((xc, xs, sx)), Some((yc, ys, sy))) = (self.bisector_split(sample, a), self.bisector_split(sample, b)) else {
            return Err("both populations must be halves of a bisector (one open edge each)".into());
        };
        if xc == yc {
            return Err(format!("both bisectors split {xc}; a quadrant needs two channels"));
        }
        if curly {
            let made = self.add_curly_quads(sample, parent, (&xc, &xs), (&yc, &ys), sx, sy, None, None)?;
            Ok((made.nodes.clone(), Some(made)))
        } else {
            Ok((self.add_quadrants(sample, parent, (&xc, &xs), (&yc, &ys), sx, sy)?, None))
        }
    }

    /// FlowJo's "auto merged quad": the valley between the two most prominent histogram peaks on each channel is
    /// the crosshair (`sf_core::peakgates`), then a quadrant or a curly quad. Returns the crosshair in data values.
    pub fn auto_quadrant(&mut self, sample: usize, parent: NodeId, xa: (&str, &ScaleSpec), ya: (&str, &ScaleSpec), curly: bool) -> Result<(Vec<NodeId>, (f64, f64), Option<CurlyMade>), String> {
        let mut split = |chan: &str, sc: &ScaleSpec| -> Result<f64, String> {
            let t = sc.build()?;
            let shown: Vec<f64> = self.population_values(sample, parent, chan)?.into_iter().map(|v| t.forward(v)).collect();
            let pg = sf_core::peakgates::gates_on_peaks(&shown, 2, sf_core::peakgates::MIN_SHARE).map_err(|e| format!("{chan}: {e}"))?;
            Ok(pg.edges[1])
        };
        let (cx, cy) = (split(xa.0, xa.1)?, split(ya.0, ya.1)?);
        let data = (xa.1.build()?.inverse(cx), ya.1.build()?.inverse(cy));
        if curly {
            let made = self.add_curly_quads(sample, parent, xa, ya, cx, cy, None, None)?;
            Ok((made.nodes.clone(), data, Some(made)))
        } else {
            Ok((self.add_quadrants(sample, parent, xa, ya, cx, cy)?, data, None))
        }
    }

    /// FlowJo's "clone gates": give every other gate of this sample with the same name, type, channels and scales
    /// (the same gate placed under other parents, e.g. CD69+ under CD4+ and under CD8+) this gate's geometry. One
    /// undo step; returns the populations changed.
    pub fn sync_same_named(&mut self, sample: usize, node: NodeId) -> Result<Vec<NodeId>, String> {
        let g = self.gate_of(sample, node).ok_or("only a gate can be cloned")?;
        if matches!(g.kind, GateKind::Indexed(_)) {
            return Err("an event set has no geometry to clone".into());
        }
        let t = &self.states[sample].tree;
        let name = t.name(node).map_err(|e| e.to_string())?.to_string();
        let targets: Vec<NodeId> = t
            .self_and_descendants(sf_gating::GateTree::ROOT)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|&k| k != node && t.name(k).ok() == Some(name.as_str()))
            .filter(|&k| {
                // a percentile / tethered gate's edges depend on its parent: its rule is what is cloned
                let same = |h: &Gate| if g.is_dynamic() { h.kind == g.kind } else { h.kind == g.kind && h.xs == g.xs && h.ys == g.ys && h.angle == g.angle };
                matches!(t.kind(k), Ok(NodeKind::Gate(h)) if std::mem::discriminant(&h.kind) == std::mem::discriminant(&g.kind) && h.x_chan == g.x_chan && h.y_chan == g.y_chan && h.x_scale == g.x_scale && h.y_scale == g.y_scale && !same(h))
            })
            .collect();
        if targets.is_empty() {
            return Ok(vec![]);
        }
        self.snapshot(sample);
        for &k in &targets {
            let mut h = g.clone();
            if let Ok(NodeKind::Gate(old)) = self.states[sample].tree.kind(k) {
                h.invert = old.invert;
            }
            if let Err(e) = self.states[sample].tree.set_gate(k, h) {
                self.undo(sample);
                self.states[sample].redo.clear();
                return Err(e.to_string());
            }
        }
        self.touch(sample);
        Ok(targets)
    }
}

#[cfg(test)]
mod tests {
    use crate::sample::LoadedSample;
    use crate::session::Session;
    use sf_core::scale::ScaleSpec;
    use sf_gating::{GateKind, GateTree};

    /// Two well separated populations on each of two channels (a 2x2 grid of clusters, 2,000 events each).
    fn grid() -> Session {
        let mut rng = sf_core::rng::Rng::new(4);
        let mut n = move || {
            let (u, v) = (rng.next_f64().max(1e-300), rng.next_f64());
            (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
        };
        let mut ev = Vec::new();
        for (mx, my) in [(100.0, 100.0), (10_000.0, 100.0), (100.0, 10_000.0), (10_000.0, 10_000.0)] {
            for _ in 0..2000 {
                ev.push((mx + mx * 0.1 * n()) as f32);
                ev.push((my + my * 0.1 * n()) as f32);
            }
        }
        let mut s = Session::new();
        s.add_sample(LoadedSample::synthetic("g.fcs", &["FITC-A", "PE-A"], vec![262_144.0; 2], ev));
        s
    }

    fn lg() -> ScaleSpec {
        ScaleSpec::Logicle { t: 262_144.0, w: 0.5, m: 4.5, a: 0.0 }
    }

    #[test]
    fn auto_quadrant_finds_the_valleys_and_each_quadrant_holds_one_cluster() {
        let mut s = grid();
        let (ids, (cx, cy), curly) = s.auto_quadrant(0, GateTree::ROOT, ("FITC-A", &lg()), ("PE-A", &lg()), false).unwrap();
        assert!(curly.is_none());
        assert_eq!(ids.len(), 4);
        // the crosshair lies between 100 and 10,000 on both channels
        assert!(cx > 200.0 && cx < 7000.0 && cy > 200.0 && cy < 7000.0, "({cx}, {cy})");
        for &k in &ids {
            assert_eq!(s.count(0, k), 2000, "{}", s.tree(0).name(k).unwrap());
        }
        // one undo step takes all four back
        s.undo(0);
        assert!(s.tree(0).children(GateTree::ROOT).unwrap().is_empty());
    }

    #[test]
    fn merged_quad_from_two_bisectors_and_a_fitted_curly_quad() {
        let mut s = grid();
        let t = lg().build().unwrap();
        let bx = s.add_bisector(0, GateTree::ROOT, "FITC-A", &lg(), t.forward(1000.0)).unwrap();
        let by = s.add_bisector(0, GateTree::ROOT, "PE-A", &lg(), t.forward(1000.0)).unwrap();
        let (ids, curly) = s.merge_bisectors(0, bx[1], by[0], true).unwrap();
        let made = curly.unwrap();
        assert!(made.fitted.is_some() && made.kx >= 0.0 && made.ky >= 0.0, "{made:?}");
        assert_eq!(ids.len(), 4);
        assert!(matches!(s.gate_of(0, ids[0]).unwrap().kind, GateKind::CurlyQuad(_)));
        let total: usize = ids.iter().map(|&k| s.count(0, k)).sum();
        assert_eq!(total, 8000, "the four sectors hold every event once");
        // a straight merge refuses a second set of the same names
        assert!(s.merge_bisectors(0, bx[0], by[1], false).unwrap_err().contains("already exists"));
        assert!(s.merge_bisectors(0, bx[0], bx[1], false).is_err(), "two halves of one channel");
        // moving the centre moves all four, one undo step
        let before = s.count(0, ids[0]);
        assert_eq!(s.edit_curly_quads(0, ids[2], Some(t.forward(50_000.0)), None, Some(0.0), Some(0.0)).unwrap(), 4);
        assert!(s.count(0, ids[0]) < before);
        s.undo(0);
        assert_eq!(s.count(0, ids[0]), before);
    }

    /// A curly quad goes to a group as all four parts (as straight quadrants do, ALTRA-21), and editing it on one
    /// sample of a synced group moves it on the others.
    #[test]
    fn a_curly_quad_goes_to_a_group_whole_and_a_synced_group_follows_its_edits() {
        let mut s = grid();
        let copy = s.sample(0).clone();
        let mut second = copy.clone();
        second.name = "h.fcs".into();
        s.add_sample(second);
        let t = lg().build().unwrap();
        let made = s.add_curly_quads(0, GateTree::ROOT, ("FITC-A", &lg()), ("PE-A", &lg()), t.forward(1000.0), t.forward(1000.0), Some(2.0), Some(3.0)).unwrap();
        assert_eq!(made.nodes.len(), 4);
        // giving ONE part to the group gives all four
        s.apply_to_group(0, made.nodes[1], crate::session::ALL_SAMPLES).unwrap();
        let on_h: Vec<_> = s.tree(1).children(GateTree::ROOT).unwrap().to_vec();
        assert_eq!(on_h.len(), 4, "every part of the curly quad arrives");
        let total: usize = on_h.iter().map(|&k| s.count(1, k)).sum();
        assert_eq!(total, 8000, "the four parts add up to the parent");
        // synced: moving and re-bending on sample 0 moves sample 1 too
        s.all_synced = true;
        s.edit_curly_quads(0, made.nodes[0], Some(t.forward(50_000.0)), None, Some(0.0), None).unwrap();
        for &k in &on_h {
            let g = s.gate_of(1, k).unwrap();
            assert_eq!((g.xs[0], g.xs[1], g.ys[1]), (t.forward(50_000.0), 0.0, 3.0), "{}", s.tree(1).name(k).unwrap());
        }
    }

    #[test]
    fn peaks_percentile_and_tethered_gates_and_same_named_clones() {
        let mut s = grid();
        let (ids, peaks) = s.add_peak_gates(0, GateTree::ROOT, "FITC-A", &lg(), 8).unwrap();
        assert_eq!(ids.len(), 2);
        assert!((peaks[0] / 100.0 - 1.0).abs() < 0.15 && (peaks[1] / 10_000.0 - 1.0).abs() < 0.15, "{peaks:?}");
        assert_eq!(s.count(0, ids[0]) + s.count(0, ids[1]), 8000);
        assert_eq!(s.count(0, ids[0]), 4000);
        // the brightest 10 % of each peak population (FITC), recomputed in each parent
        let lo = s.add_percentile_gate(0, ids[0], "PE-A", &lg(), 90.0, 100.0, "Top").unwrap();
        let hi = s.add_percentile_gate(0, ids[1], "PE-A", &lg(), 90.0, 100.0, "Top").unwrap();
        assert_eq!((s.count(0, lo), s.count(0, hi)), (400, 400));
        let teth = s.add_tethered_gate(0, GateTree::ROOT, "PE-A", &lg(), 50.0, 2.0, "Above 2x median").unwrap();
        let med = sf_core::stats::percentile(&s.population_values(0, GateTree::ROOT, "PE-A").unwrap(), 50.0);
        let want = s.population_values(0, GateTree::ROOT, "PE-A").unwrap().iter().filter(|&&v| v >= 2.0 * med).count();
        assert_eq!(s.count(0, teth), want);
        // clones: change "Top" under peak 1 to 50-100 and copy it to the other "Top"
        let mut g = s.gate_of(0, lo).unwrap();
        g.kind = GateKind::Percentile { lo: 50.0, hi: 100.0 };
        s.edit_gate(0, lo, g).unwrap();
        assert_eq!(s.count(0, lo), 2000);
        assert_eq!(s.sync_same_named(0, lo).unwrap(), vec![hi]);
        assert_eq!(s.count(0, hi), 2000);
        assert!(s.sync_same_named(0, lo).unwrap().is_empty(), "already the same");
    }
}
