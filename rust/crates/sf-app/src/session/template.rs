//! Gating templates: a sample's whole gating tree saved to a file (`.sfg`), and applied to other samples, today or in
//! another experiment. Populations are matched by their path of names: one already there is kept as it is, a gate on
//! a channel the sample does not have is skipped and named, and Boolean populations are rebuilt from the populations
//! they combine. Each sample receives the template as ONE undo step.
//!
//! The compensation the gates were drawn on travels with them (as in FlowJo's templates): a gate on `Comp-AF700-A`
//! means nothing under another matrix. Measured on a real FlowJo workspace: with the file's own (identity) matrix
//! instead of the workspace's, a Live gate held 73 events instead of FlowJo's 1,245.

use super::Session;
use sf_core::json::Json;
use sf_gating::workspace::{gates_from_json, gates_to_json};
use sf_gating::{BoolExpr, GateKind, GateTree, NodeId, NodeKind};
use std::collections::HashMap;

pub const TEMPLATE_FORMAT: &str = "streamflow-gating-template-1";

/// The template document of a sample's tree.
pub fn template_json(session: &Session, sample: usize) -> Json {
    let st = &session.states[sample];
    let mut doc = Json::obj()
        .with("format", Json::Str(TEMPLATE_FORMAT.into()))
        .with("source", Json::Str(session.samples[sample].name.clone()))
        .with("gates", gates_to_json(&st.tree, &st.meta));
    if let Some(c) = &session.samples[sample].comp {
        doc = doc.with(
            "compensation",
            Json::obj()
                .with("detectors", Json::Arr(c.detectors.iter().map(|d| Json::Str(d.clone())).collect()))
                .with("spill", Json::Arr(c.spill.iter().map(|v| Json::num(*v)).collect()))
                .with("source", Json::Str(c.source.clone())),
        );
    }
    doc
}

/// The compensation matrix a template was gated on, if it carries one.
pub fn template_comp(doc: &Json) -> Option<crate::sample::CompInfo> {
    let c = doc.get("compensation")?;
    let detectors: Vec<String> = c.get("detectors")?.as_arr()?.iter().filter_map(|d| d.as_str().map(str::to_string)).collect();
    let spill: Vec<f64> = c.get("spill")?.as_arr()?.iter().filter_map(Json::as_f64).collect();
    (spill.len() == detectors.len() * detectors.len() && !detectors.is_empty()).then(|| crate::sample::CompInfo { detectors, spill, source: format!("from a gating template ({})", c.get("source").and_then(Json::as_str).unwrap_or("?")) })
}

/// The tree a template document holds.
pub fn template_tree(doc: &Json) -> Result<GateTree, String> {
    if doc.get("format").and_then(Json::as_str) != Some(TEMPLATE_FORMAT) {
        return Err("not a StreamFLOW gating template".into());
    }
    let (g, _) = gates_from_json(doc.get("gates").ok_or("the template has no gates")?, "All Events").map_err(|e| e.to_string())?;
    Ok(g.tree)
}

/// A Boolean expression with its references moved from the template's tree to the target's (by path).
fn map_expr(e: &BoolExpr, tpl: &GateTree, target: &GateTree) -> Result<BoolExpr, String> {
    Ok(match e {
        BoolExpr::Ref(n) => {
            let p = tpl.path(*n).map_err(|e| e.to_string())?;
            let r: Vec<&str> = p.iter().map(String::as_str).collect();
            BoolExpr::Ref(target.find(&r).ok_or_else(|| format!("'{}' is not there", p.join(" > ")))?)
        }
        BoolExpr::And(v) => BoolExpr::And(v.iter().map(|x| map_expr(x, tpl, target)).collect::<Result<_, _>>()?),
        BoolExpr::Or(v) => BoolExpr::Or(v.iter().map(|x| map_expr(x, tpl, target)).collect::<Result<_, _>>()?),
        BoolExpr::Not(x) => BoolExpr::Not(Box::new(map_expr(x, tpl, target)?)),
    })
}

impl Session {
    /// Apply a template tree to `samples`. Returns (populations added, notes on what was kept or skipped).
    pub fn apply_template(&mut self, tpl: &GateTree, samples: &[usize]) -> (usize, Vec<String>) {
        // parents before children
        let mut order: Vec<NodeId> = Vec::new();
        let mut stack = vec![GateTree::ROOT];
        while let Some(n) = stack.pop() {
            let kids = tpl.children(n).map(|c| c.to_vec()).unwrap_or_default();
            stack.extend(kids.iter().rev());
            if n != GateTree::ROOT {
                order.push(n);
            }
        }
        let (mut added, mut notes) = (0, Vec::new());
        for &si in samples {
            self.snapshot(si);
            let mut here = 0;
            let mut skipped_below: Vec<Vec<String>> = Vec::new();
            let channels = self.samples[si].channels.clone();
            let mut ids: HashMap<NodeId, NodeId> = HashMap::new();
            ids.insert(GateTree::ROOT, GateTree::ROOT);
            for &n in &order {
                let path = tpl.path(n).unwrap_or_default();
                if skipped_below.iter().any(|s| path.starts_with(s)) {
                    continue;
                }
                let name = tpl.name(n).unwrap_or("?").to_string();
                let Some(parent) = tpl.parent(n).ok().flatten().and_then(|p| ids.get(&p).copied()) else { continue };
                let tree = &self.states[si].tree;
                if let Some(&existing) = tree.children(parent).ok().and_then(|c| c.iter().find(|&&k| tree.name(k).ok() == Some(name.as_str()))) {
                    ids.insert(n, existing); // already there: kept, and its children are matched below it
                    continue;
                }
                let made = match tpl.kind(n) {
                    Ok(NodeKind::Gate(g)) if matches!(g.kind, GateKind::Indexed(_)) => Err("an event list belongs to one file".to_string()),
                    Ok(NodeKind::Gate(g)) => match std::iter::once(&g.x_chan).chain(g.y_chan.iter()).find(|c| !channels.contains(c)) {
                        Some(c) => Err(format!("no channel '{c}'")),
                        None => self.states[si].tree.add_gate(parent, &name, g.clone()).map_err(|e| e.to_string()),
                    },
                    Ok(NodeKind::Boolean(e)) => map_expr(e, tpl, &self.states[si].tree).and_then(|e| self.states[si].tree.add_boolean(parent, &name, e).map_err(|e| e.to_string())),
                    _ => Err("not a gate".into()),
                };
                match made {
                    Ok(id) => {
                        ids.insert(n, id);
                        here += 1;
                    }
                    Err(e) => {
                        notes.push(format!("{}: '{}' skipped with what is below it ({e})", self.samples[si].name, path.join(" > ")));
                        skipped_below.push(path);
                    }
                }
            }
            if here == 0 {
                self.discard_snapshot(si); // nothing changed: nothing to undo
            } else {
                self.touch(si);
                added += here;
            }
        }
        (added, notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;
    use sf_gating::Gate;

    fn sample(name: &str, chans: &[&str]) -> LoadedSample {
        let d = chans.len();
        let ev: Vec<f32> = (0..400).flat_map(|i| (0..d).map(move |c| ((i * (c + 3)) % 1000) as f32 * 100.0)).collect();
        LoadedSample::synthetic(name, chans, vec![262_144.0; d], ev)
    }

    #[test]
    fn a_template_carries_gates_and_booleans_and_skips_what_a_sample_cannot_take() {
        let mut s = Session::new();
        s.add_sample(sample("a.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"]));
        s.add_sample(sample("b.fcs", &["FSC-A", "SSC-A", "CD3-A"])); // no CD4-A
        let t = &mut s.states[0].tree;
        let cells = t.add_gate(GateTree::ROOT, "Cells", Gate::rectangle("FSC-A", "SSC-A", 0.0, 50_000.0, 0.0, 90_000.0).unwrap()).unwrap();
        let cd3 = t.add_gate(cells, "CD3+", Gate::interval("CD3-A", 20_000.0, 1e9).unwrap()).unwrap();
        let cd4 = t.add_gate(cells, "CD4+", Gate::interval("CD4-A", 20_000.0, 1e9).unwrap()).unwrap();
        t.add_and(cells, "CD3+ CD4+", &[cd3, cd4]).unwrap();
        t.add_gate(cd4, "Deep", Gate::interval("FSC-A", 0.0, 10_000.0).unwrap()).unwrap();
        let doc = template_json(&s, 0);
        let tpl = template_tree(&Json::parse(&doc.write()).unwrap()).unwrap();
        let (n, notes) = s.apply_template(&tpl, &[1]);
        let tb = &s.states[1].tree;
        assert!(tb.find(&["Cells", "CD3+"]).is_some() && tb.find(&["Cells"]).is_some());
        assert_eq!(n, 2, "Cells and CD3+; CD4+ (no channel), what is below it and the Boolean using it are skipped: {notes:?}");
        assert!(notes.iter().any(|x| x.contains("Cells > CD4+") && x.contains("no channel 'CD4-A'")), "{notes:?}");
        assert!(notes.iter().any(|x| x.contains("CD3+ CD4+")), "the Boolean naming a missing population is named: {notes:?}");
        // applied again: everything is already there, nothing changes, nothing to undo
        let before = s.states[1].undo.len();
        assert_eq!(s.apply_template(&tpl, &[1]).0, 0);
        assert_eq!(s.states[1].undo.len(), before);
        // one undo takes the whole template back
        assert!(s.undo(1));
        assert!(s.states[1].tree.children(GateTree::ROOT).unwrap().is_empty());
        // a sample with every channel gets the Boolean too
        s.add_sample(sample("c.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"]));
        assert_eq!(s.apply_template(&tpl, &[2]).0, 5);
        assert!(matches!(s.states[2].tree.kind(s.states[2].tree.find(&["Cells", "CD3+ CD4+"]).unwrap()), Ok(NodeKind::Boolean(_))));
        assert!(template_tree(&Json::obj()).is_err());
    }
}
