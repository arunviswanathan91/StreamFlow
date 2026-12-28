//! Cell-cycle gates on DNA content against a nucleotide label (BrdU or EdU), and against a mitosis marker
//! (phospho-histone H3), the bivariate method of Dolbeare et al. (PNAS 1983) with the edges found from the file:
//!
//! 1. the unlabelled cells show two DNA peaks, G0/G1 and G2/M, whose ratio is near 2; each peak's spread is read on
//!    the side away from S phase (left of G1, right of G2), where no S-phase cell falls;
//! 2. the label's background is read at each of the two peaks (its mode, and its spread below the mode, where no
//!    labelled cell falls) and joined by a straight line, because the background rises with DNA content;
//! 3. cells above the line are S phase; below it they are G0/G1, G2/M or, in between, S-phase DNA without label;
//! 4. mitotic cells are the 4N cells brighter in the mitosis marker than G0/G1 cells ever are: a G1 cell is not in
//!    mitosis, so every file carries its own negative control.
//!
//! The result is a set of polygons and thresholds (not labels), so the caller can draw them as ordinary gates.

use crate::stats;

/// What to find and how strict to be.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// Label threshold: this many background spreads above the background's mode.
    pub label_sd: f64,
    /// Half-width of the G0/G1 and G2/M gates in peak spreads.
    pub dna_sd: f64,
    /// S phase cut into this many parts by DNA content (1 = not cut).
    pub s_parts: usize,
    /// G0/G1 peak position given by the user, on the DNA axis.
    pub g1: Option<f64>,
}

impl Default for Options {
    fn default() -> Self {
        Options { label_sd: 3.0, dna_sd: 2.5, s_parts: 1, g1: None }
    }
}

/// A DNA peak: position, spread (standard deviation), and the label's background there on the label's plotted axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stage {
    pub dna: f64,
    pub sd: f64,
    pub label_mode: f64,
    pub label_sd: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CycleGates {
    pub g1: Stage,
    pub g2: Stage,
    /// The gates' DNA edges: start of G0/G1, end of G0/G1, start of G2/M, end of G2/M.
    pub edges: [f64; 4],
    /// The label threshold at `g1.dna` and at `g2.dna` (plotted axis); straight in between and level outside.
    pub line: [f64; 2],
    /// Above this on the mitosis marker's plotted axis a 4N cell is mitotic.
    pub mitotic: Option<f64>,
    /// How far apart labelled and unlabelled mid-S cells are, in background spreads (small = weak labelling).
    pub separation: f64,
    pub notes: Vec<String>,
}

/// Phase of one event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Phase {
    /// DNA below the G0/G1 gate.
    Below2N,
    G1,
    /// Labelled; the part of S (0 = earliest).
    S(usize),
    /// DNA between G0/G1 and G2/M, without label.
    Unlabelled,
    G2,
    M,
    /// DNA above the G2/M gate.
    Above4N,
}

impl CycleGates {
    /// The label threshold at a DNA content.
    pub fn line_at(&self, dna: f64) -> f64 {
        let t = ((dna - self.g1.dna) / (self.g2.dna - self.g1.dna)).clamp(0.0, 1.0);
        self.line[0] + t * (self.line[1] - self.line[0])
    }

    /// The DNA contents that bound the `parts` parts of S phase (`parts + 1` values).
    pub fn s_cuts(&self, parts: usize) -> Vec<f64> {
        let p = parts.max(1);
        (0..=p)
            .map(|i| match i {
                0 => self.edges[0],
                i if i == p => self.edges[3],
                i => self.g1.dna + (self.g2.dna - self.g1.dna) * i as f64 / p as f64,
            })
            .collect()
    }

    pub fn phase(&self, dna: f64, label: f64, mitosis: Option<f64>, s_parts: usize) -> Option<Phase> {
        if !(dna.is_finite() && label.is_finite()) {
            return None;
        }
        let [a, b, c, d] = self.edges;
        Some(if dna < a {
            Phase::Below2N
        } else if dna >= d {
            Phase::Above4N
        } else if label > self.line_at(dna) {
            let cuts = self.s_cuts(s_parts);
            Phase::S(cuts[1..].iter().position(|&x| dna < x).unwrap_or(cuts.len() - 2))
        } else if dna < b {
            Phase::G1
        } else if dna < c {
            Phase::Unlabelled
        } else if matches!((mitosis, self.mitotic), (Some(m), Some(t)) if m > t) {
            Phase::M
        } else {
            Phase::G2
        })
    }

    /// Outline of the events between two DNA contents and between the label line and
    /// `far` on the label axis (below or above the line). The line's bends are kept as corners.
    pub fn outline(&self, from: f64, to: f64, far: f64) -> Vec<(f64, f64)> {
        let mut v = vec![(from, far)];
        v.push((from, self.line_at(from)));
        for bend in [self.g1.dna, self.g2.dna] {
            if bend > from && bend < to {
                v.push((bend, self.line_at(bend)));
            }
        }
        v.push((to, self.line_at(to)));
        v.push((to, far));
        v
    }
}

/// Spread of the values on one side of `centre`: the root mean square distance within a window that follows the spread.
pub(crate) fn one_sided_sd(v: &[f64], centre: f64, below: bool, start: f64) -> f64 {
    let mut sd = start;
    for _ in 0..12 {
        let (mut s, mut n) = (0.0, 0usize);
        for &x in v {
            let d = if below { centre - x } else { x - centre };
            if d >= 0.0 && d <= 2.5 * sd {
                s += d * d;
                n += 1;
            }
        }
        if n < 5 {
            return sd;
        }
        // a normal's one side cut at 2.5 sd has 0.955 of its spread
        let new = (s / n as f64).sqrt() / 0.955;
        if (new / sd - 1.0).abs() < 1e-3 {
            return new;
        }
        sd = new.max(start * 0.02);
    }
    sd
}

fn smooth(h: &[f64], sd: f64) -> Vec<f64> {
    let r = (3.0 * sd).ceil() as i64;
    let k: Vec<f64> = (-r..=r).map(|i| (-0.5 * (i as f64 / sd).powi(2)).exp()).collect();
    let t: f64 = k.iter().sum();
    (0..h.len() as i64).map(|i| k.iter().enumerate().map(|(j, w)| h.get((i + j as i64 - r) as usize).copied().unwrap_or(0.0) * w).sum::<f64>() / t).collect()
}

/// The highest point of a smoothed histogram of `v` over its own 1-99 % range.
pub(crate) fn peak_of(v: &[f64]) -> Option<f64> {
    if v.len() < 20 {
        return None;
    }
    let (lo, hi) = (stats::percentile(v, 1.0), stats::percentile(v, 99.0));
    if !(hi > lo) {
        return Some(lo);
    }
    const B: usize = 128;
    let mut h = vec![0.0; B];
    for &x in v {
        if x >= lo && x <= hi {
            h[(((x - lo) / (hi - lo) * B as f64) as usize).min(B - 1)] += 1.0;
        }
    }
    let s = smooth(&h, 3.0);
    let i = (0..B).max_by(|&a, &b| s[a].total_cmp(&s[b]))?;
    Some(lo + (i as f64 + 0.5) / B as f64 * (hi - lo))
}

/// The G0/G1 and G2/M positions among DNA values: the pair of peaks 1.7 to 2.25 apart that holds most cells and has
/// the labelled cells between its two peaks. The second condition tells 2N/4N from debris/2N and from 4N/8N, which
/// are as well spaced.
fn dna_peaks(v: &[f64], labelled: &[f64], given: Option<f64>) -> Option<(f64, Option<f64>)> {
    let top = stats::percentile(v, 99.5) * 1.1;
    if !(top > 0.0) {
        return None;
    }
    const B: usize = 512;
    let mut h = vec![0.0; B];
    for &x in v {
        if x > 0.0 && x < top {
            h[(x / top * B as f64) as usize] += 1.0;
        }
    }
    let at = |i: usize| (i as f64 + 0.5) / B as f64 * top;
    let s = smooth(&h, 5.0);
    let highest = s.iter().cloned().fold(0.0, f64::max);
    let mut peaks: Vec<usize> = Vec::new();
    for i in 1..B - 1 {
        if s[i] > s[i - 1] && s[i] >= s[i + 1] && s[i] > 0.01 * highest {
            // a peak has to stand clear of the higher ground beside it
            let side = |it: &mut dyn Iterator<Item = usize>| {
                let mut low = s[i];
                for j in it {
                    if s[j] > s[i] {
                        return low;
                    }
                    low = low.min(s[j]);
                }
                0.0
            };
            let saddle = side(&mut (0..i).rev()).max(side(&mut (i + 1..B)));
            // and to be narrow for its place: broken cells make a hump of any width
            let half = |step: i64| (1..B as i64).find(|k| s.get((i as i64 + step * k) as usize).is_none_or(|&h| h < 0.5 * s[i])).unwrap_or(B as i64) as f64;
            if s[i] - saddle > 0.1 * s[i] && half(-1).min(half(1)) < 0.2 * i as f64 {
                peaks.push(i);
            }
        }
    }
    if let Some(g) = given {
        let g1 = peaks.iter().map(|&i| at(i)).filter(|x| (x / g - 1.0).abs() < 0.15).min_by(|a, b| (a - g).abs().total_cmp(&(b - g).abs())).unwrap_or(g);
        let g2 = peaks.iter().filter(|&&i| (1.7..=2.25).contains(&(at(i) / g1))).max_by(|&&a, &&b| s[a].total_cmp(&s[b])).map(|&i| at(i));
        return Some((g1, g2));
    }
    let total: f64 = peaks.iter().map(|&i| s[i]).sum();
    let mut best: Option<(f64, usize, usize)> = None;
    for &a in &peaks {
        for &b in &peaks {
            if (1.7..=2.25).contains(&(at(b) / at(a))) {
                let between = labelled.iter().filter(|&&d| d > 0.95 * at(a) && d < 1.05 * at(b)).count() as f64 / labelled.len().max(1) as f64;
                let score = (s[a] + s[b]) / total + 2.0 * between;
                if best.is_none_or(|(m, _, _)| score > m) {
                    best = Some((score, a, b));
                }
            }
        }
    }
    match best {
        Some((_, a, b)) => Some((at(a), Some(at(b)))),
        None => peaks.iter().max_by(|&&a, &&b| s[a].total_cmp(&s[b])).map(|&i| (at(i), None)),
    }
}

/// Find the cell-cycle gates. `dna` on a linear scale; `label` and `mitosis` on their plotted (logicle-like) axes; one
/// value per event, already gated to intact single cells.
pub fn find(dna: &[f64], label: &[f64], mitosis: Option<&[f64]>, opt: &Options) -> Result<CycleGates, String> {
    if dna.len() != label.len() || mitosis.is_some_and(|m| m.len() != dna.len()) {
        return Err("the DNA, label and mitosis values differ in number".into());
    }
    if !(opt.label_sd > 0.0 && opt.dna_sd > 0.0 && opt.s_parts >= 1) {
        return Err("the gate widths and the number of S parts must be above zero".into());
    }
    let ev: Vec<(f64, f64)> = dna.iter().copied().zip(label.iter().copied()).filter(|(d, l)| d.is_finite() && l.is_finite() && *d > 0.0).collect();
    if ev.len() < 300 {
        return Err(format!("{} cells with a DNA signal are too few to find the phases (300 are needed)", ev.len()));
    }
    let mut notes = Vec::new();
    // the unlabelled cells: first by the best two-way split of the label, then by the line itself
    let labels: Vec<f64> = ev.iter().map(|e| e.1).collect();
    let cut = stats::otsu(&labels);
    let mut low: Vec<(f64, f64)> = ev.iter().copied().filter(|e| e.1 <= cut).collect();
    if low.len() < 100 {
        low = ev.clone();
    }
    let mut high: Vec<f64> = ev.iter().filter(|e| e.1 > cut).map(|e| e.0).collect();
    let mut found: Option<CycleGates> = None;
    for _ in 0..6 {
        let d: Vec<f64> = low.iter().map(|e| e.0).collect();
        let (p1, p2) = dna_peaks(&d, &high, opt.g1).ok_or("no G0/G1 peak was found on the DNA axis")?;
        let sd1 = one_sided_sd(&d, p1, true, 0.05 * p1);
        // without a G2/M peak its place follows from the G0/G1 peak
        let (p2, seen) = p2.map_or((2.0 * p1, false), |p| (p, true));
        let sd2 = if seen { one_sided_sd(&d, p2, false, 0.05 * p2).min(3.0 * sd1) } else { 2.0 * sd1 };
        let background = |centre: f64, sd: f64, below: bool| -> Option<(f64, f64)> {
            // on the side away from S phase, where labelled cells do not fall
            let v: Vec<f64> = low.iter().filter(|e| if below { e.0 <= centre + 0.5 * sd && e.0 > centre - 2.0 * sd } else { e.0 >= centre - 0.5 * sd && e.0 < centre + 2.0 * sd }).map(|e| e.1).collect();
            let m = peak_of(&v)?;
            let start = (stats::percentile(&v, 50.0) - stats::percentile(&v, 16.0)).abs().max(1e-6);
            Some((m, one_sided_sd(&v, m, true, start)))
        };
        let (m1, s1) = background(p1, sd1, true).ok_or("too few cells in the G0/G1 peak")?;
        let (m2, s2) = match background(p2, sd2, false) {
            Some(b) if seen => b,
            _ => (m1, s1),
        };
        // where the two gates would overlap they meet at the same number of spreads from each peak
        let meet = (p1 * sd2 + p2 * sd1) / (sd1 + sd2);
        let edges = [p1 - opt.dna_sd.max(3.0) * sd1, (p1 + opt.dna_sd * sd1).min(meet), (p2 - opt.dna_sd * sd2).max(meet), p2 + opt.dna_sd.max(3.0) * sd2];
        let line = [m1 + opt.label_sd * s1, m2 + opt.label_sd * s2];
        let g = CycleGates {
            g1: Stage { dna: p1, sd: sd1, label_mode: m1, label_sd: s1 },
            g2: Stage { dna: p2, sd: sd2, label_mode: m2, label_sd: s2 },
            edges,
            line,
            mitotic: None,
            separation: f64::NAN,
            notes: if seen { vec![] } else { vec!["no separate G2/M peak among the unlabelled cells: its gate is placed at twice the G0/G1 peak".into()] },
        };
        let next: Vec<(f64, f64)> = ev.iter().copied().filter(|e| e.1 <= g.line_at(e.0)).collect();
        let same = found.as_ref().is_some_and(|f| (f.line[0] - g.line[0]).abs() + (f.line[1] - g.line[1]).abs() < 1e-3 * s1.max(1e-9) && f.g1.dna == p1);
        found = Some(g);
        if same || next.len() < 100 {
            break;
        }
        if let Some(g) = &found {
            high = ev.iter().filter(|e| e.1 > g.line_at(e.0)).map(|e| e.0).collect();
        }
        low = next;
    }
    let mut g = found.ok_or("no phases were found")?;
    notes.append(&mut g.notes);
    // much of the culture outside 2N-4N means the G0/G1 peak was taken wrongly, or the single cells were
    let share = |f: &dyn Fn(f64) -> bool| ev.iter().filter(|e| f(e.0)).count() as f64 / ev.len() as f64;
    let (under, over) = (share(&|d| d < g.edges[0]), share(&|d| d > g.edges[3]));
    if under > 0.1 {
        notes.push(format!("{:.0} % of the cells hold less DNA than this G0/G1 peak: dying cells, or G0/G1 lies lower (set its position by hand to check)", 100.0 * under));
    }
    if over > 0.1 {
        notes.push(format!("{:.0} % of the cells hold more than 4N: polyploid cells, or doublets left in (gate single cells on the DNA area and height), or G0/G1 lies higher", 100.0 * over));
    }
    let (c, w) = ((g.g1.dna + g.g2.dna) / 2.0, 0.2 * (g.g2.dna - g.g1.dna));
    let mid: Vec<f64> = ev.iter().filter(|e| (e.0 - c).abs() < w && e.1 > g.line_at(e.0)).map(|e| e.1).collect();
    if mid.len() >= 20 {
        g.separation = (stats::median(&mid) - (g.g1.label_mode + g.g2.label_mode) / 2.0) / ((g.g1.label_sd + g.g2.label_sd) / 2.0);
        if g.separation < 5.0 {
            notes.push(format!("the labelled cells lie only {:.1} background spreads above the background: weak labelling, so early S is hard to tell from G0/G1", g.separation));
        }
    } else {
        notes.push("almost no labelled cells between G0/G1 and G2/M: an unlabelled control, or no cell in S phase".into());
    }
    let ratio = g.g2.dna / g.g1.dna;
    if !(1.8..=2.15).contains(&ratio) {
        notes.push(format!("the G2/M peak lies at {ratio:.2} times the G0/G1 peak (2 is expected)"));
    }
    if let Some(m) = mitosis {
        let v: Vec<f64> = (0..dna.len()).filter(|&i| m[i].is_finite() && g.phase(dna[i], label[i], None, 1) == Some(Phase::G1)).map(|i| m[i]).collect();
        if v.len() < 100 {
            return Err("too few G0/G1 cells to set the mitosis threshold from".into());
        }
        let centre = stats::median(&v);
        let spread = one_sided_sd(&v, centre, true, stats::mad(&v).max(1e-6));
        g.mitotic = Some(stats::percentile(&v, 99.5).max(centre + 3.0 * spread));
    }
    g.notes = notes;
    Ok(g)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    /// A culture with known phases: (DNA, label, mitosis marker, phase).
    fn culture(n: [usize; 5], rise: f64, seed: u64) -> Vec<(f64, f64, f64, Phase)> {
        let mut r = Rng::new(seed);
        let mut z = move || (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos();
        let mut u = Rng::new(seed + 1);
        let mut out = Vec::new();
        let back = |d: f64| 1.0 + rise * (d - 1.0);
        for (k, &m) in n.iter().enumerate() {
            for _ in 0..m {
                let (d, lab, ph, p) = match k {
                    0 => (1.0, false, false, Phase::G1),
                    1 => (1.0 + u.next_f64(), true, false, Phase::S(0)),
                    2 => (2.0, false, false, Phase::G2),
                    3 => (2.0, false, true, Phase::M),
                    _ => (1.2 + 0.6 * u.next_f64(), false, false, Phase::Unlabelled),
                };
                let y = back(d) + 0.1 * z() + if lab { 1.8 } else { 0.0 };
                out.push((50_000.0 * d * (1.0 + 0.04 * z()), y, 0.5 + 0.1 * z() + if ph { 2.0 } else { 0.0 }, p));
            }
        }
        out
    }

    #[test]
    fn known_phases_come_back_even_when_the_background_rises_with_dna() {
        for (seed, rise) in [(1, 0.0), (2, 0.6), (3, 1.0)] {
            let c = culture([5000, 3000, 1500, 300, 0], rise, seed);
            let (d, l, m): (Vec<f64>, Vec<f64>, Vec<f64>) = (c.iter().map(|e| e.0).collect(), c.iter().map(|e| e.1).collect(), c.iter().map(|e| e.2).collect());
            let g = find(&d, &l, Some(&m), &Options::default()).unwrap();
            assert!((g.g1.dna / 50_000.0 - 1.0).abs() < 0.02 && (g.g2.dna / 100_000.0 - 1.0).abs() < 0.03, "{g:?}");
            let ok = c.iter().filter(|e| g.phase(e.0, e.1, Some(e.2), 1) == Some(e.3)).count();
            assert!(ok as f64 > 0.97 * c.len() as f64, "{ok} of {} at rise {rise}", c.len());
        }
    }

    #[test]
    fn s_phase_is_cut_by_dna_and_unlabelled_s_cells_are_kept_apart() {
        let c = culture([4000, 3000, 1500, 0, 400], 0.4, 5);
        let (d, l): (Vec<f64>, Vec<f64>) = (c.iter().map(|e| e.0).collect(), c.iter().map(|e| e.1).collect());
        let g = find(&d, &l, None, &Options::default()).unwrap();
        let count = |p: Phase| (0..d.len()).filter(|&i| g.phase(d[i], l[i], None, 3) == Some(p)).count() as f64;
        for part in 0..3 {
            assert!((count(Phase::S(part)) / 1000.0 - 1.0).abs() < 0.12, "part {part}: {}", count(Phase::S(part)));
        }
        assert!((count(Phase::Unlabelled) / 400.0 - 1.0).abs() < 0.2, "{}", count(Phase::Unlabelled));
    }

    #[test]
    fn the_outlines_hold_the_same_cells_as_the_phases() {
        let c = culture([3000, 2000, 1000, 0, 100], 0.6, 7);
        let (d, l): (Vec<f64>, Vec<f64>) = (c.iter().map(|e| e.0).collect(), c.iter().map(|e| e.1).collect());
        let g = find(&d, &l, None, &Options::default()).unwrap();
        let inside = |v: &[(f64, f64)], x: f64, y: f64| {
            let mut odd = false;
            for i in 0..v.len() {
                let (a, b) = (v[i], v[(i + 1) % v.len()]);
                if (a.1 > y) != (b.1 > y) && x < (b.0 - a.0) * (y - a.1) / (b.1 - a.1) + a.0 {
                    odd = !odd;
                }
            }
            odd
        };
        let [e0, e1, e2, e3] = g.edges;
        for (phase, v) in [(Phase::G1, g.outline(e0, e1, -50.0)), (Phase::S(0), g.outline(e0, e3, 50.0)), (Phase::G2, g.outline(e2, e3, -50.0))] {
            for i in 0..d.len() {
                assert_eq!(inside(&v, d[i], l[i]), g.phase(d[i], l[i], None, 1) == Some(phase), "{phase:?} at {} {}", d[i], l[i]);
            }
        }
    }

    #[test]
    fn a_debris_hump_at_half_the_dna_is_not_taken_for_g1() {
        let c = culture([3000, 2500, 900, 0, 0], 0.4, 11);
        let (mut d, mut l): (Vec<f64>, Vec<f64>) = (c.iter().map(|e| e.0).collect(), c.iter().map(|e| e.1).collect());
        let mut r = Rng::new(12);
        for _ in 0..1500 {
            d.push(25_000.0 * (1.0 + 0.16 * (r.next_f64() + r.next_f64() + r.next_f64() - 1.5)));
            l.push(0.9 + 0.2 * r.next_f64());
        }
        let g = find(&d, &l, None, &Options::default()).unwrap();
        assert!((g.g1.dna / 50_000.0 - 1.0).abs() < 0.03, "{g:?}");
    }

    #[test]
    fn an_unlabelled_control_and_hopeless_input_are_said() {
        let c = culture([4000, 0, 1000, 0, 0], 0.3, 9);
        let (d, l): (Vec<f64>, Vec<f64>) = (c.iter().map(|e| e.0).collect(), c.iter().map(|e| e.1).collect());
        let g = find(&d, &l, None, &Options::default()).unwrap();
        assert!(g.notes.iter().any(|n| n.contains("almost no labelled cells")), "{:?}", g.notes);
        assert!(find(&d[..100], &l[..100], None, &Options::default()).is_err());
        assert!(find(&d, &l[1..], None, &Options::default()).is_err());
    }
}
