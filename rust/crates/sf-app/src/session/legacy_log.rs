//! Workspaces saved before log-amplified integer channels were decoded.
//!
//! Since the FCS reader decodes a log-amplified integer channel (`$PnE` = "decades,log0", e.g. a FACSCalibur's 4-decade
//! 0..1023 FL channels) to linear values 10^(decades × x / `$PnR`) × log0, the same event that used to read 512 reads
//! 100. A gate saved by an earlier version (workspace format `streamflow-rust-1`) on such a channel holds channel
//! numbers, and tested against the decoded values it would select other events. It is converted when the workspace is
//! opened, exactly, by giving its axis the scale that turns a decoded value back into what the old axis showed:
//!
//! * a raw (identity) axis: channel x = `$PnR` × log10(v / log0) / decades, which is the FlowJo log scale with
//!   offset log0 and decades / `$PnR` — the gate's coordinates stay as they are;
//! * a linear axis (min, max): the same log scale with offset log0 × 10^(min × decades / `$PnR`) and decades ×
//!   (max − min) / `$PnR`, exact while min ≤ 0 (no event is then below the offset).
//!
//! Any other axis (logicle, arcsinh, ... on channel numbers), and gates on the `Comp-` channels of such a detector
//! (compensation now mixes decoded values), have no exact conversion: they are left as they are and named, so the
//! user checks them. FMO levels saved in channel numbers are decoded like the events.
//!
//! Workspaces of the earlier (Java / R / Python) app are not touched: those engines already read these channels
//! linearised (flowCore's `read.FCS` and FlowIO decode `$PnE`).

use super::Session;
use crate::sample::{LoadedSample, COMP_PREFIX};
use sf_core::scale::ScaleSpec;
use sf_gating::{Gate, GateKind, GateTree, NodeKind};

/// The workspace format written now; `streamflow-rust-1` files hold channel numbers on log-amplified channels.
pub const WORKSPACE_FORMAT: &str = "streamflow-rust-3";
/// These, and the ones before, hold values not divided by the gain ([`super::legacy_gain`]).
pub const UNDIVIDED_FORMAT: &str = "streamflow-rust-2";
pub const LEGACY_FORMAT: &str = "streamflow-rust-1";

/// (decades, log0, `$PnR`) of `channel` when `s` decodes it from a log-amplified integer channel.
pub fn decoded_log(s: &LoadedSample, channel: &str) -> Option<(f64, f64, f64)> {
    let c = s.base_channels().iter().position(|x| x == channel)?;
    s.log_decoding(c)
}

/// The scale that reads a decoded value as `old` read the channel number, when there is an exact one.
fn convert_scale(old: &ScaleSpec, (dec, log0, r): (f64, f64, f64)) -> Option<ScaleSpec> {
    match *old {
        ScaleSpec::Identity => Some(ScaleSpec::Log { offset: log0, decades: dec / r }),
        ScaleSpec::Linear { min, max } if min <= 0.0 && max > min => Some(ScaleSpec::Log { offset: log0 * 10f64.powf(min * dec / r), decades: dec * (max - min) / r }),
        _ => None,
    }
}

/// `g` on the decoded values of `s`: `Ok(None)` when it uses no such channel, `Err` when it does but has no exact
/// conversion (the reason).
pub fn convert_gate(s: &LoadedSample, g: &Gate) -> Result<Option<Gate>, String> {
    if matches!(g.kind, GateKind::Indexed(_)) {
        return Ok(None);
    }
    let mut out = g.clone();
    let mut changed = false;
    for axis in 0..2 {
        let (chan, old) = match axis {
            0 => (&g.x_chan, &g.x_scale),
            _ => match &g.y_chan {
                Some(y) => (y, &g.y_scale),
                None => continue,
            },
        };
        if let Some(src) = chan.strip_prefix(COMP_PREFIX) {
            if decoded_log(s, src).is_some() {
                return Err(format!("it is on {chan}, the compensated values of a log-amplified channel, which are now compensated on decoded values; check it"));
            }
            continue;
        }
        let Some(d) = decoded_log(s, chan) else { continue };
        let new = convert_scale(old, d).ok_or_else(|| format!("its {chan} axis ({}) on channel numbers has no exact equivalent on the decoded values; check it", old.to_text()))?;
        // The old events were whole channel numbers; the decoded ones come back through the log as the channel number
        // give or take ~1e-5 (f32 rounding). An axis-parallel edge lying exactly on a channel (typed as 300) would then
        // take or drop that whole channel at random: each such edge is moved half a channel, to between the same
        // channels it separated, so it holds exactly the same events.
        let t = old.build()?;
        let snap = |v: f64, lower: bool| -> f64 {
            let ch = t.inverse(v);
            if !ch.is_finite() || ch.abs() > 1e250 {
                return v;
            }
            let c = if lower || g.edges == sf_gating::EdgeRule::HalfOpen { ch.ceil() - 0.5 } else { ch.floor() + 0.5 };
            t.forward(c)
        };
        let coords = if axis == 0 { &mut out.xs } else { &mut out.ys };
        match g.kind {
            GateKind::Rectangle | GateKind::Interval if coords.len() >= 2 => {
                let lo = coords.iter().cloned().fold(f64::INFINITY, f64::min);
                for v in coords.iter_mut() {
                    *v = snap(*v, *v == lo);
                }
            }
            GateKind::Quadrant(_) if coords.len() == 1 => coords[0] = snap(coords[0], true),
            _ => {}
        }
        if axis == 0 {
            out.x_scale = new;
        } else {
            out.y_scale = new;
        }
        changed = true;
    }
    Ok(changed.then_some(out))
}

impl Session {
    /// Convert the gates of sample `si` saved on channel numbers of log-amplified channels (see the module notes).
    /// Returns a note per gate converted or left as it was.
    pub(super) fn convert_legacy_log_gates(&mut self, si: usize) -> Vec<String> {
        let s = &self.samples[si];
        if !s.base_channels().iter().any(|c| decoded_log(s, c).is_some()) {
            return Vec::new();
        }
        let tree = &self.states[si].tree;
        let mut notes = Vec::new();
        let mut changes = Vec::new();
        for n in tree.self_and_descendants(GateTree::ROOT).unwrap_or_default() {
            let Ok(NodeKind::Gate(g)) = tree.kind(n) else { continue };
            let path = tree.path(n).unwrap_or_default().join(" > ");
            match convert_gate(s, g) {
                Ok(Some(new)) => changes.push((n, new, path)),
                Ok(None) => {}
                Err(e) => notes.push(format!("{}: gate '{path}' was saved on channel numbers of a log-amplified channel and is left as it was: {e}", s.name)),
            }
        }
        let k = changes.len();
        for (n, g, _) in changes {
            let _ = self.states[si].tree.reset_gate(n, g);
        }
        if k > 0 {
            notes.push(format!("{}: {k} gate(s) on log-amplified channels were saved on channel numbers (0..$PnR) by an earlier version; converted to the decoded values the channels now read (each holds the same events as before)", self.samples[si].name));
            self.touch(si);
        }
        notes
    }

    /// The gates owned by groups (re-applied when a group syncs), converted with the first loaded sample that decodes
    /// their channel; and the FMO levels, decoded like the events.
    pub(super) fn convert_legacy_log_shared(&mut self) -> Vec<String> {
        let mut notes = Vec::new();
        for i in 0..self.applied.len() {
            let g = self.applied[i].gate.clone();
            let Some(s) = self.samples.iter().find(|s| std::iter::once(&g.x_chan).chain(g.y_chan.iter()).any(|c| decoded_log(s, c.strip_prefix(COMP_PREFIX).unwrap_or(c)).is_some())) else { continue };
            match convert_gate(s, &g) {
                Ok(Some(new)) => self.applied[i].gate = new,
                Ok(None) => {}
                Err(e) => notes.push(format!("the group gate '{}' is left as it was: {e}", self.applied[i].path.join(" > "))),
            }
        }
        let chans: Vec<String> = self.fmo.keys().cloned().collect();
        for ch in chans {
            let Some((dec, log0, r)) = self.samples.iter().find_map(|s| decoded_log(s, &ch)) else { continue };
            if let Some(f) = self.fmo.get_mut(&ch) {
                let old = f.level;
                f.level = 10f64.powf(dec * old / r) * log0;
                notes.push(format!("the FMO level of {ch} was saved as channel {old:.1}; it is {:.1} on the decoded values", f.level));
            }
        }
        notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;

    /// A FACSCalibur-like sample: FSC-H linear 0..1023, FL1-H 4-decade log decoded to 1..10,000.
    fn calibur() -> (LoadedSample, Vec<f64>) {
        let chan: Vec<f64> = (0..1024).map(|i| i as f64).collect();
        let ev: Vec<f32> = chan.iter().flat_map(|&x| [((x as usize * 7) % 1024) as f32, 10f64.powf(4.0 * x / 1024.0) as f32]).collect();
        let mut s = LoadedSample::synthetic("calibur.fcs", &["FSC-H", "FL1-H"], vec![1024.0, 10_000.0], ev);
        for (k, v) in [("$DATATYPE", "I"), ("$P1N", "FSC-H"), ("$P1R", "1024"), ("$P1E", "0,0"), ("$P2N", "FL1-H"), ("$P2R", "1024"), ("$P2E", "4,0")] {
            s.keywords.insert(k.into(), v.into());
        }
        (s, chan)
    }

    #[test]
    fn an_old_workspace_gate_on_channel_numbers_selects_the_same_events_after_decoding() {
        let (s, chan) = calibur();
        let mut ses = Session::new();
        ses.add_sample(s);
        // what an earlier version saved: FL1-H between channels 300 and 700 (raw axis), and a rectangle on FSC-H x FL1-H
        // with FL1-H on a linear axis 0..1024; their event counts on channel numbers
        let interval = Gate::interval("FL1-H", 300.0, 700.0).unwrap();
        let rect = Gate::rectangle("FSC-H", "FL1-H", 100.0, 900.0, 0.2, 0.6).unwrap().with_scales(ScaleSpec::Identity, ScaleSpec::Linear { min: 0.0, max: 1024.0 });
        let want_interval = chan.iter().filter(|&&x| (300.0..700.0).contains(&x)).count();
        let want_rect = chan.iter().filter(|&&x| ((x as usize * 7) % 1024) as f64 >= 100.0 && (((x as usize * 7) % 1024) as f64) < 900.0 && x / 1024.0 >= 0.2 && x / 1024.0 < 0.6).count();
        let t = &mut ses.states[0].tree;
        let a = t.add_gate(GateTree::ROOT, "Mid", interval).unwrap();
        let b = t.add_gate(GateTree::ROOT, "Box", rect).unwrap();
        let logicle = t.add_gate(GateTree::ROOT, "Logicle", Gate::interval("FL1-H", 0.2, 0.5).unwrap().with_scales(ScaleSpec::Logicle { t: 262_144.0, w: 0.5, m: 4.5, a: 0.0 }, ScaleSpec::Identity)).unwrap();
        let mut doc = ses.to_workspace_json();
        assert_eq!(doc.get("format").and_then(sf_core::json::Json::as_str), Some(WORKSPACE_FORMAT));
        // as an earlier version wrote it
        doc = doc.with("format", sf_core::json::Json::Str(LEGACY_FORMAT.into()));
        let notes = ses.apply_workspace_json(&doc).unwrap();
        assert_eq!(ses.count(0, a), want_interval, "{notes:?}");
        assert_eq!(ses.count(0, b), want_rect, "{notes:?}");
        assert!(notes.iter().any(|n| n.contains("2 gate(s) on log-amplified channels")), "{notes:?}");
        assert!(notes.iter().any(|n| n.contains("'Logicle'") && n.contains("left as it was")), "a gate with no exact conversion is named: {notes:?}");
        let _ = logicle;
        // saved again (new format) and reopened: nothing converted twice
        let doc2 = ses.to_workspace_json();
        let notes2 = ses.apply_workspace_json(&doc2).unwrap();
        assert_eq!((ses.count(0, a), ses.count(0, b)), (want_interval, want_rect), "{notes2:?}");
        assert!(!notes2.iter().any(|n| n.contains("log-amplified")), "{notes2:?}");
    }
}
