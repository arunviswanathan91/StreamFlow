//! Questions about the cells themselves, answered from every event: which sit on a gate's line, which no gate holds,
//! where one cell is lost, which cells fit a description such as "CD4+ FoxP3+", where the dip next to an edge lies,
//! and which share of a population the user expects.

use super::template::normalize_marker;
use super::*;
use sf_gating::{Gate, GateKind};

/// Cells within this much of the axis (%) from a gate's line are on it.
pub const EDGE_PCT: f64 = 2.0;

/// A gate's axis lengths (0.5th to 99.5th percentile of its parent, as in Gate review), per version of the sample.
#[derive(Default)]
pub(super) struct Spans(HashMap<(usize, NodeId), (u64, (f64, f64))>);

/// The cells on a gate's line. The shares come from the exact counts, so they never disagree with the tree.
#[derive(Debug, Clone, PartialEq)]
pub struct OnLine {
    pub rows: Vec<u32>,
    pub parent: usize,
    pub inside: usize,
    /// Of the cells on the line: those inside the gate, and those outside it.
    pub near_in: usize,
    pub near_out: usize,
}

impl OnLine {
    fn pct(&self, n: usize) -> f64 {
        if self.parent > 0 { 100.0 * n as f64 / self.parent as f64 } else { 0.0 }
    }
    pub fn share(&self) -> f64 {
        self.pct(self.rows.len())
    }
    /// The gate's % of parent without the cells on its line, as it is, and with all of them.
    pub fn range(&self) -> (f64, f64, f64) {
        (self.pct(self.inside - self.near_in), self.pct(self.inside), self.pct(self.inside + self.near_out))
    }
}

/// The cells of a population that none of its gates holds.
#[derive(Debug, Clone, PartialEq)]
pub struct InNoGate {
    pub rows: Vec<u32>,
    pub of: usize,
    pub gates: Vec<String>,
}

/// One gate on the way of one cell.
#[derive(Debug, Clone, PartialEq)]
pub struct Passed {
    pub node: NodeId,
    pub name: String,
    pub depth: usize,
    pub inside: bool,
    /// How far outside the gate's line it is, in % of the axis; `None` when the population has no line of its own.
    pub out_by: Option<f64>,
}

/// One word of a cell's description: a marker and its side.
#[derive(Debug, Clone, PartialEq)]
pub struct Want {
    pub name: String,
    pub up: bool,
}

/// The cells that fit a description.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Fits {
    pub rows: Vec<u32>,
    pub of: usize,
    /// Where + begins on each marker.
    pub from: Vec<String>,
    /// What could not be told apart; no cells are given then.
    pub lost: Vec<String>,
}

/// "CD4+ FoxP3-" (also written "CD4+FoxP3-") as markers and sides; `None` when it is an ordinary name. `known` says
/// whether a word is a marker of the panel, so HLA-DR+ is one marker and not HLA- and DR+.
pub fn read_cells(text: &str, known: &dyn Fn(&str) -> bool) -> Option<Vec<Want>> {
    let text = text.replace(['−', '–'], "-");
    let mut out = Vec::new();
    for word in text.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty()) {
        let mut rest = word;
        while !rest.is_empty() {
            let signs: Vec<usize> = rest.char_indices().filter(|(i, c)| *i > 0 && (*c == '+' || *c == '-')).map(|(i, _)| i).collect();
            let ends = |i: usize| i + 1 == rest.len() || rest[i + 1..].starts_with(char::is_alphanumeric);
            let at = signs.iter().copied().find(|&i| ends(i) && known(&rest[..i])).or_else(|| signs.last().copied().filter(|i| i + 1 == rest.len()))?;
            if !rest[..at].starts_with(char::is_alphabetic) {
                return None;
            }
            out.push(Want { name: rest[..at].to_string(), up: &rest[at..at + 1] == "+" });
            rest = &rest[at + 1..];
        }
    }
    (!out.is_empty()).then_some(out)
}

/// What the user typed about a share: "CD4+ 40-60 %", "CD4+ 40 to 60" or "CD4+ any".
#[derive(Debug, Clone, PartialEq)]
pub enum Hope {
    Range(f64, f64),
    /// The numbers do not make a range within 0 to 100.
    Bad,
    Forget,
}

pub fn read_expected(text: &str) -> Option<(String, Hope)> {
    let t = text.replace(['−', '–'], "-");
    let t = t.trim();
    if let Some(name) = t.strip_suffix(" any").or_else(|| t.strip_suffix(" Any")) {
        return Some((name.trim().to_string(), Hope::Forget)).filter(|r| !r.0.is_empty());
    }
    let t = t.trim_end_matches('%').trim_end();
    let num = |s: &str| s.trim_end_matches('%').parse::<f64>().ok().filter(|v| v.is_finite() && s.starts_with(|c: char| c.is_ascii_digit()));
    let words: Vec<&str> = t.split_whitespace().collect();
    let (name, a, b) = match words.as_slice() {
        [name @ .., a, "to" | "-", b] if !name.is_empty() => (name, num(a)?, num(b)?),
        [name @ .., r] if !name.is_empty() => {
            let (a, b) = r.split_once('-')?;
            (name, num(a)?, num(b)?)
        }
        _ => return None,
    };
    Some((name.join(" "), if a < b && b <= 100.0 { Hope::Range(a, b) } else { Hope::Bad }))
}

/// The dips between peaks. The view is a little wider than the cells, or a population that begins right at the end of
/// the axis would have no top there and the dip beside it would be missed.
fn dips(v: &[f64], lo: f64, hi: f64) -> Vec<f64> {
    let room = 0.08 * (hi - lo);
    crate::gate_quality::valleys(v.iter().copied(), lo - room, hi + room)
}

/// Distance of a point from a gate's line, as a share of the axis. `None` for a population without a line.
fn line_distance(g: &Gate, span: (f64, f64)) -> Option<Box<dyn Fn(f64, f64) -> f64>> {
    let (sx, sy) = (span.0.max(f64::MIN_POSITIVE), span.1.max(f64::MIN_POSITIVE));
    match &g.kind {
        GateKind::Interval | GateKind::Percentile { .. } | GateKind::Tethered { .. } => {
            let (a, b) = (*g.xs.first()?, *g.xs.get(1)?);
            Some(Box::new(move |x, _| (x - a).abs().min((x - b).abs()) / sx))
        }
        GateKind::Quadrant(_) => {
            let (cx, cy) = (*g.xs.first()?, *g.ys.first()?);
            // which way the quarter opens
            let (px, py) = [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)].into_iter().find(|d| g.contains(cx + d.0 * sx * 1e-6, cy + d.1 * sy * 1e-6))?;
            Some(Box::new(move |x, y| {
                let (u, v) = ((x - cx) * px / sx, (y - cy) * py / sy);
                let ray = |across: f64, along: f64| if along >= 0.0 { across.abs() } else { across.hypot(along) };
                ray(u, v).min(ray(v, u))
            }))
        }
        GateKind::Rectangle | GateKind::Polygon | GateKind::Ellipse => {
            let per = if matches!(g.kind, GateKind::Ellipse) { 32 } else { 1 };
            let line: Vec<(f64, f64)> = if matches!(g.kind, GateKind::Rectangle) {
                let (lo, hi) = (|v: &[f64]| v.iter().copied().fold(f64::INFINITY, f64::min), |v: &[f64]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max));
                vec![(lo(&g.xs), lo(&g.ys)), (hi(&g.xs), lo(&g.ys)), (hi(&g.xs), hi(&g.ys)), (lo(&g.xs), hi(&g.ys))]
            } else {
                crate::gate_quality::outline(g, per)?
            };
            let line: Vec<(f64, f64)> = line.into_iter().map(|p| (p.0 / sx, p.1 / sy)).collect();
            Some(Box::new(move |x, y| {
                let (x, y) = (x / sx, y / sy);
                let mut best = f64::INFINITY;
                let mut a = line[line.len() - 1];
                for &b in &line {
                    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                    let len = dx * dx + dy * dy;
                    let t = if len > 0.0 { (((x - a.0) * dx + (y - a.1) * dy) / len).clamp(0.0, 1.0) } else { 0.0 };
                    best = best.min((x - a.0 - t * dx).hypot(y - a.1 - t * dy));
                    a = b;
                }
                best
            }))
        }
        _ => None,
    }
}

impl Session {
    fn axis_span(&mut self, sample: usize, node: NodeId, g: &Gate) -> Result<(f64, f64), String> {
        let v = self.version(sample);
        if let Some((kv, s)) = self.spans.0.get(&(sample, node)) {
            if *kv == v {
                return Ok(*s);
            }
        }
        let parent = self.states[sample].tree.parent(node).ok().flatten().unwrap_or(GateTree::ROOT);
        let mut spread = |chan: &str, scale: &ScaleSpec| -> Result<f64, String> {
            let t = scale.build()?;
            let v: Vec<f64> = self.population_values(sample, parent, chan)?.into_iter().map(|v| t.forward(v)).filter(|v| v.is_finite()).collect();
            Ok(if v.is_empty() { 0.0 } else { sf_core::stats::percentile(&v, 99.5) - sf_core::stats::percentile(&v, 0.5) })
        };
        let x = spread(&g.x_chan, &g.x_scale)?;
        let y = match &g.y_chan {
            Some(c) => spread(c, &g.y_scale)?,
            None => 1.0,
        };
        self.spans.0.insert((sample, node), (v, (x, y)));
        Ok((x, y))
    }

    /// A gate's distance function on the raw values of an event.
    fn line_of(&mut self, sample: usize, node: NodeId) -> Result<Option<Box<dyn Fn(&LoadedSample, usize) -> f64>>, String> {
        self.evaluation(sample)?; // a percentile gate's edges are those of this sample
        let Some(g) = self.gate_of(sample, node) else { return Ok(None) };
        if matches!(g.kind, GateKind::Indexed(_) | GateKind::CurlyQuad(_)) {
            return Ok(None);
        }
        let span = self.axis_span(sample, node, &g)?;
        let Some(d) = line_distance(&g, span) else { return Ok(None) };
        let s = &self.samples[sample];
        let missing = |c: &str| format!("channel '{c}' is not in this sample");
        let (xi, tx) = (s.channel_index(&g.x_chan).ok_or_else(|| missing(&g.x_chan))?, g.x_scale.build()?);
        let y = match &g.y_chan {
            Some(c) => Some((s.channel_index(c).ok_or_else(|| missing(c))?, g.y_scale.build()?)),
            None => None,
        };
        let w = s.channels.len();
        Ok(Some(Box::new(move |s, r| d(tx.forward(s.events[r * w + xi] as f64), y.as_ref().map_or(0.0, |(yi, ty)| ty.forward(s.events[r * w + yi] as f64))))))
    }

    /// The cells of the parent within [`EDGE_PCT`] of the axis from this gate's line, on either side.
    pub fn cells_on_line(&mut self, sample: usize, node: NodeId) -> Result<OnLine, String> {
        let name = self.states[sample].tree.name(node).unwrap_or("This population").to_string();
        let d = self.line_of(sample, node)?.ok_or_else(|| format!("{name} has no line of its own"))?;
        let parent = self.states[sample].tree.parent(node).ok().flatten().unwrap_or(GateTree::ROOT);
        let rows = self.population_rows(sample, parent)?;
        self.evaluation(sample)?;
        let ev = &self.states[sample].cache.as_ref().unwrap().1;
        let me = ev.masks[node].as_ref().ok_or("population has no events")?;
        let s = &self.samples[sample];
        let mut out = OnLine { rows: vec![], parent: rows.len(), inside: ev.counts[node], near_in: 0, near_out: 0 };
        for r in rows {
            if d(s, r) * 100.0 <= EDGE_PCT {
                out.rows.push(r as u32);
                if me.get(r) { out.near_in += 1 } else { out.near_out += 1 }
            }
        }
        Ok(out)
    }

    /// The cells of a population that are in none of the gates drawn on it.
    pub fn cells_in_no_gate(&mut self, sample: usize, node: NodeId) -> Result<InNoGate, String> {
        let kids = self.states[sample].tree.children(node).map_err(|e| e.to_string())?.to_vec();
        let gates = kids.iter().filter_map(|&k| self.states[sample].tree.name(k).ok().map(str::to_string)).collect();
        let rows = self.population_rows(sample, node)?;
        let ev = self.evaluation(sample)?;
        let of = rows.len();
        let held: Vec<_> = kids.iter().filter_map(|&k| ev.masks[k].as_ref()).collect();
        Ok(InNoGate { rows: rows.into_iter().filter(|&r| !held.iter().any(|m| m.get(r))).map(|r| r as u32).collect(), of, gates })
    }

    /// One event's way through the gates: every gate it passed, and those it met and was left out by.
    pub fn cell_path(&mut self, sample: usize, row: usize) -> Result<Vec<Passed>, String> {
        self.evaluation(sample)?;
        let mut out = Vec::new();
        let mut stack: Vec<(NodeId, usize)> = self.states[sample].tree.children(GateTree::ROOT).map(|c| c.iter().rev().map(|&k| (k, 0)).collect()).unwrap_or_default();
        while let Some((n, depth)) = stack.pop() {
            let inside = self.evaluation(sample)?.masks[n].as_ref().is_some_and(|m| m.get(row));
            let out_by = if inside { None } else { self.line_of(sample, n)?.map(|d| (100.0 * d(&self.samples[sample], row)).max(0.1)) };
            out.push(Passed { node: n, name: self.states[sample].tree.name(n).unwrap_or("?").to_string(), depth, inside, out_by });
            if inside {
                stack.extend(self.states[sample].tree.children(n).map(|c| c.iter().rev().map(|&k| (k, depth + 1)).collect::<Vec<_>>()).unwrap_or_default());
            }
        }
        Ok(out)
    }

    /// Display-space points of those of `rows` that are in a population, in the order of `rows`.
    pub fn points_of_rows(&mut self, sample: usize, node: NodeId, rows: &[u32], x: (&str, &ScaleSpec), y: (&str, &ScaleSpec)) -> Result<Vec<(f64, f64)>, String> {
        self.evaluation(sample)?;
        let me = self.states[sample].cache.as_ref().unwrap().1.masks.get(node).and_then(|m| m.as_ref()).ok_or("population has no events")?;
        let s = &self.samples[sample];
        let at = |c: &str| s.channel_index(c).ok_or_else(|| format!("channel '{c}' is not in this sample"));
        let (xi, yi, tx, ty, d) = (at(x.0)?, at(y.0)?, x.1.build()?, y.1.build()?, s.channels.len());
        Ok(rows.iter().map(|&r| r as usize).filter(|&r| me.get(r)).map(|r| (tx.forward(s.events[r * d + xi] as f64), ty.forward(s.events[r * d + yi] as f64))).collect())
    }

    /// Whether these rows are in a population, one answer per row.
    pub fn holds_rows(&mut self, sample: usize, node: NodeId, rows: &[u32]) -> usize {
        self.evaluation(sample).ok().and_then(|e| e.masks.get(node).and_then(|m| m.as_ref())).map_or(0, |m| rows.iter().filter(|&&r| m.get(r as usize)).count())
    }

    // ---- cells by description ----------------------------------------------------------------------

    fn is_marker(&self, channel: &str, name: &str) -> bool {
        let want = normalize_marker(name);
        let m = self.marker(channel).unwrap_or_default();
        !want.is_empty() && (normalize_marker(&m) == want || m.split_whitespace().next().is_some_and(|w| normalize_marker(w) == want) || normalize_marker(&short_name(channel)) == want)
    }

    /// Whether a sample's panel holds this marker.
    pub fn has_marker(&self, sample: usize, name: &str) -> bool {
        self.samples.get(sample).is_some_and(|s| s.channels.iter().any(|c| self.is_marker(c, name)))
    }

    /// The raw value where + begins on a marker, and where that came from: the user's own gate on it, else its FMO
    /// level, else the dip between its two peaks among the cells of `within`.
    fn plus_begins(&mut self, sample: usize, within: NodeId, name: &str) -> Result<Option<(String, f64, String)>, String> {
        let on: Vec<String> = self.samples[sample].channels.iter().filter(|c| self.is_marker(c, name)).cloned().collect();
        self.evaluation(sample)?;
        for n in self.states[sample].tree.self_and_descendants(GateTree::ROOT).unwrap_or_default().into_iter().skip(1) {
            let Some(g) = self.gate_of(sample, n) else { continue };
            // the axis of the gate this marker is on, and the edges it has there
            let one_axis = matches!(g.kind, GateKind::Interval | GateKind::Percentile { .. } | GateKind::Tethered { .. });
            let (chan, scale, edges) = if one_axis && on.contains(&g.x_chan) {
                (g.x_chan.clone(), g.x_scale.clone(), g.xs.clone())
            } else if matches!(g.kind, GateKind::Quadrant(_)) && on.contains(&g.x_chan) {
                (g.x_chan.clone(), g.x_scale.clone(), vec![g.xs[0]])
            } else if let (GateKind::Quadrant(_), Some(y)) = (&g.kind, g.y_chan.as_ref().filter(|y| on.contains(y))) {
                (y.clone(), g.y_scale.clone(), vec![g.ys[0]])
            } else {
                continue;
            };
            let t = scale.build()?;
            // the edge that divides the cells, not the open end that lies beyond them
            let edge = if edges.len() == 1 {
                Some(edges[0])
            } else {
                let parent = self.states[sample].tree.parent(n).ok().flatten().unwrap_or(GateTree::ROOT);
                let v = self.population_values(sample, parent, &chan)?;
                let (lo, hi) = (edges[0].min(edges[1]), edges[0].max(edges[1]));
                let (below, above) = v.iter().map(|&v| t.forward(v)).fold((0usize, 0usize), |(a, b), v| (a + (v < lo) as usize, b + (v >= hi) as usize));
                let (cells, edge) = if below > above { (below, lo) } else { (above, hi) };
                (cells * 50 > v.len()).then_some(edge)
            };
            if let Some(e) = edge {
                return Ok(Some((chan, t.inverse(e), format!("your {} gate", self.states[sample].tree.name(n).unwrap_or("own")))));
            }
        }
        // the compensated channel says what the marker is; the raw one still holds the spill of the others
        let Some(chan) = [crate::sample::UNMIX_PREFIX, crate::sample::COMP_PREFIX].iter().find_map(|p| on.iter().find(|c| c.starts_with(p))).or(on.first()).cloned() else { return Ok(None) };
        let base = chan.strip_prefix(crate::sample::COMP_PREFIX).unwrap_or(&chan).to_string();
        if let Some(f) = self.fmo(&chan).or_else(|| self.fmo(&base)) {
            return Ok(Some((chan.clone(), f.level, "its FMO tube".into())));
        }
        let scale = self.default_scale_of(sample, &chan);
        let t = scale.build()?;
        let v: Vec<f64> = self.population_values(sample, within, &chan)?.into_iter().map(|v| t.forward(v)).filter(|v| v.is_finite()).collect();
        if v.len() < 100 {
            return Ok(None);
        }
        let (lo, hi) = (sf_core::stats::percentile(&v, 0.1), sf_core::stats::percentile(&v, 99.9));
        // of several dips the one that parts the cells most evenly: a dip far out in a tail parts off a handful
        let small = |d: f64| { let k = v.iter().filter(|x| **x < d).count(); k.min(v.len() - k) };
        let dip = dips(&v, lo, hi).into_iter().max_by_key(|d| small(*d));
        Ok(dip.map(|d| (chan, t.inverse(d), "the dip".to_string())))
    }

    /// The cells of a population that fit a description. When a marker cannot be told apart, `lost` says so and no
    /// cells are given: nothing is guessed.
    pub fn cells_that_fit(&mut self, sample: usize, within: NodeId, want: &[Want]) -> Result<Fits, String> {
        let mut rows = self.population_rows(sample, within)?;
        let mut out = Fits { of: rows.len(), ..Default::default() };
        for w in want {
            if !self.has_marker(sample, &w.name) {
                out.lost.push(format!("{} is not in this panel", w.name));
                continue;
            }
            let Some((chan, cut, from)) = self.plus_begins(sample, within, &w.name)? else {
                out.lost.push(format!("{} has no clear dip here, so + and − cannot be told apart", w.name));
                continue;
            };
            out.from.push(format!("{} from {from}", w.name));
            let s = &self.samples[sample];
            let (c, d) = (s.channel_index(&chan).ok_or("channel gone")?, s.channels.len());
            rows.retain(|r| (s.events[r * d + c] as f64 >= cut) == w.up);
        }
        if out.lost.is_empty() {
            out.rows = rows.into_iter().map(|r| r as u32).collect();
        }
        Ok(out)
    }

    // ---- dips --------------------------------------------------------------------------------------

    /// The dip between two peaks nearest to an edge of a range gate (0 = lower, 1 = upper), on the gate's scale and in
    /// this sample. `None` when none is near, and for an open end that lies beyond the cells.
    pub fn dip_near(&mut self, sample: usize, node: NodeId, edge: usize) -> Option<f64> {
        let g = self.gate_of(sample, node).filter(|g| g.kind == GateKind::Interval)?;
        let parent = self.states[sample].tree.parent(node).ok().flatten()?;
        let t = g.x_scale.build().ok()?;
        let v: Vec<f64> = self.population_values(sample, parent, &g.x_chan).ok()?.into_iter().map(|v| t.forward(v)).filter(|v| v.is_finite()).collect();
        if v.is_empty() {
            return None;
        }
        let (lo, hi) = (sf_core::stats::percentile(&v, 0.1), sf_core::stats::percentile(&v, 99.9));
        let at = *g.xs.get(edge)?;
        let span = hi - lo;
        if !(span > 0.0) || at < lo + 0.015 * span || at > hi - 0.015 * span {
            return None;
        }
        let near = dips(&v, lo, hi).into_iter().filter(|d| (d - at).abs() <= 0.2 * span).min_by(|a, b| (a - at).abs().total_cmp(&(b - at).abs()))?;
        // an edge never crosses the other one
        let other = g.xs[1 - edge];
        (if edge == 0 { near < other } else { near > other }).then_some(near)
    }

    // ---- what the user expects -----------------------------------------------------------------------

    /// The share of its parent (%, from and to) the user expects of a population.
    pub fn expected(&self, path: &[String]) -> Option<(f64, f64)> {
        self.expected.get(path).copied()
    }

    /// Say what share is expected of a population in every sample, or forget it (`None`). One undo step.
    pub fn set_expected(&mut self, sample: usize, node: NodeId, range: Option<(f64, f64)>) -> Result<(), String> {
        let path = self.states[sample].tree.path(node).map_err(|e| e.to_string())?;
        if path.is_empty() {
            return Err("All Events is always 100 %: choose a population".into());
        }
        if range.is_some_and(|(a, b)| !(a >= 0.0 && a < b && b <= 100.0)) {
            return Err("Write the lower number first, and at most 100".into());
        }
        self.as_one_step(|s| {
            s.snapshot(sample);
            match range {
                Some(r) => s.expected.insert(path, r),
                None => s.expected.remove(&path),
            };
        });
        Ok(())
    }

    /// After a rename: what was expected goes with the name, once no sample has the old one.
    pub(super) fn expected_renamed(&mut self, old: &[String], new_name: &str) {
        // its label's place and the statistics under its name go with it, and stay with samples that keep the old name
        fn copied<V: Clone>(m: &mut BTreeMap<Vec<String>, V>, old: &[String], new_name: &str) {
            for (mut p, v) in m.iter().filter(|(p, _)| !old.is_empty() && p.starts_with(old)).map(|(p, v)| (p.clone(), v.clone())).collect::<Vec<_>>() {
                p[old.len() - 1] = new_name.to_string();
                m.insert(p, v);
            }
        }
        copied(&mut self.gate_stats, old, new_name);
        copied(&mut self.label_offsets, old, new_name);
        if (0..self.states.len()).any(|s| self.find_path(s, old).is_some()) {
            return;
        }
        for (mut path, r) in std::mem::take(&mut self.expected) {
            if path.starts_with(old) {
                path[old.len() - 1] = new_name.to_string();
            }
            self.expected.insert(path, r);
        }
    }

    pub(super) fn expected_json(&self, keep: impl Fn(&[String]) -> bool) -> Json {
        Json::Arr(
            self.expected
                .iter()
                .filter(|(p, _)| keep(p))
                .map(|(p, r)| Json::obj().with("population", Json::Arr(p.iter().map(|n| Json::Str(n.clone())).collect())).with("from", Json::num(r.0)).with("to", Json::num(r.1)))
                .collect(),
        )
    }

    /// Ranges read from a file; those already set stay.
    pub fn add_expected(&mut self, doc: &Json) {
        for e in doc.get("expected").and_then(Json::as_arr).unwrap_or(&[]) {
            let path: Vec<String> = e.get("population").and_then(Json::as_arr).map(|a| a.iter().filter_map(|n| n.as_str().map(str::to_string)).collect()).unwrap_or_default();
            if let (false, Some(a), Some(b)) = (path.is_empty(), e.get("from").and_then(Json::as_f64), e.get("to").and_then(Json::as_f64)) {
                if a >= 0.0 && a < b && b <= 100.0 {
                    self.expected.entry(path).or_insert((a, b));
                }
            }
        }
    }

    // ---- how it was -----------------------------------------------------------------------------------

    /// Show the gates as they were before the last step of `sample`, in every sample that step touched, without undoing
    /// anything: the undo list stays, and [`Session::show_now`] puts everything back. `None` when there is no step, or
    /// when it also changed the compensation (that cannot be shown without working the whole sample out again).
    pub fn show_before(&mut self, sample: usize) -> Option<Before> {
        let acts = self.states.get(sample)?.undo.last()?.acts.clone();
        let hit: Vec<usize> = (0..self.states.len()).filter(|&s| self.states[s].undo.last().is_some_and(|u| u.acts.iter().any(|a| acts.contains(a)))).collect();
        if hit.iter().any(|&s| self.states[s].undo.last().unwrap().comp.is_some()) {
            return None;
        }
        let out = Before { windows: self.windows.clone(), selected: self.selected, states: hit.iter().map(|&s| (s, self.states[s].tree.clone(), self.states[s].meta.clone(), self.states[s].cache.take())).collect() };
        for s in hit {
            let st = &mut self.states[s];
            let was = st.undo.last().unwrap();
            (st.tree, st.meta) = (was.tree.clone(), was.meta.clone());
            st.version += 1;
            let t = &self.states[s].tree;
            self.windows.retain(|w| w.sample != s || t.is_alive(w.node));
            if self.selected.is_some_and(|(k, n)| k == s && !t.is_alive(n)) {
                self.selected = None;
            }
        }
        Some(out)
    }

    pub fn show_now(&mut self, b: Before) {
        for (s, tree, meta, cache) in b.states {
            let Some(st) = self.states.get_mut(s) else { continue };
            st.version += 1; // never a number that stood for the other picture
            (st.tree, st.meta) = (tree, meta);
            st.cache = cache.map(|(_, e)| (st.version, e));
        }
        (self.windows, self.selected) = (b.windows, b.selected);
    }

    /// The axes a population was last shown on.
    pub fn remembered_axes(&self, sample: usize, node: NodeId) -> Option<(String, String)> {
        let m = self.states.get(sample)?.meta.get(&node)?;
        Some((m.view_x.clone()?, m.view_y.clone()?)).filter(|(x, y)| [x, y].iter().all(|c| self.samples[sample].channel_index(c).is_some()))
    }
}

/// What [`Session::show_before`] put aside.
pub struct Before {
    pub windows: Vec<GraphWindow>,
    selected: Option<(usize, NodeId)>,
    states: Vec<(usize, GateTree, HashMap<NodeId, NodeMeta>, Option<(u64, Evaluation)>)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1000 events on a 0 to 999 line, with CD4 in two groups: 0..399 at 100..139 and 400..999 at 1000..1059.
    fn session() -> Session {
        let mut s = Session::new();
        for k in 0..2 {
            let ev: Vec<f32> = (0..1000).flat_map(|i| [i as f32, (i * 7 % 1000) as f32, if i < 400 { 100.0 + (i % 40) as f32 } else { 1000.0 + (i % 60) as f32 }]).collect();
            s.add_sample(LoadedSample::synthetic(&format!("s{k}.fcs"), &["FSC-A", "SSC-A", "FITC-A"], vec![1000.0; 3], ev));
        }
        s.set_marker("FITC-A", Some("CD4"));
        s.set_marker("SSC-A", Some("HLA-DR"));
        s
    }

    fn range(s: &mut Session, sample: usize, name: &str, chan: &str, a: f64, b: f64) -> NodeId {
        let g = Gate::new(GateKind::Interval, chan, None, vec![a, b], vec![]).unwrap();
        s.add_gate_set(sample, GateTree::ROOT, vec![(name.into(), g)]).unwrap()[0]
    }

    #[test]
    fn cells_on_the_line_are_counted_on_both_sides_and_the_share_is_the_exact_one() {
        let mut s = session();
        let a = range(&mut s, 0, "A", "FSC-A", 299.5, 2000.0);
        let r = s.cells_on_line(0, a).unwrap();
        // 0.5th to 99.5th percentile = 989.01, 2 % of it = 19.78: 280..=299 outside (20, the farthest 19.5 away) and 300..=319
        assert_eq!((r.near_out, r.near_in, r.inside, r.parent), (20, 20, 700, 1000));
        assert_eq!(r.rows.len(), 40);
        assert_eq!(r.range(), (68.0, 70.0, 72.0));
        assert_eq!(r.range().1, 100.0 * s.count(0, a) as f64 / 1000.0, "the tree's own number");
    }

    #[test]
    fn a_quarter_and_a_rectangle_have_their_own_lines() {
        let g = Gate::new(GateKind::Rectangle, "x", Some("y"), vec![0.0, 10.0], vec![0.0, 20.0]).unwrap();
        let d = line_distance(&g, (100.0, 100.0)).unwrap();
        assert!((d(5.0, 10.0) - 0.05).abs() < 1e-12 && (d(13.0, 24.0) - 0.05).abs() < 1e-12, "3 and 4 out of a corner are 5");
        let s = session();
        let mut s2 = s;
        let q = s2.add_quadrants(0, GateTree::ROOT, ("FSC-A", &ScaleSpec::Identity), ("SSC-A", &ScaleSpec::Identity), 500.0, 500.0).unwrap();
        for n in q {
            let r = s2.cells_on_line(0, n).unwrap();
            assert!(r.near_in > 0 && r.near_out > 0 && r.near_in < r.inside, "{r:?}");
            assert_eq!(r.inside, s2.count(0, n));
        }
    }

    #[test]
    fn cells_in_no_gate_and_the_way_of_one_cell() {
        let mut s = session();
        let a = range(&mut s, 0, "A", "FSC-A", -1.0, 299.5);
        range(&mut s, 0, "B", "FSC-A", 799.5, 2000.0);
        let r = s.cells_in_no_gate(0, GateTree::ROOT).unwrap();
        assert_eq!((r.rows.len(), r.of, r.gates.len()), (500, 1000, 2));
        assert_eq!((r.rows[0], *r.rows.last().unwrap()), (300, 799));
        assert!(s.cells_in_no_gate(0, a).unwrap().gates.is_empty());
        let way = s.cell_path(0, 100).unwrap();
        assert_eq!(way.iter().map(|w| (w.name.as_str(), w.inside)).collect::<Vec<_>>(), [("A", true), ("B", false)]);
        assert!((way[1].out_by.unwrap() - 100.0 * 699.5 / 989.01).abs() < 0.01, "{way:?}");
    }

    #[test]
    fn a_description_is_read_as_markers_and_an_ordinary_name_is_not() {
        let known = |m: &str| ["CD4", "CD8", "HLA-DR"].contains(&m);
        let w = |t: &str| read_cells(t, &known).map(|v| v.iter().map(|w| format!("{}{}", w.name, if w.up { '+' } else { '-' })).collect::<Vec<_>>().join(" "));
        assert_eq!(w("CD4+ CD8-").as_deref(), Some("CD4+ CD8-"));
        assert_eq!(w("CD4+CD8−").as_deref(), Some("CD4+ CD8-"));
        assert_eq!(w("HLA-DR+, CD4-").as_deref(), Some("HLA-DR+ CD4-"));
        assert_eq!(w("CDX+").as_deref(), Some("CDX+"), "an unknown marker is still a description: the answer says it is not in the panel");
        for name in ["Live", "CD4", "CD4+ T cells", "", "+", "4+"] {
            assert_eq!(w(name), None, "{name}");
        }
    }

    #[test]
    fn plus_begins_at_the_users_own_gate_then_the_fmo_then_the_dip_and_is_never_guessed() {
        let mut s = session();
        let want = |t: &str| read_cells(t, &|m| ["CD4", "HLA-DR"].contains(&m)).unwrap();
        let f = s.cells_that_fit(0, GateTree::ROOT, &want("CD4+")).unwrap();
        assert_eq!((f.rows.len(), f.of, f.from.as_slice()), (600, 1000, ["CD4 from the dip".to_string()].as_slice()));
        let level = s.set_fmo_from_population(0, GateTree::ROOT, "FITC-A", 70.0).unwrap();
        let f = s.cells_that_fit(0, GateTree::ROOT, &want("CD4+")).unwrap();
        assert!(f.from[0].contains("FMO") && f.rows.iter().all(|&r| s.sample(0).events[r as usize * 3 + 2] as f64 >= level) && f.rows.len() < 600);
        let scale = s.default_scale_of(0, "FITC-A");
        let t = scale.build().unwrap();
        let mut g = Gate::new(GateKind::Interval, "FITC-A", None, vec![t.forward(120.0), t.forward(1.0e6)], vec![]).unwrap();
        g.x_scale = scale;
        s.add_gate_set(0, GateTree::ROOT, vec![("Helper".into(), g)]).unwrap();
        let f = s.cells_that_fit(0, GateTree::ROOT, &want("CD4-")).unwrap();
        assert_eq!((f.rows.len(), f.from[0].as_str()), (200, "CD4 from your Helper gate"), "the dividing edge, not the open end");
        // evenly spread: no dip, so nothing is lit
        let f = s.cells_that_fit(0, GateTree::ROOT, &want("CD4+ HLA-DR+ CDX-")).unwrap();
        assert!(f.rows.is_empty() && f.lost.len() == 2 && f.lost[0].contains("no clear dip") && f.lost[1].contains("not in this panel"), "{f:?}");
    }

    #[test]
    fn an_expected_range_is_read_kept_renamed_undone_and_saved() {
        assert_eq!(read_expected("CD4+ 40-60 %"), Some(("CD4+".into(), Hope::Range(40.0, 60.0))));
        assert_eq!(read_expected("T cells 1.5 to 3%"), Some(("T cells".into(), Hope::Range(1.5, 3.0))));
        assert_eq!(read_expected("CD4+ 60-40"), Some(("CD4+".into(), Hope::Bad)));
        assert_eq!(read_expected("CD4+ any"), Some(("CD4+".into(), Hope::Forget)));
        assert_eq!((read_expected("CD4+"), read_expected("40-60"), read_expected("HLA-DR")), (None, None, None));
        let mut s = session();
        let a = range(&mut s, 0, "A", "FSC-A", -1.0, 299.5);
        s.set_expected(0, a, Some((40.0, 60.0))).unwrap();
        assert!(s.set_expected(0, a, Some((60.0, 40.0))).is_err() && s.set_expected(0, GateTree::ROOT, None).is_err());
        s.rename(0, a, "B").unwrap();
        assert_eq!((s.expected(&["A".into()]), s.expected(&["B".into()])), (None, Some((40.0, 60.0))));
        s.undo_linked(0);
        assert_eq!(s.expected(&["A".into()]), Some((40.0, 60.0)));
        let doc = s.to_workspace_json();
        s.undo_linked(0);
        assert!(s.expected.is_empty(), "setting it is a step like any other");
        s.redo_linked(0);
        assert_eq!(s.expected.len(), 1);
        let mut t = session();
        t.apply_workspace_json(&doc).unwrap();
        assert_eq!(t.expected(&["A".into()]), Some((40.0, 60.0)));
    }

    #[test]
    fn an_edge_finds_the_dip_and_an_open_end_stays() {
        let mut s = session();
        let a = range(&mut s, 0, "A", "FITC-A", 450.0, 5000.0);
        let d = s.dip_near(0, a, 0).unwrap();
        assert!((139.0..1000.0).contains(&d), "{d}");
        assert_eq!(s.dip_near(0, a, 1), None, "the open end");
        let b = range(&mut s, 0, "B", "SSC-A", 500.0, 5000.0);
        assert_eq!(s.dip_near(0, b, 0), None, "evenly spread: no dip");
    }

    #[test]
    fn looking_at_how_it_was_changes_nothing() {
        let mut s = session();
        let a = range(&mut s, 0, "A", "FSC-A", -1.0, 299.5);
        s.apply_to_all(0, a).unwrap();
        s.wherever_shared(|s| s.edit_gate(0, a, Gate::new(GateKind::Interval, "FSC-A", None, vec![-1.0, 499.5], vec![]).unwrap())).unwrap();
        let w = s.open_population(0, a).unwrap();
        let (doc, seq, len) = (s.to_workspace_json().write(), s.undo_seq(), s.undo_steps_after(0, 0));
        let b = s.show_before(0).unwrap();
        assert_eq!((s.count(0, a), s.count(1, 1)), (300, 300), "before the step, in both samples");
        s.show_now(b);
        assert_eq!((s.count(0, a), s.count(1, 1)), (500, 500));
        assert_eq!((s.to_workspace_json().write(), s.undo_seq(), s.undo_steps_after(0, 0)), (doc, seq, len));
        assert!(s.window(w).is_some());
    }
}
