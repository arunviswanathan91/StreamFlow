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
//! channels, nested Boolean expressions) is skipped and named in the notes.
//!
//! The file is written as FlowJo 10.10 writes its own (plan E2, for FlowJo 11): every node carries a `<Graph>` with
//! its axes, every gate a `gating:id` (and `gating:parent_id` under another gate), and logicle and arcsinh axes are
//! declared as FlowJo's default biex, as FlowJo never writes `transforms:logicle` itself.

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

/// The `file:` URI of a full path, as FlowJo writes it: "file:/C:/data/x.fcs", "file:/Users/me/x.fcs". One slash:
/// after two, the first folder would read as the name of a server.
fn file_uri(path: &str) -> String {
    format!("file:/{}", uri_encode(path.replace('\\', "/").trim_start_matches('/')))
}

#[cfg(test)]
#[test]
fn a_file_uri_has_one_slash_on_every_system() {
    assert_eq!(file_uri(r"C:\My Data\x.fcs"), "file:/C:/My%20Data/x.fcs");
    assert_eq!(file_uri("/Users/me/My Data/x.fcs"), "file:/Users/me/My%20Data/x.fcs");
    let here = std::env::temp_dir().join("x.fcs").display().to_string();
    assert_eq!(sf_gating::wsp::local_uri_path(&file_uri(&here)), Some(here.replace('\\', "/")), "it reads back as the same path");
}

#[cfg(test)]
#[test]
fn file_names_are_percent_encoded_in_the_uri() {
    assert_eq!(uri_encode("C:/My Data/K+T _1.fcs"), "C:/My%20Data/K%2BT%20_1.fcs");
}

fn num(v: f64) -> String {
    format!("{v}")
}

/// FlowJo's own default biexponential, declared for an axis FlowJo would otherwise be given as `transforms:logicle`
/// or has no element for (arcsinh). FlowJo writes biex, never logicle, for its own axes (10.10 workspaces); logicle is
/// reported to stop FlowJo 11 opening the file. Gates are stored in raw units, so the axis display changes, not the
/// gating: a polygon drawn on another scale has its edges subdivided (see `gate_xml`).
fn flowjo_biex(range: f64) -> ScaleSpec {
    ScaleSpec::Biex { neg: 0.0, width: -10.0, pos: 4.42, max: range.max(262_144.0) }
}

/// The FlowJo transform element for an axis scale, as `declared` gives it.
fn transform_xml(chan: &str, s: &ScaleSpec, range: f64) -> String {
    let p = format!("<data-type:parameter data-type:name=\"{}\"/>", esc(chan));
    match s {
        ScaleSpec::Identity => format!("<transforms:linear transforms:minRange=\"0\" transforms:maxRange=\"{}\">{p}</transforms:linear>", num(range.max(1.0))),
        ScaleSpec::Linear { min, max } => format!("<transforms:linear transforms:minRange=\"{}\" transforms:maxRange=\"{}\">{p}</transforms:linear>", num(*min), num(*max)),
        ScaleSpec::Log { offset, decades } => format!("<transforms:log transforms:offset=\"{}\" transforms:decades=\"{}\">{p}</transforms:log>", num(*offset), num(*decades)),
        ScaleSpec::Biex { neg, width, pos, max } => format!("<transforms:biex transforms:length=\"256\" transforms:maxRange=\"{}\" transforms:neg=\"{}\" transforms:width=\"{}\" transforms:pos=\"{}\">{p}</transforms:biex>", num(*max), num(*neg), num(*width), num(*pos)),
        ScaleSpec::Logicle { .. } | ScaleSpec::Hyperlog { .. } | ScaleSpec::Arcsinh { .. } => transform_xml(chan, &flowjo_biex(range), range),
    }
}

/// The scale FlowJo will use for an axis: what the declared transform element reads back as.
fn declared(s: &ScaleSpec, range: f64) -> ScaleSpec {
    match s {
        ScaleSpec::Identity => ScaleSpec::Linear { min: 0.0, max: range.max(1.0) },
        ScaleSpec::Logicle { .. } | ScaleSpec::Hyperlog { .. } | ScaleSpec::Arcsinh { .. } => flowjo_biex(range),
        other => other.clone(),
    }
}

/// The `<Graph>` FlowJo keeps on every node: the plot a double-click opens, on the axes of the node's own gate (a
/// histogram for a 1-D gate). Written as FlowJo 10.10 writes it; FlowJo 11 is reported to refuse nodes without one.
fn graph_xml(x: &str, y: Option<&str>) -> String {
    let kind = if y.is_some() { "Pseudocolor" } else { "Histogram" };
    let traits: String = [("12", "Labels", "plain"), ("14", "LayoutGates", "bold"), ("12", "Numbers", "plain"), ("12", "Legend", "plain")]
        .iter()
        .map(|(size, name, style)| format!("<TextTraits font=\"SansSerif\" size=\"{size}\" name=\"{name}\" style=\"{style}\" color=\"#000000\" background=\"#00ffffff\" just=\"left\"/>"))
        .collect();
    format!(
        "<Graph smoothing=\"0\" backColor=\"#ffffff\" foreColor=\"#000000\" type=\"{kind}\" fast=\"1\"><Axis dimension=\"x\" name=\"{}\" label=\"\" auto=\"auto\"/><Axis dimension=\"y\" name=\"{}\" label=\"\" auto=\"auto\"/><GraphSettings level=\"5%\" smoothingHighResolution=\"1\" contourHighResolution=\"1\" histogramSmoothingCount=\"0\" graphResolution=\"256\" showOutliers=\"0\" drawLargeDots=\"0\" dotsToDraw=\"8000\"/><GraphEnvironment showGrid=\"0\" showAxes=\"tnlTNL\" showGates=\"1\" showFreqOnPlots=\"1\" showGateNameOnPlots=\"1\" showMedians=\"0\" showUncomped=\"0\" addEventParam=\"0\" lastYAxisName=\"\">{traits}<WindowPosition x=\"0\" y=\"0\" width=\"390\" height=\"582\" displayed=\"0\" panelState=\"---\"/></GraphEnvironment></Graph>",
        esc(x),
        esc(y.unwrap_or(""))
    )
}

/// FlowJo's id for a gate (`gating:id`, and `gating:parent_id` on the gates below it): unique within the workspace.
fn gate_id(sample: usize, node: NodeId) -> String {
    format!("ID{}", (sample as u64 + 1) * 10_000_000 + node as u64)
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
        // a percentile or tethered gate is written at the edges it has on this sample (FlowJo recomputes its own kinds;
        // this keeps the population exactly as counted here)
        GateKind::Interval | GateKind::Percentile { .. } | GateKind::Tethered { .. } => Ok(rect(dim(&g.x_chan, Some(rawx(mn(&g.xs))), Some(rawx(mx(&g.xs)))))),
        GateKind::CurlyQuad(_) => Err("a curly quad is not written to FlowJo workspaces yet".into()),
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
        // what was not written, grouped per population and reason: one line for a cluster left out of 90 samples
        let mut skips: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
        // FlowJo's saved count of every population (it recomputes them; they let a reader check the file)
        let all_counts: Vec<Vec<usize>> = (0..self.samples.len()).map(|si| self.evaluation(si).map(|e| e.counts.clone()).unwrap_or_default()).collect();
        let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Workspace xmlns:gating=\"http://www.isac-net.org/std/Gating-ML/v2.0/gating\" xmlns:data-type=\"http://www.isac-net.org/std/Gating-ML/v2.0/datatypes\" xmlns:transforms=\"http://www.isac-net.org/std/Gating-ML/v2.0/transformations\" version=\"20.0\" flowJoVersion=\"10.6.2\" curGroup=\"All Samples\" creator=\"StreamFLOW\">\n");
        let ids: Vec<String> = (1..=self.samples.len()).map(|i| i.to_string()).collect();
        x.push_str("<Groups><GroupNode name=\"All Samples\" annotation=\"\" owningGroup=\"All Samples\"><Group name=\"All Samples\"><SampleRefs>");
        for id in &ids {
            let _ = write!(x, "<SampleRef sampleID=\"{id}\"/>");
        }
        x.push_str("</SampleRefs></Group></GroupNode>");
        // the app's sample groups become FlowJo groups (FR-20: they were dropped); members by sample name
        for g in self.groups.iter().filter(|g| g.name != crate::session::ALL_SAMPLES) {
            let _ = write!(x, "<GroupNode name=\"{}\" annotation=\"\" owningGroup=\"{}\"><Group name=\"{}\"><SampleRefs>", esc(&g.name), esc(&g.name), esc(&g.name));
            for (si, s) in self.samples.iter().enumerate() {
                if g.members.iter().any(|m| m == &s.name) {
                    let _ = write!(x, "<SampleRef sampleID=\"{}\"/>", ids[si]);
                }
            }
            x.push_str("</SampleRefs></Group></GroupNode>");
        }
        x.push_str("</Groups>\n<SampleList>\n");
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
            let uri = s.path.as_ref().map(|p| file_uri(&p.display().to_string())).unwrap_or_else(|| uri_encode(&s.name));
            let _ = write!(x, "<Sample>\n<DataSet uri=\"{}\" sampleID=\"{}\"/>\n", esc(&uri), ids[si]);
            if let Some(c) = &s.comp {
                let n = c.detectors.len();
                // FlowJo's "Acquisition-defined" is the file's own matrix; a computed or edited one keeps its own name (FR-20)
                let from_file = c.source.contains("$SPILL") || c.source.contains("SPILLOVER") || c.source.to_ascii_lowercase().contains("embedded");
                let mname = if from_file { "Acquisition-defined".to_string() } else { format!("StreamFLOW: {}", c.source.chars().take(60).collect::<String>()) };
                let _ = write!(x, "<transforms:spilloverMatrix spectral=\"0\" prefix=\"{COMP_PREFIX}\" name=\"{}\" version=\"FlowJo-10.6.2\" suffix=\"\"><data-type:parameters>", esc(&mname));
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
            let _ = write!(x, "<SampleNode name=\"{}\" annotation=\"\" owningGroup=\"\" expanded=\"1\" sortPriority=\"10\" sampleID=\"{}\" count=\"{}\">", esc(&node_name), ids[si], s.n_events);
            let written = writable(tree, &axes, &usable);
            let first = tree.children(GateTree::ROOT).unwrap_or_default().iter().find_map(|&c| match tree.kind(c) {
                Ok(NodeKind::Gate(g)) if written.contains(&c) => Some((g.x_chan.clone(), g.y_chan.clone())),
                _ => None,
            });
            let (gx, gy) = first.unwrap_or_else(|| (base.first().cloned().unwrap_or_default(), base.get(1).cloned()));
            x.push_str(&graph_xml(&gx, gy.as_deref()));
            // the tree, written depth first with an explicit stack (any depth: no recursion); a population that
            // cannot be written takes what is below it along
            #[allow(clippy::too_many_arguments)]
            fn write_children(tree: &GateTree, n: NodeId, axes: &BTreeMap<String, ScaleSpec>, usable: &dyn Fn(&str) -> bool, written: &HashSet<NodeId>, out: &mut String, skips: &mut BTreeMap<(String, String), Vec<String>>, label: &str, counts: &[usize], si: usize) {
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
                        // an event set (an approved cluster, a rule, a map region, a subsample) is a list of events, which no
                        // FlowJo gate holds; said as such, not as "a gate on a channel FlowJo cannot see ()" (FR-13)
                        Ok(NodeKind::Gate(g)) if matches!(g.kind, GateKind::Indexed(_)) => Err("an event set (a cluster, rule, map region or subsample), which a FlowJo gate cannot hold; export_events writes its events".to_string()),
                        Ok(NodeKind::Gate(g)) => {
                            let chans_ok = usable(&g.x_chan) && g.y_chan.as_deref().map_or(true, |y| usable(y));
                            match (chans_ok, gate_xml(g, axes)) {
                                (false, _) => Err(format!("a gate on a channel FlowJo cannot see ({}{})", g.x_chan, g.y_chan.as_deref().map(|y| format!(" x {y}")).unwrap_or_default())),
                                (true, Ok(xml)) => {
                                    // the gate above it, if that is a gate FlowJo holds (not All Events or a Boolean)
                                    let parent = tree.parent(k).ok().flatten().filter(|p| matches!(tree.kind(*p), Ok(NodeKind::Gate(_))));
                                    let pid = parent.map(|p| format!(" gating:parent_id=\"{}\"", gate_id(si, p))).unwrap_or_default();
                                    Ok(format!("<Population name=\"{}\" annotation=\"\" owningGroup=\"\" expanded=\"1\" sortPriority=\"10\" count=\"{count}\">{}<Gate gating:id=\"{}\"{pid}>{xml}</Gate>", esc(name), graph_xml(&g.x_chan, g.y_chan.as_deref()), gate_id(si, k)))
                                }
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
                        Err(e) => skips.entry((path(), e)).or_default().push(label.to_string()),
                    }
                }
            }
            write_children(tree, GateTree::ROOT, &axes, &usable, &written, &mut x, &mut skips, label, &all_counts[si], si);
            x.push_str("</SampleNode>\n</Sample>\n");
        }
        x.push_str("</SampleList>\n</Workspace>\n");
        let total = self.samples.len();
        for ((path, why), labels) in skips {
            let whom = if labels.len() == 1 {
                labels[0].clone()
            } else if labels.len() == total {
                format!("all {total} samples")
            } else {
                format!("{} samples ({}{})", labels.len(), labels.iter().take(3).cloned().collect::<Vec<_>>().join(", "), if labels.len() > 3 { ", ..." } else { "" })
            };
            notes.push(format!("{whom}: '{path}' not written, with what is below it: {why}"));
        }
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
        // FR-13: the event set says what it is, never an empty "()"
        assert!(notes.iter().any(|n| n.contains("'Picked' not written") && n.contains("an event set")) && !notes.iter().any(|n| n.contains("()")), "{notes:?}");
    }

    #[test]
    fn groups_and_matrix_names_reach_flowjo_and_skips_are_grouped() {
        let mut s = Session::new();
        for name in ["a.fcs", "b.fcs", "c.fcs"] {
            let ev: Vec<f32> = (0..100).flat_map(|i| [i as f32, (i * 3 % 100) as f32]).collect();
            let i = s.add_sample(crate::sample::LoadedSample::synthetic(name, &["FSC-A", "SSC-A"], vec![1024.0; 2], ev));
            s.states[i].tree.add_gate(GateTree::ROOT, "Cluster 1", Gate::indexed(vec![1, 2, 3])).unwrap();
        }
        s.create_group("Stim", &[0, 2]).unwrap();
        let m = crate::sample::CompInfo { detectors: vec!["FSC-A".into(), "SSC-A".into()], spill: vec![1.0, 0.1, 0.0, 1.0], source: "computed from 2 controls".into() };
        s.set_compensation(0, &m, sf_core::compensation::Mode::Standard).unwrap();
        let (xml, notes) = s.to_wsp();
        assert!(xml.contains("<GroupNode name=\"Stim\"") && xml.contains("<Group name=\"Stim\"><SampleRefs><SampleRef sampleID=\"1\"/><SampleRef sampleID=\"3\"/></SampleRefs>"), "{xml}");
        assert!(xml.contains("name=\"StreamFLOW: computed from 2 controls\"") && !xml.contains("Acquisition-defined"), "{xml}");
        assert_eq!(notes.len(), 1, "one line for the same population in every sample: {notes:?}");
        assert!(notes[0].starts_with("all 3 samples: 'Cluster 1' not written"), "{notes:?}");
    }
}

#[cfg(test)]
mod flowjo11_tests {
    use super::*;

    /// Plan E2: the export has the shape FlowJo itself writes: a `<Graph>` on every node, gate ids linking each gate
    /// to the one above, and biex (never logicle) axes; an inverted gate on a logicle axis reads back exactly.
    #[test]
    fn the_export_is_written_as_flowjo_writes_it_and_reads_back_exactly() {
        let mut s = Session::new();
        let mut rng = 7u64;
        let mut r = || {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (rng >> 33) as f32 / (1u64 << 31) as f32
        };
        let ev: Vec<f32> = (0..3000).flat_map(|_| [r() * 200_000.0, r() * 100_000.0, r() * 20_000.0 - 500.0]).collect();
        s.add_sample(crate::sample::LoadedSample::synthetic("x.fcs", &["FSC-A", "SSC-A", "FITC-A"], vec![262_144.0; 3], ev));
        let logicle = ScaleSpec::Logicle { t: 262_144.0, w: 0.5, m: 4.5, a: 0.0 };
        let t = &mut s.states[0].tree;
        let cells = t.add_gate(GateTree::ROOT, "Cells", Gate::polygon("FSC-A", "SSC-A", &[(20_000.0, 5_000.0), (180_000.0, 10_000.0), (150_000.0, 90_000.0)]).unwrap()).unwrap();
        let mut neg = Gate::interval("FITC-A", logicle.build().unwrap().forward(1_000.0), logicle.build().unwrap().forward(30_000.0)).unwrap();
        neg.x_scale = logicle.clone();
        neg.invert = true;
        let not_bright = t.add_gate(cells, "Not bright", neg).unwrap();
        let (xml, notes) = s.to_wsp();
        assert!(notes.is_empty(), "{notes:?}");
        assert!(!xml.contains("transforms:logicle") && xml.contains("<transforms:biex"), "logicle axes are declared as biex");
        assert_eq!(xml.matches("<Graph ").count(), 3, "the sample node and both populations");
        assert!(xml.contains("type=\"Histogram\"") && xml.contains("<Axis dimension=\"x\" name=\"FITC-A\""));
        assert!(xml.contains(&format!("<Gate gating:id=\"{}\" gating:parent_id=\"{}\">", gate_id(0, not_bright), gate_id(0, cells))));
        assert!(xml.contains(&format!("<Gate gating:id=\"{}\">", gate_id(0, cells))));
        assert!(xml.contains("gating:eventsInside=\"0\""));
        sf_core::xml::parse(&xml).expect("well-formed XML");
        // read back into a fresh session holding the same events: every count is the same
        let before: Vec<usize> = [cells, not_bright].iter().map(|&n| s.count(0, n)).collect();
        assert!(before[1] > 0 && before[1] < before[0], "{before:?}");
        let mut b = Session::new();
        b.add_sample(s.samples[0].clone());
        let rep = b.import_wsp(&xml, std::path::Path::new(".")).unwrap();
        assert_eq!(rep.imported.len(), 1, "{:?}", rep.skipped);
        let tb = b.states[0].tree.clone();
        let find = |name: &str| tb.self_and_descendants(GateTree::ROOT).unwrap().into_iter().find(|&k| tb.name(k).ok() == Some(name)).unwrap();
        let after = vec![b.count(0, find("Cells")), b.count(0, find("Not bright"))];
        assert_eq!(after, before);
    }
}
