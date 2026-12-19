//! Gating Tree (plan G3): marker positivity paths that set one group of samples apart from another, written from
//! Ono, "GatingTree: pathfinding analysis of group-specific effects in cytometry data", Cytometry A
//! 2025;107(7):476-96 (doi:10.1002/cyto.a.24948).
//!
//! Every event is positive or negative for each marker (one threshold per marker). A node is a combination of
//! marker states, e.g. CD25+ FoxP3+; for each sample `p_s` is the fraction of the sample's events in it.
//! * Enrichment `E = log2((mean p over experimental + 1e-10) / (mean p over control + 1e-10))`; the root has 0.
//! * Gating entropy: with `tau` the unweighted mean of the two group means, a sample is High when `p_s > tau`;
//!   `H = sum over High/Low of (n_class / N) H(group | class)` in bits, rounded to 3 places. Lower H = the node's
//!   frequency sorts the samples into their groups. The baseline is `H(group)`.
//! * Search: depth first from the root. The root's children are every marker + and -, untested. Below that a node
//!   is a leaf when any sample has fewer than `min_events` events in it; otherwise each unused marker state makes a
//!   child when `E_child > max(E_node, 0)` and `H_child < baseline` (a marker that does not split the node is
//!   skipped). Depth is capped.
//! * Paths: for each root-to-leaf path, the prefix up to its highest-E node, de-duplicated by its set of marker
//!   states (A+B+ is B+A+), with a Mann-Whitney test of `p_s` between the groups and Benjamini-Yekutieli q.

use crate::htest::mann_whitney_u;
use crate::ptest::{p_adjust, Adjust};

/// One marker state on a path: `(marker index, positive)`.
pub type State = (usize, bool);

#[derive(Debug, Clone, PartialEq)]
pub struct PathRow {
    /// Marker states, in the order the path took them.
    pub states: Vec<State>,
    pub enrichment: f64,
    pub entropy: f64,
    /// Mean fraction of each group's samples' events in the node (control, experimental).
    pub mean_ctrl: f64,
    pub mean_exp: f64,
    pub p: f64,
    pub q: f64,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub max_depth: usize,
    pub min_events: usize,
    pub max_nodes: usize,
    /// Rows kept: entropy at most, enrichment at least, mean fraction over all samples above.
    pub max_entropy: f64,
    pub min_enrichment: f64,
    pub min_avg_prop: f64,
}

impl Default for Options {
    fn default() -> Self {
        Options { max_depth: 3, min_events: 25, max_nodes: 200_000, max_entropy: 0.9, min_enrichment: 0.1, min_avg_prop: 0.001 }
    }
}

#[derive(Debug, Clone)]
pub struct GatingTree {
    pub rows: Vec<PathRow>,
    pub baseline_entropy: f64,
    pub nodes: usize,
    /// True when the node cap stopped the search early.
    pub capped: bool,
}

fn h2(counts: &[f64]) -> f64 {
    let n: f64 = counts.iter().sum();
    if n <= 0.0 {
        return 0.0;
    }
    -counts.iter().filter(|c| **c > 0.0).map(|c| (c / n) * (c / n).log2()).sum::<f64>()
}

/// Gating entropy of a node from its per-sample fractions; `exp[s]` says whether sample `s` is experimental.
pub fn gating_entropy(p: &[f64], exp: &[bool]) -> f64 {
    let mean = |want: bool| {
        let v: Vec<f64> = p.iter().zip(exp).filter(|(_, e)| **e == want).map(|(x, _)| *x).collect();
        v.iter().sum::<f64>() / v.len().max(1) as f64
    };
    let tau = 0.5 * (mean(true) + mean(false));
    let n = p.len() as f64;
    let mut h = 0.0;
    for high in [true, false] {
        let mut c = [0.0, 0.0];
        for (x, e) in p.iter().zip(exp) {
            if (*x > tau) == high {
                c[usize::from(*e)] += 1.0;
            }
        }
        h += (c[0] + c[1]) / n * h2(&c);
    }
    (h * 1000.0).round() / 1000.0
}

/// Enrichment of a node from its per-sample fractions.
pub fn enrichment(p: &[f64], exp: &[bool]) -> f64 {
    let mean = |want: bool| {
        let v: Vec<f64> = p.iter().zip(exp).filter(|(_, e)| **e == want).map(|(x, _)| *x).collect();
        v.iter().sum::<f64>() / v.len().max(1) as f64
    };
    ((mean(true) + 1e-10) / (mean(false) + 1e-10)).log2()
}

/// A root-to-leaf path: its states, and the enrichment, entropy and per-sample fractions of each node on it.
type Path = (Vec<State>, Vec<f64>, Vec<f64>, Vec<Vec<f64>>);

struct Search<'a> {
    bits: &'a [u64],
    sample: &'a [usize],
    totals: &'a [f64],
    exp: &'a [bool],
    m: usize,
    opt: &'a Options,
    baseline: f64,
    nodes: usize,
    capped: bool,
    /// Root-to-leaf paths as (states, E per node, H per node, p per node).
    paths: Vec<Path>,
}

impl Search<'_> {
    fn fractions(&self, events: &[u32]) -> (Vec<f64>, Vec<usize>) {
        let mut c = vec![0usize; self.totals.len()];
        for &e in events {
            c[self.sample[e as usize]] += 1;
        }
        (c.iter().zip(self.totals).map(|(n, t)| if *t > 0.0 { *n as f64 / t } else { 0.0 }).collect(), c)
    }

    fn split(&self, events: &[u32], marker: usize, pos: bool) -> Vec<u32> {
        events.iter().copied().filter(|&e| ((self.bits[e as usize] >> marker) & 1 == 1) == pos).collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn grow(&mut self, events: Vec<u32>, states: Vec<State>, es: Vec<f64>, hs: Vec<f64>, ps: Vec<Vec<f64>>, counts: Vec<usize>) {
        let depth = states.len();
        let e_node = *es.last().unwrap_or(&0.0);
        let mut children = 0;
        let used: u64 = states.iter().fold(0, |a, s| a | (1 << s.0));
        let leaf_by_size = depth >= 1 && counts.iter().any(|&c| c < self.opt.min_events);
        if depth < self.opt.max_depth && !leaf_by_size && !self.capped {
            for marker in 0..self.m {
                if used >> marker & 1 == 1 {
                    continue;
                }
                let pos = self.split(&events, marker, true);
                if pos.is_empty() || pos.len() == events.len() {
                    continue;
                }
                for state in [true, false] {
                    let child = if state { pos.clone() } else { self.split(&events, marker, false) };
                    let (p, c) = self.fractions(&child);
                    let (e, h) = (enrichment(&p, self.exp), gating_entropy(&p, self.exp));
                    if depth >= 1 && !(e > e_node.max(0.0) && h < self.baseline) {
                        continue;
                    }
                    if self.nodes >= self.opt.max_nodes {
                        self.capped = true;
                        break;
                    }
                    self.nodes += 1;
                    children += 1;
                    let mut st = states.clone();
                    st.push((marker, state));
                    let (mut e2, mut h2v, mut p2) = (es.clone(), hs.clone(), ps.clone());
                    e2.push(e);
                    h2v.push(h);
                    p2.push(p);
                    self.grow(child, st, e2, h2v, p2, c);
                }
            }
        }
        if children == 0 && depth > 0 {
            self.paths.push((states, es, hs, ps));
        }
    }
}

/// `bits[e]`: marker positivity of event `e` (bit k = marker k, at most 64); `sample[e]` its sample; `totals[s]` the
/// events of sample `s` (the denominators); `exp[s]` whether sample `s` is in the experimental group.
pub fn gating_tree(bits: &[u64], sample: &[usize], totals: &[f64], exp: &[bool], m: usize, opt: &Options) -> Result<GatingTree, String> {
    if m == 0 || m > 64 {
        return Err("give 1 to 64 markers".into());
    }
    if bits.len() != sample.len() || totals.len() != exp.len() {
        return Err("every event needs its sample, every sample its group".into());
    }
    let n_exp = exp.iter().filter(|e| **e).count();
    if n_exp < 2 || exp.len() - n_exp < 2 {
        return Err("each group needs two or more samples".into());
    }
    if sample.iter().any(|&s| s >= totals.len()) {
        return Err("an event names a sample that does not exist".into());
    }
    let baseline = (h2(&[n_exp as f64, (exp.len() - n_exp) as f64]) * 1000.0).round() / 1000.0;
    let mut s = Search { bits, sample, totals, exp, m, opt, baseline, nodes: 0, capped: false, paths: Vec::new() };
    let all: Vec<u32> = (0..bits.len() as u32).collect();
    let (_, c) = s.fractions(&all);
    s.grow(all, vec![], vec![], vec![], vec![], c);
    // each path's prefix up to its highest enrichment, de-duplicated by its set of states
    let mut seen = std::collections::BTreeSet::new();
    let mut rows = Vec::new();
    for (states, es, hs, ps) in &s.paths {
        let k = (0..es.len()).max_by(|&a, &b| es[a].total_cmp(&es[b]).then(b.cmp(&a))).unwrap_or(0);
        let mut key: Vec<State> = states[..=k].to_vec();
        key.sort_unstable();
        if !seen.insert(key) {
            continue;
        }
        let p = &ps[k];
        let mean = |want: bool| p.iter().zip(exp).filter(|(_, e)| **e == want).map(|(x, _)| *x).sum::<f64>() / exp.iter().filter(|e| **e == want).count() as f64;
        let all_mean = p.iter().sum::<f64>() / p.len() as f64;
        if hs[k] > opt.max_entropy || es[k] < opt.min_enrichment || all_mean <= opt.min_avg_prop {
            continue;
        }
        let x: Vec<f64> = p.iter().zip(exp).filter(|(_, e)| **e).map(|(v, _)| *v).collect();
        let y: Vec<f64> = p.iter().zip(exp).filter(|(_, e)| !**e).map(|(v, _)| *v).collect();
        let pv = mann_whitney_u(&x, &y).map(|t| t.p).unwrap_or(1.0);
        rows.push(PathRow { states: states[..=k].to_vec(), enrichment: es[k], entropy: hs[k], mean_ctrl: mean(false), mean_exp: mean(true), p: pv, q: f64::NAN });
    }
    let q = p_adjust(&rows.iter().map(|r| r.p).collect::<Vec<_>>(), Adjust::BY);
    for (r, q) in rows.iter_mut().zip(q) {
        r.q = q;
    }
    rows.sort_by(|a, b| b.enrichment.total_cmp(&a.enrichment).then(a.entropy.total_cmp(&b.entropy)));
    Ok(GatingTree { rows, baseline_entropy: baseline, nodes: s.nodes, capped: s.capped })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    #[test]
    fn entropy_and_enrichment_match_the_worked_values() {
        let g = |e: usize, c: usize| -> Vec<bool> { (0..e).map(|_| true).chain((0..c).map(|_| false)).collect() };
        assert_eq!(gating_entropy(&[0.3, 0.4, 0.5, 0.1, 0.1, 0.2], &g(3, 3)), 0.0);
        assert_eq!(gating_entropy(&[0.3, 0.1, 0.2, 0.05], &g(2, 2)), 1.0);
        assert_eq!(gating_entropy(&[0.5, 0.4, 0.1, 0.1, 0.1, 0.1], &g(3, 3)), 0.541);
        assert!((enrichment(&[0.2, 0.2, 0.05, 0.05], &g(2, 2)) - 2.0).abs() < 1e-6);
        assert_eq!((h2(&[2.0, 4.0]) * 1000.0).round() / 1000.0, 0.918);
    }

    #[test]
    fn a_planted_triple_comes_out_on_top_and_order_does_not_matter() {
        // 3 markers A, B, C; 8 samples (4 control, 4 experimental) of 2000 events. A+B+C- is 10% of experimental
        // samples and 1% of controls; everything else is random positivity.
        let mut r = Rng::new(2);
        let (mut bits, mut sample) = (Vec::new(), Vec::new());
        let exp: Vec<bool> = (0..8).map(|s| s >= 4).collect();
        for (s, &is_exp) in exp.iter().enumerate() {
            let share = if is_exp { 0.10 } else { 0.01 };
            for _ in 0..2000 {
                let b = if r.next_f64() < share {
                    0b011
                } else {
                    // anything but A+B+C-
                    loop {
                        let v = r.below(8) as u64;
                        if v != 0b011 {
                            break v;
                        }
                    }
                };
                bits.push(b);
                sample.push(s);
            }
        }
        let totals = vec![2000.0; 8];
        let t = gating_tree(&bits, &sample, &totals, &exp, 3, &Options::default()).unwrap();
        assert_eq!(t.baseline_entropy, 1.0);
        let top = &t.rows[0];
        let mut key = top.states.clone();
        key.sort_unstable();
        assert_eq!(key, vec![(0, true), (1, true), (2, false)], "{:?}", t.rows.iter().take(3).collect::<Vec<_>>());
        assert_eq!(top.entropy, 0.0);
        assert!(top.enrichment > 2.5 && top.mean_exp > 0.08 && top.mean_ctrl < 0.02, "{top:?}");
        // A+B+C- reached through A first or B first is one row
        let n_same = t.rows.iter().filter(|r| { let mut k = r.states.clone(); k.sort_unstable(); k == key }).count();
        assert_eq!(n_same, 1);
        // too few events in a sample: the node stops there
        let tiny = gating_tree(&bits, &sample, &totals, &exp, 3, &Options { min_events: 100_000, ..Options::default() }).unwrap();
        assert!(tiny.rows.iter().all(|r| r.states.len() == 1), "below depth 1 every node is a leaf");
        assert!(gating_tree(&bits, &sample, &totals, &[true, false, false, false, false, false, false, false], 3, &Options::default()).is_err());
    }
}
