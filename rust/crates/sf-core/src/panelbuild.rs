//! Panel Builder: plan a panel from nothing, before the experiment, for one cytometer.
//!
//! Cytometer (lasers, detectors, filters) -> antigens with a density -> one fluorochrome per antigen, chosen from
//! what the selected vendors sell conjugated to it -> one antibody product per antigen. This module is the maths:
//! the instrument model, the predicted signal of a fluorochrome in each detector, and the suggester. The spectra come
//! from the caller's [`DyeLibrary`] (the user's own files), the product list from [`crate::antibodies`].
//!
//! **Prediction** (the same model as [`crate::panel::predict_signatures`], on a 1 nm grid so a filter's share is a
//! difference of two running sums): signal(dye, detector) = excitation of the dye at the detector's laser line x
//! the fraction of its emission the filter passes x the laser's power relative to the strongest laser (when every
//! laser has a power). Band-pass filters are ideal top-hats, long- and short-pass filters open-ended top-hats. The
//! dichroic is recorded with the detector but, as in the engine, not used. A dye's *primary detector* is the one
//! where it is brightest on this cytometer; its *signal* is that peak over what an ideal set-up would collect
//! (excitation 1, a 40 nm band centred on its emission maximum).
//!
//! **Suggester.** Hard rules, never broken (and [`Suggestion::check`] verifies them on every result):
//! 1. every antigen gets at most one fluorochrome and every fluorochrome is used at most once;
//! 2. no two fluorochromes share a primary detector;
//! 3. an antigen only gets a fluorochrome on offer for it (sold by a selected vendor), reaching at least
//!    [`MIN_SIGNAL`] of its own best signal on this cytometer;
//! 4. a fluorochrome the user picked for an antigen stays (locked).
//!
//! Objective (higher is better): placing an antigen first ([`PLACE`] each), then need x brightness x signal (need:
//! dim 4, medium 2, bright 1, twice for a key antigen) minus a penalty for similar predicted signatures (cosine
//! above [`FLOOR`]) and for one-way spill of one fluorochrome into another's primary detector (worse from a bright
//! antigen into a dim one); antigens found on the same cells weigh [`CO_W`] times. Search: exact enumeration of
//! every valid panel when the space is small; otherwise an exact Hungarian start on the benefit, seeded annealing
//! (swap two antigens' fluorochromes, or put one on another candidate and re-place whoever it displaces), and a
//! local search to a fixed point. Same inputs and seed, same panel.

use crate::dyelib::{interp, Dye, DyeLibrary};
use crate::panel::hungarian_min;
use crate::rng::Rng;

/// The wavelength grid the emission is integrated on.
pub const NM0: f64 = 300.0;
pub const NM1: f64 = 850.0;
const GRID: usize = (NM1 - NM0) as usize;

/// A fluorochrome must reach this share of its best possible signal on the cytometer to be suggested.
pub const MIN_SIGNAL: f64 = 0.25;
/// Cosine similarity below this costs nothing.
pub const FLOOR: f64 = 0.6;
/// Weight of the similarity penalty.
pub const SIM_W: f64 = 6.0;
/// Antigens on the same cells: their pair penalties count this many times.
pub const CO_W: f64 = 4.0;
/// Weight of the one-way spill penalty, and the spill (share of a fluorochrome's peak) below which it is free.
pub const SPILL_W: f64 = 6.0;
pub const SPILL_MIN: f64 = 0.05;
/// What placing one antigen is worth at least: more than any brightness gain. The search raises it to more than
/// everything one antigen's placement can cost in penalties too (see `place_value`), so a panel never leaves an
/// antigen out to make the others score better: placing comes first, whatever the panel's size.
pub const PLACE: f64 = 1000.0;
/// Search spaces up to this size (product over antigens of candidates + 1) are enumerated exactly.
pub const EXACT_LIMIT: f64 = 200_000.0;
const CHAINS: u64 = 4;
const ITER: usize = 6000;

// ---- the cytometer ------------------------------------------------------------------------------------

/// An optical filter in front of a detector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Filter {
    /// `centre/width`, e.g. 450/50.
    BandPass { centre: f64, width: f64 },
    /// Passes from `edge` up.
    LongPass { edge: f64 },
    /// Passes up to `edge`.
    ShortPass { edge: f64 },
}

impl Filter {
    /// Reads `450/50` (band-pass), `750 LP` or `LP 750` (long-pass), `500 SP` (short-pass). Edges and centres
    /// 300-850 nm and a band-pass inside it (the emission is integrated from [`NM0`] to [`NM1`]: light past the
    /// grid would be silently lost), widths 2-200 nm.
    pub fn parse(text: &str) -> Option<Filter> {
        let s: String = text.trim().to_ascii_uppercase().chars().filter(|c| !c.is_whitespace()).collect();
        let nm = |t: &str| t.parse::<f64>().ok().filter(|v| (NM0..=NM1).contains(v));
        if let Some((c, w)) = s.split_once('/') {
            let w = w.parse::<f64>().ok().filter(|v| (2.0..=200.0).contains(v))?;
            let c = nm(c)?;
            if c - w / 2.0 < NM0 || c + w / 2.0 > NM1 {
                return None;
            }
            return Some(Filter::BandPass { centre: c, width: w });
        }
        for (tag, long) in [("LP", true), ("SP", false)] {
            let edge = s.strip_suffix(tag).or_else(|| s.strip_prefix(tag)).and_then(nm);
            if let Some(edge) = edge {
                return Some(if long { Filter::LongPass { edge } } else { Filter::ShortPass { edge } });
            }
        }
        None
    }

    /// `450/50`, `750 LP`, `500 SP`.
    pub fn label(&self) -> String {
        match *self {
            Filter::BandPass { centre, width } => format!("{centre:.0}/{width:.0}"),
            Filter::LongPass { edge } => format!("{edge:.0} LP"),
            Filter::ShortPass { edge } => format!("{edge:.0} SP"),
        }
    }

    /// The band passed, `(lo, hi)` nm (open-ended filters stop at the grid's ends).
    pub fn band(&self) -> (f64, f64) {
        match *self {
            Filter::BandPass { centre, width } => (centre - width / 2.0, centre + width / 2.0),
            Filter::LongPass { edge } => (edge, NM1),
            Filter::ShortPass { edge } => (NM0, edge),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Detector {
    pub name: String,
    pub filter: Filter,
    /// The long-pass dichroic in front of it, as on the instrument's filter sheet. Recorded, not used.
    pub dichroic: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Laser {
    pub name: String,
    pub nm: f64,
    /// Used only when every laser has one.
    pub power_mw: Option<f64>,
    pub detectors: Vec<Detector>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cytometer {
    pub name: String,
    pub note: String,
    pub lasers: Vec<Laser>,
}

/// A detector's place: (laser index, detector index within the laser).
pub type DetRef = (usize, usize);

impl Cytometer {
    /// Every detector, laser by laser.
    pub fn detectors(&self) -> Vec<DetRef> {
        self.lasers.iter().enumerate().flat_map(|(l, la)| (0..la.detectors.len()).map(move |d| (l, d))).collect()
    }

    pub fn detector(&self, r: DetRef) -> &Detector {
        &self.lasers[r.0].detectors[r.1]
    }

    pub fn detector_count(&self) -> usize {
        self.lasers.iter().map(|l| l.detectors.len()).sum()
    }
}

fn det(name: &str, filter: Filter, dichroic: Option<f64>) -> Detector {
    Detector { name: name.into(), filter, dichroic }
}
fn bp(centre: f64, width: f64) -> Filter {
    Filter::BandPass { centre, width }
}

/// Two example layouts to start from. They are examples, labelled so: the user edits them to match the
/// instrument's own filter sheet.
pub fn example_cytometers() -> Vec<Cytometer> {
    let note = "Example layout, edit to match your instrument".to_string();
    let laser = |name: &str, nm: f64, p: f64, detectors: Vec<Detector>| Laser { name: name.into(), nm, power_mw: Some(p), detectors };
    vec![
        Cytometer {
            name: "Example 4-laser, 16 colour".into(),
            note: note.clone(),
            lasers: vec![
                laser(
                    "Violet",
                    405.0,
                    100.0,
                    vec![
                        det("V1", bp(450.0, 50.0), None),
                        det("V2", bp(525.0, 50.0), Some(505.0)),
                        det("V3", bp(610.0, 20.0), Some(600.0)),
                        det("V4", bp(660.0, 20.0), Some(635.0)),
                        det("V5", bp(710.0, 50.0), Some(690.0)),
                        det("V6", bp(780.0, 60.0), Some(750.0)),
                    ],
                ),
                laser("Blue", 488.0, 50.0, vec![det("B1", bp(530.0, 30.0), Some(505.0)), det("B2", bp(695.0, 40.0), Some(685.0))]),
                laser(
                    "Yellow-green",
                    561.0,
                    50.0,
                    vec![
                        det("YG1", bp(586.0, 15.0), None),
                        det("YG2", bp(610.0, 20.0), Some(600.0)),
                        det("YG3", bp(670.0, 30.0), Some(635.0)),
                        det("YG4", bp(710.0, 50.0), Some(690.0)),
                        det("YG5", bp(780.0, 60.0), Some(750.0)),
                    ],
                ),
                laser("Red", 640.0, 40.0, vec![det("R1", bp(670.0, 30.0), None), det("R2", bp(730.0, 45.0), Some(690.0)), det("R3", Filter::LongPass { edge: 750.0 }, Some(750.0))]),
            ],
        },
        Cytometer {
            name: "Example 3-laser, 10 colour".into(),
            note,
            lasers: vec![
                laser(
                    "Violet",
                    405.0,
                    40.0,
                    vec![det("V1", bp(450.0, 50.0), None), det("V2", bp(525.0, 50.0), Some(505.0)), det("V3", bp(610.0, 20.0), Some(600.0)), det("V4", bp(780.0, 60.0), Some(750.0))],
                ),
                laser(
                    "Blue",
                    488.0,
                    20.0,
                    vec![det("B1", bp(530.0, 30.0), Some(505.0)), det("B2", bp(585.0, 42.0), Some(550.0)), det("B3", bp(695.0, 40.0), Some(670.0)), det("B4", Filter::LongPass { edge: 750.0 }, Some(735.0))],
                ),
                laser("Red", 640.0, 40.0, vec![det("R1", bp(670.0, 30.0), None), det("R2", Filter::LongPass { edge: 750.0 }, Some(735.0))]),
            ],
        },
    ]
}

// ---- prediction ---------------------------------------------------------------------------------------

/// A dye's curves prepared for prediction: excitation (peak 1) and the running integral of its emission on the
/// 1 nm grid, so the share any filter passes is one subtraction.
#[derive(Debug, Clone)]
pub struct Curves {
    pub excitation: Vec<(f64, f64)>,
    pub emission: Vec<(f64, f64)>,
    cum: Vec<f64>,
    /// Emission maximum, nm.
    pub em_peak: f64,
}

impl Curves {
    /// `None` without both curves (a dye with no excitation curve cannot be predicted on a laser).
    pub fn of(d: &Dye) -> Option<Curves> {
        if d.excitation.len() < 2 || d.emission.len() < 2 {
            return None;
        }
        let em = &d.emission;
        let mut cum = vec![0.0; GRID + 1];
        let mut prev = interp(em, NM0);
        for i in 0..GRID {
            let next = interp(em, NM0 + i as f64 + 1.0);
            cum[i + 1] = cum[i] + (prev + next) / 2.0;
            prev = next;
        }
        if !(cum[GRID] > 0.0) {
            return None;
        }
        let em_peak = em.iter().copied().fold((em[0].0, -1.0), |b, p| if p.1 > b.1 { p } else { b }).0;
        Some(Curves { excitation: d.excitation.clone(), emission: d.emission.clone(), cum, em_peak })
    }

    pub fn excitation_at(&self, nm: f64) -> f64 {
        interp(&self.excitation, nm)
    }

    /// Share of the emission inside `[lo, hi]` nm.
    pub fn fraction(&self, lo: f64, hi: f64) -> f64 {
        let clamp = |x: f64| x.clamp(0.0, GRID as f64) as usize;
        let (a, b) = (clamp((lo - NM0).ceil()), clamp((hi - NM0).floor()));
        let tot = self.cum[GRID];
        if tot > 0.0 && b > a {
            (self.cum[b] - self.cum[a]) / tot
        } else {
            0.0
        }
    }

    /// What an ideal set-up collects: excitation 1 and a 40 nm band centred on the emission maximum.
    pub fn ideal(&self) -> f64 {
        self.fraction(self.em_peak - 20.0, self.em_peak + 20.0)
    }
}

/// Predicted signals of some dyes on one cytometer.
#[derive(Debug, Clone)]
pub struct Prediction {
    pub detectors: Vec<DetRef>,
    /// `d x f`, row-major: each dye's column scaled so its brightest detector is 1.
    pub matrix: Vec<f64>,
    /// Each dye's unscaled peak signal.
    pub peak: Vec<f64>,
    /// Each dye's primary detector (index into `detectors`).
    pub primary: Vec<usize>,
    pub dyes: usize,
}

impl Prediction {
    /// Dye `j`'s scaled signature over the detectors.
    pub fn signature(&self, j: usize) -> Vec<f64> {
        (0..self.detectors.len()).map(|i| self.matrix[i * self.dyes + j]).collect()
    }
}

pub fn predict(cyt: &Cytometer, dyes: &[&Curves]) -> Prediction {
    let dets = cyt.detectors();
    let f = dyes.len();
    let all_power = !cyt.lasers.is_empty() && cyt.lasers.iter().all(|l| l.power_mw.is_some_and(|p| p > 0.0));
    let top = cyt.lasers.iter().filter_map(|l| l.power_mw).fold(0.0, f64::max);
    let power = |l: usize| if all_power { cyt.lasers[l].power_mw.unwrap_or(1.0) / top } else { 1.0 };
    let mut raw = vec![0.0; dets.len() * f];
    for (j, c) in dyes.iter().enumerate() {
        let ex: Vec<f64> = cyt.lasers.iter().map(|l| c.excitation_at(l.nm)).collect();
        for (i, &(l, d)) in dets.iter().enumerate() {
            let (lo, hi) = cyt.lasers[l].detectors[d].filter.band();
            raw[i * f + j] = ex[l] * c.fraction(lo, hi) * power(l);
        }
    }
    let mut peak = vec![0.0; f];
    let mut primary = vec![0; f];
    for j in 0..f {
        let mut best = -1.0;
        for i in 0..dets.len() {
            if raw[i * f + j] > best {
                best = raw[i * f + j];
                primary[j] = i;
            }
        }
        peak[j] = best.max(0.0);
    }
    let matrix = (0..dets.len() * f).map(|k| if peak[k % f] > 0.0 { raw[k] / peak[k % f] } else { 0.0 }).collect();
    Prediction { detectors: dets, matrix, peak, primary, dyes: f }
}

pub fn cosine(a: &[f64], b: &[f64]) -> f64 {
    let (mut s, mut na, mut nb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        s += x * y;
        na += x * x;
        nb += y * y;
    }
    if na > 0.0 && nb > 0.0 {
        s / (na * nb).sqrt()
    } else {
        0.0
    }
}

/// Complexity index: the condition number of the predicted signature matrix (largest / smallest singular value),
/// how much unmixing amplifies noise. Infinite with more dyes than detectors or a dependent signature.
pub fn complexity(p: &Prediction) -> f64 {
    let (d, f) = (p.detectors.len(), p.dyes);
    if f < 2 {
        return 1.0;
    }
    if f > d {
        return f64::INFINITY;
    }
    match crate::linalg::singular_values(&p.matrix, d, f) {
        Ok(s) if s.last().is_some_and(|lo| *lo > 1e-9) => s[0] / s[s.len() - 1],
        _ => f64::INFINITY,
    }
}

// ---- the suggester ------------------------------------------------------------------------------------

/// How much antigen the cells carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Density {
    Dim,
    #[default]
    Medium,
    Bright,
}

impl Density {
    pub const ALL: [Density; 3] = [Density::Dim, Density::Medium, Density::Bright];
    pub fn label(self) -> &'static str {
        match self {
            Density::Dim => "Dim",
            Density::Medium => "Medium",
            Density::Bright => "Bright",
        }
    }
    pub fn word(self) -> &'static str {
        match self {
            Density::Dim => "dim",
            Density::Medium => "medium",
            Density::Bright => "bright",
        }
    }
    pub fn parse(s: &str) -> Option<Density> {
        Density::ALL.into_iter().find(|d| d.word().eq_ignore_ascii_case(s.trim()))
    }
    /// Dim antigens gain most from a bright fluorochrome.
    fn need(self) -> f64 {
        match self {
            Density::Dim => 4.0,
            Density::Medium => 2.0,
            Density::Bright => 1.0,
        }
    }
    /// How much a fluorochrome on this antigen spills (a bright antigen spills more)...
    fn send(self) -> f64 {
        match self {
            Density::Dim => 0.3,
            Density::Medium => 0.6,
            Density::Bright => 1.0,
        }
    }
    /// ...and how much spill into its detector hurts (a dim antigen is hurt more).
    fn recv(self) -> f64 {
        match self {
            Density::Dim => 1.0,
            Density::Medium => 0.5,
            Density::Bright => 0.25,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Marker {
    pub name: String,
    pub density: Density,
    /// Its fluorochrome counts twice.
    pub key: bool,
    /// A fluorochrome the user chose for it: it stays.
    pub lock: Option<String>,
}

impl Marker {
    pub fn new(name: &str, density: Density) -> Marker {
        Marker { name: name.into(), density, key: false, lock: None }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Why {
    pub detector: DetRef,
    /// Share of the fluorochrome's best possible signal this cytometer delivers.
    pub signal: f64,
    /// Brightness 1-5 from the dye database, `None` when not rated (counted as 3).
    pub brightness: Option<u8>,
    /// The most similar other fluorochrome in the panel: (cosine, antigen index).
    pub most_alike: Option<(f64, usize)>,
    /// The fluorochrome spilling most into this one's primary detector: (share of its peak, antigen index).
    pub spill_in: Option<(f64, usize)>,
    pub locked: bool,
    /// Fluorochromes that passed the hard rules for this antigen.
    pub options: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Alternative {
    pub dye: String,
    /// Change in the panel score if it replaced the suggestion, everything else kept; `None` when that panel would
    /// break a rule (it clashes with another antigen's fluorochrome or detector, or is too weak).
    pub delta: Option<f64>,
    pub detector: DetRef,
    pub signal: f64,
    pub brightness: Option<u8>,
    /// The antigen holding the same fluorochrome or detector (it would move).
    pub clash: Option<usize>,
    pub weak: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    /// One entry per antigen, in the order given.
    pub assign: Vec<Option<String>>,
    pub why: Vec<Option<Why>>,
    /// (antigen index, reason) for each antigen left without a fluorochrome.
    pub unplaced: Vec<(usize, String)>,
    /// How the panel was found.
    pub method: Method,
    /// The objective without the placement bonus.
    pub score: f64,
    /// Every fluorochrome on offer per antigen, best first.
    pub alternatives: Vec<Vec<Alternative>>,
    /// Hard rules broken (always empty unless there is a bug).
    pub check: Vec<String>,
}

/// How a [`Suggestion`] was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// Every valid panel was checked.
    Exact,
    /// Seeded annealing, polished to a local optimum.
    Annealing,
}

impl Method {
    pub fn label(self) -> &'static str {
        match self {
            Method::Exact => "exact",
            Method::Annealing => "annealing",
        }
    }
}

/// Two antigens whose chosen (locked) fluorochromes cannot both be in the panel: the same fluorochrome, or the
/// same primary detector. The earlier antigen keeps its choice; `later` is left out.
#[derive(Debug, Clone, PartialEq)]
pub struct LockConflict {
    pub earlier: usize,
    pub later: usize,
    /// The detector both would read in, when it is not the same fluorochrome.
    pub detector: Option<DetRef>,
}

impl Suggestion {
    pub fn placed(&self) -> usize {
        self.assign.iter().filter(|a| a.is_some()).count()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub seed: u64,
    /// Search spaces up to this size are enumerated exactly; 0 forces the annealing search.
    pub exact_limit: f64,
}

impl Default for Options {
    fn default() -> Self {
        Options { seed: 1, exact_limit: EXACT_LIMIT }
    }
}

fn brightness_weight(d: &Dye) -> f64 {
    d.brightness.map(f64::from).unwrap_or(3.0) / 5.0
}

/// The search problem with every quantity precomputed by dye index.
struct Problem {
    n: usize,
    cand: Vec<Vec<usize>>,
    is_cand: Vec<Vec<bool>>,
    locked: Vec<bool>,
    det: Vec<usize>,
    benefit: Vec<Vec<f64>>,
    cos: Vec<f64>,
    spill: Vec<f64>,
    w: Vec<f64>,
    send: Vec<f64>,
    recv: Vec<f64>,
    nn: usize,
    /// What placing one antigen is worth ([`PLACE`] or more).
    place: f64,
    /// Added for each locked antigen placed: more than everything else together, so a panel that keeps every
    /// chosen fluorochrome it can always wins (rule 4), in the exact search and the annealing alike.
    lock_bonus: f64,
}

type A = Vec<Option<usize>>;

impl Problem {
    fn spill_pen(&self, i: usize, x: usize, k: usize, y: usize) -> f64 {
        let v = self.spill[x * self.nn + y] - SPILL_MIN;
        if v > 0.0 {
            SPILL_W * v * self.send[i] * self.recv[k]
        } else {
            0.0
        }
    }

    fn score(&self, a: &[Option<usize>]) -> f64 {
        let mut s = 0.0;
        for (i, x) in a.iter().enumerate() {
            if let Some(x) = *x {
                s += self.place + self.benefit[i][x] + if self.locked[i] { self.lock_bonus } else { 0.0 };
            }
        }
        for i in 0..a.len() {
            let Some(x) = a[i] else { continue };
            for k in i + 1..a.len() {
                let Some(y) = a[k] else { continue };
                let w = self.w[i * self.n + k];
                let c = self.cos[x * self.nn + y];
                if c > FLOOR {
                    s -= SIM_W * w * (c - FLOOR) / (1.0 - FLOOR);
                }
                s -= w * (self.spill_pen(i, x, k, y) + self.spill_pen(k, y, i, x));
            }
        }
        s
    }

    fn valid(&self, a: &[Option<usize>]) -> bool {
        let mut used = vec![false; self.nn];
        let mut dets: Vec<usize> = Vec::with_capacity(a.len());
        for (i, x) in a.iter().enumerate() {
            let Some(x) = *x else { continue };
            if !self.is_cand[i][x] || used[x] || dets.contains(&self.det[x]) {
                return false;
            }
            used[x] = true;
            dets.push(self.det[x]);
        }
        true
    }

    /// Put dye `x` on antigen `i`, drop whoever holds the same dye or detector, then give each dropped antigen its
    /// best still-valid dye. `None` when a locked antigen would be dropped.
    fn eject(&self, a: &[Option<usize>], i: usize, x: usize) -> Option<A> {
        #[cfg(test)]
        if tests::USE_REFERENCE_EJECT.with(|u| u.get()) {
            return self.eject_reference(a, i, x);
        }
        let mut b = a.to_vec();
        let mut dropped = Vec::new();
        for k in 0..b.len() {
            if k == i {
                continue;
            }
            if let Some(y) = b[k] {
                if y == x || self.det[y] == self.det[x] {
                    if self.locked[k] {
                        return None;
                    }
                    dropped.push(k);
                    b[k] = None;
                }
            }
        }
        b[i] = Some(x);
        for k in dropped {
            // the candidate that scores the panel highest: only antigen k's own terms differ between candidates,
            // so each is scored from those (one pass over the panel) instead of rescoring the whole panel
            let (mut best, mut bv) = (None, f64::NEG_INFINITY);
            for &m in &self.cand[k] {
                if self.fits(&b, k, m) {
                    let v = self.own_terms(&b, k, m);
                    if v > bv {
                        bv = v;
                        best = Some(m);
                    }
                }
            }
            b[k] = best;
        }
        self.valid(&b).then_some(b)
    }

    /// Whether antigen `k` can take dye `m` beside the others of `a` (which already keep the rules): it is on
    /// offer for `k`, and no other antigen has that dye or its primary detector.
    fn fits(&self, a: &[Option<usize>], k: usize, m: usize) -> bool {
        self.is_cand[k][m] && a.iter().enumerate().all(|(j, y)| j == k || y.is_none_or(|y| y != m && self.det[y] != self.det[m]))
    }

    /// The part of [`Problem::score`] that depends on antigen `k` holding dye `m` (the others as in `a`): its
    /// placement, benefit and lock bonus, less its pair penalties with every other placed antigen.
    fn own_terms(&self, a: &[Option<usize>], k: usize, m: usize) -> f64 {
        let mut s = self.place + self.benefit[k][m] + if self.locked[k] { self.lock_bonus } else { 0.0 };
        for (j, y) in a.iter().enumerate() {
            let Some(y) = *y else { continue };
            if j == k {
                continue;
            }
            let (lo, x_lo, hi, x_hi) = if j < k { (j, y, k, m) } else { (k, m, j, y) };
            let w = self.w[lo * self.n + hi];
            let c = self.cos[x_lo * self.nn + x_hi];
            if c > FLOOR {
                s -= SIM_W * w * (c - FLOOR) / (1.0 - FLOOR);
            }
            s -= w * (self.spill_pen(lo, x_lo, hi, x_hi) + self.spill_pen(hi, x_hi, lo, x_lo));
        }
        s
    }

    /// [`Problem::eject`] as first written (every candidate scored by rescoring the whole panel), kept to check
    /// that the faster one makes the same choices.
    #[cfg(test)]
    fn eject_reference(&self, a: &[Option<usize>], i: usize, x: usize) -> Option<A> {
        let mut b = a.to_vec();
        let mut dropped = Vec::new();
        for k in 0..b.len() {
            if k == i {
                continue;
            }
            if let Some(y) = b[k] {
                if y == x || self.det[y] == self.det[x] {
                    if self.locked[k] {
                        return None;
                    }
                    dropped.push(k);
                    b[k] = None;
                }
            }
        }
        b[i] = Some(x);
        for k in dropped {
            let (mut best, mut bv) = (None, f64::NEG_INFINITY);
            for &m in &self.cand[k] {
                b[k] = Some(m);
                if self.valid(&b) {
                    let v = self.score(&b);
                    if v > bv {
                        bv = v;
                        best = Some(m);
                    }
                }
            }
            b[k] = best;
        }
        self.valid(&b).then_some(b)
    }

    /// Local search to a fixed point: every antigen, every candidate, with ejection.
    fn polish(&self, a: &[Option<usize>]) -> A {
        let mut cur = a.to_vec();
        let mut cs = self.score(&cur);
        let mut improved = true;
        while improved {
            improved = false;
            for i in 0..cur.len() {
                if self.locked[i] {
                    continue;
                }
                for &x in &self.cand[i] {
                    if Some(x) == cur[i] {
                        continue;
                    }
                    if let Some(b) = self.eject(&cur, i, x) {
                        let sb = self.score(&b);
                        if sb > cs + 1e-12 {
                            cur = b;
                            cs = sb;
                            improved = true;
                        }
                    }
                }
            }
        }
        cur
    }

    fn exact(&self, start: A) -> A {
        struct Dfs<'a> {
            p: &'a Problem,
            cur: A,
            used_dye: Vec<bool>,
            used_det: Vec<bool>,
            best: A,
            best_s: f64,
        }
        fn rec(s: &mut Dfs, i: usize) {
            if i == s.cur.len() {
                let v = s.p.score(&s.cur);
                if v > s.best_s + 1e-12 {
                    s.best_s = v;
                    s.best = s.cur.clone();
                }
                return;
            }
            for xi in 0..s.p.cand[i].len() {
                let x = s.p.cand[i][xi];
                let d = s.p.det[x];
                if s.used_dye[x] || s.used_det[d] {
                    continue;
                }
                s.cur[i] = Some(x);
                s.used_dye[x] = true;
                s.used_det[d] = true;
                rec(s, i + 1);
                s.used_dye[x] = false;
                s.used_det[d] = false;
                s.cur[i] = None;
            }
            // unplaced: always a branch (so the search always reaches a whole panel), but `place` makes it the last
            // resort, a locked antigen's included
            rec(s, i + 1);
        }
        let ndet = self.det.iter().copied().max().map_or(0, |m| m + 1);
        let best_s = self.score(&start);
        let mut s = Dfs { p: self, cur: vec![None; self.n], used_dye: vec![false; self.nn], used_det: vec![false; ndet], best: start, best_s };
        rec(&mut s, 0);
        s.best
    }

    fn anneal(&self, start: A, seed: u64) -> A {
        let mut best = self.polish(&start);
        let mut best_s = self.score(&best);
        for c in 0..CHAINS {
            let mut r = Rng::new(seed.wrapping_mul(7919).wrapping_add(c * 104_729));
            let (mut a, mut s) = (best.clone(), best_s);
            let t0 = 2.0;
            for it in 0..ITER {
                let t = t0 * (1.0 - it as f64 / ITER as f64) + 1e-6;
                let i = r.below(a.len());
                if self.locked[i] || self.cand[i].is_empty() {
                    continue;
                }
                let b = if r.next_f64() < 0.3 {
                    let k = r.below(a.len());
                    if k == i || self.locked[k] {
                        continue;
                    }
                    let mut b = a.clone();
                    b.swap(i, k);
                    if !self.valid(&b) {
                        continue;
                    }
                    b
                } else {
                    let x = self.cand[i][r.below(self.cand[i].len())];
                    match self.eject(&a, i, x) {
                        Some(b) => b,
                        None => continue,
                    }
                };
                let sb = self.score(&b);
                if sb >= s || r.next_f64() < ((sb - s) / t).exp() {
                    a = b;
                    s = sb;
                    if s > best_s + 1e-12 {
                        best_s = s;
                        best = a.clone();
                    }
                }
            }
            let p2 = self.polish(&best);
            let ps = self.score(&p2);
            if ps > best_s + 1e-12 {
                best = p2;
                best_s = ps;
            }
        }
        best
    }
}

/// Suggest one fluorochrome per antigen. `offers[i]` lists the fluorochromes (database names) on offer for
/// `markers[i]`; `same_cells` lists pairs of antigen names found on the same cells. A name the database does not
/// have, or has without both curves, is left out.
pub fn suggest(markers: &[Marker], offers: &[Vec<String>], same_cells: &[(String, String)], lib: &DyeLibrary, cyt: &Cytometer, opt: Options) -> Suggestion {
    let n = markers.len();
    // every candidate dye, predicted once
    let mut names: Vec<String> = Vec::new();
    let mut recs: Vec<&Dye> = Vec::new();
    let mut curves: Vec<Curves> = Vec::new();
    for (i, m) in markers.iter().enumerate() {
        let list: Vec<&String> = match &m.lock {
            Some(l) => vec![l],
            None => offers.get(i).map(|v| v.iter().collect()).unwrap_or_default(),
        };
        for name in list {
            if names.contains(name) {
                continue;
            }
            if let Some(d) = lib.get(name) {
                if let Some(c) = Curves::of(d) {
                    names.push(name.clone());
                    recs.push(d);
                    curves.push(c);
                }
            }
        }
    }
    let nn = names.len();
    let idx = |s: &str| names.iter().position(|x| x == s);
    let pred = predict(cyt, &curves.iter().collect::<Vec<_>>());
    let signal: Vec<f64> = (0..nn).map(|j| (pred.peak[j] / curves[j].ideal().max(1e-9)).min(1.0)).collect();
    let sig: Vec<Vec<f64>> = (0..nn).map(|j| pred.signature(j)).collect();
    let det = pred.primary.clone();
    let mut cos = vec![0.0; nn * nn];
    let mut spill = vec![0.0; nn * nn];
    for x in 0..nn {
        for y in 0..nn {
            cos[x * nn + y] = if x == y { 1.0 } else { cosine(&sig[x], &sig[y]) };
            spill[x * nn + y] = sig[x][det[y]];
        }
    }
    // chosen fluorochromes that cannot all stay: the earlier antigen keeps its choice, the later is left out
    let lock_idx: Vec<Option<usize>> = markers.iter().map(|m| m.lock.as_deref().and_then(idx)).collect();
    let conflicts = conflicts_among(&lock_idx, &det, &pred.detectors);
    let blocked: Vec<bool> = (0..n).map(|i| conflicts.iter().any(|c| c.later == i)).collect();
    let cand: Vec<Vec<usize>> = markers
        .iter()
        .enumerate()
        .map(|(i, m)| match &m.lock {
            Some(_) if blocked[i] => Vec::new(),
            Some(_) => lock_idx[i].into_iter().collect(),
            None => {
                let mut seen = vec![false; nn];
                offers.get(i).map(|o| o.iter().filter_map(|s| idx(s)).filter(|&j| signal[j] >= MIN_SIGNAL && !std::mem::replace(&mut seen[j], true)).collect()).unwrap_or_default()
            }
        })
        .collect();
    let mut is_cand = vec![vec![false; nn]; n];
    for (i, c) in cand.iter().enumerate() {
        for &x in c {
            is_cand[i][x] = true;
        }
    }
    let need = |m: &Marker| m.density.need() * if m.key { 2.0 } else { 1.0 };
    let benefit: Vec<Vec<f64>> = markers.iter().map(|m| (0..nn).map(|x| need(m) * brightness_weight(recs[x]) * signal[x]).collect()).collect();
    let pair = |a: &str, b: &str| same_cells.iter().any(|(x, y)| (x == a && y == b) || (x == b && y == a));
    let mut w = vec![1.0; n * n];
    for a in 0..n {
        for b in 0..n {
            if a != b && pair(&markers[a].name, &markers[b].name) {
                w[a * n + b] = CO_W;
            }
        }
    }
    let place = place_value(n, &benefit, w.iter().copied().fold(1.0, f64::max));
    let p = Problem {
        n,
        cand,
        is_cand,
        locked: markers.iter().map(|m| m.lock.is_some()).collect(),
        det: det.clone(),
        benefit,
        cos,
        spill,
        w,
        send: markers.iter().map(|m| m.density.send()).collect(),
        recv: markers.iter().map(|m| m.density.recv()).collect(),
        nn,
        place,
        lock_bonus: place * (n as f64 + 1.0),
    };

    // 1. exact assignment of antigens to detectors on the benefit; an antigen that cannot be placed takes a dummy
    let nd = pred.detectors.len();
    let big = 1e6;
    let cols = nd + n;
    let mut cost = vec![big; n * cols];
    for i in 0..n {
        for &x in &p.cand[i] {
            let c = &mut cost[i * cols + det[x]];
            *c = f64::min(*c, -p.benefit[i][x]);
        }
        cost[i * cols + nd + i] = big / 2.0;
    }
    let start: A = match hungarian_min(&cost, n, cols) {
        Ok((col, _)) => (0..n)
            .map(|i| {
                let d = col[i].filter(|&d| d < nd)?;
                p.cand[i].iter().copied().filter(|&x| det[x] == d).max_by(|&a, &b| p.benefit[i][a].total_cmp(&p.benefit[i][b]).then(b.cmp(&a)))
            })
            .collect(),
        Err(_) => vec![None; n],
    };
    let mut start = if p.valid(&start) { start } else { vec![None; n] };
    // the start is optimal on brightness alone and may have left a chosen fluorochrome out for another antigen; the
    // searches never move a locked antigen, so put each one in now (whoever it displaces is placed again)
    for i in 0..n {
        if p.locked[i] && start[i].is_none() {
            if let Some(b) = p.cand[i].first().and_then(|&x| p.eject(&start, i, x)) {
                start = b;
            }
        }
    }
    let space = p.cand.iter().fold(1.0_f64, |s, c| s * (c.len() + 1) as f64);
    let (best, method) = if space <= opt.exact_limit { (p.exact(start), Method::Exact) } else { (p.anneal(start, opt.seed), Method::Annealing) };
    let best_s = p.score(&best);

    // the result, with the reasons
    let mut unplaced = Vec::new();
    let mut why = vec![None; n];
    for i in 0..n {
        let Some(x) = best[i] else {
            let has_offer = offers.get(i).is_some_and(|o| o.iter().any(|s| idx(s).is_some()));
            let reason = if let Some(c) = conflicts.iter().find(|c| c.later == i) {
                let (mine, theirs) = (markers[i].lock.as_deref().unwrap_or(""), markers[c.earlier].lock.as_deref().unwrap_or(""));
                match c.detector {
                    Some(d) => format!("its chosen {mine} reads in the same detector ({}) as {}'s chosen {theirs}: choose another for one of them", cyt.detector(d).name, markers[c.earlier].name),
                    None => format!("its chosen {mine} is already chosen for {}: choose another for one of them", markers[c.earlier].name),
                }
            } else if let (Some(l), None) = (&markers[i].lock, lock_idx[i]) {
                format!("its chosen {l} is not in the dye database, or has no spectra there")
            } else if !p.cand[i].is_empty() {
                "every fluorochrome it is sold on clashes with the rest of the panel (same detector)".to_string()
            } else if markers[i].lock.is_some() || has_offer {
                "none of its conjugates is excited and collected well on this cytometer".to_string()
            } else {
                "no selected vendor sells it conjugated".to_string()
            };
            unplaced.push((i, reason));
            continue;
        };
        let (mut alike, mut spill_in): (Option<(f64, usize)>, Option<(f64, usize)>) = (None, None);
        for k in 0..n {
            let Some(y) = best[k] else { continue };
            if k == i {
                continue;
            }
            let c = p.cos[x * nn + y];
            if alike.is_none_or(|(b, _)| c > b) {
                alike = Some((c, k));
            }
            let v = p.spill[y * nn + x];
            if spill_in.is_none_or(|(b, _)| v > b) {
                spill_in = Some((v, k));
            }
        }
        why[i] = Some(Why { detector: pred.detectors[det[x]], signal: signal[x], brightness: recs[x].brightness, most_alike: alike, spill_in, locked: markers[i].lock.is_some(), options: p.cand[i].len() });
    }
    // alternatives: every dye on offer, ranked by what the whole panel would score with it
    let alternatives = (0..n)
        .map(|i| {
            let mut list: Vec<String> = offers.get(i).cloned().unwrap_or_default();
            if let Some(l) = &markers[i].lock {
                if !list.contains(l) {
                    list.insert(0, l.clone());
                }
            }
            let mut rows: Vec<Alternative> = Vec::new();
            for name in list {
                let Some(x) = idx(&name) else { continue };
                if rows.iter().any(|r| r.dye == name) {
                    continue;
                }
                let mut b = best.clone();
                b[i] = Some(x);
                // validity as an unlocked choice: on offer and strong enough
                let weak = signal[x] < MIN_SIGNAL;
                let clash = (0..n).find(|&k| k != i && best[k].is_some_and(|y| y == x || det[y] == det[x]));
                let offered = offers.get(i).is_some_and(|o| o.contains(&name)) || markers[i].lock.as_deref() == Some(name.as_str());
                let ok = offered && !weak && clash.is_none() && {
                    let used: Vec<usize> = b.iter().flatten().copied().collect();
                    let mut u = used.clone();
                    u.sort_unstable();
                    u.dedup();
                    u.len() == used.len()
                };
                rows.push(Alternative { dye: name, delta: ok.then(|| p.score(&b) - best_s), detector: pred.detectors[det[x]], signal: signal[x], brightness: recs[x].brightness, clash, weak });
            }
            rows.sort_by(|a, b| b.delta.unwrap_or(-1e9).total_cmp(&a.delta.unwrap_or(-1e9)).then(b.signal.total_cmp(&a.signal)));
            rows
        })
        .collect();
    let assign: Vec<Option<String>> = best.iter().map(|x| x.map(|x| names[x].clone())).collect();
    let placed = assign.iter().filter(|a| a.is_some()).count();
    let locked_placed = (0..n).filter(|&i| p.locked[i] && best[i].is_some()).count();
    let mut s = Suggestion { assign, why, unplaced, method, score: best_s - place * placed as f64 - p.lock_bonus * locked_placed as f64, alternatives, check: Vec::new() };
    let keepable: Vec<bool> = (0..n).map(|i| lock_idx[i].is_some() && !blocked[i]).collect();
    s.check = check(&s, markers, offers, &names, &det, &signal, &keepable);
    s
}

/// More than placing an antigen can ever cost or any rearrangement of the others can gain: every brightness
/// benefit plus every pair's largest penalty (similarity, and spill both ways at full strength), so a panel with
/// one more antigen placed always scores higher.
fn place_value(n: usize, benefit: &[Vec<f64>], w_max: f64) -> f64 {
    let max_benefit = benefit.iter().flatten().copied().fold(0.0, f64::max);
    let pair_max = w_max * (SIM_W + 2.0 * SPILL_W);
    let pairs = (n * n.saturating_sub(1) / 2) as f64;
    PLACE.max(n as f64 * max_benefit + pairs * pair_max + 1.0)
}

/// The chosen fluorochromes (`lock_idx`, by dye index) that cannot all stay, in antigen order: a later antigen
/// whose choice is the same dye as, or reads in the same primary detector as, an earlier one's that stays.
fn conflicts_among(lock_idx: &[Option<usize>], det: &[usize], detectors: &[DetRef]) -> Vec<LockConflict> {
    let mut kept: Vec<(usize, usize)> = Vec::new();
    let mut out = Vec::new();
    for (i, x) in lock_idx.iter().enumerate() {
        let Some(x) = *x else { continue };
        match kept.iter().find(|&&(_, y)| y == x || det[y] == det[x]) {
            Some(&(j, y)) => out.push(LockConflict { earlier: j, later: i, detector: (y != x).then(|| detectors[det[x]]) }),
            None => kept.push((i, x)),
        }
    }
    out
}

/// The antigens whose chosen fluorochromes cannot all stay on this cytometer (see [`LockConflict`]), for a screen
/// to warn before suggesting. Chosen names the library does not have are skipped.
pub fn lock_conflicts(markers: &[Marker], lib: &DyeLibrary, cyt: &Cytometer) -> Vec<LockConflict> {
    let mut names: Vec<&str> = Vec::new();
    let mut curves: Vec<Curves> = Vec::new();
    let lock_idx: Vec<Option<usize>> = markers
        .iter()
        .map(|m| {
            let l = m.lock.as_deref()?;
            if let Some(k) = names.iter().position(|n| *n == l) {
                return Some(k);
            }
            let c = Curves::of(lib.get(l)?)?;
            names.push(l);
            curves.push(c);
            Some(names.len() - 1)
        })
        .collect();
    if curves.is_empty() {
        return Vec::new();
    }
    let pred = predict(cyt, &curves.iter().collect::<Vec<_>>());
    conflicts_among(&lock_idx, &pred.primary, &pred.detectors)
}

/// Every hard rule, verified on a result. `keepable[i]`: antigen `i` has a chosen fluorochrome that the library
/// has and that no earlier choice conflicts with, so it must be in the panel.
fn check(s: &Suggestion, markers: &[Marker], offers: &[Vec<String>], names: &[String], det: &[usize], signal: &[f64], keepable: &[bool]) -> Vec<String> {
    let mut errs = Vec::new();
    let placed: Vec<&String> = s.assign.iter().flatten().collect();
    let mut u = placed.clone();
    u.sort();
    u.dedup();
    if u.len() != placed.len() {
        errs.push("a fluorochrome is used twice".to_string());
    }
    let ix = |n: &str| names.iter().position(|x| x == n);
    let mut ds: Vec<usize> = placed.iter().filter_map(|n| ix(n)).map(|j| det[j]).collect();
    let nd = ds.len();
    ds.sort_unstable();
    ds.dedup();
    if ds.len() != nd {
        errs.push("two fluorochromes share a primary detector".to_string());
    }
    for (i, m) in markers.iter().enumerate() {
        let Some(n) = &s.assign[i] else {
            if keepable[i] {
                errs.push(format!("{} lost its chosen {}", m.name, m.lock.as_deref().unwrap_or("")));
            }
            continue;
        };
        match &m.lock {
            Some(l) if l != n => errs.push(format!("{} lost its chosen {l}", m.name)),
            Some(_) => {}
            None => {
                if !offers.get(i).is_some_and(|o| o.contains(n)) {
                    errs.push(format!("{} got {n}, which no selected vendor sells", m.name));
                }
                if ix(n).is_some_and(|j| signal[j] < MIN_SIGNAL) {
                    errs.push(format!("{} got {n}, which this cytometer barely excites or collects", m.name));
                }
            }
        }
    }
    errs
}

/// For antigens with no product list: the `per_detector` best rated fluorochromes (brightness x signal) whose
/// primary detector is each detector of this cytometer, from the whole database. Only fluorochromes with a
/// brightness rating and both curves count (a rating marks a dye sold for flow cytometry).
pub fn database_offers(cyt: &Cytometer, lib: &DyeLibrary, per_detector: usize) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut pool: Vec<(&Dye, Curves)> = Vec::new();
    for d in &lib.dyes {
        if d.brightness.is_none() || !seen.insert(crate::dyelib::squash(&d.name)) {
            continue;
        }
        if let Some(c) = Curves::of(d) {
            pool.push((d, c));
        }
    }
    if pool.is_empty() || cyt.detector_count() == 0 {
        return Vec::new();
    }
    let pred = predict(cyt, &pool.iter().map(|(_, c)| c).collect::<Vec<_>>());
    let mut by_det: Vec<Vec<(f64, usize)>> = vec![Vec::new(); pred.detectors.len()];
    for (j, (d, c)) in pool.iter().enumerate() {
        let s = (pred.peak[j] / c.ideal().max(1e-9)).min(1.0);
        if s >= MIN_SIGNAL {
            by_det[pred.primary[j]].push((brightness_weight(d) * s, j));
        }
    }
    let mut out = Vec::new();
    for mut v in by_det {
        v.sort_by(|a, b| b.0.total_cmp(&a.0).then(pool[a.1].0.name.cmp(&pool[b.1].0.name)));
        out.extend(v.into_iter().take(per_detector).map(|(_, j)| pool[j].0.name.clone()));
    }
    out
}

/// A display colour for a wavelength, `[r, g, b]` (violet through red).
pub fn nm_colour(nm: f64) -> [u8; 3] {
    const STOPS: [(f64, [f64; 3]); 10] = [
        (380.0, [97.0, 0.0, 160.0]),
        (420.0, [72.0, 52.0, 212.0]),
        (460.0, [0.0, 112.0, 255.0]),
        (500.0, [0.0, 190.0, 170.0]),
        (530.0, [60.0, 190.0, 40.0]),
        (570.0, [215.0, 200.0, 0.0]),
        (600.0, [245.0, 140.0, 0.0]),
        (640.0, [230.0, 40.0, 20.0]),
        (700.0, [170.0, 0.0, 30.0]),
        (800.0, [110.0, 20.0, 40.0]),
    ];
    let c = |v: [f64; 3]| v.map(|x| x.round().clamp(0.0, 255.0) as u8);
    if nm <= STOPS[0].0 {
        return c(STOPS[0].1);
    }
    for w in STOPS.windows(2) {
        let ((a, ca), (b, cb)) = (w[0], w[1]);
        if nm <= b {
            let t = (nm - a) / (b - a);
            return c([0, 1, 2].map(|k| ca[k] + (cb[k] - ca[k]) * t));
        }
    }
    c(STOPS[9].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Makes [`Problem::eject`] use the reference version (this thread only).
        pub(super) static USE_REFERENCE_EJECT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// The faster `eject` (each candidate scored from its own terms) makes exactly the choices of the first one
    /// (the whole panel rescored per candidate): 200 random problems through the annealing search, same panels,
    /// same scores to rounding.
    #[test]
    fn the_faster_eject_finds_the_same_panels_as_the_reference() {
        let lib = library();
        let cyt = example_cytometers().remove(0);
        let all: Vec<String> = lib.dyes.iter().map(|d| d.name.clone()).collect();
        let mut r = Rng::new(42);
        let mut moved = 0;
        for case in 0..200 {
            let n = 3 + r.below(8);
            let markers: Vec<Marker> = (0..n).map(|i| Marker { name: format!("M{i}"), density: Density::ALL[r.below(3)], key: r.next_f64() < 0.2, lock: None }).collect();
            let offers: Vec<Vec<String>> = (0..n).map(|_| all.iter().filter(|_| r.next_f64() < 0.35).cloned().collect()).collect();
            let pairs: Vec<(String, String)> = (0..n).flat_map(|a| (0..n).map(move |b| (a, b))).filter(|&(a, b)| a < b).filter(|_| r.next_f64() < 0.3).map(|(a, b)| (format!("M{a}"), format!("M{b}"))).collect();
            let opt = Options { seed: case as u64, exact_limit: 0.0 };
            let fast = suggest(&markers, &offers, &pairs, &lib, &cyt, opt);
            USE_REFERENCE_EJECT.with(|u| u.set(true));
            let slow = suggest(&markers, &offers, &pairs, &lib, &cyt, opt);
            USE_REFERENCE_EJECT.with(|u| u.set(false));
            assert_eq!(fast.assign, slow.assign, "case {case}");
            assert!((fast.score - slow.score).abs() <= 1e-9 * (1.0 + slow.score.abs()), "case {case}: {} vs {}", fast.score, slow.score);
            moved += fast.placed();
        }
        assert!(moved > 600, "the cases place antigens: {moved}");
    }

    /// A synthetic dye: Gaussian excitation and emission.
    fn dye(name: &str, ex: f64, em: f64, width: f64, b: u8) -> Dye {
        let g = |mu: f64, s: f64| (300..=850).step_by(2).map(|x| (x as f64, (-((x as f64 - mu) / s).powi(2) / 2.0).exp())).collect::<Vec<_>>();
        Dye {
            name: name.into(),
            aliases: vec![],
            ex_max_nm: Some(ex),
            em_max_nm: Some(em),
            laser_nm: None,
            filter: None,
            brightness: Some(b),
            tandem: None,
            excitation: g(ex, 25.0),
            emission: g(em, width),
            excitation_is_absorption: false,
            source: "test".into(),
            note: None,
        }
    }

    fn library() -> DyeLibrary {
        let mut v = Vec::new();
        let mut k = 0;
        for (laser, ems) in [(405.0, [450.0, 525.0, 610.0, 660.0, 710.0, 780.0]), (488.0, [530.0, 695.0, 0.0, 0.0, 0.0, 0.0]), (561.0, [586.0, 610.0, 670.0, 710.0, 780.0, 0.0]), (640.0, [670.0, 730.0, 780.0, 0.0, 0.0, 0.0])] {
            for em in ems {
                if em > 0.0 {
                    for (j, w) in [12.0, 20.0, 30.0].into_iter().enumerate() {
                        k += 1;
                        v.push(dye(&format!("D{k}"), laser + 5.0, em + j as f64 * 4.0, w, 1 + (k % 5) as u8));
                    }
                }
            }
        }
        DyeLibrary::from_dyes(v)
    }

    #[test]
    fn filters_parse_and_print() {
        assert_eq!(Filter::parse("450/50"), Some(Filter::BandPass { centre: 450.0, width: 50.0 }));
        assert_eq!(Filter::parse(" 750 lp"), Some(Filter::LongPass { edge: 750.0 }));
        assert_eq!(Filter::parse("SP 500"), Some(Filter::ShortPass { edge: 500.0 }));
        assert_eq!(Filter::parse("450/500"), None);
        assert_eq!(Filter::parse("blue"), None);
        assert_eq!(Filter::LongPass { edge: 750.0 }.label(), "750 LP");
        assert_eq!(Filter::parse(&bp(586.0, 15.0).label()), Some(bp(586.0, 15.0)));
        // nothing past the prediction grid (300-850 nm): its light would be silently lost
        assert_eq!(Filter::parse("820/60"), Some(bp(820.0, 60.0)));
        assert_eq!(Filter::parse("860/40"), None);
        assert_eq!(Filter::parse("840/40"), None, "reaches 860");
        assert_eq!(Filter::parse("900 LP"), None);
        assert_eq!(Filter::parse("310/40"), None, "starts at 290");
    }

    /// Two chosen fluorochromes that cannot both stay (one detector, or one dye twice): the earlier antigen keeps
    /// its choice, the later is left out with the reason, the rest of the panel is still suggested, and the
    /// result says which method found it truthfully. Exact and annealing searches agree.
    #[test]
    fn clashing_choices_leave_the_later_one_out_with_the_reason() {
        let lib = DyeLibrary::from_dyes(vec![dye("Fa", 488.0, 530.0, 20.0, 3), dye("Fb", 495.0, 525.0, 20.0, 4), dye("V", 405.0, 450.0, 20.0, 4)]);
        let cyt = example_cytometers().remove(0);
        let all = vec!["Fa".to_string(), "Fb".to_string(), "V".to_string()];
        let mut markers = vec![Marker::new("CD3", Density::Bright), Marker::new("CD4", Density::Bright), Marker::new("CD8", Density::Medium)];
        markers[0].lock = Some("Fa".into());
        markers[1].lock = Some("Fb".into());
        for (limit, method) in [(EXACT_LIMIT, Method::Exact), (0.0, Method::Annealing)] {
            let s = suggest(&markers, &[all.clone(), all.clone(), all.clone()], &[], &lib, &cyt, Options { seed: 1, exact_limit: limit });
            assert_eq!(s.method, method);
            assert_eq!(s.assign, vec![Some("Fa".into()), None, Some("V".into())], "{method:?}");
            let (i, why) = &s.unplaced[0];
            assert_eq!(*i, 1);
            assert!(why.contains("same detector (B1)") && why.contains("CD3"), "{why}");
            assert!(s.check.is_empty(), "{:?}", s.check);
        }
        let c = lock_conflicts(&markers, &lib, &cyt);
        assert_eq!(c, vec![LockConflict { earlier: 0, later: 1, detector: Some((1, 0)) }]);
        // the same dye chosen twice
        markers[1].lock = Some("Fa".into());
        let s = suggest(&markers, &[all.clone(), all.clone(), all], &[], &lib, &cyt, Options::default());
        assert!(s.unplaced[0].1.contains("already chosen for CD3"), "{:?}", s.unplaced);
        assert_eq!(lock_conflicts(&markers, &lib, &cyt)[0].detector, None);
    }

    /// A chosen fluorochrome stays even when an unlocked antigen would score more on its detector: the brightness
    /// start gives the detector to the other antigen, and the searches must still put the choice back (rule 4).
    #[test]
    fn a_chosen_fluorochrome_stays_when_another_antigen_wants_its_detector() {
        let lib = DyeLibrary::from_dyes(vec![dye("Dull", 488.0, 530.0, 20.0, 1), dye("Bright", 490.0, 528.0, 20.0, 5)]);
        let cyt = example_cytometers().remove(0);
        let mut markers = vec![Marker::new("CD3", Density::Bright), Marker::new("FoxP3", Density::Dim)];
        markers[0].lock = Some("Dull".into());
        markers[1].key = true;
        for limit in [EXACT_LIMIT, 0.0] {
            let s = suggest(&markers, &[vec!["Dull".into()], vec!["Bright".into()]], &[], &lib, &cyt, Options { seed: 3, exact_limit: limit });
            assert_eq!(s.assign, vec![Some("Dull".into()), None], "limit {limit}");
            assert!(s.unplaced[0].1.contains("clashes"), "{:?}", s.unplaced);
            assert!(s.check.is_empty(), "{:?}", s.check);
        }
    }

    /// Placing an antigen is worth more than any panel's penalties can take away, at any size: every antigen of a
    /// large panel whose antigens are all on the same cells is still placed when there are detectors for them.
    #[test]
    fn placing_an_antigen_outweighs_every_penalty() {
        let benefit = vec![vec![8.0; 3]; 30];
        let v = place_value(30, &benefit, CO_W);
        assert!(v > 30.0 * 8.0 + 435.0 * CO_W * (SIM_W + 2.0 * SPILL_W), "{v}");
        assert_eq!(place_value(2, &[vec![1.0]], 1.0), PLACE);
        let lib = library();
        let cyt = example_cytometers().remove(0);
        let names: Vec<String> = (0..12).map(|k| format!("M{k}")).collect();
        let markers: Vec<Marker> = names.iter().map(|n| Marker::new(n, Density::Dim)).collect();
        let some: Vec<String> = lib.dyes.iter().step_by(3).map(|d| d.name.clone()).collect();
        let pairs: Vec<(String, String)> = names.iter().flat_map(|a| names.iter().filter(move |b| a < *b).map(move |b| (a.clone(), b.clone()))).collect();
        let s = suggest(&markers, &vec![some; 12], &pairs, &lib, &cyt, Options::default());
        assert_eq!(s.placed(), 12, "{:?}", s.unplaced);
        assert!(s.check.is_empty(), "{:?}", s.check);
    }

    #[test]
    fn the_grid_prediction_agrees_with_the_engines() {
        // the 1 nm running-sum shares against panel::predict_signatures' exact integration on the same filters
        let lib = library();
        let cyt = example_cytometers().remove(0);
        let dyes: Vec<&Dye> = lib.dyes.iter().take(12).collect();
        let curves: Vec<Curves> = dyes.iter().map(|d| Curves::of(d).unwrap()).collect();
        let mine = predict(&cyt, &curves.iter().collect::<Vec<_>>());
        let inst = crate::panel::Instrument {
            lasers: cyt.lasers.iter().map(|l| crate::panel::Laser { name: l.name.clone(), wavelength_nm: l.nm, power_mw: l.power_mw }).collect(),
            detectors: cyt
                .detectors()
                .into_iter()
                .map(|(l, d)| {
                    let (lo, hi) = cyt.lasers[l].detectors[d].filter.band();
                    crate::panel::Detector { name: cyt.lasers[l].detectors[d].name.clone(), laser: l, filter: crate::panel::Transmission::TopHat { centre_nm: (lo + hi) / 2.0, bandwidth_nm: hi - lo } }
                })
                .collect(),
        };
        let spec: Vec<crate::panel::DyeSpectrum> = dyes.iter().map(|d| crate::panel::DyeSpectrum { name: d.name.clone(), excitation: d.excitation.clone(), emission: d.emission.clone(), brightness: None }).collect();
        let theirs = crate::panel::predict_signatures(&inst, &spec).unwrap();
        for (a, b) in mine.matrix.iter().zip(&theirs.matrix) {
            assert!((a - b).abs() < 0.01, "{a} vs {b}");
        }
    }

    fn panel(n: usize, r: &mut Rng, lib: &DyeLibrary) -> (Vec<Marker>, Vec<Vec<String>>, Vec<(String, String)>) {
        let markers: Vec<Marker> = (0..n)
            .map(|i| Marker { name: format!("M{i}"), density: Density::ALL[r.below(3)], key: r.next_f64() < 0.15, lock: None })
            .collect();
        let offers: Vec<Vec<String>> = (0..n)
            .map(|_| {
                let k = 1 + r.below(7);
                let mut v: Vec<String> = (0..k).map(|_| lib.dyes[r.below(lib.dyes.len())].name.clone()).collect();
                v.sort();
                v.dedup();
                v
            })
            .collect();
        let pairs = (0..n / 2).map(|_| (format!("M{}", r.below(n)), format!("M{}", r.below(n)))).collect();
        (markers, offers, pairs)
    }

    /// The best score over every valid assignment: the exact branch, forced, enumerates each one (every antigen on
    /// each of its candidates or left out, skipping only assignments that reuse a fluorochrome or detector).
    fn brute(markers: &[Marker], offers: &[Vec<String>], pairs: &[(String, String)], lib: &DyeLibrary, cyt: &Cytometer) -> f64 {
        let s = suggest(markers, offers, pairs, lib, cyt, Options { seed: 1, exact_limit: f64::INFINITY });
        s.score + PLACE * s.placed() as f64
    }

    #[test]
    fn suggestions_never_break_a_rule_and_are_deterministic() {
        let lib = library();
        let cyts = example_cytometers();
        let mut r = Rng::new(42);
        for t in 0..60 {
            let cyt = &cyts[t % 2];
            let (mut markers, offers, pairs) = panel(3 + r.below(10), &mut r, &lib);
            // lock one antigen now and then to one of its offers
            if t % 3 == 0 && !offers[0].is_empty() {
                markers[0].lock = Some(offers[0][0].clone());
            }
            let a = suggest(&markers, &offers, &pairs, &lib, cyt, Options { seed: 7, exact_limit: 0.0 });
            assert!(a.check.is_empty(), "{:?}", a.check);
            let b = suggest(&markers, &offers, &pairs, &lib, cyt, Options { seed: 7, exact_limit: 0.0 });
            assert_eq!(a.assign, b.assign);
            if let Some(l) = &markers[0].lock {
                if a.assign[0].is_some() {
                    assert_eq!(a.assign[0].as_ref(), Some(l));
                }
            }
            assert_eq!(a.placed() + a.unplaced.len(), markers.len());
        }
    }

    #[test]
    fn the_annealing_search_finds_the_exact_optimum_on_small_panels() {
        let lib = library();
        let cyts = example_cytometers();
        let mut r = Rng::new(3);
        let mut hits = 0;
        for t in 0..40 {
            let cyt = &cyts[t % 2];
            let (markers, offers, pairs) = panel(3 + r.below(5), &mut r, &lib);
            let best = brute(&markers, &offers, &pairs, &lib, cyt);
            let s = suggest(&markers, &offers, &pairs, &lib, cyt, Options { seed: 1, exact_limit: 0.0 });
            let got = s.score + PLACE * s.placed() as f64;
            assert!(got <= best + 1e-9, "the search beat the exact optimum: {got} > {best}");
            if got >= best - 1e-9 {
                hits += 1;
            }
        }
        assert_eq!(hits, 40, "annealing reached the exact optimum in {hits} of 40 panels");
    }

    #[test]
    fn a_dim_antigen_gets_the_brighter_of_two_fluorochromes() {
        let lib = DyeLibrary::from_dyes(vec![dye("Bright one", 405.0, 450.0, 20.0, 5), dye("Dull one", 488.0, 530.0, 20.0, 1)]);
        let cyt = example_cytometers().remove(0);
        let markers = vec![Marker::new("CD25", Density::Dim), Marker::new("CD3", Density::Bright)];
        let offer = vec!["Bright one".to_string(), "Dull one".to_string()];
        let s = suggest(&markers, &[offer.clone(), offer], &[], &lib, &cyt, Options::default());
        assert_eq!(s.assign, vec![Some("Bright one".into()), Some("Dull one".into())]);
        assert_eq!(s.method, Method::Exact);
        // the alternatives of CD25 list both, the current one first
        assert_eq!(s.alternatives[0][0].dye, "Bright one");
        assert_eq!(s.alternatives[0][1].clash, Some(1));
    }

    #[test]
    fn an_antigen_with_nothing_on_offer_is_reported_not_placed() {
        let lib = library();
        let cyt = example_cytometers().remove(0);
        let s = suggest(&[Marker::new("CD19", Density::Medium)], &[vec![]], &[], &lib, &cyt, Options::default());
        assert_eq!(s.assign, vec![None]);
        assert_eq!(s.unplaced, vec![(0, "no selected vendor sells it conjugated".to_string())]);
    }

    #[test]
    fn database_offers_are_rated_dyes_that_read_well_on_this_cytometer() {
        let lib = library();
        let cyt = example_cytometers().remove(0);
        let v = database_offers(&cyt, &lib, 2);
        assert!(!v.is_empty() && v.len() <= 2 * cyt.detector_count());
        let curves: Vec<Curves> = v.iter().map(|n| Curves::of(lib.get(n).unwrap()).unwrap()).collect();
        let p = predict(&cyt, &curves.iter().collect::<Vec<_>>());
        for (j, c) in curves.iter().enumerate() {
            assert!(p.peak[j] / c.ideal() >= MIN_SIGNAL - 1e-9);
        }
    }

    #[test]
    fn the_wavelength_colours_run_violet_to_red() {
        assert_eq!(nm_colour(300.0), [97, 0, 160]);
        assert_eq!(nm_colour(900.0), [110, 20, 40]);
        let g = nm_colour(530.0);
        assert!(g[1] > g[0] && g[1] > g[2]);
    }
}

#[cfg(test)]
mod timing {
    use super::*;

    /// The example 12-antigen panel on fifteen fluorochromes, as the app's test sets it up: suggested in well under
    /// a second, so the button can run it on the screen's thread.
    #[test]
    fn a_twelve_antigen_panel_is_suggested_quickly() {
        let g = |mu: f64, s: f64| (300..=850).step_by(2).map(|x| (x as f64, (-((x as f64 - mu) / s).powi(2) / 2.0).exp())).collect::<Vec<_>>();
        let spec = [(407.0, 421.0, 5), (405.0, 510.0, 3), (405.0, 603.0, 4), (405.0, 645.0, 4), (405.0, 711.0, 4), (405.0, 786.0, 4), (495.0, 519.0, 3), (482.0, 695.0, 3), (565.0, 578.0, 5), (566.0, 610.0, 4), (565.0, 667.0, 4), (565.0, 778.0, 4), (650.0, 660.0, 4), (696.0, 719.0, 2), (650.0, 785.0, 3)];
        let dyes: Vec<Dye> = spec
            .iter()
            .enumerate()
            .map(|(k, &(ex, em, b))| Dye { name: format!("F{k}"), aliases: vec![], ex_max_nm: Some(ex), em_max_nm: Some(em), laser_nm: None, filter: None, brightness: Some(b), tandem: None, excitation: g(ex, 30.0), emission: g(em, 16.0), excitation_is_absorption: false, source: "t".into(), note: None })
            .collect();
        let lib = DyeLibrary::from_dyes(dyes);
        let names = ["CD45", "CD3", "CD4", "CD8", "CD45RA", "CCR7", "CD27", "CD25", "CD127", "HLA-DR", "CD38", "PD-1"];
        let dens = [Density::Bright, Density::Bright, Density::Bright, Density::Bright, Density::Medium, Density::Dim, Density::Medium, Density::Dim, Density::Medium, Density::Medium, Density::Medium, Density::Dim];
        let markers: Vec<Marker> = names.iter().zip(dens).map(|(n, d)| Marker { name: n.to_string(), density: d, key: *n == "CD25", lock: None }).collect();
        let offers: Vec<Vec<String>> = (0..names.len()).map(|k| (0..15).filter(|j| (j + k) % 3 != 0).map(|j| format!("F{j}")).collect()).collect();
        let pairs: Vec<(String, String)> = [("CD3", "CD4"), ("CD3", "CD8"), ("CD45RA", "CCR7"), ("CCR7", "CD27"), ("CD4", "CD25"), ("CD25", "CD127"), ("HLA-DR", "CD38"), ("PD-1", "HLA-DR")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let cyt = example_cytometers().remove(0);
        let t0 = std::time::Instant::now();
        let s = suggest(&markers, &offers, &pairs, &lib, &cyt, Options::default());
        let ms = t0.elapsed().as_millis();
        eprintln!("{} placed, {} ms, {}", s.placed(), ms, s.method.label());
        assert!(s.check.is_empty(), "{:?}", s.check);
        assert!(ms < 2000, "{ms} ms");
    }
}
