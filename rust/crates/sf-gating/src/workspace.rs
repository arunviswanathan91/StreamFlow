//! Saving and loading gating trees in the StreamFLOW workspace (`.sfw`) JSON format.
//!
//! The on-disk shape is the one the Java app already writes, so existing workspaces open unchanged:
//! `"gates": { "<sample>": [ {id, parent_id?, name, type, x_channel, y_channel?, angle, xs, ys, ...} ] }`
//! with flat records and `parent_id` links (never nested JSON — tree depth is therefore unlimited, which
//! keeps the golden invariant: a population at any nesting depth can be opened).
//!
//! Additions, all optional keys that older readers ignore: `invert`, `edges` ("inclusive" | "half_open"; absent = inclusive, i.e. written by the Java app),
//! `type: "boolean"` with an `expr`. Loading is tolerant in the way the Java loader is (a missing parent
//! attaches to the root, same-named siblings keep the first — BUG-15 auto-heal) but never silent: every
//! repair or dropped record is returned as a warning.

use crate::{BoolExpr, EdgeRule, Gate, GateKind, GateTree, NodeId, NodeKind, Quad};
use sf_core::json::Json;
use sf_core::scale::ScaleSpec;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

/// Per-population presentation state persisted next to the gate (BUG-09 view, BUG-16 counts).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeMeta {
    pub view_x: Option<String>,
    pub view_y: Option<String>,
    pub view_x_scale: Option<String>,
    pub view_y_scale: Option<String>,
    pub lbl_dx: Option<f64>,
    pub lbl_dy: Option<f64>,
    /// Event count saved at the last evaluation (`None` = never computed).
    pub count: Option<i64>,
    pub parent_pct: Option<f64>,
    /// Original `type` string of an index-set population ("flowjo", "plugin", "embedding"), kept so a
    /// workspace round-trips through the Java app unchanged.
    pub type_hint: Option<String>,
    /// The settings a population was found with (a JSON text), so it can be found again: a HyperFinder (`HyFi-`)
    /// gate keeps its search here. Saved as `hyfi`.
    pub settings: Option<String>,
    /// How a population that is not a drawn gate was made ("qc: PeacoQC", "cluster: whole files"), so files cleaned or
    /// placed differently can be told apart. Saved as `made`.
    pub made: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SampleGates {
    pub tree: GateTree,
    pub meta: HashMap<NodeId, NodeMeta>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceError(pub String);

impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "workspace: {}", self.0)
    }
}

impl std::error::Error for WorkspaceError {}

fn werr<T>(m: impl Into<String>) -> Result<T, WorkspaceError> {
    Err(WorkspaceError(m.into()))
}

// ----------------------------------------------------------------------------------------- writing

fn type_name(g: &Gate, meta: Option<&NodeMeta>) -> String {
    match &g.kind {
        GateKind::Rectangle => "rectangle".into(),
        GateKind::Interval => "interval".into(),
        GateKind::Ellipse => "ellipse".into(),
        GateKind::Polygon => "polygon".into(),
        GateKind::Quadrant(Quad::Q1) => "q1".into(),
        GateKind::Quadrant(Quad::Q2) => "q2".into(),
        GateKind::Quadrant(Quad::Q3) => "q3".into(),
        GateKind::Quadrant(Quad::Q4) => "q4".into(),
        GateKind::CurlyQuad(Quad::Q1) => "cq1".into(),
        GateKind::CurlyQuad(Quad::Q2) => "cq2".into(),
        GateKind::CurlyQuad(Quad::Q3) => "cq3".into(),
        GateKind::CurlyQuad(Quad::Q4) => "cq4".into(),
        GateKind::Percentile { .. } => "percentile".into(),
        GateKind::Tethered { .. } => "tethered".into(),
        GateKind::Indexed(_) => meta.and_then(|m| m.type_hint.clone()).unwrap_or_else(|| "flowjo".into()),
    }
}

fn nums(v: &[f64]) -> Json {
    Json::Arr(v.iter().map(|&x| Json::num(x)).collect())
}

fn expr_to_json(e: &BoolExpr, ids: &HashMap<NodeId, String>) -> Json {
    match e {
        BoolExpr::Ref(id) => {
            // A reference to a deleted population is written as an unresolvable id rather than lost;
            // loading reports it. (Evaluation already reports it as a warning.)
            let s = ids.get(id).cloned().unwrap_or_else(|| format!("deleted:{id}"));
            Json::obj().with("op", Json::Str("ref".into())).with("id", Json::Str(s))
        }
        BoolExpr::Not(x) => Json::obj().with("op", Json::Str("not".into())).with("arg", expr_to_json(x, ids)),
        BoolExpr::And(v) => Json::obj().with("op", Json::Str("and".into())).with("args", Json::Arr(v.iter().map(|x| expr_to_json(x, ids)).collect())),
        BoolExpr::Or(v) => Json::obj().with("op", Json::Str("or".into())).with("args", Json::Arr(v.iter().map(|x| expr_to_json(x, ids)).collect())),
    }
}

/// One sample's gating tree as the flat record array.
pub fn gates_to_json(tree: &GateTree, meta: &HashMap<NodeId, NodeMeta>) -> Json {
    let order = tree.self_and_descendants(GateTree::ROOT).expect("root always exists");
    let mut ids: HashMap<NodeId, String> = HashMap::new();
    for (k, &n) in order.iter().filter(|&&n| n != GateTree::ROOT).enumerate() {
        ids.insert(n, format!("G{}", k + 1));
    }
    let mut out = Vec::new();
    for &n in order.iter().filter(|&&n| n != GateTree::ROOT) {
        let m = meta.get(&n);
        let mut r = Json::obj().with("id", Json::Str(ids[&n].clone())).with("name", Json::Str(tree.name(n).unwrap().to_string()));
        if let Some(p) = tree.parent(n).unwrap() {
            if p != GateTree::ROOT {
                r = r.with("parent_id", Json::Str(ids[&p].clone()));
            }
        }
        match tree.kind(n).unwrap() {
            NodeKind::Root => unreachable!("the root is skipped"),
            NodeKind::Boolean(e) => {
                r = r.with("type", Json::Str("boolean".into())).with("expr", expr_to_json(e, &ids));
            }
            NodeKind::Gate(g) => {
                r = r.with("type", Json::Str(type_name(g, m))).with("angle", Json::num(g.angle)).with("xs", nums(&g.xs)).with("ys", nums(&g.ys));
                if let GateKind::Indexed(rows) = &g.kind {
                    // a large set as runs in one text: a file of 500,000 events otherwise takes 16 MB per population
                    // to save; a small one stays the plain list every version reads
                    r = match (rows.len() > 1000).then(|| rows_to_text(rows)).flatten() {
                        Some(t) => r.with("plugin_rows", Json::Str(t)),
                        None => r.with("plugin_indices", Json::Arr(rows.iter().map(|&v| Json::Num(v as f64)).collect())),
                    };
                } else {
                    r = r.with("x_channel", Json::Str(g.x_chan.clone()));
                    if let Some(y) = &g.y_chan {
                        r = r.with("y_channel", Json::Str(y.clone()));
                    }
                }
                if g.invert {
                    r = r.with("invert", Json::Bool(true));
                }
                if !g.x_scale.is_identity() {
                    r = r.with("x_scale", Json::Str(g.x_scale.to_text()));
                }
                if !g.y_scale.is_identity() {
                    r = r.with("y_scale", Json::Str(g.y_scale.to_text()));
                }
                match g.kind {
                    GateKind::Percentile { lo, hi } => r = r.with("pct_low", Json::num(lo)).with("pct_high", Json::num(hi)),
                    GateKind::Tethered { pct, factor } => r = r.with("tether_pct", Json::num(pct)).with("tether_factor", Json::num(factor)),
                    _ => {}
                }
                if matches!(g.kind, GateKind::Rectangle | GateKind::Interval) {
                    let e = if g.edges == EdgeRule::HalfOpen { "half_open" } else { "inclusive" };
                    r = r.with("edges", Json::Str(e.into()));
                }
            }
        }
        if let Some(m) = m {
            let s = |k: &str, v: &Option<String>, r: Json| match v {
                Some(v) => r.with(k, Json::Str(v.clone())),
                None => r,
            };
            r = s("view_x", &m.view_x, r);
            r = s("view_y", &m.view_y, r);
            r = s("view_x_scale", &m.view_x_scale, r);
            r = s("view_y_scale", &m.view_y_scale, r);
            if m.lbl_dx.is_some() || m.lbl_dy.is_some() {
                r = r.with("lbl_dx", Json::num(m.lbl_dx.unwrap_or(0.0))).with("lbl_dy", Json::num(m.lbl_dy.unwrap_or(-4.0)));
            }
            if let Some(c) = m.count.filter(|&c| c >= 0) {
                r = r.with("count", Json::Num(c as f64));
            }
            if let Some(p) = m.parent_pct.filter(|p| p.is_finite()) {
                r = r.with("parent_pct", Json::Num(p));
            }
            r = s("hyfi", &m.settings, r);
            r = s("made", &m.made, r);
        }
        out.push(r);
    }
    Json::Arr(out)
}

/// `{ "<sample>": [records] }`, skipping samples with no gates (as the Java writer does).
pub fn workspace_to_json(samples: &BTreeMap<String, SampleGates>) -> Json {
    let mut o = Json::obj();
    for (name, s) in samples {
        if s.tree.len() > 1 {
            o = o.with(name, gates_to_json(&s.tree, &s.meta));
        }
    }
    o
}

// ----------------------------------------------------------------------------------------- reading

enum RawExpr {
    Ref(String),
    Not(Box<RawExpr>),
    And(Vec<RawExpr>),
    Or(Vec<RawExpr>),
}

impl RawExpr {
    fn parse(j: &Json) -> Result<RawExpr, String> {
        let op = j.get("op").and_then(Json::as_str).ok_or("expression has no 'op'")?;
        match op {
            "ref" => Ok(RawExpr::Ref(j.get("id").and_then(Json::as_str).ok_or("ref has no id")?.to_string())),
            "not" => Ok(RawExpr::Not(Box::new(RawExpr::parse(j.get("arg").ok_or("not has no 'arg'")?)?))),
            "and" | "or" => {
                let args = j.get("args").and_then(Json::as_arr).ok_or("and/or has no 'args'")?;
                let v = args.iter().map(RawExpr::parse).collect::<Result<Vec<_>, _>>()?;
                Ok(if op == "and" { RawExpr::And(v) } else { RawExpr::Or(v) })
            }
            other => Err(format!("unknown expression operator '{other}'")),
        }
    }

    fn collect_refs<'a>(&'a self, out: &mut Vec<&'a str>) {
        match self {
            RawExpr::Ref(s) => out.push(s),
            RawExpr::Not(e) => e.collect_refs(out),
            RawExpr::And(v) | RawExpr::Or(v) => v.iter().for_each(|e| e.collect_refs(out)),
        }
    }

    fn resolve(&self, ids: &HashMap<String, NodeId>) -> BoolExpr {
        match self {
            RawExpr::Ref(s) => BoolExpr::Ref(ids[s]),
            RawExpr::Not(e) => BoolExpr::Not(Box::new(e.resolve(ids))),
            RawExpr::And(v) => BoolExpr::And(v.iter().map(|e| e.resolve(ids)).collect()),
            RawExpr::Or(v) => BoolExpr::Or(v.iter().map(|e| e.resolve(ids)).collect()),
        }
    }
}

enum Body {
    Gate(Gate),
    Boolean(RawExpr),
}

struct Rec {
    id: String,
    parent: Option<String>,
    name: String,
    body: Body,
    meta: NodeMeta,
}

fn f64s(j: Option<&Json>) -> Option<Vec<f64>> {
    match j {
        None => Some(vec![]),
        Some(Json::Arr(a)) => a.iter().map(Json::as_f64).collect(),
        Some(_) => None,
    }
}

fn opt_str(j: &Json, k: &str) -> Option<String> {
    j.get(k).and_then(Json::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// `"invert"`: absent is false; anything but true or false would silently select the other events.
fn invert_of(j: &Json, name: &str) -> Result<bool, String> {
    match j.get("invert") {
        None | Some(Json::Null) => Ok(false),
        Some(v) => v.as_bool().ok_or_else(|| format!("'{name}': its \"invert\" is neither true nor false")),
    }
}

fn parse_record(j: &Json) -> Result<Rec, String> {
    let id = j.get("id").and_then(Json::as_str).ok_or("record has no id")?.to_string();
    let name = j.get("name").and_then(Json::as_str).ok_or_else(|| format!("{id}: no name"))?.to_string();
    let ty = j.get("type").and_then(Json::as_str).ok_or_else(|| format!("'{name}': no type"))?;
    let parent = j.get("parent_id").and_then(Json::as_str).map(str::to_string);
    let mut meta = NodeMeta {
        view_x: opt_str(j, "view_x"),
        view_y: opt_str(j, "view_y"),
        view_x_scale: opt_str(j, "view_x_scale"),
        view_y_scale: opt_str(j, "view_y_scale"),
        lbl_dx: j.get("lbl_dx").and_then(Json::as_f64),
        lbl_dy: j.get("lbl_dy").and_then(Json::as_f64),
        count: j.get("count").and_then(Json::as_f64).filter(|&c| c >= 0.0 && c.fract() == 0.0).map(|c| c as i64),
        parent_pct: j.get("parent_pct").and_then(Json::as_f64),
        type_hint: None,
        settings: opt_str(j, "hyfi"),
        made: opt_str(j, "made"),
    };
    let body = match ty {
        "boolean" => Body::Boolean(RawExpr::parse(j.get("expr").ok_or_else(|| format!("'{name}': boolean gate has no expr"))?).map_err(|e| format!("'{name}': {e}"))?),
        "subsample" => return Err(format!("'{name}': random-subsample populations are not supported (they need the engine to redraw them)")),
        "flowjo" | "plugin" | "embedding" => {
            let mut rows = match j.get("plugin_rows").and_then(Json::as_str) {
                Some(t) => rows_from_text(t).map_err(|e| format!("'{name}': {e}"))?,
                None => Vec::new(),
            };
            let raw = match j.get("plugin_indices").and_then(Json::as_arr) {
                Some(a) => a,
                None if j.get("plugin_rows").is_some() => &[],
                None => return Err(format!("'{name}': {ty} population has no saved event indices")),
            };
            rows.reserve(raw.len());
            for v in raw {
                match v.as_f64() {
                    Some(x) if x >= 0.0 && x.fract() == 0.0 && x <= u32::MAX as f64 => rows.push(x as u32),
                    _ => return Err(format!("'{name}': event index {v:?} is not a valid row number")),
                }
            }
            meta.type_hint = Some(ty.to_string());
            let mut g = Gate::indexed(rows);
            g.invert = invert_of(j, &name)?;
            Body::Gate(g)
        }
        _ => {
            let kind = match ty {
                "rectangle" => GateKind::Rectangle,
                "interval" | "line" => GateKind::Interval,
                "ellipse" => GateKind::Ellipse,
                "polygon" => GateKind::Polygon,
                "q1" => GateKind::Quadrant(Quad::Q1),
                "q2" => GateKind::Quadrant(Quad::Q2),
                "q3" => GateKind::Quadrant(Quad::Q3),
                "q4" => GateKind::Quadrant(Quad::Q4),
                "cq1" => GateKind::CurlyQuad(Quad::Q1),
                "cq2" => GateKind::CurlyQuad(Quad::Q2),
                "cq3" => GateKind::CurlyQuad(Quad::Q3),
                "cq4" => GateKind::CurlyQuad(Quad::Q4),
                "percentile" => GateKind::Percentile { lo: j.get("pct_low").and_then(Json::as_f64).unwrap_or(f64::NAN), hi: j.get("pct_high").and_then(Json::as_f64).unwrap_or(f64::NAN) },
                "tethered" => GateKind::Tethered { pct: j.get("tether_pct").and_then(Json::as_f64).unwrap_or(f64::NAN), factor: j.get("tether_factor").and_then(Json::as_f64).unwrap_or(f64::NAN) },
                other => return Err(format!("'{name}': unknown gate type '{other}'")),
            };
            let xs = f64s(j.get("xs")).ok_or_else(|| format!("'{name}': xs must be an array of numbers"))?;
            let ys = f64s(j.get("ys")).ok_or_else(|| format!("'{name}': ys must be an array of numbers"))?;
            let x = j.get("x_channel").and_then(Json::as_str).unwrap_or("");
            let y = j.get("y_channel").and_then(Json::as_str).filter(|s| !s.is_empty());
            let mut g = Gate::new(kind, x, y, xs, ys).map_err(|e| format!("'{name}': {e}"))?;
            // no angle is an upright ellipse; one that is there but is no number would silently draw another gate
            g.angle = match j.get("angle") {
                None | Some(Json::Null) => 0.0,
                Some(a) => match a.as_f64().filter(|a| a.is_finite()) {
                    Some(a) => a,
                    None if ty == "ellipse" => return Err(format!("'{name}': its angle is not a number")),
                    None => 0.0,
                },
            };
            g.invert = invert_of(j, &name)?;
            // Java workspaces store raw-unit coordinates and no gate scale (identity); a scale key means the coordinates
            // are in that display space
            for (key, slot) in [("x_scale", &mut g.x_scale), ("y_scale", &mut g.y_scale)] {
                if let Some(v) = j.get(key).filter(|v| **v != Json::Null) {
                    let s = v.as_str().ok_or_else(|| format!("'{name}': its {key} is not a scale"))?;
                    *slot = ScaleSpec::parse(s).map_err(|e| format!("'{name}': {e}"))?.0;
                }
            }
            // a workspace written by the Java app has no "edges" key and was inclusive; keep its meaning
            g.edges = match j.get("edges") {
                None | Some(Json::Null) => EdgeRule::Inclusive,
                Some(v) => match v.as_str() {
                    Some("half_open") => EdgeRule::HalfOpen,
                    Some("inclusive") => EdgeRule::Inclusive,
                    _ => return Err(format!("'{name}': its edge rule is not one this version knows")),
                },
            };
            Body::Gate(g)
        }
    };
    Ok(Rec { id, parent, name, body, meta })
}

/// Rebuild one sample's tree. Returns the tree plus a warning for every record that was repaired or
/// dropped; an `Err` means the document is not a record array at all.
pub fn gates_from_json(arr: &Json, root_name: &str) -> Result<(SampleGates, Vec<String>), WorkspaceError> {
    let items = match arr.as_arr() {
        Some(a) => a,
        None => return werr("a sample's gates must be an array"),
    };
    let mut warnings = Vec::new();
    let mut recs: Vec<Rec> = Vec::new();
    let mut unread: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in items {
        match parse_record(item) {
            Ok(r) if !seen.insert(r.id.clone()) => warnings.push(format!("dropped '{}': duplicate id {}", r.name, r.id)),
            Ok(r) => recs.push(r),
            Err(e) => {
                warnings.push(format!("dropped record: {e}"));
                unread.extend(item.get("id").and_then(Json::as_str).map(str::to_string));
            }
        }
    }
    let known: HashSet<String> = recs.iter().map(|r| r.id.clone()).collect();

    let mut sg = SampleGates { tree: GateTree::new(root_name), meta: HashMap::new() };
    let mut made: HashMap<String, NodeId> = HashMap::new();
    // dropped records; their subtrees go with them (a gate moved to the root would hold other events)
    let mut dead: HashSet<String> = unread.into_iter().filter(|id| !known.contains(id)).collect();

    // Records are built in document order; one whose parent (or Boolean operand) is not built yet
    // waits on that id and is retried the moment it is resolved. Each record is attempted once plus
    // once per dependency it waited on, so a child-first file of any depth builds in linear time.
    let mut done = vec![false; recs.len()];
    let mut waiting: HashMap<String, Vec<usize>> = HashMap::new();
    for first in 0..recs.len() {
        let mut work = vec![first];
        while let Some(k) = work.pop() {
            if done[k] {
                continue;
            }
            let r = &recs[k];
            let resolved = 'attempt: {
                // where does it hang?
                let parent_node = match &r.parent {
                    None => GateTree::ROOT,
                    Some(p) if dead.contains(p) => {
                        warnings.push(format!("dropped '{}': its parent was dropped", r.name));
                        dead.insert(r.id.clone());
                        break 'attempt true;
                    }
                    Some(p) if !known.contains(p) => {
                        warnings.push(format!("'{}' named a missing parent ({p}); attached to the root", r.name));
                        GateTree::ROOT
                    }
                    Some(p) => match made.get(p) {
                        Some(&n) => n,
                        None => {
                            waiting.entry(p.clone()).or_default().push(k); // parent not built yet
                            break 'attempt false;
                        }
                    },
                };
                let added = match &r.body {
                    Body::Gate(g) => sg.tree.add_gate(parent_node, &r.name, g.clone()),
                    Body::Boolean(raw) => {
                        let mut refs = Vec::new();
                        raw.collect_refs(&mut refs);
                        if refs.iter().any(|s| dead.contains(*s) || !known.contains(*s)) {
                            warnings.push(format!("dropped Boolean gate '{}': it refers to a population that does not exist", r.name));
                            dead.insert(r.id.clone());
                            break 'attempt true;
                        }
                        if let Some(missing) = refs.iter().find(|s| !made.contains_key(**s)) {
                            waiting.entry(missing.to_string()).or_default().push(k); // operand not built yet
                            break 'attempt false;
                        }
                        sg.tree.add_boolean(parent_node, &r.name, raw.resolve(&made))
                    }
                };
                match added {
                    Ok(id) => {
                        made.insert(r.id.clone(), id);
                        sg.meta.insert(id, r.meta.clone());
                    }
                    Err(e) => {
                        warnings.push(format!("dropped '{}': {e}", r.name));
                        dead.insert(r.id.clone());
                    }
                }
                true
            };
            if resolved {
                done[k] = true;
                if let Some(mut next) = waiting.remove(&recs[k].id) {
                    next.reverse(); // retry in document order
                    work.extend(next);
                }
            }
        }
    }
    for (r, _) in recs.iter().zip(&done).filter(|(_, d)| !**d) {
        warnings.push(format!("dropped '{}': unresolvable parent/reference (cycle?)", r.name));
    }
    Ok((sg, warnings))
}

/// Parse the `"gates"` object of a `.sfw` document: `{ sample: [records] }`.
pub fn workspace_from_json(gates: &Json, root_name: &str) -> Result<(BTreeMap<String, SampleGates>, Vec<String>), WorkspaceError> {
    let obj = match gates {
        Json::Obj(m) => m,
        Json::Null => return Ok((BTreeMap::new(), vec![])),
        _ => return werr("'gates' must be an object keyed by sample name"),
    };
    let (mut out, mut warnings) = (BTreeMap::new(), Vec::new());
    for (sample, arr) in obj {
        let (sg, w) = gates_from_json(arr, root_name)?;
        warnings.extend(w.into_iter().map(|m| format!("{sample}: {m}")));
        out.insert(sample.clone(), sg);
    }
    Ok((out, warnings))
}

/// `[0, 1, 2, 5, 8, 9]` as `0-2,5,8-9`; `None` unless the rows ascend without repeats (then the order means nothing).
fn rows_to_text(rows: &[u32]) -> Option<String> {
    use std::fmt::Write;
    if rows.windows(2).any(|w| w[0] >= w[1]) {
        return None;
    }
    let mut out = String::new();
    let mut i = 0;
    while i < rows.len() {
        let mut j = i;
        while j + 1 < rows.len() && rows[j + 1] == rows[j] + 1 {
            j += 1;
        }
        let comma = if i > 0 { "," } else { "" };
        let _ = if j > i { write!(out, "{comma}{}-{}", rows[i], rows[j]) } else { write!(out, "{comma}{}", rows[i]) };
        i = j + 1;
    }
    Some(out)
}

/// The most rows one population of a file may name: a damaged or hostile text must not fill the memory.
const MOST_ROWS: u64 = 500_000_000;

fn rows_from_text(t: &str) -> Result<Vec<u32>, String> {
    let bad = |p: &str| format!("the saved event rows '{}' cannot be read", p.chars().take(40).collect::<String>());
    let runs: Vec<(u32, u32)> = t
        .split(',')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (a, b) = p.split_once('-').unwrap_or((p, p));
            let (a, b) = (a.parse::<u32>().map_err(|_| bad(p))?, b.parse::<u32>().map_err(|_| bad(p))?);
            if a <= b { Ok((a, b)) } else { Err(bad(p)) }
        })
        .collect::<Result<_, String>>()?;
    if runs.windows(2).any(|w| w[1].0 <= w[0].1) || runs.iter().map(|r| (r.1 - r.0) as u64 + 1).sum::<u64>() > MOST_ROWS {
        return Err("the saved event rows are not in order".into());
    }
    Ok(runs.into_iter().flat_map(|(a, b)| a..=b).collect())
}

#[cfg(test)]
mod rows_tests {
    use super::*;

    #[test]
    fn a_large_set_of_events_is_saved_as_runs_and_reads_back() {
        let rows: Vec<u32> = (0..100_000).filter(|i| i % 50 != 7).collect();
        let t = rows_to_text(&rows).unwrap();
        assert!(t.starts_with("0-6,8-56,58-"), "{}", &t[..30]);
        assert!(t.len() < 30_000, "{}", t.len());
        assert_eq!(rows_from_text(&t).unwrap(), rows);
        assert_eq!(rows_to_text(&[3, 2]), None, "an order of its own is kept as a list");
        for bad in ["5-3", "1,1", "4,2", "a", "0-4294967295", "-1"] {
            assert!(rows_from_text(bad).is_err(), "{bad}");
        }
        let mut tree = GateTree::new("All Events");
        let mut g = Gate::indexed(rows.clone());
        g.invert = true;
        tree.add_gate(GateTree::ROOT, "Set", g).unwrap();
        let mut all = BTreeMap::new();
        all.insert("a".to_string(), SampleGates { tree, meta: Default::default() });
        let j = Json::parse(&workspace_to_json(&all).write()).unwrap();
        let (back, notes) = workspace_from_json(&j, "All Events").unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        match back["a"].tree.kind(1).unwrap() {
            NodeKind::Gate(g) => assert!(g.invert && matches!(&g.kind, GateKind::Indexed(r) if **r == rows)),
            _ => panic!(),
        }
    }
}

#[cfg(test)]
mod reopening_tests {
    use super::*;

    #[test]
    fn an_event_list_turned_round_is_still_turned_round_after_reopening() {
        let mut t = GateTree::new("All Events");
        let mut g = Gate::indexed(vec![1, 2]);
        g.invert = true;
        t.add_gate(GateTree::ROOT, "Not these", g).unwrap();
        let doc = gates_to_json(&t, &HashMap::new());
        let (sg, w) = gates_from_json(&doc, "All Events").unwrap();
        assert!(w.is_empty(), "{w:?}");
        let n = sg.tree.find(&["Not these"]).unwrap();
        assert!(matches!(sg.tree.kind(n), Ok(NodeKind::Gate(g)) if g.invert));
    }

    #[test]
    fn an_ellipse_with_a_damaged_angle_is_named_not_drawn_upright() {
        let doc = |a: &str| Json::parse(&format!(r#"[{{"id":"G1","name":"E","type":"ellipse","x_channel":"A","y_channel":"B","xs":[1,2],"ys":[1,2]{a}}}]"#)).unwrap();
        let (sg, w) = gates_from_json(&doc(r#","angle":"abc""#), "All Events").unwrap();
        assert!(sg.tree.find(&["E"]).is_none() && w[0].contains("angle"), "{w:?}");
        assert!(gates_from_json(&doc(""), "All Events").unwrap().0.tree.find(&["E"]).is_some());
    }
}
