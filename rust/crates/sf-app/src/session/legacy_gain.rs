//! Workspaces and templates saved before the amplifier gain was divided out.
//!
//! The FCS reader now divides a linear channel by its gain (`$PnG`), as the FCS standard defines the scale value, so an
//! event that used to read 640 at gain 5 reads 128. What an earlier version saved for such a channel is on the undivided
//! values; it is converted when the file is opened, and every gate then holds the events it held before:
//!
//! * a gate's axis gets the scale that reads a divided value as the old one read the undivided value, which exists for
//!   every scale ([`ScaleSpec::for_divided`]): the coordinates stay as they are;
//! * a spillover matrix found on undivided values, S(i, j), becomes S(i, j) × gain(i) / gain(j), and the compensated
//!   values it gives are the old ones divided by the detector's gain, so `Comp-` gates convert like the others.

use super::Session;
use crate::sample::{CompInfo, LoadedSample, COMP_PREFIX};
use sf_gating::{Gate, GateKind, GateTree, NodeKind};

/// The gain divided out of `channel` (or out of the detector it is the compensated values of).
fn gain_of(s: &LoadedSample, channel: &str) -> f64 {
    let c = channel.strip_prefix(COMP_PREFIX).unwrap_or(channel);
    s.base_channels().iter().position(|x| x == c).map_or(1.0, |i| s.gain(i))
}

pub fn has_gain(s: &LoadedSample) -> bool {
    (0..s.n_base).any(|c| s.gain(c) != 1.0)
}

/// `g`, saved on undivided values, for the divided ones; `None` when no channel of it has a gain.
pub fn convert_gate(s: &LoadedSample, g: &Gate) -> Option<Gate> {
    if matches!(g.kind, GateKind::Indexed(_)) {
        return None;
    }
    let (gx, gy) = (gain_of(s, &g.x_chan), g.y_chan.as_deref().map_or(1.0, |y| gain_of(s, y)));
    if gx == 1.0 && gy == 1.0 {
        return None;
    }
    let mut out = g.clone();
    // whole channel numbers divided and rounded to f32 no longer lie exactly on an edge typed as a whole number: such
    // an edge goes half a channel down, between the same channels it separated
    let whole = s.keywords.get("$DATATYPE").is_some_and(|t| t.trim().eq_ignore_ascii_case("I"));
    for (gain, chan, scale, new, coords) in [(gx, Some(&g.x_chan), &g.x_scale, &mut out.x_scale, &mut out.xs), (gy, g.y_chan.as_ref(), &g.y_scale, &mut out.y_scale, &mut out.ys)] {
        if gain == 1.0 {
            continue;
        }
        *new = scale.for_divided(gain);
        let one_axis = matches!(g.kind, GateKind::Rectangle | GateKind::Interval | GateKind::Quadrant(_));
        if !whole || !one_axis || chan.is_some_and(|c| c.starts_with(COMP_PREFIX)) {
            continue;
        }
        let Ok(t) = scale.build() else { continue };
        let lo = coords.iter().copied().fold(f64::INFINITY, f64::min);
        for v in coords.iter_mut() {
            let ch = t.inverse(*v);
            // only an edge that is on a channel; the upper edge of a closed gate takes its channel in
            if ch.is_finite() && ch.abs() < 1e12 && (ch - ch.round()).abs() < 1e-6 {
                let up = *v != lo && g.edges != sf_gating::EdgeRule::HalfOpen;
                *v = t.forward(ch.round() + if up { 0.5 } else { -0.5 });
            }
        }
    }
    if matches!(g.kind, GateKind::CurlyQuad(_)) && g.xs.len() > 1 && g.ys.len() > 1 {
        // the arms bend by k × sqrt(the other axis), in data units
        out.xs[1] = g.xs[1] * gy.sqrt() / gx;
        out.ys[1] = g.ys[1] * gx.sqrt() / gy;
    }
    Some(out)
}

/// The matrix `c`, found on undivided values, for the divided ones; `None` when no detector has a gain.
pub fn convert_comp(s: &LoadedSample, c: &CompInfo) -> Option<CompInfo> {
    let g: Vec<f64> = c.detectors.iter().map(|d| gain_of(s, d)).collect();
    if g.iter().all(|g| *g == 1.0) {
        return None;
    }
    let n = g.len();
    Some(CompInfo { spill: c.spill.iter().enumerate().map(|(k, v)| v * g[k / n] / g[k % n]).collect(), ..c.clone() })
}

/// Every gate of `tree` converted for `s`; how many were.
pub fn convert_tree(s: &LoadedSample, tree: &mut GateTree) -> usize {
    let mut changes = Vec::new();
    for n in tree.self_and_descendants(GateTree::ROOT).unwrap_or_default() {
        if let Ok(NodeKind::Gate(g)) = tree.kind(n) {
            changes.extend(convert_gate(s, g).map(|g| (n, g)));
        }
    }
    let k = changes.len();
    for (n, g) in changes {
        let _ = tree.reset_gate(n, g);
    }
    k
}

impl Session {
    /// Sample `si`, whose gates and compensation were saved on undivided values. Returns what to say about it.
    pub(super) fn convert_legacy_gain(&mut self, si: usize) -> Vec<String> {
        if !has_gain(&self.samples[si]) {
            return Vec::new();
        }
        let mut notes = Vec::new();
        let name = self.samples[si].name.clone();
        if let Some(c) = self.samples[si].comp.clone().and_then(|c| convert_comp(&self.samples[si], &c)) {
            let mode = self.samples[si].comp_mode;
            if let Err(e) = self.set_compensation(si, &c, mode) {
                notes.push(format!("{name}: the saved compensation could not be converted for the gain: {e}"));
            }
        }
        let k = convert_tree(&self.samples[si], &mut self.states[si].tree);
        if k > 0 {
            notes.push(format!("{name}: its channels are now divided by the amplifier gain stored in the file ($PnG); {k} gate(s) saved by an earlier version were converted and hold the same events as before"));
        }
        if self.samples[si].unmixed || self.norm.is_some() || !self.formulas.is_empty() {
            notes.push(format!("{name}: unmixed, batch-normalised or formula channels are now worked out from values divided by the gain ($PnG); check the gates on them"));
        }
        self.touch(si);
        notes
    }

    /// The gates owned by groups, the default scales and the FMO levels, converted with the first loaded sample that has
    /// a gain on their channel.
    pub(super) fn convert_legacy_gain_shared(&mut self) -> Vec<String> {
        let mut notes = Vec::new();
        for a in &mut self.applied {
            if let Some(g) = self.samples.iter().find_map(|s| convert_gate(s, &a.gate)) {
                a.gate = g;
            }
        }
        let gain = |samples: &[LoadedSample], ch: &str| samples.iter().map(|s| gain_of(s, ch)).find(|g| *g != 1.0);
        for (ch, spec) in &mut self.scale_defaults {
            if let Some(g) = gain(&self.samples, ch) {
                *spec = spec.for_divided(g);
            }
        }
        for (ch, f) in &mut self.fmo {
            if let Some(g) = gain(&self.samples, ch) {
                notes.push(format!("the FMO level of {ch} was saved as {:.1}; divided by the channel's gain it is {:.1}", f.level, f.level / g));
                f.level /= g;
            }
        }
        notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sf_core::json::Json;
    use sf_core::scale::ScaleSpec;

    /// FSC-H at gain 5, FL1-H at 2, FL2-H at 0.5, SSC-H without one: whole channel numbers, read undivided (as an
    /// earlier version did) or divided.
    fn sample(divided: bool) -> LoadedSample {
        let gains = [5.0, 2.0, 0.5, 1.0];
        let mut ev = Vec::new();
        for i in 0..4000u32 {
            for (c, g) in gains.iter().enumerate() {
                let v = (i * [7, 13, 29, 31][c] + 11) % 1024;
                ev.push(if divided { (v as f64 / g) as f32 } else { v as f32 });
            }
        }
        let mut s = LoadedSample::synthetic("g.fcs", &["FSC-H", "FL1-H", "FL2-H", "SSC-H"], gains.iter().map(|g| if divided { 1024.0 / g } else { 1024.0 }).collect(), ev);
        s.keywords.insert("$DATATYPE".into(), "I".into());
        for (i, g) in gains.iter().enumerate() {
            for (k, v) in [("N", s.channels[i].clone()), ("R", "1024".into()), ("E", "0,0".into())] {
                s.keywords.insert(format!("$P{}{k}", i + 1), v);
            }
            if divided {
                s.keywords.insert(format!("$P{}G", i + 1), g.to_string());
            }
        }
        s
    }

    #[test]
    fn an_older_workspace_on_undivided_values_keeps_every_count() {
        let logicle = ScaleSpec::Logicle { t: 1024.0, w: 0.5, m: 4.5, a: 0.0 };
        let on = |g: Gate, x: ScaleSpec, y: ScaleSpec| g.with_scales(x, y);
        let id = ScaleSpec::Identity;
        let ell = Gate::ellipse("FSC-H", "SSC-H", 400.3, 500.2, 250.0, 180.0, 0.4).unwrap();
        let gates = vec![
            ("Edge on channels", Gate::rectangle("FSC-H", "SSC-H", 100.0, 700.0, 50.0, 800.0).unwrap()),
            ("Linear", on(Gate::rectangle("FSC-H", "FL1-H", 0.25, 0.75, 0.1, 0.5).unwrap(), ScaleSpec::Linear { min: 0.0, max: 1024.0 }, ScaleSpec::Linear { min: 0.0, max: 1024.0 })),
            ("Logicle", on(Gate::interval("FL1-H", 0.6, 0.9).unwrap(), logicle.clone(), id.clone())),
            ("Polygon", Gate::polygon("FL1-H", "FL2-H", &[(100.5, 100.5), (900.3, 200.1), (500.7, 900.9)]).unwrap()),
            ("Ellipse", ell),
            ("Comp", Gate::rectangle("Comp-FL1-H", "Comp-FL2-H", 100.3, 700.7, -50.2, 500.9).unwrap()),
        ];
        let mut old = Session::new();
        old.add_sample(sample(false));
        old.set_compensation(0, &CompInfo { detectors: vec!["FL1-H".into(), "FL2-H".into()], spill: vec![1.0, 0.2, 0.05, 1.0], source: "t".into() }, sf_core::compensation::Mode::Standard).unwrap();
        for (n, g) in &gates {
            old.states[0].tree.add_gate(GateTree::ROOT, n, g.clone()).unwrap();
        }
        let ids: Vec<_> = gates.iter().map(|(n, _)| old.tree(0).find(&[n]).unwrap()).collect();
        let want: Vec<usize> = ids.iter().map(|&n| old.count(0, n)).collect();
        assert!(want.iter().all(|&n| n > 50 && n < 3950), "{want:?}");
        let doc = old.to_workspace_json().with("format", Json::Str("streamflow-rust-2".into()));

        let mut now = Session::new();
        now.add_sample(sample(true));
        let notes = now.apply_workspace_json(&doc).unwrap();
        assert!(notes.iter().any(|n| n.contains("6 gate(s)")), "{notes:?}");
        let got: Vec<usize> = gates.iter().map(|(n, _)| now.count(0, now.tree(0).find(&[n]).unwrap())).collect();
        assert_eq!(got, want);
        // saved again and opened: nothing is converted twice
        let doc = now.to_workspace_json();
        let notes = now.apply_workspace_json(&doc).unwrap();
        assert!(!notes.iter().any(|n| n.contains("gain")), "{notes:?}");
        let got: Vec<usize> = gates.iter().map(|(n, _)| now.count(0, now.tree(0).find(&[n]).unwrap())).collect();
        assert_eq!(got, want);
        // the file opened after the workspace gets the same conversion
        let mut late = Session::new();
        late.apply_workspace_json(&old.to_workspace_json().with("format", Json::Str("streamflow-rust-2".into()))).unwrap();
        late.add_sample(sample(true));
        late.give_waiting(0);
        let got: Vec<usize> = gates.iter().map(|(n, _)| late.count(0, late.tree(0).find(&[n]).unwrap())).collect();
        assert_eq!(got, want);
    }
}
