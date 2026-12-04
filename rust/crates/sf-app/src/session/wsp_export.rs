//! FlowJo workspace (`.wsp`) export: every sample's gating, compensation, axis transforms and keywords in the layout
//! FlowJo 10 writes (and this app's importer reads): a per-sample `spilloverMatrix`, `Transformations`, `Keywords`
//! and a `SampleNode` tree. Structure after FlowKit's `export_flowjo_wsp` (BSD-3-Clause, (c) 2018 Scott White).
//!
//! FlowJo stores gate coordinates in raw data units and applies the axis transform before testing membership, so
//! each gate is taken back to raw units through the scale it was drawn on. Rectangles and intervals are exact under
//! any per-axis transform. A polygon's edges are straight only in its own scale: when that differs from the transform
//! declared for the axis (FlowJo allows one per parameter), its edges are subdivided so the shape survives. Ellipses
//! are written as polygons (FlowJo turns them into polygons itself), quadrants as four rectangles, and flat AND / OR /
//! NOT combinations as FlowJo's Boolean nodes. Anything FlowJo cannot hold (event lists, gates on map or unmixed
//! channels, nested Boolean expressions, arcsinh axes declared as logicle) is skipped and named in the notes.

use super::Session;
use crate::sample::COMP_PREFIX;
use sf_core::scale::ScaleSpec;
use sf_gating::{BoolExpr, Gate, GateKind, GateTree, NodeId, NodeKind, Quad};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;

/// Every population an expression names.
fn expr_refs(e: &BoolExpr) -> Vec<NodeId> {
    match e {
        BoolExpr::Ref(r) => vec![*r],
        BoolExpr::And(v) | BoolExpr::Or(v) => v.iter().flat_map(expr_refs).collect(),
        BoolExpr::Not(x) => expr_refs(x),
    }
}

/// The populations that will be written: a gate FlowJo can hold under a written parent, and a flat Boolean under a
/// written parent whose every operand is written too (an operand left out would leave FlowJo a `<Dependent>` naming
/// nothing). Repeated until nothing changes, so a Boolean over a population written later in the tree is kept.
fn writable(tree: &GateTree, axes: &BTreeMap<String, ScaleSpec>, usable: &dyn Fn(&str) -> bool) -> HashSet<NodeId> {
    let order = tree.self_and_descendants(GateTree::ROOT).unwrap_or_default();
    let mut ok: HashSet<NodeId> = HashSet::from([GateTree::ROOT]);
    loop {
        let before = ok.len();
        for &n in &order {
            if ok.contains(&n) || !tree.parent(n).ok().flatten().is_some_and(|p| ok.contains(&p)) {
                continue;
            }
            let fine = match tree.kind(n) {
                Ok(NodeKind::Gate(g)) => usable(&g.x_chan) && g.y_chan.as_deref().map_or(true, |y| usable(y)) && gate_xml(g, axes).is_ok(),
                Ok(NodeKind::Boolean(e)) => {
                    let refs = expr_refs(e);
                    let flat = match e {
                        BoolExpr::And(v) | BoolExpr::Or(v) => v.iter().all(|x| matches!(x, BoolExpr::Ref(_))),
                        BoolExpr::Not(x) => matches!(**x, BoolExpr::Ref(_)),
                        BoolExpr::Ref(_) => true,
                    };
                    flat && refs.iter().all(|r| ok.contains(r))
                }
                _ => false,
            };
            if fine {
                ok.insert(n);
            }
        }
        if ok.len() == before {
            return ok;
        }
    }
}

/// Text for an XML 1.0 attribute value. Tab and line breaks are written as character references (a
/// reader would otherwise turn them into spaces); other control characters, which XML 1.0 forbids
/// even as references, become U+FFFD so the file stays readable by every XML reader.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
#[test]
fn control_characters_never_reach_the_xml() {
    assert_eq!(esc("a\u{1}b\tc\n<&\"\u{FFFF}"), "a\u{FFFD}b&#9;c&#10;&lt;&amp;&quot;\u{FFFD}");
    let doc = format!("<r a=\"{}\"/>", esc("x\u{7}\ty\r\nz"));
    assert_eq!(sf_core::xml::parse(&doc).unwrap().attr("a"), Some("x\u{FFFD}\ty\r\nz"));
}

/// Percent-encode a path for a `file:` URI: a "+" left raw reads back as a space in some readers (FlowKit lost a
/// sample named "K+T" that way).
fn uri_encode(p: &str) -> String {
    p.bytes().map(|c| if c.is_ascii_alphanumeric() || b"-._~/:".contains(&c) { (c as char).to_string() } else { format!("%{c:02X}") }).collect()
}

#[cfg(test)]
#[test]
fn file_names_are_percent_encoded_in_the_uri() {
    assert_eq!(uri_encode("C:/My Data/K+T _1.fcs"), "C:/My%20Data/K%2BT%20_1.fcs");
}

fn num(v: f64) -> String {
    format!("{v}")
}

/// The FlowJo transform element for an axis scale (arcsinh has no FlowJo equivalent: logicle is declared and the
/// gate shapes are carried over by subdivision).
fn transform_xml(chan: &str, s: &ScaleSpec, range: f64) -> String {
    let p = format!("<data-type:parameter data-type:name=\"{}\"/>", esc(chan));
    match s {
        ScaleSpec::Identity => format!("<transforms:linear transforms:minRange=\"0\" transforms:maxRange=\"{}\">{p}</transforms:linear>", num(range.max(1.0))),
        ScaleSpec::Linear { min, max } => format!("<transforms:linear transforms:minRange=\"{}\" transforms:maxRange=\"{}\">{p}</transforms:linear>", num(*min), num(*max)),
        ScaleSpec::Log { offset, decades } => format!("<transforms:log transforms:offset=\"{}\" transforms:decades=\"{}\">{p}</transforms:log>", num(*offset), num(*decades)),
        ScaleSpec::Biex { neg, width, pos, max } => format!("<transforms:biex transforms:length=\"256\" transforms:maxRange=\"{}\" transforms:neg=\"{}\" transforms:width=\"{}\" transforms:pos=\"{}\">{p}</transforms:biex>", num(*max), num(*neg), num(*width), num(*pos)),
        ScaleSpec::Logicle { t, w, m, a } => format!("<transforms:logicle transforms:length=\"256\" transforms:T=\"{}\" transforms:W=\"{}\" transforms:M=\"{}\" transforms:A=\"{}\">{p}</transforms:logicle>", num(*t), num(*w), num(*m), num(*a)),
        ScaleSpec::Arcsinh { .. } => transform_xml(chan, &ScaleSpec::Logicle { t: range.max(262_144.0), w: 0.5, m: 4.5, a: 0.0 }, range),
    }
}

/// The scale FlowJo will use for an axis: what the declared transform element reads back as.
fn declared(s: &ScaleSpec, range: f64) -> ScaleSpec {
    match s {
        ScaleSpec::Identity => ScaleSpec::Linear { min: 0.0, max: range.max(1.0) },
        ScaleSpec::Arcsinh { .. } => ScaleSpec::Logicle { t: range.max(262_144.0), w: 0.5, m: 4.5, a: 0.0 },
        other => other.clone(),
    }
}

fn dim(chan: &str, min: Option<f64>, max: Option<f64>) -> String {
    let b = |k: &str, v: Option<f64>| v.filter(|v| v.abs() < 1e250).map_or(String::new(), |v| format!(" gating:{k}=\"{}\"", num(v)));
    format!("<gating:dimension{}{}><data-type:fcs-dimension data-type:name=\"{}\"/></gating:dimension>", b("min", min), b("max", max), esc(chan))
}

fn vertex(x: f64, y: f64) -> String {
    format!("<gating:vertex><gating:coordinate data-type:value=\"{}\"/><gating:coordinate data-type:value=\"{}\"/></gating:vertex>", num(x), num(y))
}

/// A gate's shape in raw units, as FlowJo XML. `axes` maps a channel to the scale FlowJo will apply.
fn gate_xml(g: &Gate, axes: &BTreeMap<String, ScaleSpec>) -> Result<String, String> {
    let inside = if g.invert { "0" } else { "1" };
    let xt = g.x_scale.build()?;
    let yt = g.y_scale.build()?;
    let rawx = |v: f64| if v.abs() > 1e250 { v } else { xt.inverse(v) };
    let rawy = |v: f64| if v.abs() > 1e250 { v } else { yt.inverse(v) };
    let mn = |v: &[f64]| v.iter().cloned().fold(f64::INFINITY, f64::min);
    let mx = |v: &[f64]| v.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let rect = |dims: String| format!("<gating:RectangleGate gating:eventsInside=\"{inside}\" percentX=\"0\" percentY=\"0\">{dims}</gating:RectangleGate>");
    let polygon = |pts: Vec<(f64, f64)>, y: &str| -> Result<String, String> {
        // edges are straight in the gate's own scale: subdivide them when FlowJo will use another one
        let same = axes.get(&g.x_chan) == Some(&g.x_scale) && axes.get(y) == Some(&g.y_scale);
        let per = if same { 1 } else { 24 };
        let mut v = String::new();
        for k in 0..pts.len() {
            let (a, b) = (pts[k], pts[(k + 1) % pts.len()]);
            for s in 0..per {
                let t = s as f64 / per as f64;
                let (x, yy) = (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1));
                v.push_str(&vertex(rawx(x), rawy(yy)));
            }
        }
        Ok(format!("<gating:PolygonGate gating:eventsInside=\"{inside}\" quadID=\"-1\" gateResolution=\"256\">{}{}{v}</gating:PolygonGate>", dim(&g.x_chan, None, None), dim(y, None, None)))
    };
    match &g.kind {
        GateKind::Interval => Ok(rect(dim(&g.x_chan, Some(rawx(mn(&g.xs))), Some(rawx(mx(&g.xs)))))),
        GateKind::Rectangle => {
            let y = g.y_chan.as_deref().ok_or("rectangle without a y channel")?;
            Ok(rect(format!("{}{}", dim(&g.x_chan, Some(rawx(mn(&g.xs))), Some(rawx(mx(&g.xs)))), dim(y, Some(rawy(mn(&g.ys))), Some(rawy(mx(&g.ys)))))))
        }
        GateKind::Polygon => polygon(g.xs.iter().copied().zip(g.ys.iter().copied()).collect(), g.y_chan.as_deref().ok_or("polygon without a y channel")?),
        GateKind::Ellipse => {
            let y = g.y_chan.as_deref().ok_or("ellipse without a y channel")?;
            let pts = crate::gate_quality::outline(g, 16).ok_or("ellipse outline")?; // 64 points
            polygon(pts, y)
        }
        GateKind::Quadrant(q) => {
            if g.xs.len() != 1 {
                return Err("a quadrant with tilted lines has no FlowJo equivalent".into());
            }
            let y = g.y_chan.as_deref().ok_or("quadrant without a y channel")?;
            let (cx, cy) = (rawx(g.xs[0]), rawy(g.ys[0]));
            let (xr, yr) = match q {
                Quad::Q1 => ((Some(cx), None), (Some(cy), None)),
                Quad::Q2 => ((None, Some(cx)), (Some(cy), None)),
                Quad::Q3 => ((None, Some(cx)), (None, Some(cy))),
                Quad::Q4 => ((Some(cx), None), (None, Some(cy))),
            };
            Ok(rect(format!("{}{}", dim(&g.x_chan, xr.0, xr.1), dim(y, yr.0, yr.1))))
        }
        GateKind::Indexed(_) => Err("an event list belongs to one file and has no FlowJo gate".into()),
    }
}

impl Session {
    /// The FlowJo workspace text for every loaded sample, with notes on anything left out.
    pub fn to_wsp(&mut self) -> (String, Vec<String>) {
        let mut notes = Vec::new();
        // FlowJo's saved count of every population (it recomputes them; they let a reader check the file)
        let all_counts: Vec<Vec<usize>> = (0..self.samples.len()).map(|si| self.evaluation(si).map(|e| e.counts.clone()).unwrap_or_default()).collect();
        let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Workspace xmlns:gating=\"http://www.isac-net.org/std/Gating-ML/v2.0/gating\" xmlns:data-type=\"http://www.isac-net.org/std/Gating-ML/v2.0/datatypes\" xmlns:transforms=\"http://www.isac-net.org/std/Gating-ML/v2.0/transformations\" version=\"20.0\" flowJoVersion=\"10.6.2\" curGroup=\"All Samples\" creator=\"StreamFLOW\">\n");
        let ids: Vec<String> = (1..=self.samples.len()).map(|i| i.to_string()).collect();
        x.push_str("<Groups><GroupNode name=\"All Samples\" annotation=\"\" owningGroup=\"All Samples\"><Group name=\"All Samples\"><SampleRefs>");
        for id in &ids {
            let _ = write!(x, "<SampleRef sampleID=\"{id}\"/>");
        }
        x.push_str("</SampleRefs></Group></GroupNode></Groups>\n<SampleList>\n");
        for (si, s) in self.samples.iter().enumerate() {
            let tree = &self.states[si].tree;
            let label = &s.name;
            // which channels FlowJo can see: the file's own, and Comp- versions of the matrix's detectors
            let base: Vec<String> = s.base_channels().to_vec();
            let comp_dets: Vec<String> = s.comp.as_ref().map(|c| c.detectors.clone()).unwrap_or_default();
            let usable = |c: &str| base.iter().any(|b| b == c) || c.strip_prefix(COMP_PREFIX).map_or(false, |d| comp_dets.iter().any(|x| x == d));
            let range = |c: &str| s.range_of(c.strip_prefix(COMP_PREFIX).unwrap_or(c));
            // one transform per axis: the scale of its first gate
            let mut axes: BTreeMap<String, ScaleSpec> = BTreeMap::new();
            let order = tree.self_and_descendants(GateTree::ROOT).unwrap_or_default();
            for &n in &order {
                if let Ok(NodeKind::Gate(g)) = tree.kind(n) {
                    axes.entry(g.x_chan.clone()).or_insert_with(|| declared(&g.x_scale, range(&g.x_chan)));
                    if let Some(y) = &g.y_chan {
                        axes.entry(y.clone()).or_insert_with(|| declared(&g.y_scale, range(y)));
                    }
                }
            }
            let uri = s.path.as_ref().map(|p| format!("file:/{}", uri_encode(&p.display().to_string().replace('\\', "/")))).unwrap_or_else(|| uri_encode(&s.name));
            let _ = write!(x, "<Sample>\n<DataSet uri=\"{}\" sampleID=\"{}\"/>\n", esc(&uri), ids[si]);
            if let Some(c) = &s.comp {
                let n = c.detectors.len();
                let _ = write!(x, "<transforms:spilloverMatrix spectral=\"0\" prefix=\"{COMP_PREFIX}\" name=\"Acquisition-defined\" version=\"FlowJo-10.6.2\" suffix=\"\"><data-type:parameters>");
                for d in &c.detectors {
                    let _ = write!(x, "<data-type:parameter data-type:name=\"{}\" userProvidedCompInfix=\"{COMP_PREFIX}{}\"/>", esc(d), esc(d));
                }
                x.push_str("</data-type:parameters>");
                for (i, d) in c.detectors.iter().enumerate() {
                    let _ = write!(x, "<transforms:spillover data-type:parameter=\"{}\" userProvidedCompInfix=\"{COMP_PREFIX}{}\">", esc(d), esc(d));
                    for (j, e) in c.detectors.iter().enumerate() {
                        let _ = write!(x, "<transforms:coefficient data-type:parameter=\"{}\" transforms:value=\"{}\"/>", esc(e), num(c.spill[i * n + j]));
                    }
                    x.push_str("</transforms:spillover>");
                }
                x.push_str("</transforms:spilloverMatrix>\n");
            }
            x.push_str("<Transformations>");
            for (c, sc) in &axes {
                if usable(c) {
                    x.push_str(&transform_xml(c, sc, range(c)));
                }
            }
            x.push_str("</Transformations>\n<Keywords>");
            let mut kws: Vec<(&String, &String)> = s.keywords.iter().collect();
            kws.sort();
            for (k, v) in kws {
                let _ = write!(x, "<Keyword name=\"{}\" value=\"{}\"/>", esc(k), esc(v));
            }
            x.push_str("</Keywords>\n");
            // FlowJo names a sample node by the file's own $FIL (readers such as FlowKit match on it), else the file name
            let node_name = s.keywords.iter().find(|(k, _)| k.trim().eq_ignore_ascii_case("$FIL")).map(|(_, v)| v.trim().to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| s.name.clone());
            let _ = write!(x, "<SampleNode name=\"{}\" annotation=\"\" owningGroup=\"\" sampleID=\"{}\" count=\"{}\">", esc(&node_name), ids[si], s.n_events);
            // the tree, written depth first with an explicit stack (any depth: no recursion); a population that
            // cannot be written takes what is below it along
            #[allow(clippy::too_many_arguments)]
            fn write_children(tree: &GateTree, n: NodeId, axes: &BTreeMap<String, ScaleSpec>, usable: &dyn Fn(&str) -> bool, written: &HashSet<NodeId>, out: &mut String, notes: &mut Vec<String>, label: &str, counts: &[usize]) {
                enum Step {
                    /// Write the `<Subpopulations>` of a node.
                    Kids(NodeId),
                    /// Write one population and, after it, its children.
                    Node(NodeId),
                    /// Closing text; `true` also leaves the population on top of `names`.
                    End(String, bool),
                }
                // names of the populations currently open, so a population's path costs nothing to build
                let mut names: Vec<String> = Vec::new();
                let mut work = vec![Step::Kids(n)];
                while let Some(step) = work.pop() {
                    let k = match step {
                        Step::Kids(p) => {
                            let kids = tree.children(p).map(|c| c.to_vec()).unwrap_or_default();
                            if !kids.is_empty() {
                                out.push_str("<Subpopulations>");
                                work.push(Step::End("</Subpopulations>".into(), false));
                                work.extend(kids.into_iter().rev().map(Step::Node));
                            }
                            continue;
                        }
                        Step::End(text, pop) => {
                            out.push_str(&text);
                            if pop {
                                names.pop();
                            }
                            continue;
                        }
                        Step::Node(k) => k,
                    };
                    let name = tree.name(k).unwrap_or("?");
                    let path = || names.iter().map(String::as_str).chain([name]).collect::<Vec<_>>().join("/");
                    let count = counts.get(k).copied().unwrap_or(0);
                    let open = match tree.kind(k) {
                        Ok(NodeKind::Gate(g)) => {
                            let chans_ok = usable(&g.x_chan) && g.y_chan.as_deref().map_or(true, |y| usable(y));
                            match (chans_ok, gate_xml(g, axes)) {
                                (false, _) => Err(format!("a gate on a channel FlowJo cannot see ({}{})", g.x_chan, g.y_chan.as_deref().map(|y| format!(" x {y}")).unwrap_or_default())),
                                (true, Ok(xml)) => Ok(format!("<Population name=\"{}\" annotation=\"\" owningGroup=\"\" count=\"{count}\"><Gate>{xml}</Gate>", esc(name))),
                                (true, Err(e)) => Err(e),
                            }
                        }
                        Ok(NodeKind::Boolean(e)) => {
                            let flat = |v: &[BoolExpr]| v.iter().map(|x| if let BoolExpr::Ref(r) = x { tree.path(*r).ok().map(|p| p.join("/")) } else { None }).collect::<Option<Vec<_>>>();
                            let (tag, deps) = match e {
                                BoolExpr::And(v) => ("AndNode", flat(v)),
                                BoolExpr::Or(v) => ("OrNode", flat(v)),
                                BoolExpr::Not(x) => ("NotNode", if let BoolExpr::Ref(r) = **x { tree.path(r).ok().map(|p| vec![p.join("/")]) } else { None }),
                                BoolExpr::Ref(r) => ("AndNode", tree.path(*r).ok().map(|p| vec![p.join("/")])),
                            };
                            let refs = expr_refs(e);
                            match deps {
                                Some(_) if refs.iter().any(|r| !written.contains(r)) => Err(format!("it combines {}, which is not written", refs.iter().filter(|r| !written.contains(r)).map(|r| format!("'{}'", tree.path(*r).unwrap_or_default().join("/"))).collect::<Vec<_>>().join(", "))),
                                Some(d) => Ok(format!("<{tag} name=\"{}\" annotation=\"\" owningGroup=\"\" count=\"{count}\"><Dependents>{}</Dependents>", esc(name), d.iter().map(|p| format!("<Dependent name=\"{}\"/>", esc(p))).collect::<String>())),
                                None => Err("a nested Boolean expression has no FlowJo equivalent".into()),
                            }
                        }
                        _ => Err("not a gate".into()),
                    };
                    match open {
                        Ok(head) => {
                            let tag = if head.starts_with("<Population") { "Population" } else { &head[1..head.find(' ').unwrap_or(4)] };
                            let end = format!("</{tag}>");
                            out.push_str(&head);
                            names.push(name.to_string());
                            // popped in reverse: the children, then the closing tag
                            work.push(Step::End(end, true));
                            work.push(Step::Kids(k));
                        }
                        Err(e) => notes.push(format!("{label}: '{}' not written, with what is below it: {e}", path())),
                    }
                }
            }
            let written = writable(tree, &axes, &usable);
            write_children(tree, GateTree::ROOT, &axes, &usable, &written, &mut x, &mut notes, label, &all_counts[si]);
            x.push_str("</SampleNode>\n</Sample>\n");
        }
        x.push_str("</SampleList>\n</Workspace>\n");
        (x, notes)
    }
}

#[cfg(test)]
mod deep_tests {
    use super::*;

    #[test]
    fn a_very_deep_gating_tree_exports_without_recursion() {
        // golden invariant: any depth works; 50,000 levels overflowed the stack when each level recursed
        let mut s = Session::new();
        let ev: Vec<f32> = (0..20).map(|i| i as f32).collect();
        s.add_sample(crate::sample::LoadedSample::synthetic("d.fcs", &["FSC-A"], vec![1024.0], ev));
        let depth = 50_000;
        let mut cur = GateTree::ROOT;
        for i in 0..depth {
            cur = s.states[0].tree.add_gate(cur, &format!("L{i}"), Gate::interval("FSC-A", 0.0, 100.0).unwrap()).unwrap();
        }
        // one population that cannot be written: its note names its full path, built without walking the tree
        s.states[0].tree.add_gate(cur, "Map", Gate::interval("Map-1", 0.0, 1.0).unwrap()).unwrap();
        let (xml, notes) = s.to_wsp();
        assert_eq!(xml.matches("<Population ").count(), depth);
        assert_eq!(xml.matches("</Population>").count(), depth);
        assert_eq!(xml.matches("<Subpopulations>").count(), xml.matches("</Subpopulations>").count());
        let l0 = xml.find("name=\"L0\"").unwrap();
        assert!(xml[l0..].contains("name=\"L1\""), "children nest inside their parent");
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("'L0/L1/L2/") && notes[0].contains(&format!("L{}/Map'", depth - 1)), "{}", &notes[0][notes[0].len().saturating_sub(200)..]);
    }
}

#[cfg(test)]
mod dangling_tests {
    use super::*;

    #[test]
    fn a_boolean_over_a_population_that_is_not_written_is_left_out_and_named() {
        let mut s = Session::new();
        let ev: Vec<f32> = (0..100).flat_map(|i| [i as f32, (i * 3 % 100) as f32]).collect();
        s.add_sample(crate::sample::LoadedSample::synthetic("x.fcs", &["FSC-A", "SSC-A"], vec![1024.0; 2], ev));
        let t = &mut s.states[0].tree;
        let a = t.add_gate(GateTree::ROOT, "A", Gate::interval("FSC-A", 0.0, 50.0).unwrap()).unwrap();
        let picked = t.add_gate(GateTree::ROOT, "Picked", Gate::indexed(vec![1, 2, 3])).unwrap();
        let both = t.add_and(GateTree::ROOT, "A and Picked", &[a, picked]).unwrap();
        t.add_gate(both, "Below", Gate::interval("SSC-A", 0.0, 10.0).unwrap()).unwrap();
        // a Boolean before the gate it uses (under A, combining B written later) is kept
        let b = t.add_gate(GateTree::ROOT, "B", Gate::interval("SSC-A", 0.0, 50.0).unwrap()).unwrap();
        t.add_or(a, "A or B", &[a, b]).unwrap();
        let (xml, notes) = s.to_wsp();
        assert!(!xml.contains("Dependent name=\"Picked\"") && !xml.contains("name=\"A and Picked\"") && !xml.contains("name=\"Below\""), "{xml}");
        assert!(notes.iter().any(|n| n.contains("'A and Picked' not written") && n.contains("'Picked'")), "{notes:?}");
        assert!(xml.contains("<OrNode name=\"A or B\"") && xml.contains("Dependent name=\"B\""), "{xml}");
    }
}
