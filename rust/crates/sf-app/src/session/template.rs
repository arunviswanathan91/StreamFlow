//! Gating templates: a sample's whole gating tree saved to a file (`.sfg`), and applied to other samples, today or in
//! another experiment. Populations are matched by their path of names: one already there is kept as it is, and Boolean
//! populations are rebuilt from the populations they combine. Each sample receives the template as ONE undo step.
//!
//! Channels are matched by MARKER, not by detector (the template stores the marker of each gated channel): a CD4 gate
//! drawn on FITC-A goes onto BV421-A in a panel where CD4 is on BV421. A channel that cannot be found, or whose
//! detector carries another marker in the sample, is skipped and named; `channel_map` settles the rest.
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
        .with("gain", Json::Str("divided".into()))
        .with("gates", gates_to_json(&st.tree, &st.meta));
    // the marker on each gated channel, so another panel can be matched by marker
    let mut markers = Json::obj();
    for n in st.tree.self_and_descendants(GateTree::ROOT).unwrap_or_default() {
        if let Ok(NodeKind::Gate(g)) = st.tree.kind(n) {
            for c in std::iter::once(&g.x_chan).chain(g.y_chan.iter()) {
                if let Some(m) = session.marker(c) {
                    markers = markers.with(c, Json::Str(m));
                }
            }
        }
    }
    let has: Vec<Vec<String>> = st.tree.self_and_descendants(GateTree::ROOT).unwrap_or_default().into_iter().filter_map(|n| st.tree.path(n).ok()).collect();
    doc = doc.with("markers", markers).with("expected", session.expected_json(|p| has.iter().any(|h| h == p)));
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

/// The marker on each gated channel where the template was made (older templates have none).
pub fn template_markers(doc: &Json) -> HashMap<String, String> {
    doc.get("markers").and_then(Json::as_obj).map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default()
}

/// Whether a template's gates are on values not divided by the gain (saved by an earlier version).
pub fn template_undivided(doc: &Json) -> bool {
    doc.get("gain").is_none()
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
    /// Channels that went onto another detector, once per sample: "s2.fcs: FITC-A → BV421-A (CD4 by marker)".
    pub remapped: Vec<String>,
}

impl Session {
    /// [`Session::apply_template_matched`] for a template on undivided values: each sample gets it converted for the
    /// gains in its own file.
    pub fn apply_undivided_template(&mut self, tpl: &GateTree, samples: &[usize], comp: Option<&crate::sample::CompInfo>, markers: &HashMap<String, String>, overrides: &HashMap<String, String>) -> TemplateOutcome {
        use super::legacy_gain::{convert_comp, convert_tree, has_gain};
        let (gained, plain): (Vec<usize>, Vec<usize>) = samples.iter().partition(|&&i| has_gain(&self.samples[i]));
        let mut out = self.apply_template_matched(tpl, &plain, comp, markers, overrides);
        for i in gained {
            let mut t = tpl.clone();
            convert_tree(&self.samples[i], &mut t);
            let c = comp.map(|c| convert_comp(&self.samples[i], c).unwrap_or_else(|| c.clone()));
            let o = self.apply_template_matched(&t, &[i], c.as_ref(), markers, overrides);
            out.added += o.added;
            out.comp_applied += o.comp_applied;
            out.notes.extend(o.notes);
            out.comp_failed.extend(o.comp_failed);
            out.remapped.extend(o.remapped);
        }
        out
    }

    /// Apply a template tree to `samples`, first putting on the compensation it was gated on (`comp`, when given).
    /// Each sample receives the template, compensation included, as ONE undo step. Where the compensation cannot be
    /// applied, the template's gates on `Comp-` channels are skipped and named: under another matrix (or none) they
    /// would count other events.
    pub fn apply_template(&mut self, tpl: &GateTree, samples: &[usize], comp: Option<&crate::sample::CompInfo>) -> TemplateOutcome {
        self.apply_template_matched(tpl, samples, comp, &HashMap::new(), &HashMap::new())
    }

    /// The channels of a sample with the marker each carries here (empty when none): the session's own marker names
    /// first, then the file's `$PnS`; a compensated channel carries its detector's.
    fn channels_with_markers(&self, si: usize) -> Vec<(String, String)> {
        use crate::sample::COMP_PREFIX;
        let s = &self.samples[si];
        s.channels
            .iter()
            .map(|c| {
                let base = c.strip_prefix(COMP_PREFIX).unwrap_or(c);
                let label = self.markers.get(c).or_else(|| self.markers.get(base)).cloned().or_else(|| s.channels.iter().position(|x| x == base).and_then(|i| s.labels.get(i).cloned())).unwrap_or_default();
                let label = if label.trim().eq_ignore_ascii_case(base) { String::new() } else { label.trim().to_string() };
                (c.clone(), label)
            })
            .collect()
    }

    /// [`Session::apply_template`] with the template's markers (`markers`, channel to marker where it was made), so
    /// each gate goes onto the channel that carries its marker in each sample, and `overrides` (template channel to
    /// sample channel) for what cannot be matched by marker.
    pub fn apply_template_matched(&mut self, tpl: &GateTree, samples: &[usize], comp: Option<&crate::sample::CompInfo>, markers: &HashMap<String, String>, overrides: &HashMap<String, String>) -> TemplateOutcome {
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
                            self.norm_follows(si);
                            // formula channels read the Comp- columns: recompute them before any gate on Fx- is placed
                            self.columns_changed(si);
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
            let target = self.channels_with_markers(si);
            let mut remapped_here: Vec<String> = Vec::new();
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
                        Ok(NodeKind::Gate(g)) => {
                            let marker_of = |c: &str| markers.get(c).or_else(|| markers.get(c.strip_prefix(COMP_PREFIX).unwrap_or(c))).map(String::as_str);
                            let x = match_channel(&g.x_chan, marker_of(&g.x_chan), &target, overrides);
                            let y = g.y_chan.as_ref().map(|c| match_channel(c, marker_of(c), &target, overrides));
                            match (x, y.transpose()) {
                                (Err(e), _) | (_, Err(e)) => Err(e),
                                (Ok(x), Ok(y)) => {
                                    let mut g = g.clone();
                                    for (m, chan) in [(Some(x), &mut g.x_chan)].into_iter().chain(y.map(|y| (Some(y), g.y_chan.as_mut().unwrap()))) {
                                        if let Some(ChannelMatch::To(to, how)) = m {
                                            let line = format!("{name_si}: {chan} → {to} ({how})");
                                            if !remapped_here.contains(&line) {
                                                remapped_here.push(line);
                                            }
                                            *chan = to;
                                        }
                                    }
                                    self.states[si].tree.add_gate(parent, &name, g).map_err(|e| e.to_string())
                                }
                            }
                        }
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
            out.remapped.extend(remapped_here);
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

// ---- matching a template's channels to a sample's, by marker (plan F2) -----------------------------------------

/// A marker name reduced to compare across panels: upper case, Greek letters (and their spelled-out names) as Latin
/// letters, and spaces, `_ . - / ,` removed. "TCR γδ", "TCRgd" and "TCR-GD" all become `TCRGD`; "IFN-gamma" `IFNG`.
pub fn normalize_marker(m: &str) -> String {
    let mut s = String::new();
    for c in m.chars() {
        match c {
            'α' | 'Α' => s.push('A'),
            'β' | 'Β' => s.push('B'),
            'γ' | 'Γ' => s.push('G'),
            'δ' | 'Δ' => s.push('D'),
            'ε' | 'Ε' => s.push('E'),
            'κ' | 'Κ' => s.push('K'),
            'λ' | 'Λ' => s.push('L'),
            'μ' | 'µ' => s.push('M'),
            ' ' | '_' | '.' | '-' | '/' | ',' | '\t' => {}
            c => s.extend(c.to_uppercase()),
        }
    }
    for (word, letter) in [("ALPHA", "A"), ("BETA", "B"), ("GAMMA", "G"), ("DELTA", "D"), ("KAPPA", "K"), ("LAMBDA", "L")] {
        s = s.replace(word, letter);
    }
    s
}

/// Every run of up to three consecutive words of a label, normalised: "CD4 FITC" gives CD4, CD4FITC, FITC, so CD4
/// is found in it while CD4 is not found in "CD45 PE".
fn word_runs(label: &str) -> Vec<String> {
    let words: Vec<&str> = label.split(|c: char| c.is_whitespace() || matches!(c, '_' | ',' | ';' | '(' | ')' | '[' | ']' | ':' | '|')).filter(|w| !w.is_empty()).collect();
    let mut out = Vec::new();
    for i in 0..words.len() {
        for len in 1..=3.min(words.len() - i) {
            out.push(normalize_marker(&words[i..i + len].join(" ")));
        }
    }
    out
}

/// `-A`, `-H` or `-W` at the end of a channel name.
fn suffix(ch: &str) -> Option<char> {
    let b = ch.as_bytes();
    (b.len() >= 2 && b[b.len() - 2] == b'-').then(|| b[b.len() - 1] as char).filter(|c| matches!(c, 'A' | 'H' | 'W'))
}

/// Where a template channel goes in a sample, and how it was found.
#[derive(Debug, Clone, PartialEq)]
pub enum ChannelMatch {
    /// The same detector (and the same marker, or no marker named on either side).
    Same,
    /// Another channel, with the reason ("CD4 by marker", "set by the caller").
    To(String, String),
}

/// Find the sample channel for template channel `ch`, which carried marker `marker` (if any) where the template was
/// made. `target` is the sample's channels with their markers (empty when none is named). Order: an override from the
/// caller; then the channel whose marker is the same (exactly, after normalising), then one whose label holds the
/// marker as a whole word or a run of up to three words; among several, the one with the same -A/-H/-W ending; then
/// the same detector, unless the sample names a different marker on it.
pub fn match_channel(ch: &str, marker: Option<&str>, target: &[(String, String)], overrides: &HashMap<String, String>) -> Result<ChannelMatch, String> {
    use crate::sample::COMP_PREFIX;
    if let Some(to) = overrides.get(ch) {
        return if target.iter().any(|(c, _)| c == to) { Ok(if to == ch { ChannelMatch::Same } else { ChannelMatch::To(to.clone(), "set by the caller".into()) }) } else { Err(format!("the channel '{to}' it was mapped to is not in this sample")) };
    }
    let comp = ch.starts_with(COMP_PREFIX);
    let same_detector = target.iter().find(|(c, _)| c == ch);
    let Some(m) = marker.map(normalize_marker).filter(|m| !m.is_empty()) else {
        return same_detector.map(|_| ChannelMatch::Same).ok_or_else(|| format!("no channel '{ch}'"));
    };
    // candidates of the same kind (compensated or not)
    let pool: Vec<&(String, String)> = target.iter().filter(|(c, _)| c.starts_with(COMP_PREFIX) == comp).collect();
    let pick = |hits: Vec<&(String, String)>, how: &str| -> Option<Result<ChannelMatch, String>> {
        if hits.is_empty() {
            return None;
        }
        let same_end: Vec<&&(String, String)> = hits.iter().filter(|(c, _)| suffix(c) == suffix(ch)).collect();
        let chosen: Vec<&(String, String)> = if same_end.is_empty() { hits.clone() } else { same_end.into_iter().copied().collect() };
        if chosen.iter().any(|(c, _)| c == ch) {
            return Some(Ok(ChannelMatch::Same));
        }
        if chosen.len() > 1 {
            let names: Vec<&str> = chosen.iter().map(|(c, _)| c.as_str()).collect();
            return Some(Err(format!("{} is on more than one channel here ({}); name the one that is meant (channel_map)", marker.unwrap_or("?"), names.join(", "))));
        }
        Some(Ok(ChannelMatch::To(chosen[0].0.clone(), format!("{} {how}", marker.unwrap_or("?")))))
    };
    let exact: Vec<&(String, String)> = pool.iter().copied().filter(|(_, l)| normalize_marker(l) == m).collect();
    if let Some(r) = pick(exact, "by marker") {
        return r;
    }
    let in_label: Vec<&(String, String)> = pool.iter().copied().filter(|(_, l)| word_runs(l).contains(&m)).collect();
    if let Some(r) = pick(in_label, "by marker in the label") {
        return r;
    }
    match same_detector {
        Some((_, l)) if !l.trim().is_empty() && normalize_marker(l) != normalize_marker(ch.strip_prefix(COMP_PREFIX).unwrap_or(ch)) => Err(format!("no channel is labelled {}, and {ch} is {l} here", marker.unwrap_or("?"))),
        Some(_) => Ok(ChannelMatch::Same),
        None => Err(format!("no channel '{ch}' and none labelled {}", marker.unwrap_or("?"))),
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

    fn labelled(name: &str, chans: &[(&str, &str)]) -> LoadedSample {
        let mut s = sample(name, &chans.iter().map(|c| c.0).collect::<Vec<_>>());
        s.labels = chans.iter().map(|c| c.1.to_string()).collect();
        s
    }

    #[test]
    fn markers_are_compared_without_case_spacing_or_greek() {
        for (a, b) in [("TCR γδ", "TCRgd"), ("TCR-GD", "tcr_gd"), ("IFNγ", "IFN-gamma"), ("TNFα", "TNF-a"), ("HLA-DR", "HLA DR"), ("CD8β", "CD8b")] {
            assert_eq!(normalize_marker(a), normalize_marker(b), "{a} / {b}");
        }
        assert_ne!(normalize_marker("CD4"), normalize_marker("CD45"));
        assert!(word_runs("CD4 FITC").contains(&"CD4".to_string()));
        assert!(!word_runs("CD45 PE").contains(&"CD4".to_string()), "CD4 must not be found in CD45");
        assert!(word_runs("TCR gd BV421").contains(&"TCRGD".to_string()));
    }

    #[test]
    fn a_channel_goes_where_its_marker_is_and_is_refused_where_another_marker_sits() {
        let t = |v: &[(&str, &str)]| v.iter().map(|(c, l)| (c.to_string(), l.to_string())).collect::<Vec<_>>();
        let none = HashMap::new();
        let panel = t(&[("FSC-A", ""), ("FITC-A", "CD8"), ("BV421-A", "CD4"), ("BV421-H", "CD4"), ("PE-A", "CD45 PE")]);
        assert_eq!(match_channel("FSC-A", None, &panel, &none), Ok(ChannelMatch::Same));
        assert_eq!(match_channel("FITC-A", Some("CD4"), &panel, &none), Ok(ChannelMatch::To("BV421-A".into(), "CD4 by marker".into())), "-A kept from two BV421 channels");
        assert_eq!(match_channel("FITC-H", Some("CD4"), &panel, &none), Ok(ChannelMatch::To("BV421-H".into(), "CD4 by marker".into())));
        assert_eq!(match_channel("FITC-A", Some("CD8"), &panel, &none), Ok(ChannelMatch::Same));
        // CD45 found as a word of the label; CD4 is not taken for CD45
        assert_eq!(match_channel("APC-A", Some("CD45"), &panel, &none), Ok(ChannelMatch::To("PE-A".into(), "CD45 by marker in the label".into())));
        // the detector exists but carries another marker here: refused, not silently reused
        let e = match_channel("FITC-A", Some("CD3"), &panel, &none).unwrap_err();
        assert!(e.contains("no channel is labelled CD3") && e.contains("FITC-A is CD8"), "{e}");
        // an unlabelled detector of the same name is still used (the sample does not say otherwise)
        let bare = t(&[("FITC-A", ""), ("PE-A", "")]);
        assert_eq!(match_channel("FITC-A", Some("CD3"), &bare, &none), Ok(ChannelMatch::Same));
        // two channels with the marker and the same ending: ambiguous, the caller decides
        let two = t(&[("FITC-A", "CD3"), ("PE-A", "CD3")]);
        assert!(match_channel("APC-A", Some("CD3"), &two, &none).unwrap_err().contains("more than one channel"));
        let map: HashMap<String, String> = [("APC-A".to_string(), "PE-A".to_string())].into();
        assert_eq!(match_channel("APC-A", Some("CD3"), &two, &map), Ok(ChannelMatch::To("PE-A".into(), "set by the caller".into())));
        // compensated channels match compensated channels
        let comp = t(&[("FITC-A", "CD4"), ("Comp-FITC-A", "CD4")]);
        assert_eq!(match_channel("Comp-BV421-A", Some("CD4"), &comp, &none), Ok(ChannelMatch::To("Comp-FITC-A".into(), "CD4 by marker".into())));
    }

    #[test]
    fn a_template_from_one_panel_lands_on_the_same_markers_in_another() {
        let mut s = Session::new();
        s.add_sample(labelled("panel1.fcs", &[("FSC-A", ""), ("SSC-A", ""), ("FITC-A", "CD3"), ("PE-A", "CD4")]));
        // panel 2: CD3 moved to APC, CD4 to BV421 (written "cd-4"), and PE now carries CD8
        s.add_sample(labelled("panel2.fcs", &[("FSC-A", ""), ("SSC-A", ""), ("APC-A", "CD3"), ("BV421-A", "cd-4"), ("PE-A", "CD8")]));
        let t = &mut s.states[0].tree;
        let cells = t.add_gate(GateTree::ROOT, "Cells", Gate::rectangle("FSC-A", "SSC-A", 0.0, 50_000.0, 0.0, 90_000.0).unwrap()).unwrap();
        let cd3 = t.add_gate(cells, "CD3+", Gate::interval("FITC-A", 20_000.0, 1e9).unwrap()).unwrap();
        t.add_gate(cd3, "CD4+", Gate::interval("PE-A", 20_000.0, 1e9).unwrap()).unwrap();
        let doc = Json::parse(&template_json(&s, 0).write()).unwrap();
        let markers = template_markers(&doc);
        assert_eq!((markers["FITC-A"].as_str(), markers["PE-A"].as_str()), ("CD3", "CD4"));
        let tpl = template_tree(&doc).unwrap();
        let o = s.apply_template_matched(&tpl, &[1], None, &markers, &HashMap::new());
        assert_eq!(o.added, 3, "{o:?}");
        let tb = &s.states[1].tree;
        let chan = |path: &[&str]| match tb.kind(tb.find(path).unwrap()) {
            Ok(NodeKind::Gate(g)) => g.x_chan.clone(),
            k => panic!("{k:?}"),
        };
        assert_eq!(chan(&["Cells", "CD3+"]), "APC-A");
        assert_eq!(chan(&["Cells", "CD3+", "CD4+"]), "BV421-A", "not PE-A, which is CD8 in this panel");
        assert!(o.remapped.iter().any(|r| r == "panel2.fcs: FITC-A → APC-A (CD3 by marker)"), "{:?}", o.remapped);
        assert!(o.remapped.iter().any(|r| r == "panel2.fcs: PE-A → BV421-A (CD4 by marker)"), "{:?}", o.remapped);
        // a template made before markers were stored still applies by detector name
        let old = s.apply_template(&tpl, &[1], None);
        assert_eq!(old.added, 0, "everything is already there by name");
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
    fn normalised_channels_do_not_outlive_the_matrix_they_were_made_from() {
        use crate::sample::CompInfo;
        let m = |v: f64| CompInfo { detectors: vec!["CD3-A".into(), "CD4-A".into()], spill: vec![1.0, v, 0.0, 1.0], source: "t".into() };
        let mut s = Session::new();
        s.add_sample(sample("a.fcs", &["FSC-A", "CD3-A", "CD4-A"]));
        s.set_compensation(0, &m(0.1), sf_core::compensation::Mode::Standard).unwrap();
        s.norm = Some(crate::batch_norm::NormSetup {
            how: crate::batch_norm::How::Combat { by_cluster: false, condition: Default::default(), seed: 1 },
            channels: vec!["Comp-CD3-A".into()],
            cofactor: 150.0,
            batch_of: Default::default(),
            description: String::new(),
        });
        s.samples[0].set_normalized(vec!["Norm-Comp-CD3-A".into()], vec![vec![1.0; 400]], vec![262_144.0]).unwrap();
        assert!(s.samples[0].channel_index("Norm-Comp-CD3-A").is_some());
        assert_eq!(s.apply_template(&GateTree::new("All Events"), &[0], Some(&m(0.3))).comp_applied, 1);
        assert!(s.samples[0].channel_index("Norm-Comp-CD3-A").is_none(), "made from the old matrix");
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

    /// A template's compensation recomputes the formula channels, as `Session::set_compensation` does.
    #[test]
    fn a_templates_compensation_recomputes_the_formula_channels() {
        use crate::sample::CompInfo;
        use sf_core::compensation::Mode;
        let mut s = Session::new();
        s.add_sample(sample("a.fcs", &["FSC-A", "CD3-A", "CD4-A"]));
        s.add_sample(sample("b.fcs", &["FSC-A", "CD3-A", "CD4-A"]));
        let identity = CompInfo { detectors: vec!["CD3-A".into(), "CD4-A".into()], spill: vec![1.0, 0.0, 0.0, 1.0], source: "old".into() };
        s.set_compensation(1, &identity, Mode::Standard).unwrap();
        let notes = s.set_formulas(vec![crate::formula::Formula::parse("sum", "[Comp-CD3-A] + [Comp-CD4-A]").unwrap()]);
        assert!(notes.iter().all(|n| !n.contains("b.fcs")), "{notes:?}");
        let tpl_comp = CompInfo { detectors: vec!["CD3-A".into(), "CD4-A".into()], spill: vec![1.0, 0.3, 0.2, 1.0], source: "tpl".into() };
        s.set_compensation(0, &tpl_comp, Mode::Standard).unwrap();
        s.states[0].tree.add_gate(GateTree::ROOT, "Cells", Gate::interval("FSC-A", 0.0, 50_000.0).unwrap()).unwrap();
        let doc = Json::parse(&template_json(&s, 0).write()).unwrap();
        let (tpl, m) = (template_tree(&doc).unwrap(), template_comp(&doc).unwrap());
        let o = s.apply_template(&tpl, &[1], Some(&m));
        assert_eq!(o.comp_applied, 1, "{o:?}");
        let b = &s.samples[1];
        let d = b.channels.len();
        let (fx, c3, c4, r3, r4) = (b.channel_index("Fx-sum").expect("the formula channel is still there"), b.channel_index("Comp-CD3-A").unwrap(), b.channel_index("Comp-CD4-A").unwrap(), b.channel_index("CD3-A").unwrap(), b.channel_index("CD4-A").unwrap());
        let mut changed = false;
        for e in 0..b.n_events {
            let row = &b.events[e * d..(e + 1) * d];
            assert!((row[fx] - (row[c3] + row[c4])).abs() <= 1e-3 * (1.0 + row[fx].abs()), "event {e}: Fx-sum {} vs {}", row[fx], row[c3] + row[c4]);
            changed |= (row[fx] - (row[r3] + row[r4])).abs() > 1.0;
        }
        assert!(changed, "the new matrix changed the compensated values, so the formula must have been recomputed");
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
