//! FlowJo workspace (`.wsp`) import: per-sample gating trees, transforms and compensation.
//!
//! FlowJo stores gate coordinates in raw data units and applies the sample's per-parameter transform
//! (linear / log / biex / logicle) to both the events and the gate vertices before testing membership,
//! so the imported tree lives in *transformed* space: each gate's channels are the workspace's display
//! names (`Comp-PE-Cy7-A` for a compensated axis) and [`WspSample::build_view`] produces matching
//! transformed columns from raw events. FlowJo also saves a population `count` for every node, which is
//! kept in [`WspSample::flowjo_counts`] so an import can be checked against FlowJo's own numbers.
//!
//! Ellipses are converted to 128-point polygons as FlowJo itself does (FlowJo stores an ellipse as its two foci
//! and four edge points in a 256 x 256 display space); the conversion follows FlowKit's `WSPEllipsoidGate`
//! (FlowKit, BSD-3-Clause, Copyright (c) 2018 Scott White). Boolean nodes (`AndNode`, `OrNode`, `NotNode`) become
//! Boolean populations once the populations they name exist.
//!
//! Unsupported constructs (`fasinh` axes, an ellipse on an axis without a transform, a Boolean naming a population
//! that is not there, ...) are never guessed: the affected population and its subtree are skipped and named in the
//! warnings.

use crate::{EdgeRule, Gate, GateTree, NodeId};
use sf_core::compensation::{Compensation, Mode};
use sf_core::transforms::Transform;
use sf_core::xml::{self, Element};
use std::collections::{BTreeSet, HashMap};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct WspError(pub String);

impl fmt::Display for WspError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "workspace import: {}", self.0)
    }
}

impl std::error::Error for WspError {}

pub use sf_core::scale::ScaleSpec as TransformSpec;

#[derive(Debug, Clone, PartialEq)]
pub struct CompSpec {
    /// Prefix FlowJo puts on compensated axis names (`Comp-`).
    pub prefix: String,
    pub detectors: Vec<String>,
    /// Row `i` is the spillover of detector `i` into every detector (row-major `n x n`).
    pub spill: Vec<f64>,
}

#[derive(Debug, Clone)]
pub struct WspSample {
    pub name: String,
    /// File name (not path) of the FCS file, URL-decoded from the workspace's `DataSet uri`.
    pub file_name: Option<String>,
    /// The full local path FlowJo recorded (`DataSet uri="file:/C:/..."`), when it is a plain absolute path on a local
    /// drive: no network share, no `..`, no device path. The importer tries it after the workspace's own folder, and
    /// the agent-folder rules still decide whether it may be opened.
    pub uri_path: Option<String>,
    pub comp: Option<CompSpec>,
    pub transforms: HashMap<String, TransformSpec>,
    pub tree: GateTree,
    /// FlowJo's saved event count per population (the root holds the sample's total).
    pub flowjo_counts: HashMap<NodeId, u64>,
    /// Populations whose gate FlowJo generated itself (`userDefined="0"`, e.g. its automatic "Size" gate).
    pub auto_gates: BTreeSet<NodeId>,
    pub warnings: Vec<String>,
}

fn num(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Percent-decoding of a URI segment. Works on bytes (a `%` followed by non-ASCII must not slice a
/// `str` mid-character) and decodes a `%XX` at the very end of the input.
fn url_decode(s: &str) -> String {
    fn hex(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The bare file name of a workspace-stored file reference: the last segment after either kind of
/// path separator (FlowJo writes `/`, a decoded `%5C` or a Windows sample name can hold `\`), never
/// a directory, drive or `..`. `None` when nothing usable is left.
pub fn bare_file_name(s: &str) -> Option<String> {
    let last = s.rsplit(['/', '\\']).next().unwrap_or(s);
    // A drive-relative `C:name` or an NTFS stream `name:stream` is not a plain file name.
    let last = last.rsplit(':').next().unwrap_or(last).trim();
    if last.is_empty() || last == "." || last == ".." {
        None
    } else {
        Some(last.to_string())
    }
}

/// The local absolute path in a `file:` URI, or None: "file:/C:/data/x.fcs", "file:///C:/data/x.fcs" and
/// "file:/Users/me/x.fcs" (macOS) give a path; a network share ("file://server/...", a decoded "\\server"), a
/// relative path, any ".." part or a device path ("\\?\\", "\\.\\") give None.
pub fn local_uri_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file:")?;
    // "file://host/path" names a host unless the host is empty ("file:///C:/...")
    let rest = match rest.strip_prefix("//") {
        Some(r) if r.starts_with('/') => r,
        Some(_) => return None,
        None => rest,
    };
    let p = url_decode(rest);
    if p.contains('\0') || p.starts_with("//") || p.starts_with("\\\\") {
        return None;
    }
    let b = p.as_bytes();
    // "/C:/x" -> "C:/x"; a drive path, or an absolute POSIX path
    let p = if b.len() > 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' && (b[3] == b'/' || b[3] == b'\\') { p[1..].to_string() } else { p };
    let b = p.as_bytes();
    let drive = b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\');
    if !(drive || (cfg!(not(windows)) && p.starts_with('/'))) {
        return None;
    }
    if p.split(['/', '\\']).any(|part| part == ".." || part == ".") || p.chars().skip(2).any(|c| c == ':') {
        return None;
    }
    Some(p)
}

fn parse_transforms(el: &Element, warnings: &mut Vec<String>) -> (HashMap<String, TransformSpec>, BTreeSet<String>) {
    let mut out = HashMap::new();
    let mut unusable = BTreeSet::new();
    for x in &el.children {
        let Some(param) = x.child("parameter").and_then(|p| p.attr("name")) else { continue };
        let f = |k: &str| x.attr(k).and_then(num);
        let spec = match x.name.as_str() {
            "linear" => f("minRange").zip(f("maxRange")).map(|(min, max)| TransformSpec::Linear { min, max }),
            "log" => f("offset").zip(f("decades")).map(|(offset, decades)| TransformSpec::Log { offset, decades }),
            "biex" => match (f("neg"), f("width"), f("pos"), f("maxRange")) {
                (Some(neg), Some(width), Some(pos), Some(max)) => Some(TransformSpec::Biex { neg, width, pos, max }),
                _ => None,
            },
            "logicle" => match (f("T"), f("W"), f("M"), f("A")) {
                (Some(t), Some(w), Some(m), Some(a)) => Some(TransformSpec::Logicle { t, w, m, a }),
                _ => None,
            },
            other => {
                warnings.push(format!("axis '{param}': transform type '{other}' is not supported (gates on it are skipped)"));
                unusable.insert(param.to_string());
                continue;
            }
        };
        match spec {
            Some(s) => {
                out.insert(param.to_string(), s);
            }
            None => {
                unusable.insert(param.to_string());
                warnings.push(format!("axis '{param}': incomplete {} transform parameters", x.name));
            }
        }
    }
    (out, unusable)
}

/// Largest compensation matrix a workspace may declare.
pub const MAX_COMP_DETECTORS: usize = 1024;

fn parse_comp(m: &Element) -> Result<CompSpec, String> {
    let prefix = m.attr("prefix").unwrap_or("Comp-").to_string();
    let detectors: Vec<String> = match m.child("parameters") {
        Some(p) => p.children_named("parameter").filter_map(|e| e.attr("name")).map(str::to_string).collect(),
        None => m.children_named("spillover").filter_map(|e| e.attr("parameter")).map(str::to_string).collect(),
    };
    let n = detectors.len();
    if n == 0 {
        return Err("compensation matrix has no parameters".into());
    }
    // Real cytometers have well under 100 detectors (spectral ones a few hundred); the bound keeps a
    // hostile file from asking for an n x n allocation of terabytes.
    if n > MAX_COMP_DETECTORS {
        return Err(format!("compensation matrix has {n} parameters (at most {MAX_COMP_DETECTORS} are supported)"));
    }
    // Every cell must be given by its own <coefficient>, so the file has to be at least that large.
    let given: usize = m.children_named("spillover").map(|r| r.children_named("coefficient").count()).sum();
    let cells = n.checked_mul(n).ok_or("compensation matrix is too large")?;
    if given < cells {
        return Err("compensation matrix is incomplete".into());
    }
    let index: HashMap<&str, usize> = detectors.iter().enumerate().map(|(k, d)| (d.as_str(), k)).collect();
    let mut spill = vec![f64::NAN; cells];
    for row in m.children_named("spillover") {
        let rp = row.attr("parameter").ok_or("spillover row without a parameter")?;
        let i = *index.get(rp).ok_or_else(|| format!("spillover row '{rp}' is not a matrix parameter"))?;
        for c in row.children_named("coefficient") {
            let cp = c.attr("parameter").ok_or("coefficient without a parameter")?;
            let j = *index.get(cp).ok_or_else(|| format!("coefficient column '{cp}' is not a matrix parameter"))?;
            spill[i * n + j] = c.attr("value").and_then(num).ok_or_else(|| format!("bad coefficient {rp}/{cp}"))?;
        }
    }
    if spill.iter().any(|v| v.is_nan()) {
        return Err("compensation matrix is incomplete".into());
    }
    Ok(CompSpec { prefix, detectors, spill })
}

struct Ctx<'a> {
    transforms: &'a HashMap<String, TransformSpec>,
    /// Axes whose FlowJo transform we cannot reproduce; a gate on one is refused, never guessed.
    unusable: &'a BTreeSet<String>,
    built: HashMap<String, Box<dyn Transform>>,
}

impl Ctx<'_> {
    fn xf(&mut self, axis: &str) -> Result<Option<&dyn Transform>, String> {
        if self.unusable.contains(axis) {
            return Err(format!("axis '{axis}' uses a transform that is not supported"));
        }
        if !self.built.contains_key(axis) {
            match self.transforms.get(axis) {
                Some(spec) => {
                    let t = spec.build().map_err(|e| format!("axis '{axis}': {e}"))?;
                    self.built.insert(axis.to_string(), t);
                }
                None => return Ok(None),
            }
        }
        Ok(self.built.get(axis).map(|b| b.as_ref()))
    }
}

fn dim_name(d: &Element) -> Option<String> {
    d.child("fcs-dimension").and_then(|f| f.attr("name")).map(str::to_string)
}

/// The points of a FlowJo ellipse (foci and the 4 edge points, in its 0..256 display bins) as a closed polygon of
/// `n` points in the axes' 0..1 transformed fraction. After FlowKit's `convert_to_polygon_gate`: the ellipse is
/// rotated so its foci lie on the x axis; the semi-major axis is the larger extent of the first major / minor edge
/// point; the semi-minor axis comes from the foci (FlowJo's stored minor point is unreliable). The major axis lies
/// along the edge point that gave it. FlowKit 1.3.2 takes the orientation from the FIRST edge point whichever is the
/// major one; that is the same when FlowJo lists the major pair first (as its developers say it does), and when the
/// second pair is the major one it would draw the ellipse turned by 90° across its own foci, so here it follows the
/// point that is actually the major axis.
pub fn ellipse_polygon(foci: [(f64, f64); 2], edges: &[(f64, f64)], n: usize) -> Result<Vec<(f64, f64)>, String> {
    if edges.len() < 4 {
        return Err("a FlowJo ellipse needs 4 edge points".into());
    }
    let f = [(foci[0].0 / 256.0, foci[0].1 / 256.0), (foci[1].0 / 256.0, foci[1].1 / 256.0)];
    let c = ((f[0].0 + f[1].0) / 2.0, (f[0].1 + f[1].1) / 2.0);
    let (dx, dy) = (f[1].0 - f[0].0, f[1].1 - f[0].1);
    let theta = if dx == 0.0 && dy == 0.0 { 0.0 } else if dx == 0.0 { std::f64::consts::FRAC_PI_2 } else { (dy / dx).atan() };
    let (cs, sn) = (theta.cos(), theta.sin());
    // a point times [[cos, -sin], [sin, cos]]: a rotation by -theta about the centre
    let rot = |p: (f64, f64)| {
        let (x, y) = (p.0 - c.0, p.1 - c.1);
        (x * cs + y * sn, -x * sn + y * cs)
    };
    let focus = rot(f[0]);
    let (r1, r3) = (rot((edges[0].0 / 256.0, edges[0].1 / 256.0)), rot((edges[2].0 / 256.0, edges[2].1 / 256.0)));
    let (r1, r3) = ((r1.0.abs(), r1.1.abs()), (r3.0.abs(), r3.1.abs()));
    let argmax = |p: (f64, f64)| if p.1 > p.0 { 1 } else { 0 };
    let (p1, p3) = (argmax(r1), argmax(r3));
    if p1 == p3 {
        return Err("cannot tell the major axis of the ellipse".into());
    }
    let (v1, v3) = (if p1 == 0 { r1.0 } else { r1.1 }, if p3 == 0 { r3.0 } else { r3.1 });
    let a = v1.max(v3);
    // which axis (of the rotated frame) the major one lies on: that of the point that gave `a`
    let major = if v1 >= v3 { p1 } else { p3 };
    if !(a > 0.0) {
        return Err("the ellipse has no size".into());
    }
    let b2 = a * a - focus.0 * focus.0;
    if b2 < -1e-6 * a * a {
        return Err("the ellipse's focus lies outside it".into());
    }
    let b = b2.max(0.0).sqrt();
    Ok((0..n)
        .map(|i| {
            let t = std::f64::consts::TAU * i as f64 / n as f64;
            let (x, y) = if major == 0 { (a * t.cos(), b * t.sin()) } else { (b * t.cos(), a * t.sin()) };
            // back: a rotation by +theta, then the centre
            (x * cs - y * sn + c.0, x * sn + y * cs + c.1)
        })
        .collect())
}

fn vertex(v: &Element) -> Result<(f64, f64), String> {
    let c: Vec<f64> = v.children_named("coordinate").map(|c| c.attr("value").and_then(num).ok_or("bad vertex coordinate")).collect::<Result<_, _>>()?;
    match c.as_slice() {
        [x, y] => Ok((*x, *y)),
        _ => Err("vertex needs 2 coordinates".into()),
    }
}

/// Convert one FlowJo `<Gate>` element into a gate in transformed space.
fn convert_gate(g: &Element, ctx: &mut Ctx) -> Result<Gate, String> {
    let shape = g.children.iter().find(|c| c.name.ends_with("Gate")).ok_or("no gate shape")?;
    let dims: Vec<Element> = shape.children_named("dimension").cloned().collect();
    match shape.name.as_str() {
        "PolygonGate" => {
            if dims.len() != 2 {
                return Err(format!("polygon needs 2 dimensions (got {})", dims.len()));
            }
            let names = [dim_name(&dims[0]).ok_or("polygon dimension without a name")?, dim_name(&dims[1]).ok_or("polygon dimension without a name")?];
            let mut verts = Vec::new();
            for v in shape.children_named("vertex") {
                let c: Vec<f64> = v.children_named("coordinate").map(|c| c.attr("value").and_then(num).ok_or("bad vertex coordinate")).collect::<Result<_, _>>()?;
                if c.len() != 2 {
                    return Err("vertex needs 2 coordinates".into());
                }
                verts.push((c[0], c[1]));
            }
            let mut out = Vec::with_capacity(verts.len());
            for (x, y) in verts {
                let tx = match ctx.xf(&names[0])? {
                    Some(t) => t.forward(x),
                    None => x,
                };
                let ty = match ctx.xf(&names[1])? {
                    Some(t) => t.forward(y),
                    None => y,
                };
                out.push((tx, ty));
            }
            let mut gate = Gate::polygon(&names[0], &names[1], &out).map_err(|e| e.to_string())?;
            if shape.attr("eventsInside") == Some("0") {
                gate = gate.inverted();
            }
            Ok(gate)
        }
        "RectangleGate" => {
            let open = 1e300;
            let mut axes = Vec::new();
            for d in &dims {
                let name = dim_name(d).ok_or("rectangle dimension without a name")?;
                let t = ctx.xf(&name)?;
                let tf = |v: Option<f64>, default: f64| match v {
                    Some(v) => t.map_or(v, |t| t.forward(v)),
                    None => default,
                };
                let edge = |key: &str| match d.attr(key) {
                    None => Ok(None),
                    Some(v) => num(v).map(Some).ok_or_else(|| format!("a rectangle's {key} is '{v}', not a number")),
                };
                let (lo, hi) = (tf(edge("min")?, -open), tf(edge("max")?, open));
                axes.push((name, lo, hi));
            }
            let mut gate = match axes.len() {
                1 => Gate::interval(&axes[0].0, axes[0].1, axes[0].2),
                2 => Gate::rectangle(&axes[0].0, &axes[1].0, axes[0].1, axes[0].2, axes[1].1, axes[1].2),
                n => return Err(format!("rectangle needs 1 or 2 dimensions (got {n})")),
            }
            .map_err(|e| e.to_string())?
            .with_edges(EdgeRule::HalfOpen);
            if shape.attr("eventsInside") == Some("0") {
                gate = gate.inverted();
            }
            Ok(gate)
        }
        "EllipsoidGate" => {
            if dims.len() != 2 {
                return Err(format!("ellipse needs 2 dimensions (got {})", dims.len()));
            }
            let names = [dim_name(&dims[0]).ok_or("ellipse dimension without a name")?, dim_name(&dims[1]).ok_or("ellipse dimension without a name")?];
            // the display scale of each axis: 0..1 of its transform (0..4096 for FlowJo's biex)
            let mut scale = [1.0; 2];
            for (k, n) in names.iter().enumerate() {
                if ctx.xf(n)?.is_none() {
                    return Err(format!("ellipse on '{n}', an axis without a transform: its display scale is unknown"));
                }
                if matches!(ctx.transforms.get(n), Some(TransformSpec::Biex { .. })) {
                    scale[k] = 4096.0;
                }
            }
            let foci: Vec<(f64, f64)> = shape.child("foci").ok_or("ellipse without foci")?.children_named("vertex").map(vertex).collect::<Result<_, _>>()?;
            let edges: Vec<(f64, f64)> = shape.child("edge").ok_or("ellipse without edge points")?.children_named("vertex").map(vertex).collect::<Result<_, _>>()?;
            if foci.len() < 2 {
                return Err("ellipse needs 2 foci".into());
            }
            let pts: Vec<(f64, f64)> = ellipse_polygon([foci[0], foci[1]], &edges, 128)?.into_iter().map(|(x, y)| (x * scale[0], y * scale[1])).collect();
            let mut gate = Gate::polygon(&names[0], &names[1], &pts).map_err(|e| e.to_string())?;
            if shape.attr("eventsInside") == Some("0") {
                gate = gate.inverted();
            }
            Ok(gate)
        }
        other => Err(format!("{other} is not supported")),
    }
}

/// A FlowJo Boolean node's operands: the populations named in its `Dependents` (paths from the top, `/`-separated).
fn boolean_operands(el: &Element, tree: &GateTree) -> Result<Option<Vec<NodeId>>, String> {
    let deps: Vec<String> = el.child("Dependents").map(|d| d.children_named("Dependent").filter_map(|x| x.attr("name").map(str::to_string)).collect()).unwrap_or_default();
    if deps.is_empty() {
        return Err("Boolean node without dependents".into());
    }
    let mut ids = Vec::new();
    for d in &deps {
        let path: Vec<&str> = d.split('/').filter(|p| !p.is_empty()).collect();
        match tree.find(&path) {
            Some(n) => ids.push(n),
            None => return Ok(None), // not imported (yet)
        }
    }
    Ok(Some(ids))
}

/// Walk a `SampleNode`/`Population` subtree iteratively (depth must never matter).
fn import_tree(sample_node: &Element, ctx: &mut Ctx, warnings: &mut Vec<String>) -> (GateTree, HashMap<NodeId, u64>, BTreeSet<NodeId>) {
    let mut tree = GateTree::new("All Events");
    let mut counts = HashMap::new();
    let mut auto = BTreeSet::new();
    if let Some(c) = sample_node.attr("count").and_then(|c| c.parse::<u64>().ok()) {
        counts.insert(GateTree::ROOT, c);
    }
    let mut stack: Vec<(&Element, NodeId)> = vec![(sample_node, GateTree::ROOT)];
    // Boolean nodes wait until every population they name is in the tree
    let mut pending: Vec<(&Element, NodeId)> = Vec::new();
    loop {
    while let Some((node, id)) = stack.pop() {
        let Some(subs) = node.child("Subpopulations") else { continue };
        for child in &subs.children {
            if matches!(child.name.as_str(), "AndNode" | "OrNode" | "NotNode") {
                pending.push((child, id));
                continue;
            }
            if child.name != "Population" {
                warnings.push(format!("'{}': {} nodes are not supported (skipped with their subtree)", child.attr("name").unwrap_or("?"), child.name));
                continue;
            }
            let name = child.attr("name").unwrap_or("").to_string();
            let Some(gate_el) = child.child("Gate") else {
                warnings.push(format!("population '{name}' has no gate (skipped with its subtree)"));
                continue;
            };
            let gate = match convert_gate(gate_el, ctx) {
                Ok(g) => g,
                Err(e) => {
                    warnings.push(format!("population '{name}': {e} (skipped with its subtree)"));
                    continue;
                }
            };
            match tree.add_gate(id, &name, gate) {
                Ok(nid) => {
                    if gate_el.children.iter().any(|s| s.attr("userDefined") == Some("0")) {
                        auto.insert(nid);
                    }
                    if let Some(c) = child.attr("count").and_then(|c| c.parse::<u64>().ok()) {
                        counts.insert(nid, c);
                    }
                    stack.push((child, nid));
                }
                Err(e) => warnings.push(format!("population '{name}': {e} (skipped with its subtree)")),
            }
        }
    }
    let mut waiting = Vec::new();
    let mut progressed = false;
    for (el, parent) in std::mem::take(&mut pending) {
        let name = el.attr("name").unwrap_or("").to_string();
        match boolean_operands(el, &tree) {
            Ok(Some(ids)) => {
                let r = match el.name.as_str() {
                    "AndNode" => tree.add_and(parent, &name, &ids),
                    "OrNode" => tree.add_or(parent, &name, &ids),
                    _ if ids.len() == 1 => tree.add_not(parent, &name, ids[0]),
                    _ => {
                        warnings.push(format!("'{name}': a NotNode names {} populations (skipped with its subtree)", ids.len()));
                        continue;
                    }
                };
                match r {
                    Ok(nid) => {
                        if let Some(c) = el.attr("count").and_then(|c| c.parse::<u64>().ok()) {
                            counts.insert(nid, c);
                        }
                        stack.push((el, nid));
                        progressed = true;
                    }
                    Err(e) => warnings.push(format!("'{name}': {e} (skipped with its subtree)")),
                }
            }
            Ok(None) => waiting.push((el, parent)),
            Err(e) => warnings.push(format!("'{name}': {e} (skipped with its subtree)")),
        }
    }
    pending = waiting;
    if stack.is_empty() && (!progressed || pending.is_empty()) {
        for (el, _) in &pending {
            warnings.push(format!("'{}': {} names a population that was not imported (skipped with its subtree)", el.attr("name").unwrap_or("?"), el.name));
        }
        break;
    }
    }
    (tree, counts, auto)
}

/// Import every sample in a workspace. Returns the samples plus workspace-level warnings.
pub fn parse_wsp(text: &str) -> Result<Vec<WspSample>, WspError> {
    let root = xml::parse(text).map_err(|e| WspError(e.to_string()))?;
    if root.name != "Workspace" {
        return Err(WspError(format!("not a FlowJo workspace (root element is <{}>)", root.name)));
    }
    let list = root.child("SampleList").ok_or_else(|| WspError("workspace has no SampleList".into()))?;
    let mut out = Vec::new();
    for sample in list.children_named("Sample") {
        let mut warnings = Vec::new();
        let file_name = sample
            .child("DataSet")
            .and_then(|d| d.attr("uri"))
            .and_then(|u| bare_file_name(&url_decode(u.rsplit('/').next().unwrap_or(u))));
        let uri_path = sample.child("DataSet").and_then(|d| d.attr("uri")).and_then(local_uri_path);
        let Some(node) = sample.child("SampleNode") else {
            // kept as a sample without gates, so its warning is seen
            warnings.push("the sample has no gates in the file (no SampleNode)".to_string());
            let name = file_name.clone().unwrap_or_default();
            out.push(WspSample { name, file_name, uri_path, comp: None, transforms: HashMap::new(), tree: GateTree::new("All Events"), flowjo_counts: HashMap::new(), auto_gates: BTreeSet::new(), warnings });
            continue;
        };
        let name = node.attr("name").unwrap_or("").to_string();
        let (transforms, unusable) = sample.child("Transformations").map(|t| parse_transforms(t, &mut warnings)).unwrap_or_default();
        let comp = match sample.child("spilloverMatrix") {
            Some(m) => match parse_comp(m) {
                Ok(c) => Some(c),
                Err(e) => {
                    warnings.push(format!("compensation: {e}"));
                    None
                }
            },
            None => None,
        };
        let mut ctx = Ctx { transforms: &transforms, unusable: &unusable, built: HashMap::new() };
        let (tree, flowjo_counts, auto_gates) = import_tree(node, &mut ctx, &mut warnings);
        out.push(WspSample { name, file_name, uri_path, comp, transforms: transforms.clone(), tree, flowjo_counts, auto_gates, warnings });
    }
    Ok(out)
}

impl WspSample {
    /// Channel names used by the imported gates.
    pub fn gate_channels(&self) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        for id in self.tree.self_and_descendants(GateTree::ROOT).unwrap() {
            if let Ok(crate::NodeKind::Gate(g)) = self.tree.kind(id) {
                set.insert(g.x_chan.clone());
                if let Some(y) = &g.y_chan {
                    set.insert(y.clone());
                }
            }
        }
        set
    }

    /// Transformed (and, for `Comp-` axes, compensated) columns for every channel the gates use, ready
    /// for [`crate::EventView`]. `events` is row-major `f32` with `channels` as column names.
    pub fn build_view(&self, events: &[f32], channels: &[String]) -> Result<(Vec<f32>, Vec<String>), String> {
        let n_cols = channels.len();
        if n_cols == 0 || events.len() % n_cols != 0 {
            return Err("event matrix does not match its channel list".into());
        }
        let n = events.len() / n_cols;
        let comped = match &self.comp {
            Some(c) => {
                let cols: Vec<usize> = c
                    .detectors
                    .iter()
                    .map(|d| channels.iter().position(|ch| ch == d).ok_or_else(|| format!("compensation detector '{d}' is not in the data file")))
                    .collect::<Result<_, _>>()?;
                let comp = Compensation::new(c.detectors.clone(), c.spill.clone()).map_err(|e| e.to_string())?;
                let mut copy = events.to_vec();
                comp.apply(&mut copy, n_cols, &cols, Mode::Standard).map_err(|e| e.to_string())?;
                Some(copy)
            }
            None => None,
        };
        let names: Vec<String> = self.gate_channels().into_iter().collect();
        let mut view = vec![0f32; n * names.len()];
        for (k, axis) in names.iter().enumerate() {
            let (source, use_comp) = match &self.comp {
                Some(c) if axis.starts_with(&c.prefix) => (&axis[c.prefix.len()..], true),
                _ => (axis.as_str(), false),
            };
            let col = channels.iter().position(|ch| ch == source).ok_or_else(|| format!("axis '{axis}': channel '{source}' is not in the data file"))?;
            let data = if use_comp { comped.as_ref().expect("prefix implies a matrix") } else { events };
            let xf = match self.transforms.get(axis) {
                Some(spec) => Some(spec.build().map_err(|e| format!("axis '{axis}': {e}"))?),
                None => None,
            };
            for r in 0..n {
                let v = data[r * n_cols + col] as f64;
                view[r * names.len() + k] = match &xf {
                    Some(t) => t.forward(v) as f32,
                    None => v as f32,
                };
            }
        }
        Ok((view, names))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_decode_never_panics_and_decodes_at_the_end() {
        assert_eq!(url_decode("%a\u{20ac}"), "%a\u{20ac}");
        assert_eq!(url_decode("%\u{20ac}x"), "%\u{20ac}x");
        assert_eq!(url_decode("a%41"), "aA");
        assert_eq!(url_decode("%41"), "A");
        assert_eq!(url_decode("a%4"), "a%4");
        assert_eq!(url_decode("%"), "%");
        assert_eq!(url_decode("x%20y.fcs"), "x y.fcs");
        assert_eq!(url_decode("%e2%82%ac"), "\u{20ac}");
    }

    #[test]
    fn bare_file_name_drops_every_directory_part() {
        assert_eq!(bare_file_name("a.fcs").as_deref(), Some("a.fcs"));
        assert_eq!(bare_file_name(r"\\attacker\share\x.fcs").as_deref(), Some("x.fcs"));
        assert_eq!(bare_file_name("C:/data/x.fcs").as_deref(), Some("x.fcs"));
        assert_eq!(bare_file_name("C:x.fcs").as_deref(), Some("x.fcs"));
        assert_eq!(bare_file_name(".."), None);
        assert_eq!(bare_file_name("dir/"), None);
    }

    #[test]
    fn only_a_plain_local_path_in_a_uri_is_kept() {
        assert_eq!(local_uri_path("file:/C:/data/run%201/x.fcs").as_deref(), Some("C:/data/run 1/x.fcs"));
        assert_eq!(local_uri_path("file:///D:/x.fcs").as_deref(), Some("D:/x.fcs"));
        // a Mac's or Linux's path is a path only there
        for uri in ["file:/Users/me/run%201/x.fcs", "file:///Users/me/run%201/x.fcs"] {
            assert_eq!(local_uri_path(uri).as_deref(), if cfg!(windows) { None } else { Some("/Users/me/run 1/x.fcs") }, "{uri}");
        }
        for bad in ["file://server/share/x.fcs", "file:%5C%5Cserver%5Cshare%5Cx.fcs", "file:/C:/a/../b/x.fcs", "file:x.fcs", "http://h/x.fcs", "file:/C:/x.fcs:stream", "file:%2F%2Fserver/x.fcs"] {
            assert_eq!(local_uri_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn decoded_backslash_in_a_uri_cannot_reach_another_folder() {
        let ws = r#"<Workspace><SampleList><Sample><DataSet uri="file:%5C%5Cattacker%5Cshare%5Cx.fcs"/><SampleNode name="s" count="1"/></Sample></SampleList></Workspace>"#;
        let s = parse_wsp(ws).unwrap();
        assert_eq!(s[0].file_name.as_deref(), Some("x.fcs"));
    }

    fn comp_ws(n: usize) -> String {
        let mut ws = String::from("<Workspace><SampleList><Sample><spilloverMatrix><parameters>");
        for k in 0..n {
            ws.push_str(&format!("<parameter name=\"P{k}\"/>"));
        }
        ws.push_str(r#"</parameters></spilloverMatrix><SampleNode name="s" count="1"/></Sample></SampleList></Workspace>"#);
        ws
    }

    #[test]
    fn huge_compensation_matrix_is_refused_without_allocating() {
        let s = parse_wsp(&comp_ws(200_000)).unwrap();
        assert!(s[0].comp.is_none());
        assert!(s[0].warnings.iter().any(|w| w.contains("at most")), "{:?}", s[0].warnings);
        // Under the bound but with too few coefficients: refused before the n x n allocation.
        let s = parse_wsp(&comp_ws(1000)).unwrap();
        assert!(s[0].comp.is_none());
        assert!(s[0].warnings.iter().any(|w| w.contains("incomplete")), "{:?}", s[0].warnings);
    }
}

#[cfg(test)]
mod ellipse_tests {
    use super::ellipse_polygon;

    /// Largest distance of the points from the centre along x and along y.
    fn extents(p: &[(f64, f64)], c: (f64, f64)) -> (f64, f64) {
        p.iter().fold((0.0_f64, 0.0_f64), |m, q| (m.0.max((q.0 - c.0).abs()), m.1.max((q.1 - c.1).abs())))
    }

    #[test]
    fn the_major_axis_follows_the_edge_point_that_is_the_major_one_in_either_order() {
        // foci on a horizontal line around (128, 128), 28 bins either side; major semi-axis 40 bins along x
        let foci = [(100.0, 128.0), (156.0, 128.0)];
        let (major, minor) = ([(168.0, 128.0), (88.0, 128.0)], [(128.0, 150.0), (128.0, 106.0)]);
        let c = (0.5, 0.5);
        let b = (40.0f64 * 40.0 - 28.0 * 28.0).sqrt() / 256.0;
        // FlowJo's documented order (major pair first): what FlowKit gives
        let first = ellipse_polygon(foci, &[major[0], major[1], minor[0], minor[1]], 128).unwrap();
        let (ex, ey) = extents(&first, c);
        assert!((ex - 40.0 / 256.0).abs() < 1e-12 && (ey - b).abs() < 1e-12, "{ex} {ey}");
        // the minor pair first: the same ellipse, along its foci (not turned by 90 degrees)
        let second = ellipse_polygon(foci, &[minor[0], minor[1], major[0], major[1]], 128).unwrap();
        let (sx, sy) = extents(&second, c);
        assert!((sx - ex).abs() < 1e-12 && (sy - ey).abs() < 1e-12, "{sx} {sy} vs {ex} {ey}");
        // and a tilted one (foci on a 45 degree line): both orders give the same polygon
        let r = |x: f64, y: f64| (128.0 + (x - y) / 2f64.sqrt(), 128.0 + (x + y) / 2f64.sqrt());
        let tf = [r(-28.0, 0.0), r(28.0, 0.0)];
        let (tmaj, tmin) = ([r(40.0, 0.0), r(-40.0, 0.0)], [r(0.0, 22.0), r(0.0, -22.0)]);
        let a1 = ellipse_polygon(tf, &[tmaj[0], tmaj[1], tmin[0], tmin[1]], 64).unwrap();
        let a2 = ellipse_polygon(tf, &[tmin[0], tmin[1], tmaj[0], tmaj[1]], 64).unwrap();
        assert!(a1.iter().zip(&a2).all(|(p, q)| (p.0 - q.0).abs() < 1e-9 && (p.1 - q.1).abs() < 1e-9));
    }
}
