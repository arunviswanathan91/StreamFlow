//! GateMeClass: cell-type annotation from a marker table (Caligola et al., "GateMeClass: Gate mining and
//! classification of cytometry data", *Bioinformatics* 2024, btae322).
//!
//! Ported from the GateMeClass R package (`R/GateMeClass.R`: `generate_set_values`, `parse_marker_table`,
//! `set_marker_expression`, `set_marker_expression_GMM`, `cell_classification`), which carries this notice:
//!
//! > MIT License
//! >
//! > Copyright (c) 2023 Simone Caligola
//! >
//! > Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
//! > documentation files (the "Software"), to deal in the Software without restriction, including without limitation
//! > the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and
//! > to permit persons to whom the Software is furnished to do so, subject to the following conditions:
//! >
//! > The above copyright notice and this permission notice shall be included in all copies or substantial portions
//! > of the Software.
//! >
//! > THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO
//! > THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! > AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF
//! > CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
//! > DEALINGS IN THE SOFTWARE.
//!
//! The method: each marker of the table is split into negative / positive (or negative / mid / positive when a row
//! uses `m`) by a one-dimensional mixture of 2 (or 3) Gaussians; a marker that does not split in a group of cells is
//! tried again inside each group the split markers made (the hierarchical queue of `set_marker_expression`). Every
//! event then has a signature (`+`, `-`, `m`, or `*` where its marker never split), which is matched against the
//! table expanded to every combination it allows (`|`: at least one of these markers has the sign; `^`: these
//! markers are not all alike), with the R code's rule for an event that matches several rows.
//!
//! What differs from the R package, and why:
//! * The per-marker mixture is StreamFLOW's own EM ([`crate::mixture`]), not mclust (GPL): equal variances by default
//!   (mclust's "E", GateMeClass's default), unequal on request ("V"), each with the R code's monotone correction
//!   (an event below the lowest mean is never `+`, above the highest never `-`) for unequal variances.
//! * The mixture is fitted on a seeded sample of at most `fit_events` events of the group and every event gets its
//!   own MAP label; the R default fits a 10% sample and labels the rest by k-nearest neighbours.
//! * A group's fit that fails (a singular variance) or has too few events leaves the marker unsplit there, and is
//!   reported; it is not hidden.
//! * Groups pushed on the queue keep the markers' 2/3-class choice (the R code drops it there, which would stop with
//!   an error the rare time it is reached).
//! * Unmatched events stay "unassigned" unless the caller asks for the k-nearest-neighbour refinement (the R
//!   default `reject_option = FALSE`); the mutual-nearest-neighbour reject option (batchelor, GPL-3) is not ported.
//! * Optionally (`SplitRule::Bic`) a marker counts as split only when 2 components beat 1 on BIC, instead of the R
//!   rule "both classes are occupied"; a marker with three levels then needs 3 components to beat both 2 and 1, and is
//!   otherwise judged as one with two.

use crate::mixture::{fit, Covariance, Settings as MixSettings};
use crate::rng::Rng;
use std::collections::HashMap;

/// A table cell: what a cell type requires of one marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    Pos,
    Neg,
    /// Mid (dim) expression: the middle of three classes.
    Mid,
    /// Not used for this type.
    Any,
    /// `+|`: positive, or another `|` marker of the row has its sign (at least one of them holds).
    PosOr,
    /// `-|`
    NegOr,
    /// `+^`: the `^` markers of the row are not all alike.
    PosXor,
    /// `-^`
    NegXor,
}

impl Sign {
    /// `+ - m * +| -| +^ -^`, and words: pos, neg, mid/dim/int/lo, any/(empty).
    pub fn parse(s: &str) -> Result<Sign, String> {
        Ok(match s.trim().to_ascii_lowercase().as_str() {
            "+" | "pos" | "positive" | "hi" | "high" | "bright" => Sign::Pos,
            "-" | "neg" | "negative" => Sign::Neg,
            "m" | "mid" | "dim" | "int" | "intermediate" | "lo" | "low" => Sign::Mid,
            "*" | "any" | "" | "na" => Sign::Any,
            "+|" => Sign::PosOr,
            "-|" => Sign::NegOr,
            "+^" => Sign::PosXor,
            "-^" => Sign::NegXor,
            o => return Err(format!("'{o}' is not a marker sign: use + - m (mid) * (any) +| -| (at least one) +^ -^ (not all alike)")),
        })
    }

    pub fn text(self) -> &'static str {
        match self {
            Sign::Pos => "+",
            Sign::Neg => "-",
            Sign::Mid => "m",
            Sign::Any => "*",
            Sign::PosOr => "+|",
            Sign::NegOr => "-|",
            Sign::PosXor => "+^",
            Sign::NegXor => "-^",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CellType {
    pub name: String,
    /// One sign per marker of the table.
    pub signs: Vec<Sign>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub markers: Vec<String>,
    pub types: Vec<CellType>,
}

impl Table {
    /// From `(type, [(marker, sign)])` rows: markers in order of first mention, a marker a row does not name is `*`.
    pub fn from_rows(rows: &[(String, Vec<(String, Sign)>)]) -> Result<Table, String> {
        let mut markers: Vec<String> = Vec::new();
        for (_, r) in rows {
            for (m, _) in r {
                if !markers.iter().any(|x| x.eq_ignore_ascii_case(m)) {
                    markers.push(m.clone());
                }
            }
        }
        let mut types = Vec::new();
        for (name, r) in rows {
            let name = name.trim();
            if name.is_empty() {
                return Err("a cell type has no name".into());
            }
            if types.iter().any(|t: &CellType| t.name.eq_ignore_ascii_case(name)) {
                return Err(format!("the cell type '{name}' is in the table twice: each type is one row"));
            }
            let mut signs = vec![Sign::Any; markers.len()];
            for (m, s) in r {
                let j = markers.iter().position(|x| x.eq_ignore_ascii_case(m)).expect("collected above");
                signs[j] = *s;
            }
            types.push(CellType { name: name.to_string(), signs });
        }
        if types.is_empty() || markers.is_empty() {
            return Err("the marker table is empty".into());
        }
        let t = Table { markers, types };
        t.expanded()?;
        Ok(t)
    }

    /// Whether a marker is split in three classes (some row asks for `m`).
    pub fn three_class(&self, marker: usize) -> bool {
        self.types.iter().any(|t| t.signs[marker] == Sign::Mid)
    }

    /// The table expanded to every signature each row allows (GateMeClass's `generate_set_values`), sorted as
    /// `cell_classification` sorts it.
    fn expanded(&self) -> Result<Vec<Pattern>, String> {
        let m = self.markers.len();
        let mut out = Vec::new();
        for (ti, t) in self.types.iter().enumerate() {
            let ors: Vec<usize> = (0..m).filter(|&j| matches!(t.signs[j], Sign::PosOr | Sign::NegOr)).collect();
            let xors: Vec<usize> = (0..m).filter(|&j| matches!(t.signs[j], Sign::PosXor | Sign::NegXor)).collect();
            if ors.len() == 1 || xors.len() == 1 {
                return Err(format!("{}: | and ^ must be set on at least 2 markers of a row", t.name));
            }
            let choices: Vec<Vec<u8>> = t
                .signs
                .iter()
                .map(|s| match s {
                    Sign::Pos => vec![b'+'],
                    Sign::Neg => vec![b'-'],
                    Sign::Mid => vec![b'm'],
                    Sign::Any => vec![b'*'],
                    _ => vec![b'+', b'-'],
                })
                .collect();
            // expand.grid order: the first marker varies fastest
            let total: usize = choices.iter().map(Vec::len).try_fold(1usize, |a, b| a.checked_mul(b)).filter(|t| *t <= 1 << 20).ok_or_else(|| format!("{}: too many | and ^ markers in one row (20 at most)", t.name))?;
            for mut idx in 0..total {
                let mut p = vec![0u8; m];
                for j in 0..m {
                    p[j] = choices[j][idx % choices[j].len()];
                    idx /= choices[j].len();
                }
                let own = |j: usize| if matches!(t.signs[j], Sign::PosOr | Sign::PosXor) { b'+' } else { b'-' };
                let opp = |j: usize| if own(j) == b'+' { b'-' } else { b'+' };
                // |: drop the one combination where every | marker has the opposite sign
                if !ors.is_empty() && ors.iter().all(|&j| p[j] == opp(j)) {
                    continue;
                }
                // ^: drop the combinations where every ^ marker has its sign, or every one the opposite
                if !xors.is_empty() && (xors.iter().all(|&j| p[j] == own(j)) || xors.iter().all(|&j| p[j] == opp(j))) {
                    continue;
                }
                if p.iter().all(|&c| c == b'*') {
                    continue;
                }
                out.push(Pattern::new(ti, p));
            }
        }
        if out.is_empty() {
            return Err("no cell type of the table requires anything of a marker".into());
        }
        // order(N2), then order(N3) when some row uses m, then order(N): R's order() is stable
        let mid = out.iter().any(|p| p.n_mid > 0);
        out.sort_by_key(|p| (p.n_pos, if mid { p.n_mid } else { 0 }, p.n_neg));
        Ok(out)
    }
}

#[derive(Debug, Clone)]
struct Pattern {
    cell: usize,
    pattern: Vec<u8>,
    /// Positions that are not `*`.
    pos: Vec<usize>,
    n_pos: usize,
    n_neg: usize,
    n_mid: usize,
}

impl Pattern {
    fn new(cell: usize, pattern: Vec<u8>) -> Pattern {
        let pos = (0..pattern.len()).filter(|&j| pattern[j] != b'*').collect();
        let count = |c: u8| pattern.iter().filter(|&&v| v == c).count();
        Pattern { cell, n_pos: count(b'+'), n_neg: count(b'-'), n_mid: count(b'm'), pattern, pos }
    }

    fn matches(&self, sig: &[u8]) -> bool {
        self.pos.iter().all(|&j| sig[j] == self.pattern[j])
    }
}

/// When a marker counts as split in a group of events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitRule {
    /// GateMeClass's rule: the 2-component fit puts events in both classes.
    Occupied,
    /// The fit must also have a lower BIC than every fit with fewer components.
    Bic,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// `Tied` = equal variances (mclust "E", the default); `Full` = unequal ("V").
    pub covariance: Covariance,
    pub split_rule: SplitRule,
    /// A group with fewer events is not split.
    pub min_events: usize,
    /// The mixture is fitted on a seeded sample of at most this many events of a group.
    pub fit_events: usize,
    /// k-nearest-neighbour refinement of the unassigned events (`Some(k)`), on at most `refine_train` assigned events.
    pub refine: Option<usize>,
    pub refine_train: usize,
    pub seed: u64,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { covariance: Covariance::Tied, split_rule: SplitRule::Occupied, min_events: 50, fit_events: 20_000, refine: None, refine_train: 10_000, seed: 1 }
    }
}

/// What happened to one marker in one group of events.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Split: the boundaries between the classes on the marker's (scaled) values (1 for -/+, 2 for -/m/+) and the
    /// events in each class (-, m, +).
    Split { boundaries: Vec<f64>, counts: [usize; 3] },
    /// Every event fell in one class (or, with [`SplitRule::Bic`], one Gaussian fits better).
    NotSplit(String),
    TooFew,
    /// The mixture could not be fitted; the marker stays unsplit in this group.
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MarkerStep {
    pub marker: usize,
    /// The group: the classes the markers split before had in it (empty = every event).
    pub group: Vec<(usize, u8)>,
    pub events: usize,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Annotation {
    /// The type of every event (index into the table's types), `None` = unassigned.
    pub labels: Vec<Option<usize>>,
    /// Every event's signature, one of `+ - m *` per marker.
    pub signatures: Vec<Vec<u8>>,
    pub counts: Vec<usize>,
    pub unassigned: usize,
    /// Events matched by several rows in a way the rule cannot settle (counted in `unassigned`).
    pub ambiguous: usize,
    /// Unassigned events given a type by the k-nearest-neighbour refinement.
    pub refined: usize,
    pub steps: Vec<MarkerStep>,
}

/// Split one marker's values into classes: `b'-'`, `b'm'`, `b'+'` per event, or why not.
fn split(values: &[f64], three: bool, s: &Settings, seed: u64) -> (Option<Vec<u8>>, Outcome) {
    let n = values.len();
    if n < s.min_events.max(2) {
        return (None, Outcome::TooFew);
    }
    let sample: Vec<f64> = if n > s.fit_events.max(10) { Rng::new(seed).choose_sorted(n, s.fit_events.max(10)).into_iter().map(|i| values[i]).collect() } else { values.to_vec() };
    let ms = |k: usize| MixSettings { covariance: s.covariance, max_iter: 200, ..MixSettings::gaussian(k, seed) };
    let fitk = |k: usize| fit(&sample, sample.len(), 1, &ms(k));
    let two = |values: &[f64]| -> Result<(Vec<u8>, Vec<f64>), String> {
        let f = fitk(2).map_err(|e| e.to_string())?;
        if s.split_rule == SplitRule::Bic {
            let one = fitk(1).map_err(|e| e.to_string())?;
            if f.bic >= one.bic {
                return Err(format!("unimodal: one Gaussian fits better (BIC {:.1} vs {:.1} for two)", one.bic, f.bic));
            }
        }
        let means = &f.model.means;
        let (lo, hi) = if means[0] <= means[1] { (0, 1) } else { (1, 0) };
        let (labels, _) = f.model.predict(values, values.len());
        let mut out: Vec<u8> = labels.iter().map(|&l| if l == hi { b'+' } else { b'-' }).collect();
        if s.covariance != Covariance::Tied {
            for (o, &v) in out.iter_mut().zip(values) {
                if v < means[lo] && *o == b'+' {
                    *o = b'-';
                }
                if v > means[hi] && *o == b'-' {
                    *o = b'+';
                }
            }
        }
        Ok((out, vec![means[lo], means[hi]]))
    };
    let result: Result<(Vec<u8>, Vec<f64>), String> = if three {
        match fitk(3) {
            Err(e) => Err(e.to_string()),
            Ok(f) => {
                let (labels, _) = f.model.predict(values, values.len());
                let mut occupied = [false; 3];
                labels.iter().for_each(|&l| occupied[l] = true);
                let by_bic = s.split_rule == SplitRule::Bic && [1, 2].iter().any(|&k| fitk(k).is_ok_and(|g| g.bic <= f.bic));
                if by_bic || occupied.iter().filter(|&&o| o).count() == 2 {
                    // GateMeClass: a 3-class fit that fills only two classes is fitted again with two
                    two(values)
                } else {
                    let mut order = [0usize, 1, 2];
                    order.sort_by(|&a, &b| f.model.means[a].total_cmp(&f.model.means[b]));
                    let class = |l: usize| if l == order[0] { b'-' } else if l == order[1] { b'm' } else { b'+' };
                    let mu: Vec<f64> = order.iter().map(|&c| f.model.means[c]).collect();
                    let mut out: Vec<u8> = labels.iter().map(|&l| class(l)).collect();
                    if s.covariance != Covariance::Tied {
                        for (o, &v) in out.iter_mut().zip(values) {
                            if v < mu[0] && *o == b'+' {
                                *o = b'-';
                            }
                            if v < mu[1] && *o == b'+' {
                                *o = b'm';
                            }
                            if v > mu[2] && *o == b'-' {
                                *o = b'+';
                            }
                            if v > mu[1] && *o == b'-' {
                                *o = b'm';
                            }
                            if v < mu[0] && *o == b'm' {
                                *o = b'-';
                            }
                            if v > mu[2] && *o == b'm' {
                                *o = b'+';
                            }
                        }
                    }
                    Ok((out, mu))
                }
            }
        }
    } else {
        two(values)
    };
    match result {
        Err(e) if e.starts_with("unimodal") => (None, Outcome::NotSplit(e)),
        Err(e) => (None, Outcome::Failed(e)),
        Ok((labels, _means)) => {
            let mut counts = [0usize; 3];
            for &l in &labels {
                counts[match l {
                    b'-' => 0,
                    b'm' => 1,
                    _ => 2,
                }] += 1;
            }
            if counts.iter().filter(|&&c| c > 0).count() < 2 {
                return (None, Outcome::NotSplit("every event fell in one class".into()));
            }
            // the boundaries: halfway between the brightest event of a class and the dimmest of the next
            let mut boundaries = Vec::new();
            for (a, b) in [(b'-', b'm'), (b'm', b'+'), (b'-', b'+')] {
                if a == b'-' && b == b'+' && counts[1] > 0 {
                    continue;
                }
                let top = labels.iter().zip(values).filter(|(l, _)| **l == a).map(|(_, v)| *v).fold(f64::NEG_INFINITY, f64::max);
                let bottom = labels.iter().zip(values).filter(|(l, _)| **l == b).map(|(_, v)| *v).fold(f64::INFINITY, f64::min);
                if top.is_finite() && bottom.is_finite() {
                    boundaries.push(0.5 * (top + bottom));
                }
            }
            (Some(labels), Outcome::Split { boundaries, counts })
        }
    }
}

/// Annotate `n` events: `x` is `n x m` row-major with the table's markers as columns, on the scale the markers are
/// split on (the plotted axes).
pub fn annotate(x: &[f64], n: usize, table: &Table, s: &Settings) -> Result<Annotation, String> {
    let m = table.markers.len();
    if x.len() != n * m {
        return Err(format!("{} values are not {n} events x {m} markers", x.len()));
    }
    if x.iter().any(|v| !v.is_finite()) {
        return Err("the marker values hold NaN or infinite values".into());
    }
    let patterns = table.expanded()?;
    let mut sig = vec![vec![b'*'; m]; n];
    let mut steps = Vec::new();
    // the hierarchical queue of set_marker_expression
    let mut queue: std::collections::VecDeque<(Vec<usize>, Vec<usize>, Vec<(usize, u8)>)> = std::collections::VecDeque::new();
    queue.push_back(((0..n).collect(), (0..m).collect(), vec![]));
    let mut counter = 0u64;
    while let Some((rows, markers, group)) = queue.pop_front() {
        let mut split_markers = Vec::new();
        let mut unsplit = Vec::new();
        for &j in &markers {
            counter += 1;
            let vals: Vec<f64> = rows.iter().map(|&r| x[r * m + j]).collect();
            let seed = s.seed.wrapping_add(counter.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let (labels, outcome) = split(&vals, table.three_class(j), s, seed);
            steps.push(MarkerStep { marker: j, group: group.clone(), events: rows.len(), outcome });
            match labels {
                Some(l) => {
                    for (&r, c) in rows.iter().zip(l) {
                        sig[r][j] = c;
                    }
                    split_markers.push(j);
                }
                None => unsplit.push(j),
            }
        }
        if unsplit.is_empty() || split_markers.is_empty() {
            // nothing left to try (markers that split nowhere stay '*')
            continue;
        }
        // try the unsplit markers again inside each group the split ones made, in order of first appearance
        let mut groups: Vec<(Vec<u8>, Vec<usize>)> = Vec::new();
        let mut at: HashMap<Vec<u8>, usize> = HashMap::new();
        for &r in &rows {
            let key: Vec<u8> = split_markers.iter().map(|&j| sig[r][j]).collect();
            let g = *at.entry(key.clone()).or_insert_with(|| {
                groups.push((key, Vec::new()));
                groups.len() - 1
            });
            groups[g].1.push(r);
        }
        for (key, members) in groups {
            let mut g = group.clone();
            g.extend(split_markers.iter().zip(key).map(|(&j, c)| (j, c)));
            queue.push_back((members, unsplit.clone(), g));
        }
    }
    // classification, once per distinct signature
    let same_positions = patterns.windows(2).all(|w| w[0].pos == w[1].pos);
    let mut memo: HashMap<Vec<u8>, (Option<usize>, bool)> = HashMap::new();
    let mut labels = Vec::with_capacity(n);
    let mut ambiguous = 0;
    for sg in &sig {
        let (lab, amb) = *memo.entry(sg.clone()).or_insert_with(|| classify(&patterns, sg, same_positions));
        labels.push(lab);
        if amb {
            ambiguous += 1;
        }
    }
    let mut refined = 0;
    if let Some(k) = s.refine {
        refined = knn_refine(x, n, m, &mut labels, k.max(1), s.refine_train.max(1), s.seed);
    }
    let mut counts = vec![0usize; table.types.len()];
    let mut unassigned = 0;
    for l in &labels {
        match l {
            Some(t) => counts[*t] += 1,
            None => unassigned += 1,
        }
    }
    Ok(Annotation { labels, signatures: sig, counts, unassigned, ambiguous, refined, steps })
}

/// GateMeClass's `cell_classification` for one signature: the type, and whether several rows matched without a
/// winner.
fn classify(patterns: &[Pattern], sig: &[u8], same_positions: bool) -> (Option<usize>, bool) {
    let hits: Vec<usize> = (0..patterns.len()).filter(|&j| patterns[j].matches(sig)).collect();
    match hits.len() {
        0 => (None, false),
        1 => (Some(patterns[hits[0]].cell), false),
        _ if same_positions => (None, true),
        _ => {
            // several rows: unclassified when two of them have the same numbers of + and -, else the last (the one
            // with the most +, then m, then -)
            let mut keys: Vec<(usize, usize)> = hits.iter().map(|&j| (patterns[j].n_pos, patterns[j].n_neg)).collect();
            keys.sort_unstable();
            if keys.windows(2).any(|w| w[0] == w[1]) {
                (None, true)
            } else {
                (Some(patterns[*hits.last().expect("several")].cell), false)
            }
        }
    }
}

/// Unassigned events get the majority type of their `k` nearest assigned events (Euclidean on the markers; a tie
/// goes to the type of the nearest of the tied). Returns how many were given a type.
fn knn_refine(x: &[f64], n: usize, m: usize, labels: &mut [Option<usize>], k: usize, train_cap: usize, seed: u64) -> usize {
    let assigned: Vec<usize> = (0..n).filter(|&i| labels[i].is_some()).collect();
    let todo: Vec<usize> = (0..n).filter(|&i| labels[i].is_none()).collect();
    if assigned.is_empty() || todo.is_empty() {
        return 0;
    }
    let train: Vec<usize> = if assigned.len() > train_cap { Rng::new(seed ^ 0x6b6e_6e).choose_sorted(assigned.len(), train_cap).into_iter().map(|i| assigned[i]).collect() } else { assigned };
    let k = k.min(train.len());
    let snapshot: Vec<Option<usize>> = labels.to_vec();
    let chunk = 1024;
    let parts: Vec<Vec<usize>> = {
        let work = |a: usize, b: usize| -> Vec<usize> {
            todo[a..b]
                .iter()
                .map(|&i| {
                    let row = &x[i * m..(i + 1) * m];
                    let mut best: Vec<(f64, usize)> = Vec::with_capacity(k + 1);
                    for &t in &train {
                        let d: f64 = row.iter().zip(&x[t * m..(t + 1) * m]).map(|(a, b)| (a - b) * (a - b)).sum();
                        if best.len() < k || d < best[best.len() - 1].0 {
                            let p = best.partition_point(|e| e.0 <= d);
                            best.insert(p, (d, t));
                            best.truncate(k);
                        }
                    }
                    let mut votes: HashMap<usize, (usize, usize)> = HashMap::new();
                    for (rank, &(_, t)) in best.iter().enumerate() {
                        let e = votes.entry(snapshot[t].expect("training events are assigned")).or_insert((0, rank));
                        e.0 += 1;
                    }
                    votes.into_iter().max_by(|a, b| a.1 .0.cmp(&b.1 .0).then(b.1 .1.cmp(&a.1 .1))).map(|v| v.0).expect("k >= 1")
                })
                .collect()
        };
        let chunks = todo.len().div_ceil(chunk);
        let threads = std::thread::available_parallelism().map_or(1, |t| t.get()).min(16).min(chunks).max(1);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut out: Vec<Option<Vec<usize>>> = vec![None; chunks];
        std::thread::scope(|sc| {
            let hs: Vec<_> = (0..threads)
                .map(|_| {
                    sc.spawn(|| {
                        let mut mine = Vec::new();
                        loop {
                            let c = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if c >= chunks {
                                break;
                            }
                            mine.push((c, work(c * chunk, ((c + 1) * chunk).min(todo.len()))));
                        }
                        mine
                    })
                })
                .collect();
            for h in hs {
                for (c, v) in h.join().expect("a kNN worker panicked") {
                    out[c] = Some(v);
                }
            }
        });
        out.into_iter().map(|o| o.expect("every chunk ran")).collect()
    };
    for (&i, l) in todo.iter().zip(parts.into_iter().flatten()) {
        labels[i] = Some(l);
    }
    todo.len()
}

/// A "CD3+CD4+CD8-" signature split on known marker names (longest name first at each place).
pub fn parse_narrow(gate: &str, known: &[String]) -> Result<Vec<(String, Sign)>, String> {
    let mut names: Vec<&String> = known.iter().collect();
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    let mut out = Vec::new();
    let mut rest = gate.trim();
    while !rest.is_empty() {
        rest = rest.trim_start_matches([' ', ',', ';']);
        if rest.is_empty() {
            break;
        }
        let low = rest.to_ascii_lowercase();
        let name = names.iter().find(|n| low.starts_with(&n.to_ascii_lowercase())).ok_or_else(|| format!("'{rest}' does not start with a known marker ({})", known.join(", ")))?;
        rest = &rest[name.len()..];
        let sign_len = ["+|", "-|", "+^", "-^", "+", "-", "m", "*"].iter().find(|s| rest.starts_with(*s)).map(|s| s.len()).ok_or_else(|| format!("marker {name} has no sign (+ - m * +| -| +^ -^) in '{gate}'"))?;
        out.push(((*name).clone(), Sign::parse(&rest[..sign_len])?));
        rest = &rest[sign_len..];
    }
    if out.is_empty() {
        return Err(format!("'{gate}' names no marker"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[(&str, &[(&str, &str)])]) -> Table {
        Table::from_rows(&rows.iter().map(|(n, r)| (n.to_string(), r.iter().map(|(m, s)| (m.to_string(), Sign::parse(s).unwrap())).collect())).collect::<Vec<_>>()).unwrap()
    }

    fn normal(r: &mut Rng) -> f64 {
        let (u, v) = (r.next_f64().max(1e-300), r.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    /// Lymphocyte-like data on two markers (CD3, CD4): T helpers CD3+CD4+, T killers CD3+CD4-, B cells CD3-CD4-,
    /// monocytes CD3-CD4 dim.
    fn lymph(seed: u64) -> (Vec<f64>, Vec<usize>) {
        let mut r = Rng::new(seed);
        let mut x = Vec::new();
        let mut truth = Vec::new();
        for (t, (cd3, cd4), n) in [(0, (3.0, 3.0), 600), (1, (3.0, 0.5), 400), (2, (0.5, 0.5), 300), (3, (0.5, 1.7), 200)] {
            for _ in 0..n {
                x.push(cd3 + 0.3 * normal(&mut r));
                x.push(cd4 + 0.3 * normal(&mut r));
                truth.push(t);
            }
        }
        (x, truth)
    }

    #[test]
    fn a_marker_table_annotates_four_populations() {
        let (x, truth) = lymph(1);
        let t = table(&[("Th", &[("CD3", "+"), ("CD4", "+")]), ("Tc", &[("CD3", "+"), ("CD4", "-")]), ("B", &[("CD3", "-"), ("CD4", "-")]), ("Mono", &[("CD3", "-"), ("CD4", "m")])]);
        assert!(t.three_class(1) && !t.three_class(0));
        let a = annotate(&x, truth.len(), &t, &Settings::default()).unwrap();
        let right = a.labels.iter().zip(&truth).filter(|(l, t)| **l == Some(**t)).count();
        assert!(right as f64 > 0.97 * truth.len() as f64, "{right} of {} right; counts {:?}, steps {:?}", truth.len(), a.counts, a.steps);
        assert_eq!(a.counts.iter().sum::<usize>() + a.unassigned, truth.len());
        // an event is unassigned exactly when its signature fits no row (CD3+CD4m, or a monocyte in the far tail of
        // its CD4 peak that reads CD3-CD4+), and an event whose signature fits a row always gets that row
        let rows: [&[u8]; 4] = [b"++", b"+-", b"--", b"-m"];
        for (l, s) in a.labels.iter().zip(&a.signatures) {
            assert_eq!(l.is_none(), !rows.contains(&s.as_slice()), "{:?} {}; steps {:?}", l, String::from_utf8_lossy(s), a.steps);
        }
        // deterministic
        assert_eq!(a, annotate(&x, truth.len(), &t, &Settings::default()).unwrap());
    }

    #[test]
    fn tregs_are_found_with_the_bic_split_rule() {
        // FoxP3 positives exist only among CD4+ events (a fifth of them); CD4- events have one broad FoxP3 peak
        let mut r = Rng::new(3);
        let mut x = Vec::new();
        let mut truth = Vec::new();
        for i in 0..2000 {
            let cd4 = i < 1000;
            let treg = cd4 && i % 5 == 0;
            x.push(if cd4 { 3.0 } else { 0.5 } + 0.25 * normal(&mut r));
            // FoxP3 in CD4- events is a broad peak at 1.0; in CD4+ events two peaks at 0.5 and 2.0
            x.push(if !cd4 { 1.0 + 0.6 * normal(&mut r) } else if treg { 2.2 + 0.2 * normal(&mut r) } else { 0.5 + 0.2 * normal(&mut r) });
            truth.push(if treg { 0 } else if cd4 { 1 } else { 2 });
        }
        let t = table(&[("Treg", &[("CD4", "+"), ("FoxP3", "+")]), ("Tconv", &[("CD4", "+"), ("FoxP3", "-")]), ("Other", &[("CD4", "-")])]);
        let s = Settings { split_rule: SplitRule::Bic, ..Settings::default() };
        let a = annotate(&x, 2000, &t, &s).unwrap();
        let tregs = a.labels.iter().zip(&truth).filter(|(l, t)| **t == 0 && **l == Some(0)).count();
        let called = a.counts[0];
        assert!(tregs >= 190 && called <= 215, "Tregs found {tregs} of 200, called {called}; steps {:?}", a.steps);
        assert!(a.counts[2] >= 990, "{:?}", a.counts);
    }

    #[test]
    fn or_and_xor_expand_as_gatemeclass_does() {
        let t = table(&[("A", &[("X", "+|"), ("Y", "+|")]), ("B", &[("X", "+^"), ("Y", "+^"), ("Z", "-")])]);
        let p = t.expanded().unwrap();
        let of = |c: usize| p.iter().filter(|q| q.cell == c).map(|q| String::from_utf8(q.pattern.clone()).unwrap()).collect::<Vec<_>>();
        let mut a = of(0);
        a.sort();
        assert_eq!(a, vec!["++*", "+-*", "-+*"], "at least one of X, Y positive");
        let mut b = of(1);
        b.sort();
        assert_eq!(b, vec!["+--", "-+-"], "X and Y not alike");
        assert!(Table::from_rows(&[("C".into(), vec![("X".into(), Sign::PosOr), ("Y".into(), Sign::Pos)])]).is_err(), "a single | marker");
        assert!(Table::from_rows(&[("C".into(), vec![("X".into(), Sign::Pos)]), ("c".into(), vec![("X".into(), Sign::Neg)])]).is_err(), "a type twice");
    }

    #[test]
    fn several_matching_rows_follow_the_r_tie_rule() {
        // CD3+ T cells and the more specific CD3+CD4+ helpers: a CD3+CD4+ event matches both rows; it goes to the
        // row with more +
        let t = table(&[("T", &[("CD3", "+")]), ("Th", &[("CD3", "+"), ("CD4", "+")])]);
        let p = t.expanded().unwrap();
        let same = p.windows(2).all(|w| w[0].pos == w[1].pos);
        assert!(!same);
        assert_eq!(classify(&p, b"++", same), (Some(1), false));
        assert_eq!(classify(&p, b"+-", same), (Some(0), false));
        assert_eq!(classify(&p, b"-+", same), (None, false));
        // two rows with the same numbers of + and - and different markers: undecidable
        let t = table(&[("P", &[("A", "+"), ("B", "*")]), ("Q", &[("A", "*"), ("B", "+")])]);
        let p = t.expanded().unwrap();
        assert_eq!(classify(&p, b"++", false), (None, true));
        // all rows on the same markers: any double match is unclassified
        let t = table(&[("P", &[("A", "+|"), ("B", "+|")]), ("Q", &[("A", "+"), ("B", "+")])]);
        let p = t.expanded().unwrap();
        assert_eq!(classify(&p, b"++", true), (None, true));
    }

    #[test]
    fn narrow_signatures_parse_with_dashes_in_marker_names() {
        let known = vec!["CD4".to_string(), "CD45".to_string(), "CD45RA".to_string(), "HLA-DR".to_string()];
        let v = parse_narrow("CD45RA-HLA-DR+CD4m CD45+|", &known).unwrap();
        assert_eq!(v, vec![("CD45RA".into(), Sign::Neg), ("HLA-DR".into(), Sign::Pos), ("CD4".into(), Sign::Mid), ("CD45".into(), Sign::PosOr)]);
        assert!(parse_narrow("CD8+", &known).is_err());
        assert!(parse_narrow("CD4", &known).is_err());
    }

    #[test]
    fn knn_refinement_gives_unassigned_events_their_neighbours_type() {
        let (x, truth) = lymph(2);
        // without the monocyte row, the CD4-dim events are unassigned (or split into others)
        let t = table(&[("Th", &[("CD3", "+"), ("CD4", "+")]), ("Tc", &[("CD3", "+"), ("CD4", "-")]), ("B", &[("CD3", "-"), ("CD4", "-")]), ("X", &[("CD3", "-"), ("CD4", "m")])]);
        let plain = annotate(&x, truth.len(), &t, &Settings::default()).unwrap();
        let refined = annotate(&x, truth.len(), &t, &Settings { refine: Some(10), ..Settings::default() }).unwrap();
        assert_eq!(refined.unassigned, 0);
        assert_eq!(refined.refined, plain.unassigned);
        assert_eq!(plain.counts.iter().sum::<usize>() + plain.unassigned, refined.counts.iter().sum::<usize>());
    }

    #[test]
    fn the_bic_rule_holds_for_three_levels_too() {
        let mut r = Rng::new(4);
        let s = Settings { split_rule: SplitRule::Bic, ..Settings::default() };
        let mut of = |centres: &[f64]| -> Vec<f64> { (0..3000).map(|i| centres[i % centres.len()] + 0.3 * normal(&mut r)).collect() };
        let levels = |v: &[f64], s: &Settings| split(v, true, s, 1).0.map(|l| {
            let mut u = l.clone();
            u.sort();
            u.dedup();
            u.len()
        });
        let (one, two, three) = (of(&[1.0]), of(&[0.0, 3.0]), of(&[0.0, 2.5, 5.0]));
        assert_eq!((levels(&one, &s), levels(&two, &s), levels(&three, &s)), (None, Some(2), Some(3)));
        assert_eq!(levels(&three, &Settings::default()), Some(3));
    }
}
