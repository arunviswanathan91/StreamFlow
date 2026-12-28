//! Spectral unmixing as the application uses it: assign single-stain controls (and an unstained tube), build
//! the signature matrix with the engine's cleaning (peak detection, saturation exclusion, signature QC), then
//! unmix any sample into `Unmix-<fluor>` channels (plus `Unmix-AF` when per-cell autofluorescence is on, and
//! `Unmix-Residual`, the part of each event the model could not explain). The numerics are
//! `sf_core::spectral`, verified against the Python engine; this module is the plumbing around them.

use crate::sample::LoadedSample;
use crate::session::Session;
use sf_core::json::Json;
use sf_core::spectral::{self, Method, Qc};
use sf_core::stats;

/// One single-stain control: which sample, and the fluorochrome name used for its channel.
#[derive(Debug, Clone, PartialEq)]
pub struct Reference {
    pub sample: usize,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    Single(String),
    Unstained,
    Other,
}

/// Whether a file name says "unstained": the word itself, `blank`, or one of the short forms people write as a
/// separate word (`US`, `UNS`, `UNST`: `TREG_US_001.fcs`). Only a guess; every wizard lets the user set it by hand.
pub fn looks_unstained(sample_name: &str) -> bool {
    let lower = sample_name.to_ascii_lowercase();
    let lower = lower.trim_end_matches(".fcs");
    lower.contains("unstain") || lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|t| matches!(t, "us" | "uns" | "unst" | "blank"))
}

/// Guess what a file is from its name: `fitc alone.fcs` -> `FITC`, `Unstained.fcs` -> unstained.
pub fn guess_role(sample_name: &str) -> Role {
    let base = sample_name.trim_end_matches(".fcs").trim_end_matches(".FCS").trim();
    let lower = base.to_ascii_lowercase();
    if looks_unstained(sample_name) {
        return Role::Unstained;
    }
    for suffix in [" alone", " single", " only", " ss", " control", " stain"] {
        if let Some(stem) = lower.strip_suffix(suffix) {
            let n = stem.len();
            return Role::Single(base[..n].trim().to_string());
        }
    }
    Role::Other
}

/// Detectors to unmix over: fluorescence area channels (no scatter, time, or derived channels), and never an imaging
/// parameter (`ImgB*`, `-T`) or a parameter the instrument already unmixed (BD FACSDiscover S8 `Fluor-A :: Antigen-A`,
/// plan I5).
pub fn spectral_detectors(s: &LoadedSample) -> Vec<String> {
    use sf_core::paramclass::{classify, ParamClass};
    let cyt = s.cytometer();
    s.base_channels()
        .iter()
        .filter(|c| {
            let u = sf_core::paramclass::upper_name(c);
            u.ends_with("-A") && !u.contains("FSC") && !u.contains("SSC") && !u.contains("TIME") && !matches!(classify(c, &cyt, false), ParamClass::Imaging | ParamClass::HwUnmixed)
        })
        .cloned()
        .collect()
}

/// A model from the unmixing matrix the file carries (`LoadedSample::acquisition_matrix`): the instrument's own dye
/// signatures over its raw detectors, each row scaled to peak 1, ready for OLS. Refuses a matrix whose detectors the
/// file does not have, or with more dyes than detectors.
pub fn model_from_file_matrix(s: &LoadedSample) -> Result<SpectralModel, String> {
    let acq = s.acquisition_matrix().ok_or_else(|| format!("{} carries no unmixing matrix (no keyword with UNMIX or SPECTRAL ... MATRIX)", s.name))??;
    let (f, d) = (acq.fluors.len(), acq.detectors.len());
    if let Some(miss) = acq.detectors.iter().find(|x| s.channel_index(x).is_none()) {
        return Err(format!("the matrix in {} names detector '{miss}', which is not a parameter of the file", acq.keyword));
    }
    if f > d {
        return Err(format!("the matrix has {f} dyes over {d} detectors: it cannot be solved"));
    }
    let mut m = acq.m.clone();
    for k in 0..f {
        let peak = m[k * d..(k + 1) * d].iter().fold(0.0f64, |a, &v| a.max(v.abs()));
        if peak <= 0.0 {
            return Err(format!("dye {} has an all-zero signature in the file's matrix", acq.fluors[k]));
        }
        for v in &mut m[k * d..(k + 1) * d] {
            *v /= peak;
        }
    }
    let qc = spectral::signature_qc(&m, f, d);
    Ok(SpectralModel { detectors: acq.detectors, fluors: acq.fluors, m, qc, infos: vec![], rejected: vec![], af_library: None })
}

/// Unmix a sample again by OLS from the matrix its file carries (plan I5): the raw detectors are solved for the
/// instrument's dye signatures and the result is added as `Unmix-` channels beside the instrument's own unmixed
/// parameters, which stay as BD wrote them (BD's SpectralFX is proprietary and is not reproduced).
pub fn unmix_from_file_matrix(session: &mut Session, sample: usize) -> Result<(UnmixReport, SpectralModel), String> {
    let model = model_from_file_matrix(session.sample(sample))?;
    let rep = unmix_sample(session, sample, &model, Method::Ols, false)?;
    Ok((rep, model))
}

#[derive(Debug, Clone)]
pub struct SigInfo {
    pub fluor: String,
    pub sample: String,
    pub peak_detector: String,
    pub n_pos: usize,
    pub n_neg: usize,
    pub n_saturated: usize,
    /// How the signature was obtained, in words.
    pub method: &'static str,
    /// See [`control_crosstalk`]: percent of the control's own signal that unmixing puts on another dye.
    pub crosstalk: Option<f64>,
    /// Cosine between the signatures of the control's dimmest and brightest third of positives
    /// (`sf_core::spectral::brightness_consistency`); below about 0.98 the control is not one spectrum.
    pub brightness_cosine: Option<f64>,
}

/// With an unstained tube: the control's brightest, least autofluorescence-like events, each minus the
/// unstained cells of the same scatter (`sf_core::spectral_cell::build_signature_brightest`).
pub const SIG_BRIGHTEST: &str = "brightest events − scatter-matched unstained";
/// The same without usable scatter channels: the unstained median is the background of every event.
pub const SIG_BRIGHTEST_NO_SCATTER: &str = "brightest events − unstained median";
/// Median of the control's positives minus the unstained median (or its own negatives without an unstained tube).
pub const SIG_MEDIANS: &str = "median positive − median negative";
/// Slope of every detector against the peak detector across the positive events
/// (`sf_core::spectral_cell::build_signature_slope`).
pub const SIG_SLOPE: &str = "slope across the positive events";
/// Median of (each positive minus the unstained events most like it in the detectors the dye leaves dark)
/// (`sf_core::spectral::build_signature_af_matched`).
pub const SIG_AF_MATCHED: &str = "median positive − autofluorescence-matched unstained";

/// The area scatter channels two samples share (FSC-A, SSC-A, ...), used to match cells of the same size and
/// granularity. Empty when either lacks them.
fn shared_scatter(a: &LoadedSample, b: &LoadedSample) -> Vec<String> {
    let is_scatter = |c: &str| {
        let u = sf_core::paramclass::upper_name(c);
        (u.starts_with("FSC") || u.starts_with("SSC")) && u.ends_with("-A")
    };
    a.channels.iter().filter(|c| is_scatter(c) && b.channel_index(c).is_some()).cloned().collect()
}

#[derive(Debug, Clone)]
pub struct SpectralModel {
    pub detectors: Vec<String>,
    pub fluors: Vec<String>,
    /// `f x d`, each row peak-scaled to 1.
    pub m: Vec<f64>,
    pub qc: Qc,
    pub infos: Vec<SigInfo>,
    /// Controls that could not be used, with the reason.
    pub rejected: Vec<String>,
    /// Autofluorescence library `k x d` (from the unstained tube) and the size of each cluster.
    pub af_library: Option<(Vec<f64>, Vec<usize>)>,
}

impl SpectralModel {
    pub fn f(&self) -> usize {
        self.fluors.len()
    }
    /// Whether per-cell autofluorescence can be solved: it is one more unknown per event, so there must be more
    /// detectors than fluorochromes. With as many fluorochromes as detectors the system has no unique answer.
    pub fn af_possible(&self) -> bool {
        self.af_library.is_some() && self.f() < self.d()
    }

    pub fn d(&self) -> usize {
        self.detectors.len()
    }
    /// Fluorochromes whose signature is nearly explainable by the others (unmixing amplifies their noise).
    pub fn collinear(&self, limit: f64) -> Vec<(String, f64)> {
        self.fluors.iter().zip(&self.qc.collinearity).filter(|&(_, &c)| !(c < limit)).map(|(f, &c)| (f.clone(), c)).collect()
    }
}

/// The events of each control to read, by sample number (the cells of a gate). A sample not listed is read whole.
pub type CellRows = std::collections::BTreeMap<usize, Vec<usize>>;

pub fn detector_matrix(s: &LoadedSample, detectors: &[String]) -> Result<Vec<f64>, String> {
    detector_matrix_of(s, detectors, None)
}

pub fn detector_matrix_of(s: &LoadedSample, detectors: &[String], only: Option<&Vec<usize>>) -> Result<Vec<f64>, String> {
    let cols: Vec<usize> = detectors.iter().map(|d| s.channel_index(d).ok_or_else(|| format!("{}: has no detector '{d}'", s.name))).collect::<Result<_, _>>()?;
    let d = s.channels.len();
    if let Some(rows) = only {
        return Ok(rows.iter().flat_map(|&r| cols.iter().map(move |&c| s.events[r * d + c] as f64)).collect());
    }
    Ok((0..s.n_events).flat_map(|r| cols.iter().map(move |&c| (r, c))).map(|(r, c)| s.events[r * d + c] as f64).collect())
}

/// Build the signature matrix. Controls that fail (too few positive events, ...) are listed in `rejected`;
/// the model needs at least two good signatures.
pub fn build_model(session: &Session, refs: &[Reference], unstained: Option<usize>, detectors: &[String], af_clusters: usize, seed: u64) -> Result<SpectralModel, String> {
    build_model_with(session, refs, unstained, detectors, af_clusters, seed, SigMethod::default(), &CellRows::new())
}

/// The dye spectra of a model as a library file (`.sfl`, JSON): the instrument they were measured on, the detectors,
/// and per dye its peak-scaled signature, the control it came from and how it was extracted.
pub fn library_json(model: &SpectralModel, instrument: &str) -> sf_core::json::Json {
    use sf_core::json::Json;
    let d = model.d();
    let mut dyes = Json::obj();
    for (f, name) in model.fluors.iter().enumerate() {
        // (a model made from a matrix has no controls to name)
        let info = model.infos.get(f);
        dyes = dyes.with(
            name,
            Json::obj()
                .with("signature", Json::Arr((0..d).map(|j| Json::num(model.m[f * d + j])).collect()))
                .with("control", Json::Str(info.map_or(String::new(), |i| i.sample.clone())))
                .with("method", Json::Str(info.map_or(String::new(), |i| i.method.to_string())))
                .with("peak_detector", Json::Str(info.map_or(String::new(), |i| i.peak_detector.clone()))),
        );
    }
    Json::obj()
        .with("format", Json::Str("streamflow-spectral-library".into()))
        .with("version", Json::num(1.0))
        .with("instrument", Json::Str(instrument.to_string()))
        .with("detectors", Json::Arr(model.detectors.iter().map(|x| Json::Str(x.clone())).collect()))
        .with("dyes", dyes)
}

/// One dye of a library compared with the same dye now.
#[derive(Debug, Clone, PartialEq)]
pub struct LibraryDiff {
    pub dye: String,
    /// Largest absolute difference of the peak-scaled spectra over the detectors both have, and where.
    pub max_diff: f64,
    pub at: String,
    pub changed: bool,
}

/// Compare a model's spectra with a library (detectors matched by name; both spectra re-scaled to peak 1 over the
/// detectors they share). A dye whose spectra differ by more than `tol` (peak-scaled; 0.03 is the usual line) in any
/// detector has changed: a tandem lot, a laser or a filter. Returns the per-dye differences, the library's dyes this
/// model has no control for, and the library's instrument.
pub fn compare_library(model: &SpectralModel, lib: &sf_core::json::Json, tol: f64) -> Result<(Vec<LibraryDiff>, Vec<String>, String), String> {
    use sf_core::json::Json;
    if lib.get("format").and_then(Json::as_str) != Some("streamflow-spectral-library") {
        return Err("not a StreamFLOW spectral library (.sfl from save_spectral_library)".into());
    }
    let ldet: Vec<String> = lib.get("detectors").and_then(Json::as_arr).ok_or("the library has no detectors")?.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
    let dyes = lib.get("dyes").and_then(Json::as_obj).ok_or("the library has no dyes")?;
    let shared: Vec<(usize, usize)> = model.detectors.iter().enumerate().filter_map(|(j, det)| ldet.iter().position(|l| l == det).map(|lj| (j, lj))).collect();
    if shared.len() < 2 {
        return Err(format!("the library and this model share {} detector(s); the library was made on other detectors ({})", shared.len(), ldet.join(", ")));
    }
    let d = model.d();
    let mut out = Vec::new();
    for (f, name) in model.fluors.iter().enumerate() {
        let Some(entry) = dyes.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|e| e.1) else { continue };
        let lsig: Vec<f64> = entry.get("signature").and_then(Json::as_arr).ok_or(format!("library dye {name} has no signature"))?.iter().map(|x| x.as_f64().unwrap_or(f64::NAN)).collect();
        if lsig.len() != ldet.len() {
            return Err(format!("library dye {name} has {} values for {} detectors", lsig.len(), ldet.len()));
        }
        let now: Vec<f64> = shared.iter().map(|&(j, _)| model.m[f * d + j]).collect();
        let then: Vec<f64> = shared.iter().map(|&(_, lj)| lsig[lj]).collect();
        let (pn, pt) = (now.iter().cloned().fold(0.0, f64::max), then.iter().cloned().fold(0.0, f64::max));
        if !(pn > 0.0) || !(pt > 0.0) {
            continue;
        }
        let (mut worst, mut at) = (0.0f64, 0usize);
        for k in 0..shared.len() {
            let diff = (now[k] / pn - then[k] / pt).abs();
            if diff > worst {
                worst = diff;
                at = k;
            }
        }
        out.push(LibraryDiff { dye: name.clone(), max_diff: worst, at: model.detectors[shared[at].0].clone(), changed: worst > tol });
    }
    let only_lib: Vec<String> = dyes.keys().filter(|k| !model.fluors.iter().any(|f| f.eq_ignore_ascii_case(k))).cloned().collect();
    Ok((out, only_lib, lib.get("instrument").and_then(Json::as_str).unwrap_or("").to_string()))
}

/// How a control's signature is extracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SigMethod {
    /// Median of the positives minus the unstained median (or the control's own negatives). The default: on the
    /// real 6-colour controls it gave 3-15 % crosstalk, where `Brightest` gave 55-97 % on four of the six.
    #[default]
    Medians,
    /// Slope of every detector against the peak detector across the positive events. Needs no negative; in a
    /// simulation it beat `Medians` when a dye sits on a cell type whose autofluorescence differs from the
    /// tube's average; on the real controls it was better on four dyes and worse on two.
    Slope,
    /// Brightest events minus scatter-matched unstained cells (needs an unstained tube). Best in a clean
    /// simulation, worst on real tubes: debris, dead cells and aggregates are exactly what it selects.
    Brightest,
    /// Each positive minus the 5 unstained events nearest to it in the detectors the dye leaves dark (below 10% of
    /// its peak), so a dye on a cell type brighter or dimmer in autofluorescence than the tube's average is not
    /// charged with the difference. Needs an unstained tube.
    AfMatched,
}

impl SigMethod {
    pub const ALL: [SigMethod; 4] = [SigMethod::Medians, SigMethod::Slope, SigMethod::Brightest, SigMethod::AfMatched];
    pub fn label(self) -> &'static str {
        match self {
            SigMethod::Medians => "Median of positives − negative (default)",
            SigMethod::Slope => "Slope across the positive events",
            SigMethod::Brightest => "Brightest events − matched unstained",
            SigMethod::AfMatched => "Positives − autofluorescence-matched unstained",
        }
    }
}

/// How cleanly a control unmixes with the finished model: among its brightest tenth in its own fluorochrome,
/// the largest median amount of any OTHER fluorochrome, as a percentage of its own. A control is one dye, so
/// anything else is error in the signatures. `None` when it cannot be computed.
fn control_crosstalk(ev: &[f64], n: usize, d: usize, m: &[f64], f: usize, own: usize) -> Option<f64> {
    let (ab, _) = spectral::unmix(ev, n, d, m, f, Method::Ols, None).ok()?;
    let own_vals: Vec<f64> = (0..n).map(|i| ab[i * f + own]).collect();
    let hi = stats::percentile(&own_vals, 90.0);
    let top: Vec<usize> = (0..n).filter(|&i| own_vals[i] >= hi).collect();
    let own_med = stats::median(&top.iter().map(|&i| own_vals[i]).collect::<Vec<_>>());
    if top.len() < 20 || !(own_med > 0.0) {
        return None;
    }
    let worst = (0..f).filter(|g| *g != own).map(|g| stats::median(&top.iter().map(|&i| ab[i * f + g]).collect::<Vec<_>>()).abs()).fold(0.0, f64::max);
    Some(100.0 * worst / own_med)
}

/// `work(0..n)` on up to four threads (each holds a copy of one tube's events), the results in order.
pub(crate) fn side_by_side<T: Send>(n: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, |p| p.get()).min(4).min(n.max(1));
    let mut out: Vec<(usize, T)> = std::thread::scope(|s| {
        let hands: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= n {
                            return mine;
                        }
                        mine.push((i, work(i)));
                    }
                })
            })
            .collect();
        hands.into_iter().flat_map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    });
    out.sort_by_key(|(i, _)| *i);
    out.into_iter().map(|(_, t)| t).collect()
}

pub fn build_model_with(session: &Session, refs: &[Reference], unstained: Option<usize>, detectors: &[String], af_clusters: usize, seed: u64, how: SigMethod, only: &CellRows) -> Result<SpectralModel, String> {
    let d = detectors.len();
    if d < 2 {
        return Err("choose at least two detectors".into());
    }
    let baseline: Option<Vec<f64>> = match unstained {
        Some(u) => {
            let m = detector_matrix_of(session.sample(u), detectors, only.get(&u))?;
            Some((0..d).map(|j| stats::median(&(0..m.len() / d).map(|i| m[i * d + j]).collect::<Vec<_>>())).collect())
        }
        None => None,
    };
    let (mut rows, mut fluors, mut infos, mut rejected) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut kept: Vec<usize> = Vec::new(); // the accepted controls (by number in `refs`), for the crosstalk check
    // each control on its own (tubes: the samples themselves, the session is not shared between threads)
    let tubes: Vec<&LoadedSample> = refs.iter().map(|r| session.sample(r.sample)).collect();
    let bare: Option<&LoadedSample> = unstained.map(|u| session.sample(u));
    let one = |i: usize| -> Result<Result<(Vec<f64>, SigInfo), String>, String> {
        let (r, s) = (&refs[i], tubes[i]);
        let rows = only.get(&r.sample);
        let bare_rows = unstained.and_then(|u| only.get(&u));
        let ev = detector_matrix_of(s, detectors, rows)?;
        let n = ev.len() / d;
        let ceiling: Vec<f64> = detectors.iter().map(|det| s.range_of(det)).collect();
        // The method is fixed by what was provided, never chosen by which one happens to succeed: a control
        // that fails is rejected with its reason.
        let (sig, method) = match (how, bare) {
            (SigMethod::Slope, _) => (sf_core::spectral_cell::build_signature_slope(&ev, n, d, 50, Some(&ceiling)), SIG_SLOPE),
            (SigMethod::Brightest, Some(us)) => {
                let um = detector_matrix_of(us, detectors, bare_rows)?;
                let scatter = shared_scatter(s, us);
                let (sc, usc) = (detector_matrix_of(s, &scatter, rows)?, detector_matrix_of(us, &scatter, bare_rows)?);
                let sig = sf_core::spectral_cell::build_signature_brightest(&ev, n, d, &sc, scatter.len(), &um, um.len() / d, &usc, Some(&ceiling));
                (sig, if scatter.is_empty() { SIG_BRIGHTEST_NO_SCATTER } else { SIG_BRIGHTEST })
            }
            (SigMethod::Brightest, None) => return Err("the brightest-events method needs an unstained tube".into()),
            (SigMethod::AfMatched, Some(us)) => {
                let um = detector_matrix_of(us, detectors, bare_rows)?;
                (spectral::build_signature_af_matched(&ev, n, d, &um, um.len() / d, 50, Some(&ceiling), 0.1, 5).0, SIG_AF_MATCHED)
            }
            (SigMethod::AfMatched, None) => return Err("autofluorescence-matched negatives need an unstained tube".into()),
            (SigMethod::Medians, _) => (spectral::build_signature(&ev, n, d, baseline.as_deref(), 50, Some(&ceiling)), SIG_MEDIANS),
        };
        if !sig.ok {
            return Ok(Err(format!("{} ({}): {}", r.label, s.name, sig.reason)));
        }
        let v = sig.signature.clone().unwrap();
        let brightness_cosine = spectral::brightness_consistency(&ev, n, d, baseline.as_deref(), 50, Some(&ceiling)).map(|c| c.0);
        let info = SigInfo { fluor: r.label.clone(), sample: s.name.clone(), peak_detector: detectors[sig.peak.unwrap_or(0)].clone(), n_pos: sig.n_pos, n_neg: sig.n_neg, n_saturated: sig.n_saturated, method, crosstalk: None, brightness_cosine };
        Ok(Ok((v, info)))
    };
    for (i, (r, got)) in refs.iter().zip(side_by_side(refs.len(), one)).enumerate() {
        if fluors.contains(&r.label) {
            return Err(format!("two controls are both named '{}'", r.label));
        }
        match got? {
            Err(why) => rejected.push(why),
            Ok((v, info)) => {
                rows.extend(v);
                infos.push(info);
                kept.push(i);
                fluors.push(r.label.clone());
            }
        }
    }
    if fluors.len() < 2 {
        return Err(format!("need at least two usable single-stain controls (usable: {}; rejected: {})", fluors.len(), rejected.join("; ")));
    }
    let f = fluors.len();
    let qc = spectral::signature_qc(&rows, f, d);
    // the values are read again for this: holding every control's at once takes gigabytes on large files
    let cross = side_by_side(f, |k| {
        let ev = detector_matrix_of(tubes[kept[k]], detectors, only.get(&refs[kept[k]].sample)).ok()?;
        control_crosstalk(&ev, ev.len() / d, d, &rows, f, k)
    });
    for (info, c) in infos.iter_mut().zip(cross) {
        info.crosstalk = c;
    }
    let af_library = match (unstained, af_clusters) {
        (Some(u), k) if k > 0 => {
            let m = detector_matrix_of(session.sample(u), detectors, only.get(&u))?;
            match spectral::extract_af_library(&m, m.len() / d, d, k, seed, 200) {
                Ok((lib, counts)) => Some((lib, counts)),
                Err(e) => {
                    rejected.push(format!("autofluorescence library: {e}"));
                    None
                }
            }
        }
        _ => None,
    };
    Ok(SpectralModel { detectors: detectors.to_vec(), fluors, m: rows, qc, infos, rejected, af_library })
}

/// How many autofluorescence signatures the unstained tube needs (`sf_core::spectral::choose_af_count`, at most
/// six, on up to 20000 evenly spaced events).
pub fn auto_af_count(session: &Session, unstained: usize, detectors: &[String], seed: u64, only: &CellRows) -> Result<spectral::AfCount, String> {
    let m = detector_matrix_of(session.sample(unstained), detectors, only.get(&unstained))?;
    let d = detectors.len();
    let (ev, n) = sf_core::spectral_compare::thin(&m, m.len() / d, d, 20_000);
    spectral::choose_af_count(&ev, n, d, 6, seed, 200).map_err(|e| e.to_string())
}

/// "1: 12.3%, 2: 4.1%, ..." for a report.
pub fn misfit_text(c: &spectral::AfCount) -> String {
    c.misfit.iter().enumerate().map(|(i, m)| format!("{}: {:.1}%", i + 1, 100.0 * m)).collect::<Vec<_>>().join(", ")
}

#[derive(Debug, Clone)]
pub struct UnmixReport {
    pub sample: String,
    pub n_events: usize,
    pub median_residual: f64,
    pub used_af: bool,
    /// Where the model leaves light (`sf_core::spectral::residual_summary`); None for TRU-OLS.
    pub residuals: Option<spectral::ResidualSummary>,
}

/// What the workspace file keeps of an unmixing: the signatures and the settings, from which the same channels are
/// worked out again on opening (the channels themselves would be as large as the FCS file).
fn recipe(model: &SpectralModel, how: &str) -> Json {
    let nums = |v: &[f64]| Json::Arr(v.iter().map(|x| Json::num(*x)).collect());
    let strs = |v: &[String]| Json::Arr(v.iter().map(|x| Json::Str(x.clone())).collect());
    Json::obj().with("detectors", strs(&model.detectors)).with("fluors", strs(&model.fluors)).with("m", nums(&model.m)).with("how", Json::Str(how.into()))
}

/// Unmix a sample again from what [`recipe`] kept.
pub fn unmix_again(session: &mut Session, sample: usize, r: &Json) -> Result<(), String> {
    let strs = |k: &str| -> Vec<String> { r.get(k).and_then(Json::as_arr).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default() };
    let nums = |k: &str| -> Vec<f64> { r.get(k).and_then(Json::as_arr).map(|a| a.iter().filter_map(Json::as_f64).collect()).unwrap_or_default() };
    let (detectors, fluors, m) = (strs("detectors"), strs("fluors"), nums("m"));
    let (d, f) = (detectors.len(), fluors.len());
    if d == 0 || f == 0 || m.len() != f * d {
        return Err("the saved signatures are damaged".into());
    }
    let (lib, sizes) = (nums("af"), nums("af_sizes"));
    if lib.len() != sizes.len() * d {
        return Err("the saved autofluorescence signatures are damaged".into());
    }
    let use_af = !sizes.is_empty();
    let qc = spectral::signature_qc(&m, f, d);
    let model = SpectralModel { detectors, fluors, m, qc, infos: vec![], rejected: vec![], af_library: use_af.then(|| (lib, sizes.iter().map(|v| *v as usize).collect())) };
    match r.get("how").and_then(Json::as_str).unwrap_or("") {
        "truols" => {
            let cutoff = nums("cutoff");
            if cutoff.len() != f {
                return Err("the saved cutoffs are damaged".into());
            }
            let cut = sf_core::truols::Cutoffs { cutoff, percentile: 99.5, n_reference: 0, reference_below: vec![vec![]; f] };
            unmix_sample_truols(session, sample, &model, &cut).map(|_| ())
        }
        how => {
            let method = Method::parse(how).map_err(|e| e.to_string())?;
            unmix_sample(session, sample, &model, method, use_af).map(|_| ())
        }
    }
}

/// Unmix one sample and attach the results as `Unmix-` channels (replacing earlier ones).
pub fn unmix_sample(session: &mut Session, sample: usize, model: &SpectralModel, method: Method, use_af: bool) -> Result<UnmixReport, String> {
    let (d, f) = (model.d(), model.f());
    let (ev, n, name, range) = {
        let s = session.sample(sample);
        let ev = detector_matrix(s, &model.detectors)?;
        let range = model.detectors.iter().map(|x| s.range_of(x)).fold(0.0, f64::max);
        (ev, s.n_events, s.name.clone(), range)
    };
    if f > d {
        return Err(format!("{f} fluorochromes cannot be separated with {d} detectors: remove {} control(s) or add detectors", f - d));
    }
    if use_af && model.af_library.is_some() && !model.af_possible() {
        return Err(format!("per-cell autofluorescence is one more unknown per event, and {f} fluorochromes already use all {d} detectors; turn it off (the unstained tube is still subtracted from every signature)"));
    }
    let af = if use_af { model.af_library.as_ref() } else { None };
    let (ab, width, resid, af_index): (Vec<f64>, usize, Vec<f64>, Option<Vec<usize>>) = match af {
        Some((lib, counts)) => {
            let r = spectral::unmix_with_af(&ev, n, d, &model.m, f, lib, counts.len(), method, None).map_err(|e| e.to_string())?;
            (r.abundances, f + 1, r.residual2.iter().map(|x| x.sqrt()).collect(), Some(r.af_index))
        }
        None => {
            let (ab, _) = spectral::unmix(&ev, n, d, &model.m, f, method, None).map_err(|e| e.to_string())?;
            let res = spectral::residuals(&ev, n, d, &model.m, f, &ab);
            (ab, f, res, None)
        }
    };
    let fitted: Vec<f64> = (0..n)
        .flat_map(|i| {
            let row = &ab[i * width..(i + 1) * width];
            let afi = af_index.as_ref().map(|x| x[i]);
            (0..d).map(move |j| {
                let mut v: f64 = (0..f).map(|k| row[k] * model.m[k * d + j]).sum();
                if let (Some(c), Some((lib, _))) = (afi, af) {
                    v += row[f] * lib[c * d + j];
                }
                v
            })
        })
        .collect();
    let residuals = Some(spectral::residual_summary(&ev, &fitted, n, d));
    let mut names: Vec<String> = model.fluors.clone();
    if width > f {
        names.push("AF".into());
    }
    let mut cols: Vec<Vec<f32>> = (0..width).map(|a| (0..n).map(|i| ab[i * width + a] as f32).collect()).collect();
    names.push("Residual".into());
    cols.push(resid.iter().map(|&v| v as f32).collect());
    let median_residual = stats::median(&resid);
    session.set_unmixed(sample, names, cols, range)?;
    let mut kept = recipe(model, match method { Method::Ols => "ols", Method::Wls => "wls", Method::Nnls => "nnls" });
    if let Some((lib, counts)) = af {
        kept = kept.with("af", Json::Arr(lib.iter().map(|x| Json::num(*x)).collect())).with("af_sizes", Json::Arr(counts.iter().map(|x| Json::num(*x as f64)).collect()));
    }
    session.keep_unmix_recipe(sample, kept);
    Ok(UnmixReport { sample: name, n_events: n, median_residual, used_af: width > f, residuals })
}

/// TRU-OLS cutoffs (Kmet & Novo 2025): each dye's 99.5th-percentile amount when the negative reference (the
/// unstained tube) is unmixed with the full matrix by ordinary least squares.
pub fn truols_cutoffs(session: &Session, reference: usize, model: &SpectralModel, percentile: f64, only: &CellRows) -> Result<sf_core::truols::Cutoffs, String> {
    let ev = detector_matrix_of(session.sample(reference), &model.detectors, only.get(&reference))?;
    sf_core::truols::cutoffs_from_reference(&ev, ev.len() / model.d().max(1), model.d(), &model.m, model.f(), None, percentile).map_err(|e| e.to_string())
}

/// Unmix one sample by TRU-OLS: each event with only the dyes whose full-model amount exceeds the cutoff (the
/// others are reported as 0), and attach the result as `Unmix-` channels. Returns the report and the summary
/// (how often each dye was dropped).
pub fn unmix_sample_truols(session: &mut Session, sample: usize, model: &SpectralModel, cutoffs: &sf_core::truols::Cutoffs) -> Result<(UnmixReport, sf_core::truols::TruOlsSummary), String> {
    let (d, f) = (model.d(), model.f());
    if f > d {
        return Err(format!("{f} fluorochromes cannot be separated with {d} detectors: remove {} control(s) or add detectors", f - d));
    }
    let (ev, n, name, range) = {
        let s = session.sample(sample);
        let ev = detector_matrix(s, &model.detectors)?;
        let range = model.detectors.iter().map(|x| s.range_of(x)).fold(0.0, f64::max);
        (ev, s.n_events, s.name.clone(), range)
    };
    let r = sf_core::truols::unmix_truols(&ev, n, d, &model.m, f, None, cutoffs, &sf_core::truols::TruOlsConfig::default()).map_err(|e| e.to_string())?;
    let resid = spectral::residuals(&ev, n, d, &model.m, f, &r.abundances);
    let mut names: Vec<String> = model.fluors.clone();
    let mut cols: Vec<Vec<f32>> = (0..f).map(|a| (0..n).map(|i| r.abundances[i * f + a] as f32).collect()).collect();
    names.push("Residual".into());
    cols.push(resid.iter().map(|&v| v as f32).collect());
    let median_residual = stats::median(&resid);
    session.set_unmixed(sample, names, cols, range)?;
    session.keep_unmix_recipe(sample, recipe(model, "truols").with("cutoff", Json::Arr(cutoffs.cutoff.iter().map(|x| Json::num(*x)).collect())));
    Ok((UnmixReport { sample: name, n_events: n, median_residual, used_af: false, residuals: None }, r.summary))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sf_core::rng::Rng;

    const D: usize = 12;

    /// A synthetic S8 file (plan I5): parameters classed, the raw detectors hidden by default, imaging and
    /// instrument-unmixed parameters never offered as detectors, and the file's matrix unmixes the raw detectors
    /// again by OLS back to the amounts put in.
    #[test]
    fn an_s8_files_matrix_unmixes_its_raw_detectors_again_and_its_classes_are_right() {
        use crate::s8_fixture as fx;
        use sf_core::paramclass::ParamClass as P;
        let (path, truth) = fx::write("spectral", 3000, 4);
        let smp = LoadedSample::from_fcs(&path).unwrap();
        fx::remove(&path);
        let classes = smp.param_classes();
        let of = |n: &str| classes[smp.channel_index(n).unwrap()];
        assert_eq!((of("FSC-A"), of("Time"), of("UV1-A"), of("BV421-A :: CD4-A"), of("ImgBArea-FSC"), of("Eccentricity-T")), (P::Scatter, P::Time, P::RawDetector, P::HwUnmixed, P::Imaging, P::Imaging));
        assert!(smp.hides_raw_detectors());
        assert_eq!(spectral_detectors(&smp), fx::DETECTORS.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let acq = smp.acquisition_matrix().unwrap().unwrap();
        assert_eq!((acq.fluors.len(), acq.detectors.len(), acq.keyword.as_str()), (3, 6, "UNMIXING_MATRIX"));
        let mut s = Session::new();
        let i = s.add_sample(smp);
        let (rep, model) = unmix_from_file_matrix(&mut s, i).unwrap();
        assert_eq!(model.fluors, fx::DYES.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(rep.median_residual < 1000.0, "{}", rep.median_residual);
        let smp = s.sample(i);
        let d = smp.channels.len();
        for (k, dye) in fx::DYES.iter().enumerate() {
            let c = smp.channel_index(&format!("Unmix-{dye}")).unwrap();
            let err: Vec<f64> = (0..smp.n_events).map(|e| (smp.events[e * d + c] as f64 - truth[e][k]).abs()).collect();
            let med = stats::median(&err);
            assert!(med < 400.0, "{dye}: median error {med}");
        }
        // the instrument's own unmixed parameters are untouched
        assert!(smp.channel_index("BV421-A :: CD4-A").is_some());
        // a file without a matrix says so
        let plain = LoadedSample::synthetic("x.fcs", &["UV1-A", "UV2-A"], vec![1.0, 1.0], vec![0.0; 4]);
        assert!(model_from_file_matrix(&plain).unwrap_err().contains("no unmixing matrix"));
    }

    fn spectra() -> Vec<Vec<f64>> {
        [1.0, 4.0, 7.0, 10.0].iter().map(|&pk| (0..D).map(|j| (-0.5 * ((j as f64 - pk) / 1.4).powi(2)).exp()).collect()).collect()
    }

    fn names() -> Vec<String> {
        (0..D).map(|j| format!("D{j}-A")).collect()
    }

    fn poisson_like(rng: &mut Rng, mean: f64) -> f64 {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        mean + mean.max(1.0).sqrt() * (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// `n` events: abundance `ab_of(k)` of each fluor spectrum (+ optional AF spectrum) + baseline + noise.
    fn make_sample(name: &str, n: usize, seed: u64, ab_of: impl Fn(usize) -> [f64; 4], af: Option<&[Vec<f64>]>) -> LoadedSample {
        let mut rng = Rng::new(seed);
        let sp = spectra();
        let mut ev = Vec::new();
        for k in 0..n {
            let ab = ab_of(k);
            let af_spec = af.map(|a| &a[k % a.len()]);
            for j in 0..D {
                let mut mean = 30.0 + (0..4).map(|f| ab[f] * sp[f][j]).sum::<f64>();
                if let Some(a) = af_spec {
                    mean += 400.0 * a[j];
                }
                ev.push(poisson_like(&mut rng, mean).max(0.0) as f32);
            }
        }
        let det: Vec<String> = names();
        let refs: Vec<&str> = det.iter().map(String::as_str).collect();
        LoadedSample::synthetic(name, &refs, vec![1e6; D], ev)
    }

    fn session() -> (Session, Vec<Reference>, usize, usize) {
        let mut s = Session::new();
        let mut refs = Vec::new();
        let af = vec![(0..D).map(|j| 0.3 + 0.7 * (j as f64 / D as f64)).collect::<Vec<_>>(), (0..D).map(|j| 1.0 - 0.8 * (j as f64 / D as f64)).collect::<Vec<_>>()];
        for (f, label) in ["A", "B", "C", "D"].iter().enumerate() {
            let smp = make_sample(&format!("{label} alone.fcs"), 4000, 100 + f as u64, move |k| {
                let mut a = [0.0; 4];
                a[f] = if k % 2 == 0 { 5000.0 * (1.0 + 0.2 * ((k % 7) as f64 - 3.0) / 3.0) } else { 0.0 };
                a
            }, Some(&af));
            let i = s.add_sample(smp);
            refs.push(Reference { sample: i, label: label.to_string() });
        }
        let un = s.add_sample(make_sample("unstained.fcs", 3000, 200, |_| [0.0; 4], Some(&af)));
        let mixed = s.add_sample(make_sample("mixed.fcs", 3000, 300, |k| [if k % 4 == 0 { 3000.0 } else { 0.0 }, if k % 4 == 1 { 2000.0 } else { 0.0 }, if k % 4 == 2 { 4000.0 } else { 0.0 }, if k % 4 == 3 { 1500.0 } else { 0.0 }], Some(&af)));
        (s, refs, un, mixed)
    }

    #[test]
    fn roles_are_guessed_from_file_names() {
        assert_eq!(guess_role("fitc alone.fcs"), Role::Single("fitc".into()));
        assert_eq!(guess_role("AF700 alone.fcs"), Role::Single("AF700".into()));
        assert_eq!(guess_role("BV421 single.fcs"), Role::Single("BV421".into()));
        assert_eq!(guess_role("Unstained.fcs"), Role::Unstained);
        for name in ["TREG_US_001.fcs", "US.fcs", "panel unst 2.fcs", "Blank.fcs", "TREG_UNSTAINED 2_002.fcs"] {
            assert!(looks_unstained(name), "{name}");
        }
        for name in ["TREG_CD45 FITC_008.fcs", "house mouse.fcs", "plus_003.fcs", "blanket.fcs"] {
            assert!(!looks_unstained(name), "{name}");
        }
        assert_eq!(guess_role("multistain-bv421-pe.fcs"), Role::Other);
    }

    #[test]
    fn the_model_recovers_the_true_spectra_and_reports_quality() {
        let (s, refs, un, _) = session();
        let m = build_model(&s, &refs, Some(un), &names(), 2, 1).unwrap();
        assert_eq!((m.f(), m.d()), (4, D));
        assert!(m.rejected.is_empty(), "{:?}", m.rejected);
        let truth = spectra();
        for (f, sig) in truth.iter().enumerate() {
            let est = &m.m[f * D..(f + 1) * D];
            let norm = sig.iter().cloned().fold(0.0, f64::max);
            let err = est.iter().zip(sig).map(|(a, b)| (a - b / norm).abs()).fold(0.0, f64::max);
            assert!(err < 0.05, "signature {f} differs by {err}");
            assert_eq!(m.infos[f].peak_detector, format!("D{}-A", [1, 4, 7, 10][f]), "peak detector of {f}");
        }
        assert!(m.qc.condition.is_finite() && m.qc.condition > 1.0 && m.qc.condition < 100.0, "{}", m.qc.condition);
        assert!(m.collinear(5.0).is_empty(), "well separated spectra are not collinear: {:?}", m.collinear(5.0));
        let (lib, counts) = m.af_library.as_ref().unwrap();
        assert_eq!(lib.len(), 2 * D);
        assert_eq!(counts.iter().sum::<usize>(), 3000);
    }

    #[test]
    fn as_many_fluorochromes_as_detectors_unmixes_without_per_cell_autofluorescence_and_says_why() {
        // a conventional cytometer: 4 fluorochromes on exactly 4 detectors
        const D4: usize = 4;
        let det: Vec<String> = (0..D4).map(|j| format!("D{j}-A")).collect();
        let refs_n: Vec<&str> = det.iter().map(|s| s.as_str()).collect();
        let spec4 = |a: usize, j: usize| if a == j { 1.0 } else { 0.12 / (1.0 + (a as f64 - j as f64).abs()) };
        let mk = |name: &str, seed: u64, ab: &dyn Fn(usize) -> [f64; 4]| {
            let mut rng = Rng::new(seed);
            let n = 3000;
            let mut ev = Vec::with_capacity(n * D4);
            for k in 0..n {
                let a = ab(k);
                for j in 0..D4 {
                    let v: f64 = (0..4).map(|f| a[f] * spec4(f, j)).sum::<f64>() + 40.0 + 20.0 * (rng.next_f64() - 0.5);
                    ev.push(v as f32);
                }
            }
            LoadedSample::synthetic(name, &refs_n, vec![262_144.0; D4], ev)
        };
        let mut s = Session::new();
        let mut refs = Vec::new();
        for (f, nm) in ["A", "B", "C", "E"].iter().enumerate() {
            let i = s.add_sample(mk(&format!("{nm} alone.fcs"), 10 + f as u64, &move |k| {
                let mut a = [0.0; 4];
                if k % 2 == 0 {
                    a[f] = 5000.0;
                }
                a
            }));
            refs.push(Reference { sample: i, label: nm.to_string() });
        }
        let un = s.add_sample(mk("unstained.fcs", 50, &|_| [0.0; 4]));
        let mixed = s.add_sample(mk("mix.fcs", 60, &|k| [if k % 4 == 0 { 3000.0 } else { 0.0 }, 0.0, if k % 4 == 1 { 2000.0 } else { 0.0 }, 0.0]));
        let m = build_model(&s, &refs, Some(un), &det, 2, 1).unwrap();
        assert_eq!((m.f(), m.d()), (4, 4));
        assert!(!m.af_possible(), "one more unknown than there are detectors");
        // asked for anyway: a clear reason, not a singular-matrix message
        let e = unmix_sample(&mut s, mixed, &m, Method::Wls, true).unwrap_err();
        assert!(e.contains("per-cell autofluorescence") && e.contains("4 detectors"), "{e}");
        // every method works without it and recovers what was put in
        for method in [Method::Wls, Method::Ols, Method::Nnls] {
            let r = unmix_sample(&mut s, mixed, &m, method, false).unwrap();
            assert!(!r.used_af);
            let smp = s.sample(mixed);
            let (c, d) = (smp.channel_index("Unmix-A").unwrap(), smp.channels.len());
            let a: Vec<f64> = (0..smp.n_events).filter(|k| k % 4 == 0).map(|r| smp.events[r * d + c] as f64).collect();
            let med = stats::median(&a);
            assert!((med - 3000.0).abs() < 150.0, "{method:?}: median of A where 3000 was put in = {med}");
        }
    }

    #[test]
    fn unmixing_recovers_abundances_and_per_cell_autofluorescence_lowers_the_residual() {
        let (mut s, refs, un, mixed) = session();
        let m = build_model(&s, &refs, Some(un), &names(), 2, 1).unwrap();
        let plain = unmix_sample(&mut s, mixed, &m, Method::Wls, false).unwrap();
        assert!(!plain.used_af);
        let chans: Vec<String> = s.sample(mixed).channels.clone();
        assert!(chans.contains(&"Unmix-A".to_string()) && chans.contains(&"Unmix-Residual".to_string()) && !chans.contains(&"Unmix-AF".to_string()));
        // events k%4==0 carry 3000 of A (the AF adds a little to everything)
        let col = |s: &Session, name: &str| {
            let smp = s.sample(mixed);
            let c = smp.channel_index(name).unwrap();
            let d = smp.channels.len();
            (0..smp.n_events).map(|r| smp.events[r * d + c] as f64).collect::<Vec<_>>()
        };
        let a = col(&s, "Unmix-A");
        let a_pos = stats::median(&a.iter().enumerate().filter(|(k, _)| k % 4 == 0).map(|(_, v)| *v).collect::<Vec<_>>());
        let a_neg = stats::median(&a.iter().enumerate().filter(|(k, _)| k % 4 != 0).map(|(_, v)| *v).collect::<Vec<_>>());
        assert!((a_pos - a_neg - 3000.0).abs() < 400.0, "A positives are {a_pos}, negatives {a_neg}");
        // with per-cell AF the residual is lower and an AF channel exists
        let with_af = unmix_sample(&mut s, mixed, &m, Method::Wls, true).unwrap();
        assert!(with_af.used_af && s.sample(mixed).channel_index("Unmix-AF").is_some());
        assert!(with_af.median_residual < 0.8 * plain.median_residual, "AF: {} vs {}", with_af.median_residual, plain.median_residual);
        assert_eq!(s.sample(mixed).channels.iter().filter(|c| c.starts_with("Unmix-")).count(), 6, "replaced, not stacked: 4 fluors + AF + residual");
        // compensation and unmixing coexist and clear independently
        let info = crate::sample::CompInfo::identity(vec!["D0-A".into(), "D1-A".into()]);
        s.set_compensation(mixed, &info, sf_core::compensation::Mode::Standard).unwrap();
        assert!(s.sample(mixed).channel_index("Comp-D0-A").is_some() && s.sample(mixed).channel_index("Unmix-A").is_some());
        s.clear_compensation(mixed);
        assert!(s.sample(mixed).channel_index("Comp-D0-A").is_none() && s.sample(mixed).channel_index("Unmix-A").is_some());
        s.clear_unmixed(mixed);
        assert_eq!(s.sample(mixed).channels.len(), D);
    }

    #[test]
    fn bad_controls_are_rejected_with_reasons_and_collinear_sets_are_flagged() {
        let (mut s, mut refs, un, _) = session();
        // a control with no positive events
        let blank = s.add_sample(make_sample("E alone.fcs", 2000, 400, |_| [0.0; 4], None));
        refs.push(Reference { sample: blank, label: "E".into() });
        let m = build_model(&s, &refs, Some(un), &names(), 0, 1).unwrap();
        assert_eq!(m.f(), 4);
        assert!(m.rejected.iter().any(|r| r.starts_with("E ")), "{:?}", m.rejected);
        assert!(m.af_library.is_none());
        // two controls with the same name
        let mut dup = refs.clone();
        dup[1].label = "A".into();
        assert!(build_model(&s, &dup, Some(un), &names(), 0, 1).unwrap_err().contains("both named"));
        // identical spectra: the second fluor is explained by the first -> collinear
        let twin = s.add_sample(make_sample("A2 alone.fcs", 4000, 500, |k| [if k % 2 == 0 { 5000.0 } else { 0.0 }, 0.0, 0.0, 0.0], None));
        let r2 = vec![refs[0].clone(), Reference { sample: twin, label: "A2".into() }, refs[2].clone()];
        let m2 = build_model(&s, &r2, Some(un), &names(), 0, 1).unwrap();
        let flagged: Vec<String> = m2.collinear(5.0).into_iter().map(|c| c.0).collect();
        assert!(flagged.contains(&"A".to_string()) && flagged.contains(&"A2".to_string()), "{flagged:?} cosine {:?}", m2.qc.cosine);
        // bad requests
        assert!(build_model(&s, &refs[..1], Some(un), &names(), 0, 1).unwrap_err().contains("at least two"));
        assert!(build_model(&s, &refs, None, &names()[..1], 0, 1).is_err());
    }

    /// The real single-stain tubes (6 detectors): each control unmixes to mostly its own fluorochrome.
    #[test]
    fn the_real_single_stain_controls_unmix_to_their_own_fluorochromes() {
        let dir = sf_fcs::test_assets().join("fcs/multi stain");
        if !dir.join("fitc alone.fcs").exists() {
            eprintln!("SKIPPED: fixtures missing");
            return;
        }
        let mut s = Session::new();
        let mut refs = Vec::new();
        for n in ["fitc alone", "pe alone", "apc alone", "AF700 alone", "bv421 alone", "bv711 alone"] {
            let i = s.load_fcs(&dir.join(format!("{n}.fcs"))).unwrap();
            let Role::Single(label) = guess_role(&format!("{n}.fcs")) else { panic!("{n}") };
            refs.push(Reference { sample: i, label: label.to_uppercase() });
        }
        let un = s.load_fcs(&dir.join("unstained.fcs")).unwrap();
        let multi = s.load_fcs(&dir.join("multistain-bv421-pe-fitc-apc-bv711-AF700.fcs")).unwrap();
        let det = spectral_detectors(s.sample(0));
        assert_eq!(det.len(), 6, "{det:?}");
        // every method on the same real controls, for the record (run with --nocapture)
        for how in [SigMethod::Medians, SigMethod::Brightest, SigMethod::Slope, SigMethod::AfMatched] {
            let Ok(m) = build_model_with(&s, &refs, Some(un), &det, 0, 1, how, &CellRows::new()) else {
                eprintln!("{how:?}: could not build a model");
                continue;
            };
            let mut line = format!("{how:?}: condition {:.2}, rejected {}, crosstalk %:", m.qc.condition, m.rejected.len());
            for (f, r) in refs.iter().enumerate().filter(|(_, r)| m.fluors.contains(&r.label)) {
                let _ = f;
                unmix_sample(&mut s, r.sample, &m, Method::Ols, false).unwrap();
                let smp = s.sample(r.sample);
                let d = smp.channels.len();
                let own = smp.channel_index(&format!("Unmix-{}", r.label)).unwrap();
                let own_vals: Vec<f64> = (0..smp.n_events).map(|k| smp.events[k * d + own] as f64).collect();
                let hi = stats::percentile(&own_vals, 90.0);
                let top: Vec<usize> = (0..smp.n_events).filter(|&k| smp.events[k * d + own] as f64 >= hi).collect();
                let own_med = stats::median(&top.iter().map(|&k| smp.events[k * d + own] as f64).collect::<Vec<_>>());
                let worst = m.fluors.iter().filter(|n| **n != r.label).map(|name| {
                    let c = smp.channel_index(&format!("Unmix-{name}")).unwrap();
                    stats::median(&top.iter().map(|&k| smp.events[k * d + c] as f64).collect::<Vec<_>>()).abs()
                }).fold(0.0, f64::max);
                line += &format!(" {} {:.1}", r.label, 100.0 * worst / own_med);
            }
            eprintln!("{line}");
        }
        let m = build_model(&s, &refs, Some(un), &det, 0, 1).unwrap();
        eprintln!("signatures:");
        for (f, name) in m.fluors.iter().enumerate() {
            eprintln!("  {name:<7} peak {:<18} {}", m.infos[f].peak_detector, (0..m.d()).map(|j| format!("{:5.2}", m.m[f * m.d() + j])).collect::<Vec<_>>().join(" "));
        }
        eprintln!("condition number {:.2}, collinearity {:?}", m.qc.condition, m.qc.collinearity.iter().map(|c| (c * 100.0).round() / 100.0).collect::<Vec<_>>());
        assert!(m.rejected.is_empty(), "{:?}", m.rejected);
        assert!(m.qc.condition.is_finite() && m.qc.condition < 50.0);
        let mut ok = 0;
        for (f, r) in refs.iter().enumerate() {
            unmix_sample(&mut s, r.sample, &m, Method::Ols, false).unwrap();
            let smp = s.sample(r.sample);
            let d = smp.channels.len();
            let own = smp.channel_index(&format!("Unmix-{}", r.label)).unwrap();
            let own_vals: Vec<f64> = (0..smp.n_events).map(|k| smp.events[k * d + own] as f64).collect();
            let hi = stats::percentile(&own_vals, 90.0);
            let others: Vec<f64> = m.fluors.iter().enumerate().filter(|(g, _)| *g != f).map(|(_, name)| {
                let c = smp.channel_index(&format!("Unmix-{name}")).unwrap();
                stats::median(&(0..smp.n_events).filter(|&k| smp.events[k * d + own] as f64 >= hi).map(|k| smp.events[k * d + c] as f64).collect::<Vec<_>>()).abs()
            }).collect();
            let own_med = stats::median(&(0..smp.n_events).filter(|&k| smp.events[k * d + own] as f64 >= hi).map(|k| smp.events[k * d + own] as f64).collect::<Vec<_>>());
            let worst = others.iter().cloned().fold(0.0, f64::max);
            eprintln!("  {:<7} own {own_med:9.0}, largest other {worst:8.0} ({:.1}%)", r.label, 100.0 * worst / own_med);
            assert!(worst < 0.25 * own_med, "{}: crosstalk {worst} vs {own_med}", r.label);
            ok += 1;
        }
        assert_eq!(ok, 6);
        // the fully stained tube unmixes too, with a residual
        let rep = unmix_sample(&mut s, multi, &m, Method::Wls, false).unwrap();
        assert!(rep.median_residual.is_finite());
        assert!(s.sample(multi).channel_index("Unmix-Residual").is_some());
    }
}
