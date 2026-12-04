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

/// What applying a template did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TemplateOutcome {
    /// Populations added over all samples.
    pub added: usize,
    /// What was kept or skipped, and why (one line each).
    pub notes: Vec<String>,
    /// Samples the template's compensation was applied to (or already had).
    pub comp_applied: usize,
    /// Samples the template's compensation could NOT be applied to, with the reason; their `Comp-` gates were skipped.
    pub comp_failed: Vec<String>,
}

impl Session {
    /// Apply a template tree to `samples`, first putting on the compensation it was gated on (`comp`, when given).
    /// Each sample receives the template, compensation included, as ONE undo step. Where the compensation cannot be
    /// applied, the template's gates on `Comp-` channels are skipped and named: under another matrix (or none) they
    /// would count other events.
    pub fn apply_template(&mut self, tpl: &GateTree, samples: &[usize], comp: Option<&crate::sample::CompInfo>) -> TemplateOutcome {
        use crate::sample::COMP_PREFIX;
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
        let mut out = TemplateOutcome::default();
        for &si in samples {
            self.snapshot_with_comp(si);
            let name_si = self.samples[si].name.clone();
            let mut comp_changed = false;
            let mut comp_failed = false;
            if let Some(m) = comp {
                let already = self.samples[si].comp.as_ref() == Some(m) && self.samples[si].comp_mode == sf_core::compensation::Mode::Standard;
                if already {
                    out.comp_applied += 1;
                } else {
                    match self.samples[si].set_compensation(m, sf_core::compensation::Mode::Standard) {
                        Ok(()) => {
                            comp_changed = true;
                            out.comp_applied += 1;
                        }
                        Err(e) => {
                            comp_failed = true;
                            out.comp_failed.push(format!("{name_si}: {e}"));
                        }
                    }
                }
            }
            let mut here = 0;
            let mut skipped_below: Vec<Vec<String>> = Vec::new();
            let channels = self.samples[si].channels.clone();
            let mut ids: HashMap<NodeId, NodeId> = HashMap::new();
            ids.insert(GateTree::ROOT, GateTree::ROOT);
            // Passes until nothing more can be placed: a Boolean may combine populations that come later in the tree
            // (and its children wait for it), so it waits for them instead of being dropped.
            let mut pending: Vec<NodeId> = order.clone();
            let mut waiting: HashMap<NodeId, String> = HashMap::new();
            loop {
                let mut progress = false;
                let mut still = Vec::new();
                for n in pending {
                    let path = tpl.path(n).unwrap_or_default();
                    if skipped_below.iter().any(|s| path.starts_with(s)) {
                        continue;
                    }
                    let name = tpl.name(n).unwrap_or("?").to_string();
                    let Some(parent) = tpl.parent(n).ok().flatten().and_then(|p| ids.get(&p).copied()) else {
                        still.push(n);
                        continue;
                    };
                    let tree = &self.states[si].tree;
                    if let Some(&existing) = tree.children(parent).ok().and_then(|c| c.iter().find(|&&k| tree.name(k).ok() == Some(name.as_str()))) {
                        ids.insert(n, existing); // already there: kept, and its children are matched below it
                        progress = true;
                        continue;
                    }
                    let made = match tpl.kind(n) {
                        Ok(NodeKind::Gate(g)) if matches!(g.kind, GateKind::Indexed(_)) => Err("an event list belongs to one file".to_string()),
                        Ok(NodeKind::Gate(g)) if comp_failed && std::iter::once(&g.x_chan).chain(g.y_chan.iter()).any(|c| c.starts_with(COMP_PREFIX)) => Err("drawn on the template's compensation, which could not be applied to this sample".to_string()),
                        Ok(NodeKind::Gate(g)) => match std::iter::once(&g.x_chan).chain(g.y_chan.iter()).find(|c| !channels.contains(c)) {
                            Some(c) => Err(format!("no channel '{c}'")),
                            None => self.states[si].tree.add_gate(parent, &name, g.clone()).map_err(|e| e.to_string()),
                        },
                        Ok(NodeKind::Boolean(e)) => match map_expr(e, tpl, &self.states[si].tree) {
                            Ok(e) => self.states[si].tree.add_boolean(parent, &name, e).map_err(|e| e.to_string()),
                            Err(why) => {
                                // a population it combines is not placed yet: try again in the next pass
                                waiting.insert(n, why);
                                still.push(n);
                                continue;
                            }
                        },
                        _ => Err("not a gate".into()),
                    };
                    progress = true;
                    match made {
                        Ok(id) => {
                            ids.insert(n, id);
                            here += 1;
                        }
                        Err(e) => {
                            out.notes.push(format!("{name_si}: '{}' skipped with what is below it ({e})", path.join(" > ")));
                            skipped_below.push(path);
                        }
                    }
                }
                pending = still;
                if pending.is_empty() || !progress {
                    break;
                }
            }
            // what could never be placed: named once, at its top (its children go with it)
            let paths: Vec<(NodeId, Vec<String>)> = pending.iter().map(|&n| (n, tpl.path(n).unwrap_or_default())).collect();
            for (n, path) in &paths {
                if skipped_below.iter().any(|s| path.starts_with(s)) || paths.iter().any(|(m, p)| m != n && path.len() > p.len() && path.starts_with(p)) {
                    continue;
                }
                let why = waiting.get(n).cloned().unwrap_or_else(|| "its parent is not there".into());
                out.notes.push(format!("{name_si}: '{}' skipped with what is below it ({why})", path.join(" > ")));
            }
            if here == 0 && !comp_changed {
                self.discard_snapshot(si); // nothing changed: nothing to undo
            } else {
                self.touch(si);
                out.added += here;
            }
        }
        out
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
        let o = s.apply_template(&tpl, &[1], None);
        let (n, notes) = (o.added, o.notes);
        let tb = &s.states[1].tree;
        assert!(tb.find(&["Cells", "CD3+"]).is_some() && tb.find(&["Cells"]).is_some());
        assert_eq!(n, 2, "Cells and CD3+; CD4+ (no channel), what is below it and the Boolean using it are skipped: {notes:?}");
        assert!(notes.iter().any(|x| x.contains("Cells > CD4+") && x.contains("no channel 'CD4-A'")), "{notes:?}");
        assert!(notes.iter().any(|x| x.contains("CD3+ CD4+")), "the Boolean naming a missing population is named: {notes:?}");
        // applied again: everything is already there, nothing changes, nothing to undo
        let before = s.states[1].undo.len();
        assert_eq!(s.apply_template(&tpl, &[1], None).added, 0);
        assert_eq!(s.states[1].undo.len(), before);
        // one undo takes the whole template back
        assert!(s.undo(1));
        assert!(s.states[1].tree.children(GateTree::ROOT).unwrap().is_empty());
        // a sample with every channel gets the Boolean too
        s.add_sample(sample("c.fcs", &["FSC-A", "SSC-A", "CD3-A", "CD4-A"]));
        assert_eq!(s.apply_template(&tpl, &[2], None).added, 5);
        assert!(matches!(s.states[2].tree.kind(s.states[2].tree.find(&["Cells", "CD3+ CD4+"]).unwrap()), Ok(NodeKind::Boolean(_))));
        assert!(template_tree(&Json::obj()).is_err());
    }

    #[test]
    fn comp_gates_are_skipped_where_the_templates_matrix_cannot_go_and_one_undo_takes_matrix_and_gates_back() {
        use crate::sample::CompInfo;
        use sf_core::compensation::Mode;
        let mut s = Session::new();
        s.add_sample(sample("a.fcs", &["FSC-A", "CD3-A", "CD4-A", "PE-A"]));
        s.add_sample(sample("b.fcs", &["FSC-A", "CD3-A", "CD4-A"])); // no PE-A: the template's matrix cannot go on
        s.add_sample(sample("c.fcs", &["FSC-A", "CD3-A", "CD4-A", "PE-A"]));
        let tpl_comp = CompInfo { detectors: vec!["CD3-A".into(), "CD4-A".into(), "PE-A".into()], spill: vec![1.0, 0.2, 0.0, 0.1, 1.0, 0.0, 0.0, 0.0, 1.0], source: "t".into() };
        s.set_compensation(0, &tpl_comp, Mode::Standard).unwrap();
        // b has a compensation of its own on the same detectors: its Comp-CD3-A exists, but means something else
        let own = CompInfo { detectors: vec!["CD3-A".into(), "CD4-A".into()], spill: vec![1.0, 0.0, 0.0, 1.0], source: "own".into() };
        s.set_compensation(1, &own, Mode::NonNegative).unwrap();
        let t = &mut s.states[0].tree;
        let cells = t.add_gate(GateTree::ROOT, "Cells", Gate::interval("FSC-A", 0.0, 50_000.0).unwrap()).unwrap();
        t.add_gate(cells, "CD3+", Gate::interval("Comp-CD3-A", 20_000.0, 1e9).unwrap()).unwrap();
        let doc = Json::parse(&template_json(&s, 0).write()).unwrap();
        let (tpl, m) = (template_tree(&doc).unwrap(), template_comp(&doc).unwrap());
        let o = s.apply_template(&tpl, &[1, 2], Some(&m));
        assert_eq!((o.comp_applied, o.comp_failed.len()), (1, 1), "{o:?}");
        assert!(s.states[1].tree.find(&["Cells"]).is_some() && s.states[1].tree.find(&["Cells", "CD3+"]).is_none(), "b keeps its own matrix and does not get the Comp- gate");
        assert!(o.notes.iter().any(|n| n.contains("b.fcs") && n.contains("CD3+") && n.contains("compensation")), "{:?}", o.notes);
        assert_eq!((s.samples[1].comp.as_ref(), s.samples[1].comp_mode), (Some(&own), Mode::NonNegative), "a failed matrix changes nothing");
        assert_eq!(s.samples[2].comp.as_ref(), Some(&m));
        assert!(s.states[2].tree.find(&["Cells", "CD3+"]).is_some());
        // one undo on c takes the gates AND the matrix back; redo puts both on again
        assert!(s.undo(2));
        assert!(s.samples[2].comp.is_none() && s.states[2].tree.find(&["Cells"]).is_none() && !s.samples[2].channels.iter().any(|c| c.starts_with("Comp-")));
        assert!(s.redo(2));
        assert_eq!(s.samples[2].comp.as_ref(), Some(&m));
        assert!(s.states[2].tree.find(&["Cells", "CD3+"]).is_some());
    }

    #[test]
    fn a_boolean_placed_before_the_population_it_combines_still_arrives() {
        let mut s = Session::new();
        s.add_sample(sample("a.fcs", &["FSC-A", "CD3-A"]));
        s.add_sample(sample("b.fcs", &["FSC-A", "CD3-A"]));
        let t = &mut s.states[0].tree;
        let a = t.add_gate(GateTree::ROOT, "A", Gate::interval("FSC-A", 0.0, 50_000.0).unwrap()).unwrap();
        let b = t.add_gate(GateTree::ROOT, "B", Gate::interval("CD3-A", 20_000.0, 1e9).unwrap()).unwrap();
        // under A, combining B, which comes after A in the tree
        let both = t.add_and(a, "A and B", &[a, b]).unwrap();
        t.add_gate(both, "Small", Gate::interval("FSC-A", 0.0, 10_000.0).unwrap()).unwrap();
        let tpl = template_tree(&Json::parse(&template_json(&s, 0).write()).unwrap()).unwrap();
        let o = s.apply_template(&tpl, &[1], None);
        assert_eq!(o.added, 4, "{:?}", o.notes);
        assert!(s.states[1].tree.find(&["A", "A and B", "Small"]).is_some());
        assert_eq!(s.count(1, s.states[1].tree.find(&["A", "A and B"]).unwrap()), s.count(0, both));
    }
}
