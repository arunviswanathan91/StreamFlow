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
//! where it is brightest on this cytometer (laser power included); its *signal* is what that detector gets without
//! the laser power (excitation at the line x the share the filter passes) over what a standard set-up would collect
//! (excitation 1, a 40 nm band centred on its emission maximum). Laser power is left out of the signal because a
//! dye's brightness rating already describes it on a standard instrument with its usual laser: counting the power
//! again made every dye on a weaker laser look weak (PE on a 50 mW yellow-green laser beside a 100 mW violet one
//! fell below [`MIN_SIGNAL`] and could never be suggested). The power still shapes the spill between lasers.
//!
//! **Suggester.** Hard rules, never broken (and [`Suggestion::check`] verifies them on every result):
//! 1. every antigen gets at most one fluorochrome and every fluorochrome is used at most once;
//! 2. no two fluorochromes share a primary detector;
//! 3. an antigen only gets a fluorochrome on offer for it (sold by a selected vendor), reaching at least
//!    [`MIN_SIGNAL`] of its own best signal on this cytometer;
//! 4. a fluorochrome the user picked for an antigen stays (locked);
//! 5. no fluorochrome reads in a detector kept free ([`Kind::Reserved`]); a viability dye marked to share the dump
//!    channel reads in the dump's detector (the one allowed exception to rule 2).
//!
//! **Priority.** When not every row fits, the lowest [`Priority`] gives way first: one more *must have* row placed
//! outweighs any number of *wanted* ones, one more *wanted* outweighs any number of *optional* ones, and within a
//! priority placing more comes first, then the objective below.
//!
//! Objective (higher is better): placing an antigen first ([`PLACE`] each), then need x brightness x the dye's
//! signal here relative to the [`reference_cytometer`] its rating describes, at most 1 (need:
//! dim 4, medium 2, bright 1, twice for a key antigen) minus a penalty for similar predicted signatures (cosine
//! above [`FLOOR`]) and for one-way spill of one fluorochrome into another's primary detector: spillover spreading,
//! so worse from a bright antigen on a bright dye into a dim antigen's detector (after Nguyen et al., Cytometry A
//! 2013: the spread a dye adds to another detector grows with its own signal); antigens found on the same cells
//! weigh [`CO_W`] times. With [`suggest_sold`], a widely sold fluorochrome gains up to [`SOLD_W`]. Search: exact enumeration of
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

/// A fluorochrome must reach this share of what a standard set-up collects (see the module notes) to be suggested:
/// it is excited by a laser and its detector catches enough of its emission.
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
/// What a fluorochrome sold for every antigen by many vendors gains over one nobody else sells (see
/// [`suggest_sold`]): a preference among fluorochromes of similar merit, well below what a step of brightness is
/// worth to a dim antigen.
pub const SOLD_W: f64 = 1.0;
/// A dye's spread scales with its brightness rating over this (a dye rated 3 of 5 spreads as before).
const SPREAD_REF: f64 = 0.6;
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

/// The cytometer an FCS file describes: each fluorescence detector (one per `-A` parameter, or per parameter in files
/// without areas) with the laser (`$PnL`) and filter (`$PnF`) the file records, grouped by laser from the shortest
/// wavelength. Returns the detectors left out, each with the reason; an error when no detector has both. Nothing is
/// guessed from a detector's name.
pub fn cytometer_from_keywords(name: &str, keyword: impl Fn(&str) -> Option<String>) -> Result<(Cytometer, Vec<String>), String> {
    let get = |k: String| keyword(&k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let n = get("$PAR".into()).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0).min(4096);
    let names: Vec<(usize, String)> = (1..=n).filter_map(|i| get(format!("$P{i}N")).map(|v| (i, v))).collect();
    let areas = names.iter().any(|(_, v)| v.ends_with("-A"));
    let mut lasers: Vec<Laser> = Vec::new();
    let mut left: Vec<String> = Vec::new();
    for (i, full) in &names {
        let up = crate::paramclass::upper_name(full);
        let derived = ["COMP-", "FJCOMP-", "UNMIX-"].iter().any(|p| up.starts_with(p));
        if up.contains("FSC") || up.contains("SSC") || up.starts_with("TIME") || derived || up.ends_with("-H") || up.ends_with("-W") || (areas && !up.ends_with("-A")) {
            continue;
        }
        let det = full.strip_suffix("-A").unwrap_or(full).to_string();
        let nm: Vec<f64> = get(format!("$P{i}L")).unwrap_or_default().split(',').filter_map(|v| v.trim().parse().ok()).filter(|v| (300.0..=900.0).contains(v)).collect();
        let filter = get(format!("$P{i}F")).and_then(|f| Filter::parse(&f));
        let (nm, filter) = match (nm.as_slice(), filter) {
            ([nm], Some(f)) => (*nm, f),
            ([], Some(_)) => {
                left.push(format!("{det} (no laser in the file)"));
                continue;
            }
            ([_], None) => {
                left.push(format!("{det} (no filter in the file)"));
                continue;
            }
            ([], None) => {
                left.push(format!("{det} (no laser or filter in the file)"));
                continue;
            }
            _ => {
                left.push(format!("{det} (read from several lasers)"));
                continue;
            }
        };
        let k = match lasers.iter().position(|l| (l.nm - nm).abs() < 1.0) {
            Some(k) => k,
            None => {
                let colour = match nm {
                    v if v < 376.0 => "Ultraviolet",
                    v if v < 430.0 => "Violet",
                    v if v < 505.0 => "Blue",
                    v if v < 545.0 => "Green",
                    v if v < 600.0 => "Yellow-green",
                    v if v < 700.0 => "Red",
                    _ => "Infrared",
                };
                lasers.push(Laser { name: colour.into(), nm, power_mw: None, detectors: Vec::new() });
                lasers.len() - 1
            }
        };
        if lasers[k].detectors.iter().any(|d| d.name == det) {
            left.push(format!("{det} (named twice)"));
            continue;
        }
        lasers[k].detectors.push(Detector { name: det, filter, dichroic: None });
    }
    if lasers.is_empty() {
        return Err(if left.is_empty() {
            "this file has no fluorescence detectors".into()
        } else {
            format!("this file names {} detectors but records a laser and a filter together for none of them. Edit the instrument by hand", left.len())
        });
    }
    lasers.sort_by(|a, b| a.nm.total_cmp(&b.nm));
    Ok((Cytometer { name: name.into(), note: "Lasers and filters as the FCS file records them".into(), lasers }, left))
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

/// The standard instrument brightness ratings are read against: five lasers (UV, violet, blue, yellow-green,
/// red) with the usual filters. A dye's value on the user's cytometer is its rating times how its signal there
/// compares with this one (at most 1), so a rating is not discounted for the filter it was measured through.
pub fn reference_cytometer() -> Cytometer {
    let laser = |name: &str, nm: f64, detectors: Vec<Detector>| Laser { name: name.into(), nm, power_mw: None, detectors };
    let d = |n: &str, f: Filter| det(n, f, None);
    Cytometer {
        name: "Reference 5-laser".into(),
        note: "the standard set-up brightness ratings are read against".into(),
        lasers: vec![
            laser("UV", 355.0, vec![d("U1", bp(379.0, 28.0)), d("U2", bp(450.0, 50.0)), d("U3", bp(515.0, 30.0)), d("U4", bp(586.0, 15.0)), d("U5", bp(670.0, 25.0)), d("U6", bp(740.0, 35.0)), d("U7", bp(820.0, 60.0))]),
            laser("Violet", 405.0, vec![d("V1", bp(431.0, 28.0)), d("V2", bp(470.0, 15.0)), d("V3", bp(525.0, 50.0)), d("V4", bp(586.0, 15.0)), d("V5", bp(610.0, 20.0)), d("V6", bp(670.0, 30.0)), d("V7", bp(710.0, 50.0)), d("V8", bp(780.0, 60.0))]),
            laser("Blue", 488.0, vec![d("B1", bp(530.0, 30.0)), d("B2", bp(610.0, 20.0)), d("B3", bp(695.0, 40.0)), d("B4", bp(780.0, 60.0))]),
            laser("Yellow-green", 561.0, vec![d("YG1", bp(586.0, 15.0)), d("YG2", bp(610.0, 20.0)), d("YG3", bp(670.0, 30.0)), d("YG4", bp(710.0, 50.0)), d("YG5", bp(780.0, 60.0))]),
            laser("Red", 640.0, vec![d("R1", bp(670.0, 30.0)), d("R2", bp(730.0, 45.0)), d("R3", bp(780.0, 60.0)), d("R4", bp(820.0, 60.0))]),
        ],
    }
}

/// Each dye's signal on `cyt` over its signal on the [`reference_cytometer`], at most 1 (its signal itself when
/// the reference does not excite it).
fn relative_to_reference(pred: &Prediction, dyes: &[&Curves]) -> Vec<f64> {
    let r = predict(&reference_cytometer(), dyes);
    (0..dyes.len()).map(|j| if r.signal[j] > 1e-9 { (pred.signal[j] / r.signal[j]).min(1.0) } else { pred.signal[j] }).collect()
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
    /// Each dye's signal (0-1): its primary detector without the laser power, over a standard set-up.
    pub signal: Vec<f64>,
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
    let mut bare = vec![0.0; dets.len() * f];
    for (j, c) in dyes.iter().enumerate() {
        let ex: Vec<f64> = cyt.lasers.iter().map(|l| c.excitation_at(l.nm)).collect();
        for (i, &(l, d)) in dets.iter().enumerate() {
            let (lo, hi) = cyt.lasers[l].detectors[d].filter.band();
            bare[i * f + j] = ex[l] * c.fraction(lo, hi);
            raw[i * f + j] = bare[i * f + j] * power(l);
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
    let signal = (0..f).map(|j| (bare[primary[j] * f + j] / dyes[j].ideal().max(1e-9)).min(1.0)).collect();
    Prediction { detectors: dets, matrix, peak, primary, signal, dyes: f }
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
    pub(crate) fn need(self) -> f64 {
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

/// How much the panel needs a row: when not every row fits, the lowest priority gives way first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Priority {
    /// Lineage and backbone markers: left out only when nothing else can give way.
    Must,
    #[default]
    Wanted,
    /// Left out first.
    Optional,
}

impl Priority {
    pub const ALL: [Priority; 3] = [Priority::Must, Priority::Wanted, Priority::Optional];
    pub fn label(self) -> &'static str {
        match self {
            Priority::Must => "Must have",
            Priority::Wanted => "Wanted",
            Priority::Optional => "Optional",
        }
    }
    pub fn word(self) -> &'static str {
        match self {
            Priority::Must => "must",
            Priority::Wanted => "wanted",
            Priority::Optional => "optional",
        }
    }
    pub fn parse(s: &str) -> Option<Priority> {
        Priority::ALL.into_iter().find(|p| p.word().eq_ignore_ascii_case(s.trim()) || p.label().eq_ignore_ascii_case(s.trim()))
    }
    pub(crate) fn tier(self) -> i32 {
        match self {
            Priority::Must => 2,
            Priority::Wanted => 1,
            Priority::Optional => 0,
        }
    }
}

/// What a row of the panel is.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Kind {
    /// An antibody against one antigen.
    #[default]
    Antigen,
    /// A dead-cell stain. `fixable`: an amine-reactive dye that survives fixation (needed when anything is stained
    /// after fixing). `in_dump`: it reads in the dump channel's detector, one channel for both (common practice).
    Viability { fixable: bool, in_dump: bool },
    /// Several exclusion antibodies on one fluorochrome, in one detector (the antigens, by name).
    Dump(Vec<String>),
    /// A detector kept free: for a fluorescent protein, beads, or simply empty. `None` until one is chosen.
    Reserved(Option<DetRef>),
    /// A dye that is not an antibody: a fluorescent protein, a proliferation or DNA dye.
    Reporter,
}

impl Kind {
    pub fn label(&self) -> &'static str {
        match self {
            Kind::Antigen => "Antigen",
            Kind::Viability { .. } => "Viability",
            Kind::Dump(_) => "Dump",
            Kind::Reserved(_) => "Kept free",
            Kind::Reporter => "Reporter",
        }
    }
    /// A row the suggester gives a fluorochrome to (every kind but a detector kept free).
    pub fn takes_dye(&self) -> bool {
        !matches!(self, Kind::Reserved(_))
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Marker {
    pub name: String,
    pub density: Density,
    /// Its fluorochrome counts twice.
    pub key: bool,
    /// A fluorochrome the user chose for it: it stays.
    pub lock: Option<String>,
    pub priority: Priority,
    pub kind: Kind,
    /// Stained inside the cell, after fixation and permeabilization.
    pub intracellular: bool,
}

impl Marker {
    pub fn new(name: &str, density: Density) -> Marker {
        Marker { name: name.into(), density, ..Marker::default() }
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
    /// Advice on staining the panel as suggested (buffers, fixation), for the screen to show.
    pub notes: Vec<String>,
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
    /// How much each dye spreads (its brightness rating over [`SPREAD_REF`]).
    spread: Vec<f64>,
    nn: usize,
    /// What placing each antigen is worth: [`PLACE`] or more, times (n + 1) for each step of priority.
    place: Vec<f64>,
    /// Added for each locked antigen placed: more than everything else together, so a panel that keeps every
    /// chosen fluorochrome it can always wins (rule 4), in the exact search and the annealing alike.
    lock_bonus: f64,
}

type A = Vec<Option<usize>>;

impl Problem {
    fn spill_pen(&self, i: usize, x: usize, k: usize, y: usize) -> f64 {
        let v = self.spill[x * self.nn + y] - SPILL_MIN;
        if v > 0.0 {
            SPILL_W * v * self.send[i] * self.spread[x] * self.recv[k]
        } else {
            0.0
        }
    }

    fn score(&self, a: &[Option<usize>]) -> f64 {
        let mut s = 0.0;
        for (i, x) in a.iter().enumerate() {
            if let Some(x) = *x {
                s += self.place[i] + self.benefit[i][x] + if self.locked[i] { self.lock_bonus } else { 0.0 };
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
        let mut s = self.place[k] + self.benefit[k][m] + if self.locked[k] { self.lock_bonus } else { 0.0 };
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
    suggest_sold(markers, offers, same_cells, lib, cyt, opt, &Sold::new())
}

/// How widely each fluorochrome is sold, 0 (or missing) to 1, by its database name: see
/// [`crate::antibodies::Products::availability`].
pub type Sold = std::collections::BTreeMap<String, f64>;

/// [`suggest`], preferring widely sold fluorochromes: each adds [`SOLD_W`] x `sold[name]` to its antigen's
/// benefit, so of two fluorochromes that serve the panel about equally the common one wins (a conjugate one vendor
/// makes for one antigen is hard to buy, and to replace when it is out of stock). With an empty `sold` this is
/// [`suggest`].
pub fn suggest_sold(markers: &[Marker], offers: &[Vec<String>], same_cells: &[(String, String)], lib: &DyeLibrary, cyt: &Cytometer, opt: Options, sold: &Sold) -> Suggestion {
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
    let signal: Vec<f64> = pred.signal.clone();
    let rel = relative_to_reference(&pred, &curves.iter().collect::<Vec<_>>());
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
    // detectors kept free (rule 5)
    let reserved_at = |m: &Marker| match m.kind {
        Kind::Reserved(Some(d)) => pred.detectors.iter().position(|&x| x == d),
        _ => None,
    };
    let kept_free: Vec<usize> = markers.iter().filter_map(reserved_at).collect();
    let free = |j: usize| !kept_free.contains(&det[j]);
    // viability dyes that share the dump channel: placed after the search, in the dump's detector
    let dump_i = markers.iter().position(|m| matches!(m.kind, Kind::Dump(_)));
    let merged: Vec<usize> = if dump_i.is_some() { (0..n).filter(|&i| matches!(markers[i].kind, Kind::Viability { in_dump: true, .. })).collect() } else { Vec::new() };
    // chosen fluorochromes that cannot all stay: the earlier antigen keeps its choice, the later is left out
    let lock_idx: Vec<Option<usize>> = markers.iter().map(|m| m.lock.as_deref().and_then(idx)).collect();
    let lock_for_conflicts: Vec<Option<usize>> = (0..n).map(|i| if merged.contains(&i) || !markers[i].kind.takes_dye() { None } else { lock_idx[i] }).collect();
    let conflicts = conflicts_among(&lock_for_conflicts, &det, &pred.detectors);
    let blocked: Vec<bool> = (0..n).map(|i| conflicts.iter().any(|c| c.later == i)).collect();
    let own = |i: usize| -> Vec<usize> {
        match &markers[i].lock {
            Some(_) if blocked[i] => Vec::new(),
            Some(_) => lock_idx[i].filter(|&j| free(j)).into_iter().collect(),
            None => {
                let mut seen = vec![false; nn];
                offers.get(i).map(|o| o.iter().filter_map(|s| idx(s)).filter(|&j| signal[j] >= MIN_SIGNAL && free(j) && !std::mem::replace(&mut seen[j], true)).collect()).unwrap_or_default()
            }
        }
    };
    let viab_cand: Vec<(usize, Vec<usize>)> = merged.iter().map(|&v| (v, own(v))).collect();
    let mut cand: Vec<Vec<usize>> = (0..n).map(|i| if !markers[i].kind.takes_dye() || merged.contains(&i) { Vec::new() } else { own(i) }).collect();
    if let Some(d) = dump_i {
        // the dump goes where every viability dye sharing it has a dye of its own in the same detector; when no
        // detector allows that, the dump is still placed and the viability dye is left out with the reason (a
        // missing viability dye never costs the dump its place)
        let shared: Vec<usize> = cand[d].iter().copied().filter(|&x| viab_cand.iter().all(|(_, vc)| vc.iter().any(|&y| y != x && det[y] == det[x]))).collect();
        if !shared.is_empty() {
            cand[d] = shared;
        }
    }
    let mut is_cand = vec![vec![false; nn]; n];
    for (i, c) in cand.iter().enumerate() {
        for &x in c {
            is_cand[i][x] = true;
        }
    }
    let need = |m: &Marker| m.density.need() * if m.key { 2.0 } else { 1.0 };
    let common: Vec<f64> = names.iter().map(|d| SOLD_W * sold.get(d).copied().unwrap_or(0.0).max(0.0)).collect();
    let benefit: Vec<Vec<f64>> = markers.iter().map(|m| (0..nn).map(|x| need(m) * brightness_weight(recs[x]) * rel[x] + common[x]).collect()).collect();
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
    let tier_w = |i: usize| (n as f64 + 1.0).powi(markers[i].priority.tier());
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
        spread: recs.iter().map(|d| brightness_weight(d) / SPREAD_REF).collect(),
        nn,
        place: (0..n).map(|i| place * tier_w(i)).collect(),
        lock_bonus: place * (n as f64 + 1.0).powi(3),
    };

    // 1. exact assignment of antigens to detectors on the benefit; an antigen that cannot be placed takes a dummy,
    // dearer the higher its priority (so the lowest priority gives way first here too)
    let nd = pred.detectors.len();
    let big = 1e11;
    let cols = nd + n;
    let mut cost = vec![big; n * cols];
    for i in 0..n {
        for &x in &p.cand[i] {
            let c = &mut cost[i * cols + det[x]];
            *c = f64::min(*c, -p.benefit[i][x]);
        }
        cost[i * cols + nd + i] = 1e4 * tier_w(i);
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
    let search_placed: f64 = (0..n).filter(|&i| best[i].is_some()).map(|i| p.place[i]).sum();
    let locked_placed = (0..n).filter(|&i| p.locked[i] && best[i].is_some()).count();
    // the viability dyes sharing the dump channel: the brightest on offer in the dump's detector
    let mut best = best;
    if let Some(d) = dump_i {
        if let Some(x) = best[d] {
            for (v, vc) in &viab_cand {
                best[*v] = vc.iter().copied().filter(|&y| y != x && det[y] == det[x]).max_by(|&a, &b| (brightness_weight(recs[a]) * signal[a]).total_cmp(&(brightness_weight(recs[b]) * signal[b])).then(b.cmp(&a)));
            }
        }
    }

    // the result, with the reasons
    let mut unplaced = Vec::new();
    let mut why = vec![None; n];
    for i in 0..n {
        let Some(x) = best[i] else {
            let has_offer = offers.get(i).is_some_and(|o| o.iter().any(|s| idx(s).is_some()));
            let lock_free = lock_idx[i].map(|j| free(j));
            let reason = if let Kind::Reserved(r) = &markers[i].kind {
                match (r, reserved_at(&markers[i])) {
                    (None, _) => "choose the detector to keep free".to_string(),
                    (Some(_), None) => "the detector to keep free is not on this cytometer".to_string(),
                    (Some(_), Some(_)) => continue,
                }
            } else if merged.contains(&i) {
                let none = viab_cand.iter().find(|(v, _)| *v == i).is_none_or(|(_, vc)| vc.is_empty());
                match dump_i.and_then(|d| best[d]) {
                    _ if none && !has_offer => "no viability dye in the dye database reads well on this cytometer".to_string(),
                    _ if none => "none of its dyes is excited and collected well on this cytometer".to_string(),
                    None => "it shares the dump channel, which is not in the panel".to_string(),
                    Some(_) => "no viability dye on offer reads in the dump channel's detector".to_string(),
                }
            } else if let (Some(l), Some(false)) = (&markers[i].lock, lock_free) {
                format!("its chosen {l} reads in a detector kept free")
            } else if let Some(c) = conflicts.iter().find(|c| c.later == i) {
                let (mine, theirs) = (markers[i].lock.as_deref().unwrap_or(""), markers[c.earlier].lock.as_deref().unwrap_or(""));
                match c.detector {
                    Some(d) => format!("its chosen {mine} reads in the same detector ({}) as {}'s chosen {theirs}: choose another for one of them", cyt.detector(d).name, markers[c.earlier].name),
                    None => format!("its chosen {mine} is already chosen for {}: choose another for one of them", markers[c.earlier].name),
                }
            } else if let (Some(l), None) = (&markers[i].lock, lock_idx[i]) {
                format!("its chosen {l} is not in the dye database, or has no spectra there")
            } else if !p.cand[i].is_empty() {
                let first = (0..n).any(|k| best[k].is_some() && markers[k].priority.tier() > markers[i].priority.tier());
                format!("every fluorochrome it is sold on clashes with the rest of the panel (same detector){}", if first { "; rows of higher priority went first" } else { "" })
            } else if markers[i].lock.is_some() || has_offer {
                "none of its conjugates is excited and collected well on this cytometer".to_string()
            } else {
                match &markers[i].kind {
                    Kind::Viability { .. } => "no viability dye in the dye database reads well on this cytometer".to_string(),
                    Kind::Reporter => "choose its dye".to_string(),
                    Kind::Dump(_) => "no fluorochrome is sold for every antigen in it".to_string(),
                    _ => "no selected vendor sells it conjugated".to_string(),
                }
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
            if !markers[i].kind.takes_dye() {
                return Vec::new();
            }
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
                if merged.contains(&i) {
                    // it must read in the dump's detector; any viability dye there does
                    let at = dump_i.and_then(|d| best[d]).map(|y| det[y]);
                    let fits = offered && !weak && at == Some(det[x]) && free(x);
                    rows.push(Alternative { dye: name, delta: fits.then_some(0.0), detector: pred.detectors[det[x]], signal: signal[x], brightness: recs[x].brightness, clash: if fits { None } else { dump_i }, weak });
                    continue;
                }
                let clash = clash.filter(|k| !merged.contains(k));
                let ok = offered && !weak && clash.is_none() && free(x) && {
                    let used: Vec<usize> = b.iter().flatten().copied().collect();
                    let mut u = used.clone();
                    u.sort_unstable();
                    u.dedup();
                    u.len() == used.len()
                };
                let mut sb = b.clone();
                for &v in &merged {
                    sb[v] = None;
                }
                rows.push(Alternative { dye: name, delta: ok.then(|| p.score(&sb) - best_s), detector: pred.detectors[det[x]], signal: signal[x], brightness: recs[x].brightness, clash, weak });
            }
            rows.sort_by(|a, b| b.delta.unwrap_or(-1e9).total_cmp(&a.delta.unwrap_or(-1e9)).then(b.signal.total_cmp(&a.signal)));
            rows
        })
        .collect();
    let assign: Vec<Option<String>> = best.iter().map(|x| x.map(|x| names[x].clone())).collect();
    let notes = notes(markers, &assign, lib, dump_i.is_some());
    let mut s = Suggestion { assign, why, unplaced, method, score: best_s - search_placed - p.lock_bonus * locked_placed as f64, alternatives, notes, check: Vec::new() };
    let keepable: Vec<bool> = (0..n).map(|i| lock_idx[i].is_some_and(|j| free(j)) && !blocked[i] && !merged.contains(&i) && markers[i].kind.takes_dye()).collect();
    s.check = check(&s, markers, offers, &names, &det, &signal, &keepable, &Shared { merged: &merged, dump: dump_i, kept_free: &kept_free });
    s
}

/// What each placed row's fluorochrome puts into the other rows' detectors, for the screen's spread map.
#[derive(Debug, Clone, PartialEq)]
pub struct Spread {
    /// `spill[from][into]`: the share of row `from`'s peak signal read in row `into`'s primary detector.
    pub spill: Vec<Vec<f64>>,
    /// `cost[from][into]`: that spill as the suggester's objective counts it: [`SPILL_W`] x the spill above
    /// [`SPILL_MIN`] x how much `from`'s antigen sends (a bright antigen more) x its dye's brightness x how much
    /// `into`'s antigen is hurt (a dim one more), [`CO_W`] times for antigens on the same cells.
    pub cost: Vec<Vec<f64>>,
    /// The complexity index of the placed fluorochromes on this cytometer ([`complexity`]).
    pub complexity: f64,
}

/// The spread between the rows of a panel as assigned (`assign[i]` is row `i`'s fluorochrome, as in
/// [`Suggestion::assign`]). Rows without a fluorochrome, or with one the database lacks, are zero; so are two rows
/// that read in the same detector (a viability dye sharing the dump channel).
pub fn spread(markers: &[Marker], assign: &[Option<String>], same_cells: &[(String, String)], lib: &DyeLibrary, cyt: &Cytometer) -> Spread {
    let n = markers.len();
    let placed: Vec<(usize, &Dye, Curves)> = (0..n).filter_map(|i| assign.get(i)?.as_deref().and_then(|d| lib.get(d)).and_then(|d| Curves::of(d).map(|c| (i, d, c)))).collect();
    let pred = predict(cyt, &placed.iter().map(|(_, _, c)| c).collect::<Vec<_>>());
    let pair = |a: &str, b: &str| same_cells.iter().any(|(x, y)| (x == a && y == b) || (x == b && y == a));
    let mut spill = vec![vec![0.0; n]; n];
    let mut cost = vec![vec![0.0; n]; n];
    for (a, (i, d, _)) in placed.iter().enumerate() {
        let sig = pred.signature(a);
        for (b, (k, _, _)) in placed.iter().enumerate() {
            if a == b || pred.primary[a] == pred.primary[b] {
                continue;
            }
            let v = sig[pred.primary[b]];
            spill[*i][*k] = v;
            if v > SPILL_MIN {
                let w = if pair(&markers[*i].name, &markers[*k].name) { CO_W } else { 1.0 };
                cost[*i][*k] = w * SPILL_W * (v - SPILL_MIN) * markers[*i].density.send() * (brightness_weight(d) / SPREAD_REF) * markers[*k].density.recv();
            }
        }
    }
    // the complexity of what the detectors have to tell apart: one fluorochrome per detector (a viability dye in the
    // dump channel is read together with the dump)
    let mut seen = Vec::new();
    let own: Vec<&Curves> = placed.iter().enumerate().filter(|(a, _)| !seen.contains(&pred.primary[*a]) && { seen.push(pred.primary[*a]); true }).map(|(_, (_, _, c))| c).collect();
    Spread { spill, cost, complexity: complexity(&predict(cyt, &own)) }
}

/// One change of fluorochrome that makes the panel's worst spread smaller.
#[derive(Debug, Clone, PartialEq)]
pub struct Swap {
    pub row: usize,
    /// The fluorochrome row `row` would take.
    pub dye: String,
    /// The panel's largest spreading inflation factor after the change.
    pub worst: f64,
    /// What the change does to the panel score ([`Alternative::delta`]); negative is worse.
    pub delta: f64,
}

/// The placed rows' predicted signatures, detectors x rows, with the rows they belong to.
pub fn signature_matrix(assign: &[Option<String>], lib: &DyeLibrary, cyt: &Cytometer) -> (Vec<usize>, Vec<f64>, usize) {
    let placed: Vec<(usize, Curves)> = assign.iter().enumerate().filter_map(|(i, d)| lib.get(d.as_deref()?).and_then(Curves::of).map(|c| (i, c))).collect();
    let pred = predict(cyt, &placed.iter().map(|(_, c)| c).collect::<Vec<_>>());
    // one per detector: rows read together there (a viability dye in the dump channel, two markers in one colour) are
    // one thing to unmix
    let first: Vec<usize> = (0..placed.len()).filter(|&j| !pred.primary[..j].contains(&pred.primary[j])).collect();
    let placed: Vec<usize> = first.iter().map(|&j| placed[j].0).collect();
    let sig: Vec<Vec<f64>> = first.iter().map(|&j| pred.signature(j)).collect();
    let d = cyt.detector_count();
    (placed, (0..d).flat_map(|i| sig.iter().map(move |s| s[i])).collect(), d)
}

/// Single changes that lower the panel's worst spread, the calmest panel first, one per row. The suggester weighs
/// fluorochromes in pairs; three or more can explain one another without any two being alike
/// ([`crate::panel::hotspots`]), which only the whole panel shows. Tried: every alternative that breaks no rule, for
/// the worst row and the rows entangled with it. A change must take off at least a tenth of the factor.
pub fn calming_swaps(s: &Suggestion, lib: &DyeLibrary, cyt: &Cytometer) -> Vec<Swap> {
    use crate::panel::hotspots;
    let (rows, m, d) = signature_matrix(&s.assign, lib, cyt);
    let f = rows.len();
    let Ok(h) = hotspots(&m, d, f) else { return Vec::new() };
    let Some(hot) = (0..f).max_by(|&a, &b| h.sif[a].total_cmp(&h.sif[b])) else { return Vec::new() };
    let was = h.sif[hot];
    if was < 1.5 {
        return Vec::new();
    }
    let mut out: Vec<Swap> = Vec::new();
    // rows whose removal helps the worst one; every row when the panel cannot be unmixed at all
    let near: Vec<usize> = (0..f).filter(|&q| q == hot || !was.is_finite() || h.without(hot, q) < 0.9 * was).collect();
    for j in near {
        let mut best: Option<Swap> = None;
        for a in s.alternatives.get(rows[j]).into_iter().flatten() {
            let (Some(delta), Some(c)) = (a.delta, lib.get(&a.dye).and_then(Curves::of)) else { continue };
            if s.assign[rows[j]].as_deref() == Some(a.dye.as_str()) {
                continue;
            }
            let col = predict(cyt, &[&c]).signature(0);
            let mut t = m.clone();
            (0..d).for_each(|i| t[i * f + j] = col[i]);
            let Ok(n) = hotspots(&t, d, f) else { continue };
            let worst = n.sif.iter().copied().fold(1.0, f64::max);
            if worst < 0.9 * was && best.as_ref().is_none_or(|b| worst < b.worst) {
                best = Some(Swap { row: rows[j], dye: a.dye.clone(), worst, delta });
            }
        }
        out.extend(best);
    }
    out.sort_by(|a, b| a.worst.total_cmp(&b.worst));
    out
}

/// A polymer dye (Brilliant Violet, Ultraviolet or Blue, Super Bright): two or more in one tube need a polymer
/// stain buffer, or they stick to each other.
pub fn is_polymer(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    let short = |p: &str| l.strip_prefix(p).is_some_and(|r| r.trim_start().starts_with(|c: char| c.is_ascii_digit()));
    ["brilliant violet", "brilliant ultraviolet", "brilliant ultra violet", "brilliant uv", "brilliant blue", "super bright", "superbright"].iter().any(|p| l.starts_with(p)) || ["bv", "buv", "bb", "sb"].iter().any(|p| short(p))
}

/// A tandem dye (a donor coupled to an acceptor, such as PE-Cy7): fixation and light can break it apart.
pub fn is_tandem(d: &Dye) -> bool {
    if let Some(t) = d.tandem {
        return t;
    }
    let l = d.name.to_ascii_lowercase();
    ["pe-", "pe/", "apc-", "apc/", "percp-", "percp/"].iter().any(|p| l.starts_with(p) && l.len() > p.len())
}

/// Advice on staining the panel as assigned: polymer buffer, tandems inside fixed cells, a viability dye that does
/// not survive fixation, a viability dye meant for a dump channel the panel does not have.
fn notes(markers: &[Marker], assign: &[Option<String>], lib: &DyeLibrary, has_dump: bool) -> Vec<String> {
    let mut out = Vec::new();
    let polymers: Vec<&str> = assign.iter().flatten().map(String::as_str).filter(|n| is_polymer(n)).collect();
    if polymers.len() >= 2 {
        out.push(format!("{} polymer dyes ({}): stain them with a polymer stain buffer (such as Brilliant Stain Buffer) so they do not stick to each other.", polymers.len(), polymers.join(", ")));
    }
    let fixed = markers.iter().any(|m| m.intracellular);
    for (m, a) in markers.iter().zip(assign) {
        let Some(d) = a else { continue };
        if m.intracellular && lib.get(d).is_some_and(is_tandem) {
            out.push(format!("{} is stained inside the cell on {d}, a tandem dye: fixation and permeabilization can break tandems apart; check the vendor's advice, or choose another dye for it.", m.name));
        }
        if let Kind::Viability { fixable: false, .. } = m.kind {
            if fixed {
                out.push(format!("{d} for {} does not survive fixation, but the panel stains inside fixed cells: choose a fixable viability dye.", m.name));
            }
        }
    }
    if !has_dump && markers.iter().any(|m| matches!(m.kind, Kind::Viability { in_dump: true, .. })) {
        out.push("The viability dye is meant to share the dump channel, but the panel has no dump row: it gets a detector of its own.".to_string());
    }
    out
}

/// The exceptions [`check`] allows: viability dyes sharing the dump's detector; detectors kept free.
struct Shared<'a> {
    merged: &'a [usize],
    dump: Option<usize>,
    kept_free: &'a [usize],
}

/// More than placing an antigen can ever cost or any rearrangement of the others can gain: every brightness
/// benefit plus every pair's largest penalty (similarity, and spill both ways at full strength), so a panel with
/// one more antigen placed always scores higher.
fn place_value(n: usize, benefit: &[Vec<f64>], w_max: f64) -> f64 {
    let max_benefit = benefit.iter().flatten().copied().fold(0.0, f64::max);
    let pair_max = w_max * (SIM_W + 2.0 * SPILL_W / SPREAD_REF);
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
#[allow(clippy::too_many_arguments)]
fn check(s: &Suggestion, markers: &[Marker], offers: &[Vec<String>], names: &[String], det: &[usize], signal: &[f64], keepable: &[bool], sh: &Shared) -> Vec<String> {
    let mut errs = Vec::new();
    let ix = |n: &str| names.iter().position(|x| x == n);
    for &v in sh.merged {
        if let (Some(a), Some(b)) = (s.assign[v].as_deref().and_then(ix), sh.dump.and_then(|d| s.assign[d].as_deref()).and_then(ix)) {
            if det[a] != det[b] {
                errs.push(format!("{} does not read in the dump channel's detector", markers[v].name));
            }
        }
    }
    for (i, a) in s.assign.iter().enumerate() {
        if a.as_deref().and_then(ix).is_some_and(|j| sh.kept_free.contains(&det[j])) {
            errs.push(format!("{} reads in a detector kept free", markers[i].name));
        }
    }
    let placed: Vec<&String> = s.assign.iter().enumerate().filter(|(i, _)| !sh.merged.contains(i)).filter_map(|(_, a)| a.as_ref()).collect();
    let mut u = placed.clone();
    u.sort();
    u.dedup();
    if u.len() != placed.len() {
        errs.push("a fluorochrome is used twice".to_string());
    }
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
    let curves: Vec<&Curves> = pool.iter().map(|(_, c)| c).collect();
    let pred = predict(cyt, &curves);
    let rel = relative_to_reference(&pred, &curves);
    let mut by_det: Vec<Vec<(f64, usize)>> = vec![Vec::new(); pred.detectors.len()];
    for (j, (d, _)) in pool.iter().enumerate() {
        let s = pred.signal[j];
        if s >= MIN_SIGNAL {
            by_det[pred.primary[j]].push((brightness_weight(d) * rel[j], j));
        }
    }
    let mut out = Vec::new();
    for mut v in by_det {
        v.sort_by(|a, b| b.0.total_cmp(&a.0).then(pool[a.1].0.name.cmp(&pool[b.1].0.name)));
        out.extend(v.into_iter().take(per_detector).map(|(_, j)| pool[j].0.name.clone()));
    }
    out
}

/// The offers of an antigen the product list does not have. With a product list (`sold` not empty): every
/// fluorochrome the list sells conjugated to some other antigen and the database has curves for, so the panel stays
/// on fluorochromes antibodies are really sold on (the suggester then prefers the common ones and drops those
/// that read badly here). Without one: [`database_offers`], which also returns dyes never sold on an antibody.
pub fn fallback_offers(cyt: &Cytometer, lib: &DyeLibrary, sold: &Sold, per_detector: usize) -> Vec<String> {
    let known: Vec<String> = sold.keys().filter(|d| lib.get(d).and_then(Curves::of).is_some()).cloned().collect();
    if known.is_empty() {
        database_offers(cyt, lib, per_detector)
    } else {
        known
    }
}

/// Which dyes that are not antibodies a row can take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Special {
    /// Amine-reactive dead-cell stains that survive fixation (Zombie, LIVE/DEAD Fixable, Ghost Dye, Fixable
    /// Viability dyes).
    FixableViability,
    /// Every dead-cell stain: the fixable ones and the DNA dyes for unfixed cells (7-AAD, DAPI, PI, SYTOX, TO-PRO-3,
    /// DRAQ7).
    AnyViability,
    /// Fluorescent proteins and proliferation dyes (GFP and its relatives, mCherry, tdTomato, CFSE, CellTrace).
    Reporter,
}

fn special_kind(name: &str) -> Option<Special> {
    let l = name.to_ascii_lowercase();
    let has = |ps: &[&str]| ps.iter().any(|p| l.contains(p));
    if has(&["zombie", "live/dead fix", "livedead fix", "live/dead fixable", "ghost dye", "fix viability", "fixable viability", "viability dye efluor", "viakrome", "fixable live", "fixable near-ir", "fixable aqua", "fixable violet", "fixable blue"]) {
        return Some(Special::FixableViability);
    }
    if has(&["7-aad", "dapi", "propidium iodide", "sytox", "to-pro-3", "topro-3", "draq7"]) {
        return Some(Special::AnyViability);
    }
    let fp = ["gfp", "yfp", "cfp", "bfp", "mcherry", "tdtomato", "dsred", "mneongreen", "zsgreen", "venus", "mkate", "mruby", "mscarlet", "mturquoise", "mcitrine", "mplum", "katushka", "cfse", "celltrace", "proliferation dye", "cell proliferation", "cellvue", "pkh26", "pkh67"];
    has(&fp).then_some(Special::Reporter)
}

/// The dye database's dyes of one kind that read well on this cytometer (signal at least [`MIN_SIGNAL`]), one per
/// name, the strongest signal first. A row of that kind takes them as its offers.
pub fn special_dyes(cyt: &Cytometer, lib: &DyeLibrary, which: Special) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut pool: Vec<(&Dye, Curves)> = Vec::new();
    for d in &lib.dyes {
        let k = special_kind(&d.name);
        let fits = match which {
            Special::FixableViability => k == Some(Special::FixableViability),
            Special::AnyViability => matches!(k, Some(Special::FixableViability | Special::AnyViability)),
            Special::Reporter => k == Some(Special::Reporter),
        };
        if !fits || !seen.insert(crate::dyelib::squash(&d.name)) {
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
    let mut v: Vec<(f64, &str)> = (0..pool.len()).filter(|&j| pred.signal[j] >= MIN_SIGNAL).map(|j| (pred.signal[j], pool[j].0.name.as_str())).collect();
    v.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(b.1)));
    v.into_iter().map(|(_, n)| n.to_string()).collect()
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

    /// Lasers and filters come from the file's own keywords; a detector missing either is left out and named, and a
    /// file that records neither is refused rather than guessed.
    #[test]
    fn a_cytometer_is_read_from_fcs_keywords() {
        let kw: std::collections::HashMap<&str, &str> = [
            ("$PAR", "8"), ("$P1N", "FSC-A"), ("$P2N", "PE-A"), ("$P2L", "561"), ("$P2F", "586/15"), ("$P3N", "PE-H"), ("$P3L", "561"), ("$P3F", "586/15"),
            ("$P4N", "BV421-A"), ("$P4L", "405"), ("$P4F", "450/50"), ("$P5N", "APC-A"), ("$P5L", "640"), ("$P6N", "Time"), ("$P7N", "B2-A"), ("$P7L", "488,561"), ("$P7F", "610/20"), ("$P8N", "Comp-PE-A"),
        ].into_iter().collect();
        let (c, left) = cytometer_from_keywords("Mine", |k| kw.get(k).map(|v| v.to_string())).unwrap();
        assert_eq!(c.lasers.iter().map(|l| (l.name.as_str(), l.nm, l.detectors.len())).collect::<Vec<_>>(), [("Violet", 405.0, 1), ("Yellow-green", 561.0, 1)]);
        assert_eq!(c.lasers[1].detectors[0].name, "PE");
        assert_eq!(left, ["APC (no filter in the file)", "B2 (read from several lasers)"]);
        let bare = |k: &str| match k { "$PAR" => Some("2".to_string()), "$P1N" => Some("V1-A".into()), "$P2N" => Some("V2-A".into()), _ => None };
        assert!(cytometer_from_keywords("x", bare).unwrap_err().contains("names 2 detectors"));
        assert!(cytometer_from_keywords("x", |_| None).is_err());
    }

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
            let markers: Vec<Marker> = (0..n).map(|i| Marker { name: format!("M{i}"), density: Density::ALL[r.below(3)], key: r.next_f64() < 0.2, lock: None, ..Default::default() }).collect();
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

    #[test]
    fn a_widely_sold_fluorochrome_wins_between_equals_but_not_over_a_much_brighter_one() {
        let lib = DyeLibrary::from_dyes(vec![dye("Rare", 495.0, 520.0, 15.0, 4), dye("Common", 495.0, 520.0, 15.0, 4), dye("Dull", 495.0, 520.0, 15.0, 1), dye("Bright", 495.0, 520.0, 15.0, 5)]);
        let cyt = example_cytometers().remove(0);
        let names = |v: &[&str]| vec![v.iter().map(|s| s.to_string()).collect::<Vec<String>>()];
        let sold = |v: &[&str]| -> Sold { v.iter().map(|s| (s.to_string(), 1.0)).collect() };
        let medium = [Marker::new("CD3", Density::Medium)];
        // the same dye under two names: the one that is sold widely is taken, whichever is listed first
        for offers in [names(&["Rare", "Common"]), names(&["Common", "Rare"])] {
            let s = suggest_sold(&medium, &offers, &[], &lib, &cyt, Options::default(), &sold(&["Common"]));
            assert_eq!(s.assign[0].as_deref(), Some("Common"));
            assert!(s.check.is_empty(), "{:?}", s.check);
            let s = suggest_sold(&medium, &offers, &[], &lib, &cyt, Options::default(), &sold(&["Rare"]));
            assert_eq!(s.assign[0].as_deref(), Some("Rare"));
            // no availability given: the plain suggester, whatever it picks
            assert_eq!(suggest_sold(&medium, &offers, &[], &lib, &cyt, Options::default(), &Sold::new()), suggest(&medium, &offers, &[], &lib, &cyt, Options::default()));
        }
        // a dim antigen keeps the bright dye nobody else sells over the dull one everybody sells
        let dim = [Marker::new("CD25", Density::Dim)];
        let s = suggest_sold(&dim, &names(&["Dull", "Bright"]), &[], &lib, &cyt, Options::default(), &sold(&["Dull"]));
        assert_eq!(s.assign[0].as_deref(), Some("Bright"));
        // a negative or huge value in the map is not trusted beyond its range's lower end
        let s = suggest_sold(&medium, &names(&["Rare", "Common"]), &[], &lib, &cyt, Options::default(), &[("Rare".to_string(), -5.0), ("Common".to_string(), 0.5)].into_iter().collect());
        assert_eq!(s.assign[0].as_deref(), Some("Common"));
    }

    #[test]
    fn the_spread_map_counts_spill_as_the_objective_does() {
        // two dyes on the yellow-green laser, close enough that the first reads in the second's detector
        let lib = DyeLibrary::from_dyes(vec![dye("Green", 561.0, 586.0, 25.0, 5), dye("Far", 561.0, 612.0, 25.0, 2)]);
        let cyt = example_cytometers().remove(0);
        let markers = [Marker::new("CD3", Density::Bright), Marker::new("CD25", Density::Dim), Marker::new("CD4", Density::Medium)];
        let assign = [Some("Green".to_string()), Some("Far".to_string()), None];
        let s = spread(&markers, &assign, &[], &lib, &cyt);
        assert!(s.spill[0][1] > SPILL_MIN, "the test needs spill: {}", s.spill[0][1]);
        // bright antigen on a bright dye into a dim antigen's detector: SPILL_W x excess x send 1 x 5/5 over the reference x recv 1
        let want = SPILL_W * (s.spill[0][1] - SPILL_MIN) * 1.0 * (1.0 / SPREAD_REF) * 1.0;
        assert!((s.cost[0][1] - want).abs() < 1e-12, "{} vs {want}", s.cost[0][1]);
        // the same pair on the same cells weighs CO_W times
        let co = spread(&markers, &assign, &[("CD25".to_string(), "CD3".to_string())], &lib, &cyt);
        assert!((co.cost[0][1] - CO_W * want).abs() < 1e-12);
        // nothing on the diagonal or for the row without a fluorochrome
        for i in 0..3 {
            assert_eq!((s.spill[i][i], s.cost[i][i], s.spill[2][i], s.cost[i][2]), (0.0, 0.0, 0.0, 0.0));
        }
        assert!(s.complexity.is_finite() && s.complexity >= 1.0);
        // two rows in one detector (a viability dye sharing the dump channel) do not spread into each other
        let twin = DyeLibrary::from_dyes(vec![dye("Green", 495.0, 525.0, 30.0, 5), dye("Green2", 495.0, 527.0, 30.0, 5)]);
        let t = spread(&markers[..2], &[Some("Green".to_string()), Some("Green2".to_string())], &[], &twin, &cyt);
        assert_eq!((t.spill[0][1], t.cost[0][1], t.cost[1][0]), (0.0, 0.0, 0.0));
        // and count once in the complexity index (two alike signatures would make it huge)
        assert_eq!(t.complexity, 1.0);
    }

    #[test]
    fn an_antigen_without_products_is_offered_what_antibodies_are_sold_on() {
        let lib = DyeLibrary::from_dyes(vec![dye("Conjugate", 495.0, 525.0, 30.0, 3), dye("Tracker", 405.0, 450.0, 30.0, 5), dye("NoCurves", 495.0, 525.0, 30.0, 3)]);
        let cyt = example_cytometers().remove(0);
        // no product list: the database's best rated dyes, whatever they are
        assert!(fallback_offers(&cyt, &lib, &Sold::new(), 3).contains(&"Tracker".to_string()));
        // with one: only fluorochromes it sells on some antibody, and only those the database knows
        let sold: Sold = [("Conjugate".to_string(), 0.8), ("Unknown".to_string(), 0.9)].into_iter().collect();
        assert_eq!(fallback_offers(&cyt, &lib, &sold, 3), vec!["Conjugate".to_string()]);
        // a list whose fluorochromes the database lacks falls back to the database
        let none: Sold = [("Unknown".to_string(), 0.9)].into_iter().collect();
        assert!(!fallback_offers(&cyt, &lib, &none, 3).is_empty());
    }

    /// Two look-alike dyes widen each other's negatives; the swap offered is the one that ends it, with what it costs.
    #[test]
    fn a_calming_swap_replaces_one_of_two_look_alike_dyes() {
        // rows read together in one detector are one signature
        let two = DyeLibrary::from_dyes(vec![dye("P", 405.0, 450.0, 20.0, 3), dye("Q", 405.0, 455.0, 20.0, 3), dye("R", 640.0, 670.0, 20.0, 3)]);
        let (rows, m, d) = signature_matrix(&[Some("P".into()), Some("Q".into()), None, Some("R".into())], &two, &example_cytometers()[0]);
        assert_eq!((rows, m.len()), (vec![0, 3], 2 * d));
        let lib = DyeLibrary::from_dyes(vec![dye("A", 405.0, 570.0, 45.0, 3), dye("Near", 405.0, 595.0, 45.0, 3), dye("Far", 640.0, 670.0, 20.0, 3)]);
        let cyt = example_cytometers().remove(0);
        let markers = [Marker::new("CD3", Density::Bright), Marker::new("CD19", Density::Bright)];
        let mut s = suggest(&markers, &[vec!["A".into()], vec!["Near".into(), "Far".into()]], &[], &lib, &cyt, Options::default());
        assert_eq!(s.assign[1].as_deref(), Some("Far"));
        assert!(calming_swaps(&s, &lib, &cyt).is_empty(), "nothing to calm");
        s.assign[1] = Some("Near".into());
        let c = calming_swaps(&s, &lib, &cyt);
        assert_eq!((c.len(), c[0].row, c[0].dye.as_str()), (1, 1, "Far"));
        assert!(c[0].worst < 1.1, "{c:?}");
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
            stain_index: None,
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
            .map(|i| Marker { name: format!("M{i}"), density: Density::ALL[r.below(3)], key: r.next_f64() < 0.15, lock: None, ..Default::default() })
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
        for j in 0..curves.len() {
            assert!(p.signal[j] >= MIN_SIGNAL - 1e-9);
        }
    }

    /// PE on a yellow-green laser half as strong as the violet one, read through the narrow 586/15 filter: usable.
    /// Before, the signal counted the laser power on top of the narrow filter and PE fell below the floor, so the
    /// brightest dye in flow cytometry could never be suggested. Its spill shape still sees the power.
    #[test]
    fn pe_on_a_weaker_laser_and_a_narrow_filter_is_still_suggested() {
        let lib = DyeLibrary::from_dyes(vec![dye("PE", 565.0, 578.0, 16.0, 5), dye("BV421", 405.0, 421.0, 16.0, 5)]);
        let cyt = example_cytometers().remove(0);
        let c: Vec<Curves> = ["PE", "BV421"].iter().map(|n| Curves::of(lib.get(n).unwrap()).unwrap()).collect();
        let p = predict(&cyt, &c.iter().collect::<Vec<_>>());
        let yg1 = p.detectors.iter().position(|&d| cyt.detector(d).name == "YG1").unwrap();
        assert_eq!(p.primary[0], yg1);
        assert!(p.signal[0] >= MIN_SIGNAL, "PE signal {}", p.signal[0]);
        assert!(p.peak[0] / c[0].ideal() < MIN_SIGNAL, "the old measure would have dropped it: {}", p.peak[0] / c[0].ideal());
        let s = suggest(&[Marker::new("CD25", Density::Dim)], &[vec!["PE".into()]], &[], &lib, &cyt, Options::default());
        assert_eq!(s.assign, vec![Some("PE".to_string())]);
    }

    /// More rows than detectors: the lowest priority gives way first, whatever the brightness gain (the optional
    /// rows are dim, so they would gain most from the two bright dyes), in the exact and the annealing search.
    #[test]
    fn when_not_everything_fits_the_lowest_priority_gives_way() {
        let lib = DyeLibrary::from_dyes(vec![dye("A", 405.0, 450.0, 20.0, 5), dye("B", 488.0, 530.0, 20.0, 5)]);
        let cyt = example_cytometers().remove(0);
        let both = vec!["A".to_string(), "B".to_string()];
        let mk = |n: &str, d: Density, p: Priority| Marker { name: n.into(), density: d, priority: p, ..Marker::default() };
        let markers = [mk("Opt1", Density::Dim, Priority::Optional), mk("Want", Density::Bright, Priority::Wanted), mk("Must", Density::Bright, Priority::Must), mk("Opt2", Density::Dim, Priority::Optional)];
        for limit in [EXACT_LIMIT, 0.0] {
            let s = suggest(&markers, &vec![both.clone(); 4], &[], &lib, &cyt, Options { seed: 3, exact_limit: limit });
            assert!(s.check.is_empty(), "{:?}", s.check);
            assert!(s.assign[1].is_some() && s.assign[2].is_some(), "limit {limit}: {:?}", s.assign);
            assert!(s.assign[0].is_none() && s.assign[3].is_none());
            assert!(s.unplaced.iter().all(|(_, why)| why.ends_with("rows of higher priority went first")), "{:?}", s.unplaced);
        }
    }

    /// A detector kept free gets no fluorochrome: the antigen that would have read there moves to its next dye.
    #[test]
    fn a_detector_kept_free_gets_no_fluorochrome() {
        let lib = DyeLibrary::from_dyes(vec![dye("Good", 488.0, 530.0, 20.0, 5), dye("Next", 405.0, 450.0, 20.0, 3)]);
        let cyt = example_cytometers().remove(0);
        let b1 = cyt.detectors().into_iter().find(|&d| cyt.detector(d).name == "B1").unwrap();
        let free = Marker { name: "GFP channel".into(), kind: Kind::Reserved(Some(b1)), ..Marker::default() };
        let offers = vec![vec![], vec!["Good".to_string(), "Next".to_string()]];
        let s = suggest(&[free.clone(), Marker::new("CD4", Density::Medium)], &offers, &[], &lib, &cyt, Options::default());
        assert_eq!(s.assign, vec![None, Some("Next".to_string())]);
        assert!(s.unplaced.is_empty(), "a detector kept free is not 'left out': {:?}", s.unplaced);
        assert!(s.check.is_empty(), "{:?}", s.check);
        // without a detector chosen, the row says so
        let open = Marker { kind: Kind::Reserved(None), ..free };
        let s = suggest(&[open], &[vec![]], &[], &lib, &cyt, Options::default());
        assert_eq!(s.unplaced, vec![(0, "choose the detector to keep free".to_string())]);
    }

    /// A viability dye marked to share the dump channel reads in the dump's detector (the dump only goes where a
    /// viability dye on offer can join it); on its own it takes a detector like any row.
    #[test]
    fn a_viability_dye_can_share_the_dump_channel() {
        let lib = DyeLibrary::from_dyes(vec![dye("Dump violet", 405.0, 525.0, 20.0, 4), dye("Dump red", 640.0, 670.0, 20.0, 5), dye("Aqua", 405.0, 522.0, 20.0, 3), dye("CD3 dye", 488.0, 530.0, 20.0, 4)]);
        let cyt = example_cytometers().remove(0);
        let dump = Marker { name: "Dump".into(), density: Density::Bright, kind: Kind::Dump(vec!["CD14".into(), "CD19".into()]), ..Marker::default() };
        let viab = Marker { name: "Live/dead".into(), density: Density::Bright, kind: Kind::Viability { fixable: true, in_dump: true }, ..Marker::default() };
        let offers = vec![vec!["Dump red".to_string(), "Dump violet".to_string()], vec!["Aqua".to_string()], vec!["CD3 dye".to_string()]];
        for limit in [EXACT_LIMIT, 0.0] {
            let s = suggest(&[dump.clone(), viab.clone(), Marker::new("CD3", Density::Bright)], &offers, &[], &lib, &cyt, Options { seed: 1, exact_limit: limit });
            assert_eq!(s.assign, vec![Some("Dump violet".to_string()), Some("Aqua".to_string()), Some("CD3 dye".to_string())], "limit {limit}");
            assert_eq!(s.why[0].as_ref().unwrap().detector, s.why[1].as_ref().unwrap().detector);
            assert!(s.check.is_empty(), "{:?}", s.check);
        }
        // a viability dye with nothing on offer never costs the dump its place
        let empty = vec![offers[0].clone(), vec![], offers[2].clone()];
        let s = suggest(&[dump.clone(), viab.clone(), Marker::new("CD3", Density::Bright)], &empty, &[], &lib, &cyt, Options::default());
        assert!(s.assign[0].is_some() && s.assign[1].is_none(), "{:?}", s.assign);
        assert_eq!(s.unplaced, vec![(1, "no viability dye in the dye database reads well on this cytometer".to_string())]);
        // not sharing: Aqua needs its own detector, which the violet dump dye would also want
        let alone = Marker { kind: Kind::Viability { fixable: true, in_dump: false }, ..viab };
        let s = suggest(&[dump, alone, Marker::new("CD3", Density::Bright)], &offers, &[], &lib, &cyt, Options::default());
        assert_eq!(s.assign[0].as_deref(), Some("Dump red"));
        assert_eq!(s.assign[1].as_deref(), Some("Aqua"));
        assert!(s.check.is_empty(), "{:?}", s.check);
    }

    #[test]
    fn staining_notes_follow_the_panel() {
        let mut lib = vec![dye("Brilliant Violet 421", 405.0, 421.0, 16.0, 5), dye("BV605", 405.0, 603.0, 16.0, 4), dye("PE-Cy7", 565.0, 778.0, 20.0, 4), dye("DAPI", 360.0, 461.0, 20.0, 3)];
        lib[2].tandem = Some(true);
        let lib = DyeLibrary::from_dyes(lib);
        let cyt = example_cytometers().remove(0);
        let markers = [
            Marker::new("CD3", Density::Bright),
            Marker::new("CD4", Density::Bright),
            Marker { name: "FOXP3".into(), intracellular: true, ..Marker::default() },
            Marker { name: "Dead".into(), kind: Kind::Viability { fixable: false, in_dump: true }, ..Marker::default() },
        ];
        let offers = vec![vec!["Brilliant Violet 421".to_string()], vec!["BV605".to_string()], vec!["PE-Cy7".to_string()], vec!["DAPI".to_string()]];
        let s = suggest(&markers, &offers, &[], &lib, &cyt, Options::default());
        let all = s.notes.join(" | ");
        assert!(all.contains("2 polymer dyes"), "{all}");
        assert!(all.contains("FOXP3 is stained inside the cell on PE-Cy7"), "{all}");
        assert!(s.assign[3].is_none() || all.contains("does not survive fixation"), "{all}");
        assert!(all.contains("no dump row"), "{all}");
        assert!(is_polymer("BUV395") && is_polymer("Super Bright 600") && is_polymer("BB515") && !is_polymer("PE") && !is_polymer("BVxyz"));
        assert_eq!(special_kind("Zombie Aqua"), Some(Special::FixableViability));
        assert_eq!(special_kind("7-AAD"), Some(Special::AnyViability));
        assert_eq!(special_kind("CellTrace Violet"), Some(Special::Reporter));
        assert_eq!(special_kind("eGFP"), Some(Special::Reporter));
        assert_eq!(special_kind("FITC"), None);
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
            .map(|(k, &(ex, em, b))| Dye { name: format!("F{k}"), aliases: vec![], ex_max_nm: Some(ex), em_max_nm: Some(em), laser_nm: None, filter: None, brightness: Some(b), stain_index: None, tandem: None, excitation: g(ex, 30.0), emission: g(em, 16.0), excitation_is_absorption: false, source: "t".into(), note: None })
            .collect();
        let lib = DyeLibrary::from_dyes(dyes);
        let names = ["CD45", "CD3", "CD4", "CD8", "CD45RA", "CCR7", "CD27", "CD25", "CD127", "HLA-DR", "CD38", "PD-1"];
        let dens = [Density::Bright, Density::Bright, Density::Bright, Density::Bright, Density::Medium, Density::Dim, Density::Medium, Density::Dim, Density::Medium, Density::Medium, Density::Medium, Density::Dim];
        let markers: Vec<Marker> = names.iter().zip(dens).map(|(n, d)| Marker { name: n.to_string(), density: d, key: *n == "CD25", lock: None, ..Default::default() }).collect();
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
