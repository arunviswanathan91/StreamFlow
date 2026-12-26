//! GatingML 2.0 import (plan E10): gates, their hierarchy, Boolean gates and the transformations the gates are
//! drawn on, read from the ISAC standard (Spidlen et al., Cytometry A 2015;87(7):683-7), so a strategy written by
//! FlowKit, Cytobank or FCS Express can be applied here.
//!
//! What is read, and how exactly:
//!
//! * **Rectangle gates** (one or two dimensions) are taken back to raw data units through the exact inverse of
//!   their transformation. Every GatingML transformation is increasing, so `min <= f(x) < max` is
//!   `f^-1(min) <= x < f^-1(max)`: the gate keeps its half-open edges and selects the same events.
//! * **Polygon and ellipsoid gates** keep their transformation as the gate's scale: `flin` is a linear scale,
//!   `logicle` the logicle scale, `hyperlog` the hyperlog scale (`sf_core::hyperlog`), `flog` the log scale, and
//!   `fasinh` an arcsinh scale whose coordinates are mapped
//!   by the affine step between the two (an affine map keeps straight edges straight and ellipses elliptical, so
//!   this is exact). `flog` differs from GatingML only below `T * 10^-M` (the log scale holds there at its floor;
//!   GatingML's log is undefined at and below zero), where a gate rarely reaches.
//! * **Boolean gates** (`and`, `or`, `not`, operands optionally complemented) become Boolean populations.
//! * `compensation-ref="uncompensated"` reads the channel as it is; `"FCS"` reads the compensated channel (the
//!   file's own `$SPILLOVER`), named with `comp_prefix`.
//!
//! Anything else (ratio and other derived dimensions, quadrant gates, compensation by a matrix defined
//! in the file, gates of more than two dimensions) is not approximated: the gate, and what lies below it, is left
//! out and named in the notes.

use crate::{BoolExpr, Gate, GateTree, NodeId};
use sf_core::scale::ScaleSpec;
use sf_core::xml::Element;
use std::collections::HashMap;

/// An imported strategy: the gates as a tree (names are the GatingML ids) and what could not be imported.
pub struct Import {
    pub tree: GateTree,
    pub notes: Vec<String>,
}

/// A GatingML transformation.
#[derive(Debug, Clone, PartialEq)]
enum Tf {
    Flin { t: f64, a: f64 },
    Flog { t: f64, m: f64 },
    Fasinh { t: f64, m: f64, a: f64 },
    Logicle { t: f64, w: f64, m: f64, a: f64 },
    Hyperlog { t: f64, w: f64, m: f64, a: f64 },
}

const LN10: f64 = std::f64::consts::LN_10;
/// Unbounded edges: finite (gates must be), and far beyond any data value.
const FAR: f64 = 1e300;

impl Tf {
    /// Raw value whose transformed value is `y` (GatingML 2.0 section 6 definitions).
    fn inverse(&self, y: f64) -> Result<f64, String> {
        Ok(match *self {
            Tf::Flin { t, a } => y * (t + a) - a,
            Tf::Flog { t, m } => t * 10f64.powf((y - 1.0) * m),
            Tf::Fasinh { t, m, a } => t / (m * LN10).sinh() * (y * (m + a) * LN10 - a * LN10).sinh(),
            Tf::Logicle { t, w, m, a } => ScaleSpec::Logicle { t, w, m, a }.build()?.inverse(y),
            Tf::Hyperlog { t, w, m, a } => ScaleSpec::Hyperlog { t, w, m, a }.build()?.inverse(y),
        })
    }

    /// The gate scale for this transformation and the affine step `gml = s * scale(x) + o` between them.
    fn scale(&self) -> (ScaleSpec, f64, f64) {
        match *self {
            // (x + A) / (T + A) is the linear scale from -A to T
            Tf::Flin { t, a } => (ScaleSpec::Linear { min: -a, max: t }, 1.0, 0.0),
            // log10(x / T) / M + 1 = (log10 x - log10(T 10^-M)) / M
            Tf::Flog { t, m } => (ScaleSpec::Log { offset: t / 10f64.powf(m), decades: m }, 1.0, 0.0),
            // (asinh(x sinh(M ln10) / T) + A ln10) / ((M + A) ln10) = s asinh(x / c) + o
            Tf::Fasinh { t, m, a } => (ScaleSpec::Arcsinh { cofactor: t / (m * LN10).sinh() }, 1.0 / ((m + a) * LN10), a / (m + a)),
            Tf::Logicle { t, w, m, a } => (ScaleSpec::Logicle { t, w, m, a }, 1.0, 0.0),
            Tf::Hyperlog { t, w, m, a } => (ScaleSpec::Hyperlog { t, w, m, a }, 1.0, 0.0),
        }
    }
}

fn num(e: &Element, key: &str) -> Option<f64> {
    e.attr(key).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite())
}

/// A rectangle bound: absent, or infinite outwards, is open; one that is there but is no number is an error, not an
/// open side.
fn bound(e: &Element, key: &str, open: f64) -> Result<Option<f64>, String> {
    let Some(text) = e.attr(key) else { return Ok(None) };
    match text.trim().parse::<f64>() {
        Ok(v) if v == open => Ok(None),
        Ok(v) if v.is_finite() => Ok(Some(v)),
        _ => Err(format!("a dimension's {key} is '{text}', not a number")),
    }
}

fn transform_of(e: &Element) -> Result<Tf, String> {
    let need = |k: &str| num(e, k).ok_or_else(|| format!("{} transformation without a numeric {k}", e.name));
    let tf = match e.name.as_str() {
        "flin" => Tf::Flin { t: need("T")?, a: need("A")? },
        "flog" => Tf::Flog { t: need("T")?, m: need("M")? },
        "fasinh" => Tf::Fasinh { t: need("T")?, m: need("M")?, a: need("A")? },
        "logicle" => Tf::Logicle { t: need("T")?, w: need("W")?, m: need("M")?, a: need("A")? },
        "hyperlog" => Tf::Hyperlog { t: need("T")?, w: need("W")?, m: need("M")?, a: need("A")? },
        other => return Err(format!("the {other} transformation is not supported")),
    };
    // the inverses divide by these
    let ok = match tf {
        Tf::Flin { t, a } => t + a > 0.0,
        Tf::Flog { t, m } => t > 0.0 && m > 0.0,
        Tf::Fasinh { t, m, a } => t > 0.0 && m > 0.0 && m + a > 0.0,
        Tf::Logicle { .. } | Tf::Hyperlog { .. } => true,
    };
    if !ok || tf.scale().0.build().is_err() {
        return Err(format!("{} transformation with parameters out of range", e.name));
    }
    Ok(tf)
}

/// One dimension of a gate: channel, its transformation, and the rectangle bounds when given.
struct Dim {
    chan: String,
    tf: Option<Tf>,
    min: Option<f64>,
    max: Option<f64>,
}

fn dims(g: &Element, transforms: &HashMap<String, Result<Tf, String>>, comp_prefix: &str) -> Result<Vec<Dim>, String> {
    let mut out = Vec::new();
    for d in g.children.iter().filter(|c| c.name == "dimension") {
        let Some(fcs) = d.child("fcs-dimension") else {
            return Err("a derived (ratio or new) dimension is not supported".into());
        };
        let name = fcs.attr("name").ok_or("a dimension without a parameter name")?.to_string();
        let chan = match d.attr("compensation-ref").unwrap_or("uncompensated") {
            "uncompensated" => name,
            "FCS" => format!("{comp_prefix}{name}"),
            other => return Err(format!("compensation by the matrix '{other}' defined in the file is not supported (only the file's own $SPILLOVER, \"FCS\")")),
        };
        let tf = match d.attr("transformation-ref") {
            None => None,
            Some(r) => match transforms.get(r) {
                Some(Ok(t)) => Some(t.clone()),
                Some(Err(e)) => return Err(e.clone()),
                None => return Err(format!("the transformation '{r}' is not defined in the file")),
            },
        };
        out.push(Dim { chan, tf, min: bound(d, "min", f64::NEG_INFINITY)?, max: bound(d, "max", f64::INFINITY)? });
    }
    Ok(out)
}

/// Raw bounds of a rectangle dimension (half-open, as GatingML).
fn raw_bounds(d: &Dim) -> Result<(f64, f64), String> {
    let inv = |y: f64| -> Result<f64, String> { d.tf.as_ref().map_or(Ok(y), |t| t.inverse(y)) };
    // an open lower edge on a log axis: log10(0) is -inf, below any edge, so zero is in; a negative value has no
    // log (NaN) and is out (as FlowKit evaluates it)
    let lo = match d.min {
        Some(v) => inv(v)?,
        None if matches!(d.tf, Some(Tf::Flog { .. })) => 0.0,
        None => -FAR,
    };
    let hi = match d.max {
        Some(v) => inv(v)?,
        None => FAR,
    };
    if !lo.is_finite() || !hi.is_finite() {
        return Err("a rectangle edge maps outside the range of numbers".into());
    }
    Ok((lo.clamp(-FAR, FAR), hi.clamp(-FAR, FAR)))
}

/// The scale of a dimension for a polygon or ellipse, and the map from a GatingML coordinate into it.
fn axis(d: &Dim) -> (ScaleSpec, Box<dyn Fn(f64) -> f64>, f64) {
    match &d.tf {
        None => (ScaleSpec::Identity, Box::new(|v| v), 1.0),
        Some(t) => {
            let (spec, s, o) = t.scale();
            (spec, Box::new(move |v| (v - o) / s), s)
        }
    }
}

/// Every coordinate in its place: one that is no number stays as NaN, which no gate accepts.
fn coords(e: &Element) -> Vec<f64> {
    e.children.iter().filter(|c| c.name == "coordinate").map(|c| num(c, "value").unwrap_or(f64::NAN)).collect()
}

/// The geometric gate an element describes.
fn gate_of(g: &Element, transforms: &HashMap<String, Result<Tf, String>>, comp_prefix: &str) -> Result<Gate, String> {
    let ds = dims(g, transforms, comp_prefix)?;
    let bad = |e: crate::GateError| e.to_string();
    match g.name.as_str() {
        "RectangleGate" => match ds.as_slice() {
            [x] => {
                let (a, b) = raw_bounds(x)?;
                Gate::interval(&x.chan, a, b).map_err(bad)
            }
            [x, y] => {
                let ((a, b), (c, d)) = (raw_bounds(x)?, raw_bounds(y)?);
                Gate::rectangle(&x.chan, &y.chan, a, b, c, d).map_err(bad)
            }
            _ => Err(format!("a rectangle gate of {} dimensions is not supported", ds.len())),
        },
        "PolygonGate" => {
            let [x, y] = ds.as_slice() else { return Err(format!("a polygon gate needs 2 dimensions, not {}", ds.len())) };
            let ((sx, fx, _), (sy, fy, _)) = (axis(x), axis(y));
            let mut v = Vec::new();
            for vx in g.children.iter().filter(|c| c.name == "vertex") {
                let c = coords(vx);
                let [a, b] = c.as_slice() else { return Err("a polygon vertex without two numeric coordinates".into()) };
                v.push((fx(*a), fy(*b)));
            }
            Ok(Gate::polygon(&x.chan, &y.chan, &v).map_err(bad)?.with_scales(sx, sy))
        }
        "EllipsoidGate" => {
            let [x, y] = ds.as_slice() else { return Err(format!("an ellipsoid gate of {} dimensions is not supported", ds.len())) };
            let mean = g.child("mean").map(coords).unwrap_or_default();
            let rows: Vec<Vec<f64>> = g.child("covarianceMatrix").map(|m| m.children.iter().filter(|r| r.name == "row").map(|r| r.children.iter().filter(|e| e.name == "entry").map(|e| num(e, "value").unwrap_or(f64::NAN)).collect()).collect()).unwrap_or_default();
            let d2 = g.child("distanceSquare").and_then(|d| num(d, "value")).ok_or("an ellipsoid gate without distanceSquare")?;
            let ([mx, my], [r0, r1]) = (mean.as_slice(), rows.as_slice()) else { return Err("an ellipsoid gate needs a 2-D mean and a 2x2 covariance matrix".into()) };
            let ([a, b], [b2, dd]) = (r0.as_slice(), r1.as_slice()) else { return Err("an ellipsoid gate needs a 2x2 covariance matrix".into()) };
            if (b - b2).abs() > 1e-9 * (b.abs() + b2.abs()).max(1e-300) || !(d2 > 0.0) {
                return Err("an ellipsoid gate's covariance must be symmetric and its distanceSquare positive".into());
            }
            let ((sx, fx, kx), (sy, fy, ky)) = (axis(x), axis(y));
            // into the gate's own scale: the mean through the affine step, the covariance by its scale factors
            let (cx, cy) = (fx(*mx), fy(*my));
            let (a, b, d) = (a / (kx * kx) * d2, b / (kx * ky) * d2, dd / (ky * ky) * d2);
            // the ellipse {v : v' S^-1 v <= 1}: radii are the square roots of S's eigenvalues, the angle that of
            // the eigenvector of the larger
            let half = (a - d) / 2.0;
            let root = (half * half + b * b).sqrt();
            let (l1, l2) = ((a + d) / 2.0 + root, (a + d) / 2.0 - root);
            if !(l2 > 0.0) || !l1.is_finite() {
                return Err("an ellipsoid gate's covariance is not positive definite".into());
            }
            let angle = 0.5 * (2.0 * b).atan2(a - d);
            Ok(Gate::ellipse(&x.chan, &y.chan, cx, cy, l1.sqrt(), l2.sqrt(), angle).map_err(bad)?.with_scales(sx, sy))
        }
        "QuadrantGate" => Err("quadrant gates are not supported".into()),
        other => Err(format!("{other} is not a gate this importer reads")),
    }
}

/// Read a GatingML 2.0 document. Gates are named by their ids (or the name StreamFLOW stored); `comp_prefix` names compensated channels.
pub fn from_gatingml(text: &str, comp_prefix: &str) -> Result<Import, String> {
    let doc = sf_core::xml::parse(text).map_err(|e| format!("not readable XML: {e:?}"))?;
    if doc.name != "Gating-ML" {
        return Err(format!("not a GatingML document (its root is <{}>)", doc.name));
    }
    let mut notes = Vec::new();
    let mut transforms: HashMap<String, Result<Tf, String>> = HashMap::new();
    for t in doc.children.iter().filter(|c| c.name == "transformation") {
        let Some(id) = t.attr("id") else { continue };
        let tf = t.children.first().ok_or_else(|| format!("transformation '{id}' is empty")).and_then(transform_of);
        transforms.insert(id.to_string(), tf);
    }
    if doc.children.iter().any(|c| c.name == "spectrumMatrix") {
        notes.push("the file defines a compensation matrix; it is not applied (gates that use it are left out)".into());
    }
    let gates: Vec<&Element> = doc.children.iter().filter(|c| c.name.ends_with("Gate")).collect();
    let id_of = |g: &Element| g.attr("id").unwrap_or("").to_string();
    let mut tree = GateTree::new("All Events");
    let mut placed: HashMap<String, NodeId> = HashMap::new();
    let mut failed: HashMap<String, String> = HashMap::new();
    let mut left: Vec<&Element> = Vec::new();
    for g in gates {
        if id_of(g).is_empty() {
            notes.push(format!("a {} without an id was left out", g.name));
        } else if placed.contains_key(&id_of(g)) || left.iter().any(|o| id_of(o) == id_of(g)) {
            notes.push(format!("'{}': the id is used twice; the second gate was left out", id_of(g)));
        } else {
            left.push(g);
        }
    }
    // gates may come in any order: place each once its parent (and a Boolean's operands) are placed
    loop {
        let before = left.len();
        let mut next = Vec::new();
        for g in left {
            let id = id_of(g);
            let parent = g.attr("parent_id");
            if let Some(p) = parent.filter(|p| failed.contains_key(*p)) {
                failed.insert(id.clone(), format!("it is below '{p}', which was left out"));
                continue;
            }
            let parent_node = match parent {
                None => GateTree::ROOT,
                Some(p) => match placed.get(p) {
                    Some(&n) => n,
                    None => {
                        next.push(g);
                        continue;
                    }
                },
            };
            // a file StreamFLOW wrote keeps the population's name beside an id that cannot hold it
            let name = g.child("custom_info").and_then(|c| c.child("population")).and_then(|n| n.attr("name")).unwrap_or(&id).to_string();
            let made: Result<NodeId, String> = if g.name == "BooleanGate" {
                let Some(op) = g.children.iter().find(|c| matches!(c.name.as_str(), "and" | "or" | "not")) else {
                    failed.insert(id.clone(), "a Boolean gate without and/or/not".into());
                    continue;
                };
                let refs: Vec<(&str, bool)> = op.children.iter().filter(|c| c.name == "gateReference").map(|r| (r.attr("ref").unwrap_or(""), r.attr("use-as-complement").is_some_and(|v| matches!(v.trim(), "true" | "1")))).collect();
                if let Some((r, _)) = refs.iter().find(|(r, _)| failed.contains_key(*r)) {
                    failed.insert(id.clone(), format!("it combines '{r}', which was left out"));
                    continue;
                }
                if refs.iter().any(|(r, _)| !placed.contains_key(*r)) {
                    next.push(g);
                    continue;
                }
                let term = |(r, c): &(&str, bool)| {
                    let e = BoolExpr::Ref(placed[*r]);
                    if *c { BoolExpr::Not(Box::new(e)) } else { e }
                };
                let expr = match (op.name.as_str(), refs.as_slice()) {
                    ("and", rs) if rs.len() >= 2 => Ok(BoolExpr::And(rs.iter().map(term).collect())),
                    ("or", rs) if rs.len() >= 2 => Ok(BoolExpr::Or(rs.iter().map(term).collect())),
                    // not of a complemented operand is the operand itself
                    ("not", [(r, true)]) => Ok(BoolExpr::And(vec![BoolExpr::Ref(placed[*r])])),
                    ("not", [one]) => Ok(BoolExpr::Not(Box::new(term(one)))),
                    (o, rs) => Err(format!("a Boolean '{o}' of {} operand(s) is not valid GatingML", rs.len())),
                };
                expr.and_then(|e| tree.add_boolean(parent_node, &name, e).map_err(|e| e.to_string()))
            } else {
                gate_of(g, &transforms, comp_prefix).and_then(|gate| tree.add_gate(parent_node, &name, gate).map_err(|e| e.to_string()))
            };
            match made {
                Ok(n) => {
                    placed.insert(id, n);
                }
                Err(e) => {
                    failed.insert(id, e);
                }
            }
        }
        left = next;
        if left.is_empty() || left.len() == before {
            break;
        }
    }
    for g in left {
        failed.insert(id_of(g), "its parent or an operand is not in the file (or they refer to each other)".into());
    }
    let mut why: Vec<(String, String)> = failed.into_iter().collect();
    why.sort();
    notes.extend(why.into_iter().map(|(id, e)| format!("'{id}' left out: {e}")));
    if placed.is_empty() {
        return Err(format!("no gate could be imported{}", if notes.is_empty() { String::new() } else { format!(": {}", notes.join("; ")) }));
    }
    Ok(Import { tree, notes })
}
