//! HyperFinder-like gating strategies a cell sorter accepts (plan I6), extending [`crate::gatepath`].
//!
//! Given events and a target population (from a clustering, a map, a Boolean or a hand gate), find a short sequence
//! of simple gates, each inside the one before, that reproduces the target. Behaviour follows the public description
//! of FlowJo's HyperFinder (rectangles a sorter accepts, F-beta to weigh purity against yield, a held-out validation
//! set, a maximum number of gates, down-sampling, parameters without variance left out); the method is our own:
//!
//! * **Rectangle mode** (sortable): at every step each marker is tried as a half-open interval `[lo, hi)` (either side
//!   may stay open) and each pair of markers as a half-open rectangle; candidate edges are the midpoints between
//!   neighbouring event values at quantiles of the events still in play and of the target among them, and every
//!   interval or rectangle over those edges is scored exactly with prefix sums. The best by F-beta against the WHOLE
//!   training target (so a gate that loses target events is penalised at every later step) is kept.
//! * **Polygon mode**: on each pair the convex hull of the target events still in play, outermost `trim` share left
//!   out ([`crate::gatepath::trimmed_hull`]), scored the same way.
//!
//! F-beta = (1 + b^2) P R / (b^2 P + R) (van Rijsbergen 1979): b < 1 favours precision (purity, for sorting), b > 1
//! recall. The events are split, seeded and stratified by target, into a training part the gates are found on and a
//! validation part they are only scored on, so the reported validation F-beta is an honest estimate for new cells.
//! It stops when F-beta improves by less than `min_gain`, or after `max_gates`. In rectangle mode the path is then
//! polished: each interval and rectangle side is fitted again on fine edges given all the other gates, in turn,
//! until nothing improves (coordinate descent), so an early gate cut tight for want of later ones can widen again.

use crate::gatepath::{in_convex, trimmed_hull};
use crate::json::Json;
use crate::rng::Rng;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Intervals and rectangles (sorter-compatible).
    Rectangle,
    /// Convex polygons on marker pairs.
    Polygon,
}

impl Mode {
    pub fn key(self) -> &'static str {
        match self {
            Mode::Rectangle => "rectangle",
            Mode::Polygon => "polygon",
        }
    }
    pub fn parse(s: &str) -> Result<Mode, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "rectangle" | "rect" | "sortable" | "rectangles" => Ok(Mode::Rectangle),
            "polygon" | "convex" | "polygons" => Ok(Mode::Polygon),
            other => Err(format!("unknown gate mode '{other}' (rectangle or polygon)")),
        }
    }
}

/// Everything a run depends on; kept on the result node so a re-run gives the same gates.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub mode: Mode,
    pub max_gates: usize,
    /// F-beta's beta (> 0): below 1 favours purity.
    pub beta: f64,
    /// Share of the events the gates are found on (the rest validates them), 0.1..1 (1 = no validation).
    pub train_fraction: f64,
    pub seed: u64,
    /// Down-sample to at most this many events (seeded), 0 = all.
    pub max_events: usize,
    /// A step must raise F-beta by at least this much.
    pub min_gain: f64,
    /// Polygon mode: share of the target's outermost events left out of each hull.
    pub trim: f64,
    /// Allow one-marker intervals (rectangle mode).
    pub intervals: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { mode: Mode::Rectangle, max_gates: 4, beta: 1.0, train_fraction: 0.7, seed: 1, max_events: 100_000, min_gain: 0.005, trim: 0.02, intervals: true }
    }
}

impl Settings {
    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("mode", Json::Str(self.mode.key().into()))
            .with("max_gates", Json::num(self.max_gates as f64))
            .with("beta", Json::num(self.beta))
            .with("train_fraction", Json::num(self.train_fraction))
            .with("seed", Json::num(self.seed as f64))
            .with("max_events", Json::num(self.max_events as f64))
            .with("min_gain", Json::num(self.min_gain))
            .with("trim", Json::num(self.trim))
            .with("intervals", Json::Bool(self.intervals))
    }

    /// Read settings; missing fields keep their defaults, bad ones are refused.
    pub fn from_json(j: &Json) -> Result<Settings, String> {
        let mut s = Settings::default();
        if let Some(m) = j.get("mode").and_then(Json::as_str) {
            s.mode = Mode::parse(m)?;
        }
        let num = |k: &str| j.get(k).and_then(Json::as_f64);
        for k in ["max_gates", "seed", "max_events"] {
            if let Some(v) = num(k).filter(|v| !(*v >= 0.0 && v.fract() == 0.0 && *v <= 9e15)) {
                return Err(format!("{k} must be a whole number of 0 or more (got {v})"));
            }
        }
        if let Some(v) = num("max_gates") {
            s.max_gates = v as usize;
        }
        if let Some(v) = num("beta") {
            s.beta = v;
        }
        if let Some(v) = num("train_fraction") {
            s.train_fraction = v;
        }
        if let Some(v) = num("seed") {
            s.seed = v as u64;
        }
        if let Some(v) = num("max_events") {
            s.max_events = v as usize;
        }
        if let Some(v) = num("min_gain") {
            s.min_gain = v;
        }
        if let Some(v) = num("trim") {
            s.trim = v;
        }
        if let Some(v) = j.get("intervals").and_then(Json::as_bool) {
            s.intervals = v;
        }
        s.check()?;
        Ok(s)
    }

    pub fn check(&self) -> Result<(), String> {
        if !(1..=10).contains(&self.max_gates) {
            return Err(format!("max_gates must be 1..10 (got {})", self.max_gates));
        }
        if !(self.beta > 0.0 && self.beta <= 10.0) {
            return Err(format!("beta must be in (0, 10] (got {})", self.beta));
        }
        if !(0.1..=1.0).contains(&self.train_fraction) {
            return Err(format!("train_fraction must be 0.1..1 (got {})", self.train_fraction));
        }
        if self.max_events != 0 && self.max_events < 100 {
            return Err(format!("max_events must be 0 (all) or at least 100 (got {})", self.max_events));
        }
        if !(0.0..0.5).contains(&self.trim) || !(0.0..1.0).contains(&self.min_gain) {
            return Err("trim must be 0..0.5 and min_gain 0..1".into());
        }
        Ok(())
    }
}

/// One gate of the strategy, in the coordinates of the data given. Interval and rectangle edges are half-open
/// (`lo <= v < hi`); an infinite edge is an open side.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Interval { col: usize, lo: f64, hi: f64 },
    Rectangle { x: usize, y: usize, x0: f64, x1: f64, y0: f64, y1: f64 },
    Polygon { x: usize, y: usize, polygon: Vec<(f64, f64)> },
}

impl Shape {
    pub fn contains(&self, x: &[f64], d: usize, i: usize) -> bool {
        let v = |c: usize| x[i * d + c];
        match self {
            Shape::Interval { col, lo, hi } => v(*col) >= *lo && v(*col) < *hi,
            Shape::Rectangle { x: a, y: b, x0, x1, y0, y1 } => v(*a) >= *x0 && v(*a) < *x1 && v(*b) >= *y0 && v(*b) < *y1,
            Shape::Polygon { x: a, y: b, polygon } => in_convex(polygon, (v(*a), v(*b))),
        }
    }

    pub fn columns(&self) -> Vec<usize> {
        match self {
            Shape::Interval { col, .. } => vec![*col],
            Shape::Rectangle { x, y, .. } | Shape::Polygon { x, y, .. } => vec![*x, *y],
        }
    }
}

/// How well the gates up to a step reproduce the target on one set of events.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Score {
    pub precision: f64,
    pub recall: f64,
    pub fbeta: f64,
    /// Events inside the gates.
    pub kept: usize,
    /// Target events inside the gates.
    pub tp: usize,
}

pub fn fbeta(p: f64, r: f64, beta: f64) -> f64 {
    let b2 = beta * beta;
    if p + r <= 0.0 { 0.0 } else { (1.0 + b2) * p * r / (b2 * p + r) }
}

fn score(tp: usize, kept: usize, total: usize, beta: f64) -> Score {
    let p = if kept == 0 { 0.0 } else { tp as f64 / kept as f64 };
    let r = if total == 0 { 0.0 } else { tp as f64 / total as f64 };
    Score { precision: p, recall: r, fbeta: fbeta(p, r, beta), kept, tp }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub shape: Shape,
    /// On the training events (what the gate was chosen on).
    pub train: Score,
    /// On the held-out events; `None` when there is no validation part.
    pub validation: Option<Score>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HyperResult {
    pub steps: Vec<Step>,
    /// Columns left out because every event has the same value on them.
    pub zero_variance: Vec<usize>,
    /// Events the search used after down-sampling, and how they were split.
    pub n_used: usize,
    pub n_train: usize,
    pub n_validation: usize,
    pub target_train: usize,
    pub target_validation: usize,
    /// On every event given (no down-sampling, no split), for the whole strategy.
    pub all: Score,
}

/// Seeded down-sample then a split stratified by target: (train rows, validation rows), each ascending.
fn split(target: &[bool], s: &Settings) -> (Vec<usize>, Vec<usize>) {
    let n = target.len();
    let mut rng = Rng::new(s.seed);
    let used: Vec<usize> = if s.max_events != 0 && n > s.max_events { rng.choose_sorted(n, s.max_events) } else { (0..n).collect() };
    let (mut train, mut val) = (Vec::new(), Vec::new());
    for want in [true, false] {
        let mut group: Vec<usize> = used.iter().copied().filter(|&i| target[i] == want).collect();
        // seeded Fisher-Yates
        for i in (1..group.len()).rev() {
            let j = rng.below(i + 1);
            group.swap(i, j);
        }
        let k = ((group.len() as f64) * s.train_fraction).round() as usize;
        let k = if s.train_fraction >= 1.0 { group.len() } else { k.min(group.len()) };
        train.extend_from_slice(&group[..k]);
        val.extend_from_slice(&group[k..]);
    }
    train.sort_unstable();
    val.sort_unstable();
    (train, val)
}

/// Candidate edges for one column: midpoints between neighbouring distinct values, at `q` quantile positions of all
/// rows in play and of the target rows among them.
fn cuts(x: &[f64], d: usize, col: usize, rows: &[usize], target_rows: &[usize], q: usize) -> Vec<f64> {
    let mut out = Vec::new();
    for set in [rows, target_rows] {
        let mut v: Vec<f64> = set.iter().map(|&i| x[i * d + col]).filter(|v| v.is_finite()).collect();
        if v.len() < 2 {
            continue;
        }
        v.sort_by(f64::total_cmp);
        let n = v.len();
        for k in 1..q {
            let at = (k * n / q).clamp(1, n - 1);
            // the first position at or after `at` where the value changes
            let mut j = at;
            while j < n && v[j] == v[j - 1] {
                j += 1;
            }
            if j < n {
                out.push(0.5 * (v[j - 1] + v[j]));
            }
        }
    }
    out.sort_by(f64::total_cmp);
    out.dedup();
    out
}

/// Fine candidate edges for the polishing pass: 256 quantile midpoints of all rows and of the target rows, plus the
/// edges just outside the target's lowest and highest values (so a population with a sharp edge can be cut exactly
/// there).
fn fine_cuts(x: &[f64], d: usize, col: usize, rows: &[usize], target_rows: &[usize]) -> Vec<f64> {
    let mut out = cuts(x, d, col, rows, target_rows, 256);
    let mut all: Vec<f64> = rows.iter().map(|&i| x[i * d + col]).filter(|v| v.is_finite()).collect();
    all.sort_by(f64::total_cmp);
    all.dedup();
    let t = target_rows.iter().map(|&i| x[i * d + col]).filter(|v| v.is_finite());
    let (tmin, tmax) = t.fold((f64::INFINITY, f64::NEG_INFINITY), |a, v| (a.0.min(v), a.1.max(v)));
    if tmin.is_finite() {
        let k = all.partition_point(|&v| v < tmin);
        if k > 0 {
            out.push(0.5 * (all[k - 1] + tmin));
        }
        let k = all.partition_point(|&v| v <= tmax);
        if k < all.len() {
            out.push(0.5 * (tmax + all[k]));
        }
    }
    out.sort_by(f64::total_cmp);
    out.dedup();
    out
}

/// The best half-open interval `[lo, hi)` (sides may be open) on one column over `rows`, by F-beta against
/// `total_t`, with the fine edges. `None` when the column has no edges.
fn best_interval_fine(x: &[f64], d: usize, col: usize, rows: &[usize], tflag: &[bool], total_t: usize, beta: f64) -> Option<(f64, f64, Score)> {
    let target_rows: Vec<usize> = rows.iter().copied().filter(|&i| tflag[i]).collect();
    let c = fine_cuts(x, d, col, rows, &target_rows);
    if c.is_empty() {
        return None;
    }
    let nb = c.len() + 1;
    let (mut kept, mut tp) = (vec![0usize; nb + 1], vec![0usize; nb + 1]);
    for &i in rows {
        let v = x[i * d + col];
        if !v.is_finite() {
            continue;
        }
        let b = bin(&c, v);
        kept[b + 1] += 1;
        if tflag[i] {
            tp[b + 1] += 1;
        }
    }
    for b in 0..nb {
        kept[b + 1] += kept[b];
        tp[b + 1] += tp[b];
    }
    let mut best: Option<(f64, f64, Score)> = None;
    for lo in 0..nb {
        for hi in lo + 1..=nb {
            let sc = score(tp[hi] - tp[lo], kept[hi] - kept[lo], total_t, beta);
            if best.as_ref().is_none_or(|b| sc.fbeta > b.2.fbeta + 1e-12) {
                best = Some((edge(&c, lo), edge(&c, hi), sc));
            }
        }
    }
    best
}

/// Polish the greedy path: each interval or rectangle side is fitted again (fine edges) given every other gate, in
/// turn, until nothing improves (at most 4 rounds). Greedy steps fix early edges before later gates exist; this
/// coordinate descent lets an early gate widen once a later one restores the purity.
fn polish(shapes: &mut [Shape], x: &[f64], d: usize, train: &[usize], tflag: &[bool], total_t: usize, beta: f64) {
    let overall = |shapes: &[Shape]| {
        let inside: Vec<usize> = train.iter().copied().filter(|&i| shapes.iter().all(|s| s.contains(x, d, i))).collect();
        score(inside.iter().filter(|&&i| tflag[i]).count(), inside.len(), total_t, beta).fbeta
    };
    let mut current = overall(shapes);
    for _ in 0..4 {
        let mut changed = false;
        for k in 0..shapes.len() {
            let axes: Vec<usize> = match &shapes[k] {
                Shape::Interval { .. } => vec![0],
                Shape::Rectangle { .. } => vec![0, 1],
                Shape::Polygon { .. } => continue,
            };
            for ax in axes {
                // the rows every other constraint keeps
                let (col, other): (usize, Option<(usize, f64, f64)>) = match &shapes[k] {
                    Shape::Interval { col, .. } => (*col, None),
                    Shape::Rectangle { x: a, y: b, x0, x1, y0, y1 } => if ax == 0 { (*a, Some((*b, *y0, *y1))) } else { (*b, Some((*a, *x0, *x1))) },
                    Shape::Polygon { .. } => unreachable!(),
                };
                let rows: Vec<usize> = train
                    .iter()
                    .copied()
                    .filter(|&i| shapes.iter().enumerate().all(|(j, s)| j == k || s.contains(x, d, i)) && other.is_none_or(|(c, lo, hi)| x[i * d + c] >= lo && x[i * d + c] < hi))
                    .collect();
                let Some((lo, hi, sc)) = best_interval_fine(x, d, col, &rows, tflag, total_t, beta) else { continue };
                if sc.fbeta <= current + 1e-9 {
                    continue;
                }
                match &mut shapes[k] {
                    Shape::Interval { lo: l, hi: h, .. } => {
                        *l = lo;
                        *h = hi;
                    }
                    Shape::Rectangle { x0, x1, y0, y1, .. } => {
                        if ax == 0 {
                            *x0 = lo;
                            *x1 = hi;
                        } else {
                            *y0 = lo;
                            *y1 = hi;
                        }
                    }
                    Shape::Polygon { .. } => {}
                }
                current = sc.fbeta;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // a rectangle left open on both sides of one axis is an interval on the other
    for s in shapes.iter_mut() {
        if let Shape::Rectangle { x: a, y: b, x0, x1, y0, y1 } = s.clone() {
            if x0 == f64::NEG_INFINITY && x1 == f64::INFINITY {
                *s = Shape::Interval { col: b, lo: y0, hi: y1 };
            } else if y0 == f64::NEG_INFINITY && y1 == f64::INFINITY {
                *s = Shape::Interval { col: a, lo: x0, hi: x1 };
            }
        }
    }
}

fn bin(cuts: &[f64], v: f64) -> usize {
    cuts.partition_point(|&c| c <= v)
}

/// Boundary `k` of the bins over `cuts`: 0 = -inf, K+1 = +inf.
fn edge(cuts: &[f64], k: usize) -> f64 {
    if k == 0 {
        f64::NEG_INFINITY
    } else if k > cuts.len() {
        f64::INFINITY
    } else {
        cuts[k - 1]
    }
}

struct Best {
    shape: Shape,
    score: Score,
}

fn consider(best: &mut Option<Best>, shape: Shape, sc: Score) {
    if best.as_ref().is_none_or(|b| sc.fbeta > b.score.fbeta + 1e-12) {
        *best = Some(Best { shape, score: sc });
    }
}

/// The best interval on one column for the rows in play.
fn best_interval(x: &[f64], d: usize, col: usize, alive: &[usize], tflag: &[bool], total_t: usize, beta: f64, best: &mut Option<Best>) {
    let target_rows: Vec<usize> = alive.iter().copied().filter(|&i| tflag[i]).collect();
    let c = cuts(x, d, col, alive, &target_rows, 64);
    if c.is_empty() {
        return;
    }
    let nb = c.len() + 1;
    let (mut kept, mut tp) = (vec![0usize; nb + 1], vec![0usize; nb + 1]);
    for &i in alive {
        let v = x[i * d + col];
        if !v.is_finite() {
            continue;
        }
        let b = bin(&c, v);
        kept[b + 1] += 1;
        if tflag[i] {
            tp[b + 1] += 1;
        }
    }
    for b in 0..nb {
        kept[b + 1] += kept[b];
        tp[b + 1] += tp[b];
    }
    for lo in 0..nb {
        for hi in lo + 1..=nb {
            if lo == 0 && hi == nb {
                continue; // no gate at all
            }
            let sc = score(tp[hi] - tp[lo], kept[hi] - kept[lo], total_t, beta);
            if best.as_ref().is_none_or(|b| sc.fbeta > b.score.fbeta + 1e-12) {
                consider(best, Shape::Interval { col, lo: edge(&c, lo), hi: edge(&c, hi) }, sc);
            }
        }
    }
}

/// The best rectangle on one pair of columns for the rows in play.
#[allow(clippy::too_many_arguments)]
fn best_rectangle(x: &[f64], d: usize, a: usize, b: usize, alive: &[usize], tflag: &[bool], total_t: usize, beta: f64, q: usize, best: &mut Option<Best>) {
    let target_rows: Vec<usize> = alive.iter().copied().filter(|&i| tflag[i]).collect();
    let (ca, cb) = (cuts(x, d, a, alive, &target_rows, q), cuts(x, d, b, alive, &target_rows, q));
    if ca.is_empty() || cb.is_empty() {
        return;
    }
    let (na, nb) = (ca.len() + 1, cb.len() + 1);
    let w = nb + 1;
    // 2-D prefix sums over the bin grid
    let (mut kept, mut tp) = (vec![0usize; (na + 1) * w], vec![0usize; (na + 1) * w]);
    for &i in alive {
        let (va, vb) = (x[i * d + a], x[i * d + b]);
        if !va.is_finite() || !vb.is_finite() {
            continue;
        }
        let (ia, ib) = (bin(&ca, va) + 1, bin(&cb, vb) + 1);
        kept[ia * w + ib] += 1;
        if tflag[i] {
            tp[ia * w + ib] += 1;
        }
    }
    for ia in 1..=na {
        for ib in 1..=nb {
            kept[ia * w + ib] += kept[(ia - 1) * w + ib] + kept[ia * w + ib - 1] - kept[(ia - 1) * w + ib - 1];
            tp[ia * w + ib] += tp[(ia - 1) * w + ib] + tp[ia * w + ib - 1] - tp[(ia - 1) * w + ib - 1];
        }
    }
    let rect = |s: &[usize], a0: usize, a1: usize, b0: usize, b1: usize| s[a1 * w + b1] + s[a0 * w + b0] - s[a0 * w + b1] - s[a1 * w + b0];
    for a0 in 0..na {
        for a1 in a0 + 1..=na {
            for b0 in 0..nb {
                for b1 in b0 + 1..=nb {
                    // a side left fully open on one axis is an interval on the other (tried separately)
                    if (a0 == 0 && a1 == na) || (b0 == 0 && b1 == nb) {
                        continue;
                    }
                    let t = rect(&tp, a0, a1, b0, b1);
                    let k = rect(&kept, a0, a1, b0, b1);
                    let sc = score(t, k, total_t, beta);
                    if best.as_ref().is_none_or(|bb| sc.fbeta > bb.score.fbeta + 1e-12) {
                        consider(best, Shape::Rectangle { x: a, y: b, x0: edge(&ca, a0), x1: edge(&ca, a1), y0: edge(&cb, b0), y1: edge(&cb, b1) }, sc);
                    }
                }
            }
        }
    }
}

fn eval(steps: &[Shape], x: &[f64], d: usize, rows: &[usize], tflag: &[bool], beta: f64) -> Vec<Score> {
    let total = rows.iter().filter(|&&i| tflag[i]).count();
    let mut alive: Vec<usize> = rows.to_vec();
    steps
        .iter()
        .map(|s| {
            alive.retain(|&i| s.contains(x, d, i));
            score(alive.iter().filter(|&&i| tflag[i]).count(), alive.len(), total, beta)
        })
        .collect()
}

/// Find the strategy for `target` (one flag per event) on `x` (`n x d`, display coordinates), trying the columns in
/// `markers` (all when empty).
pub fn hyperfinder(x: &[f64], n: usize, d: usize, target: &[bool], markers: &[usize], s: &Settings) -> Result<HyperResult, String> {
    s.check()?;
    if x.len() != n * d || target.len() != n {
        return Err("the events and the target do not match".into());
    }
    let cols: Vec<usize> = if markers.is_empty() { (0..d).collect() } else { markers.to_vec() };
    if cols.iter().any(|&c| c >= d) {
        return Err("a marker column is out of range".into());
    }
    let (train, val) = split(target, s);
    // zero-variance check on the events used: a parameter with one value everywhere cannot gate anything
    let used: Vec<usize> = {
        let mut u = train.clone();
        u.extend_from_slice(&val);
        u
    };
    let mut zero_variance = Vec::new();
    let mut live: Vec<usize> = Vec::new();
    for &c in &cols {
        let mut vals = used.iter().map(|&i| x[i * d + c]).filter(|v| v.is_finite());
        let first = vals.next();
        let varies = match first {
            Some(f) => vals.any(|v| v != f),
            None => false,
        };
        if varies { live.push(c) } else { zero_variance.push(c) }
    }
    let need = if s.mode == Mode::Polygon || !s.intervals { 2 } else { 1 };
    if live.len() < need {
        return Err(format!("{} marker(s) with any variance left; at least {need} needed", live.len()));
    }
    let total_t = train.iter().filter(|&&i| target[i]).count();
    if total_t < 3 {
        return Err(format!("the target has {total_t} event(s) in the training part (needs at least 3)"));
    }
    // 2-D edge count per axis: fewer when there are many pairs, to bound the work (about 1e8 rectangle checks)
    let pairs = live.len() * (live.len().saturating_sub(1)) / 2;
    let q = if pairs == 0 { 0 } else { ((4.0e8 / pairs as f64).powf(0.25) / 2.0).clamp(6.0, 24.0) as usize };
    let mut alive = train.clone();
    let mut shapes: Vec<Shape> = Vec::new();
    let mut train_scores: Vec<Score> = Vec::new();
    let mut last = 0.0;
    for _ in 0..s.max_gates {
        let mut best: Option<Best> = None;
        match s.mode {
            Mode::Rectangle => {
                if s.intervals {
                    for &c in &live {
                        best_interval(x, d, c, &alive, target, total_t, s.beta, &mut best);
                    }
                }
                for (ai, &a) in live.iter().enumerate() {
                    for &b in &live[ai + 1..] {
                        best_rectangle(x, d, a, b, &alive, target, total_t, s.beta, q, &mut best);
                    }
                }
            }
            Mode::Polygon => {
                for (ai, &a) in live.iter().enumerate() {
                    for &b in &live[ai + 1..] {
                        let pts: Vec<(f64, f64)> = alive.iter().filter(|&&i| target[i]).map(|&i| (x[i * d + a], x[i * d + b])).collect();
                        let hull = trimmed_hull(&pts, s.trim);
                        if hull.len() < 3 {
                            continue;
                        }
                        let shape = Shape::Polygon { x: a, y: b, polygon: hull };
                        let inside: Vec<usize> = alive.iter().copied().filter(|&i| shape.contains(x, d, i)).collect();
                        let sc = score(inside.iter().filter(|&&i| target[i]).count(), inside.len(), total_t, s.beta);
                        consider(&mut best, shape, sc);
                    }
                }
            }
        }
        let Some(b) = best else { break };
        if b.score.fbeta < last + s.min_gain {
            break;
        }
        last = b.score.fbeta;
        alive.retain(|&i| b.shape.contains(x, d, i));
        shapes.push(b.shape);
        train_scores.push(b.score);
    }
    if shapes.is_empty() {
        return Err("no gate improves on taking every event: the target is not separated on these markers".into());
    }
    if s.mode == Mode::Rectangle {
        polish(&mut shapes, x, d, &train, target, total_t, s.beta);
        // an interval open on both sides holds every event: it is no gate
        if shapes.len() > 1 {
            let all = shapes.clone();
            shapes.retain(|g| !matches!(g, Shape::Interval { lo, hi, .. } if *lo == f64::NEG_INFINITY && *hi == f64::INFINITY));
            if shapes.is_empty() {
                shapes = all;
            }
        }
        train_scores = eval(&shapes, x, d, &train, target, s.beta);
    }
    let val_scores = if val.is_empty() { vec![] } else { eval(&shapes, x, d, &val, target, s.beta) };
    let all_rows: Vec<usize> = (0..n).collect();
    let all = *eval(&shapes, x, d, &all_rows, target, s.beta).last().unwrap();
    let steps = shapes.into_iter().enumerate().map(|(k, shape)| Step { shape, train: train_scores[k], validation: val_scores.get(k).copied() }).collect();
    Ok(HyperResult {
        steps,
        zero_variance,
        n_used: train.len() + val.len(),
        n_train: train.len(),
        n_validation: val.len(),
        target_train: total_t,
        target_validation: val.iter().filter(|&&i| target[i]).count(),
        all,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` events on `d` markers uniform in 0..10, the target being those inside a known box on markers 0 and 2
    /// (and marker 3 above 4); marker `d - 1` is constant.
    fn boxed(n: usize, d: usize, seed: u64) -> (Vec<f64>, Vec<bool>) {
        let mut r = Rng::new(seed);
        let mut x = vec![0.0; n * d];
        let mut t = vec![false; n];
        for i in 0..n {
            for c in 0..d {
                x[i * d + c] = if c == d - 1 { 5.0 } else { 10.0 * r.next_f64() };
            }
            let v = |c: usize| x[i * d + c];
            t[i] = (2.0..6.0).contains(&v(0)) && (3.0..8.0).contains(&v(2)) && v(3) >= 4.0;
        }
        (x, t)
    }

    #[test]
    fn a_population_defined_by_a_box_is_recovered_with_rectangles_near_f1_one() {
        let (n, d) = (40_000, 6);
        let (x, t) = boxed(n, d, 3);
        let s = Settings::default();
        let r = hyperfinder(&x, n, d, &t, &[], &s).unwrap();
        let last = r.steps.last().unwrap();
        assert!(last.train.fbeta > 0.97, "train {:?}", r.steps);
        let v = last.validation.unwrap();
        eprintln!("box recovered: {} gate(s), train F1 {:.4}, validation F1 {:.4}, all events F1 {:.4}", r.steps.len(), last.train.fbeta, v.fbeta, r.all.fbeta);
        assert!(v.fbeta > 0.95, "validation {v:?}");
        assert!(r.all.fbeta > 0.96);
        // the defining markers only, the constant one left out and reported
        let used: std::collections::BTreeSet<usize> = r.steps.iter().flat_map(|s| s.shape.columns()).collect();
        assert!(used.contains(&0) && used.contains(&2) && used.contains(&3), "{used:?}");
        assert!(!used.contains(&1) && !used.contains(&4), "{used:?}");
        assert_eq!(r.zero_variance, vec![d - 1]);
        // every gate is an interval or a rectangle (sortable), and the box edges are found within the cut spacing
        for st in &r.steps {
            match &st.shape {
                Shape::Interval { col: 3, lo, hi } => assert!((lo - 4.0).abs() < 0.25 && hi.is_infinite(), "{lo} {hi}"),
                Shape::Rectangle { x: 0, y: 2, x0, x1, y0, y1 } => assert!((x0 - 2.0).abs() < 0.25 && (x1 - 6.0).abs() < 0.25 && (y0 - 3.0).abs() < 0.25 && (y1 - 8.0).abs() < 0.25, "{:?}", st.shape),
                Shape::Interval { .. } | Shape::Rectangle { .. } => {}
                other => panic!("not sortable: {other:?}"),
            }
        }
        // the split is the one asked for, stratified
        assert_eq!(r.n_used, n);
        assert!((r.n_train as f64 / n as f64 - 0.7).abs() < 0.001);
        assert!((r.target_train as f64 / (r.target_train + r.target_validation) as f64 - 0.7).abs() < 0.01);
    }

    #[test]
    fn the_same_seed_gives_the_same_gates_and_down_sampling_is_reported() {
        let (n, d) = (20_000, 5);
        let (x, t) = boxed(n, d, 9);
        let s = Settings { max_events: 5000, seed: 42, ..Settings::default() };
        let a = hyperfinder(&x, n, d, &t, &[], &s).unwrap();
        let b = hyperfinder(&x, n, d, &t, &[], &s).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.n_used, 5000);
        let c = hyperfinder(&x, n, d, &t, &[], &Settings { seed: 43, ..s.clone() }).unwrap();
        assert!(a.target_train != c.target_train || a.steps != c.steps, "another seed draws other events");
        assert!(c.all.fbeta > 0.9 && a.all.fbeta > 0.9);
    }

    #[test]
    fn a_small_beta_buys_purity_with_yield() {
        // the target is a dense blob with a halo of target events mixed into the background
        let mut r = Rng::new(5);
        let (n, d) = (30_000, 3);
        let mut x = vec![0.0; n * d];
        let mut t = vec![false; n];
        for i in 0..n {
            let core = i % 5 == 0;
            for c in 0..d {
                x[i * d + c] = if core { 6.0 + r.next_f64() } else { 10.0 * r.next_f64() };
            }
            t[i] = core || (i % 7 == 0 && x[i * d] > 5.0);
        }
        let pure = hyperfinder(&x, n, d, &t, &[], &Settings { beta: 0.3, ..Settings::default() }).unwrap();
        let yieldy = hyperfinder(&x, n, d, &t, &[], &Settings { beta: 3.0, ..Settings::default() }).unwrap();
        assert!(pure.all.precision > yieldy.all.precision, "{:?} vs {:?}", pure.all, yieldy.all);
        assert!(yieldy.all.recall > pure.all.recall);
    }

    #[test]
    fn polygon_mode_uses_hulls_and_bad_input_is_refused() {
        let (n, d) = (20_000, 4);
        let (x, t) = boxed(n, d, 11);
        let r = hyperfinder(&x, n, d, &t, &[], &Settings { mode: Mode::Polygon, ..Settings::default() }).unwrap();
        assert!(r.steps.iter().all(|s| matches!(s.shape, Shape::Polygon { .. })));
        assert!(r.all.fbeta > 0.85, "{:?}", r.all);
        assert!(hyperfinder(&x, n, d, &vec![false; n], &[], &Settings::default()).is_err());
        assert!(hyperfinder(&x, n, d, &t, &[3], &Settings { mode: Mode::Polygon, ..Settings::default() }).is_err(), "one marker cannot make a polygon");
        assert!(Settings { beta: 0.0, ..Settings::default() }.check().is_err());
        assert!(Settings { train_fraction: 0.05, ..Settings::default() }.check().is_err());
        // settings round-trip
        let s = Settings { mode: Mode::Polygon, beta: 0.5, seed: 77, max_events: 0, ..Settings::default() };
        assert_eq!(Settings::from_json(&Json::parse(&s.to_json().write()).unwrap()).unwrap(), s);
        // no validation part when asked
        let r = hyperfinder(&x, n, d, &t, &[], &Settings { train_fraction: 1.0, ..Settings::default() }).unwrap();
        assert!(r.n_validation == 0 && r.steps.iter().all(|s| s.validation.is_none()));
    }
}
