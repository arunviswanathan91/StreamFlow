//! `measure_spread`: how much each dye really widens the other colours after unmixing, measured on the experiment's
//! own single-stain tubes (`sf_core::residspread`, after USERM, Cai et al. 2026), and what that means for a population:
//! the width every colour will have on it, beside the width it has.

use super::assistant_tools::{fmt_count, fmt_val, path_arg, path_text};
use super::spectral_view::Assign;
use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_core::residspread as rs;

type R<T> = Result<T, String>;

/// One dye on one other colour.
struct Pair {
    dye: usize,
    on: usize,
    /// Variance without the dye; below 0 when the line gives none there.
    dark: f64,
    lit: f64,
    /// The width the tube itself shows at that brightness.
    seen: f64,
}

/// Half the distance between the 15.87th and 84.13th percentiles.
fn robust_sd(v: &[f64]) -> f64 {
    let s = sf_core::stats::sorted(v);
    (sf_core::stats::percentile_sorted(&s, 84.13) - sf_core::stats::percentile_sorted(&s, 15.87)) / 2.0
}

/// A width of the model; a variance below 0 is no width at all, and is not shown as a width of 0.
fn width(variance: f64) -> String {
    if variance > 0.0 { fmt_val(variance.sqrt()) } else { "no estimate".into() }
}

fn unmixed(ev: &[f64], p: &[f64], f: usize, d: usize) -> Vec<Vec<f64>> {
    (0..f).map(|k| ev.chunks_exact(d).map(|e| (0..d).map(|j| e[j] * p[j * f + k]).sum()).collect()).collect()
}

impl App {
    pub(super) fn run_spread_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        (name == "measure_spread").then(|| self.t_measure_spread(input).map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn t_measure_spread(&mut self, input: &Json) -> R<String> {
        self.spectral_roles(input)?;
        let n = self.session.samples().len();
        let refs: Vec<crate::spectral_app::Reference> = (0..n).filter_map(|i| if let Assign::Single(l) = &self.spec.roles[i] { Some(crate::spectral_app::Reference { sample: i, label: l.clone() }) } else { None }).collect();
        if refs.len() < 2 {
            return Err("name at least two single-stain controls ('controls', or file names such as 'FITC alone.fcs')".into());
        }
        let unstained = (0..n).find(|&i| self.spec.roles[i] == Assign::Unstained);
        let detectors = crate::spectral_app::spectral_detectors(self.session.sample(refs[0].sample));
        let only = self.spectral_cells()?;
        let model = crate::spectral_app::build_model_with(&self.session, &refs, unstained, &detectors, usize::from(unstained.is_some()), 42, self.spec.sig, &only)?;
        let d = model.d();
        let max = 20_000;
        let events = |app: &App, si: usize| -> R<Vec<f64>> {
            let ev = crate::spectral_app::detector_matrix_of(app.session.sample(si), &model.detectors, only.get(&si))?;
            Ok(sf_core::spectral_compare::thin(&ev, ev.len() / d, d, max).0)
        };
        // the cells' own light is one more colour, with the unstained tube as its single stain
        let own = model.af_library.as_ref().filter(|_| model.af_possible()).map(|(l, _)| {
            let top = l[..d].iter().copied().fold(0.0, f64::max).max(1e-12);
            l[..d].iter().map(|v| v / top).collect::<Vec<f64>>()
        });
        let mut names: Vec<String> = Vec::new();
        let mut sigs: Vec<f64> = Vec::new();
        let mut fits: Vec<rs::ResidualModel> = Vec::new();
        let mut tubes: Vec<Vec<f64>> = Vec::new();
        let mut left_out: Vec<String> = model.rejected.clone();
        for (k, name) in model.fluors.iter().enumerate() {
            let Some(r) = refs.iter().find(|r| r.label == *name) else { continue };
            let row = &model.m[k * d..(k + 1) * d];
            let ev = events(self, r.sample)?;
            let mut mine = row.to_vec();
            mine.extend(own.iter().flatten());
            match rs::fit(&ev, ev.len() / d, d, &mine, mine.len() / d, rs::Options::default()) {
                Ok(m) => {
                    names.push(name.clone());
                    sigs.extend(row);
                    fits.push(m);
                    tubes.push(ev);
                }
                Err(e) => left_out.push(format!("{name}: {e}")),
            }
        }
        let dyes = names.len();
        if dyes < 2 {
            return Err(format!("fewer than two single stains could be measured ({})", left_out.join("; ")));
        }
        if let (Some(a), Some(u)) = (&own, unstained) {
            let ev = events(self, u)?;
            match rs::fit(&ev, ev.len() / d, d, a, 1, rs::Options::default()) {
                Ok(m) => {
                    names.push("Autofluorescence".into());
                    sigs.extend(a);
                    fits.push(m);
                }
                Err(e) => left_out.push(format!("Autofluorescence: {e}")),
            }
        }
        let f = names.len();
        let p = rs::pseudo_inverse(&sigs, f, d)?;
        let spread = rs::panel_spread_through(&fits.iter().collect::<Vec<_>>(), &p, f, d)?;
        let mut pairs = Vec::new();
        for (k, ev) in tubes.iter().enumerate() {
            let u = unmixed(ev, &p, f, d);
            // the brightest tenth of the tube, without its last percent
            let s = sf_core::stats::sorted(&u[k]);
            let (lo, hi) = (sf_core::stats::percentile_sorted(&s, 89.0), sf_core::stats::percentile_sorted(&s, 99.0));
            let lit: Vec<usize> = (0..u[k].len()).filter(|&i| u[k][i] >= lo && u[k][i] <= hi).collect();
            let bright = sf_core::stats::median(&lit.iter().map(|&i| u[k][i]).collect::<Vec<_>>());
            for i in (0..dyes).filter(|&i| i != k) {
                let at = |a: f64| (spread.intercept[k * f + i] + spread.slope[k * f + i] * a).max(0.0).sqrt();
                pairs.push(Pair { dye: k, on: i, dark: spread.intercept[k * f + i], lit: at(bright), seen: robust_sd(&lit.iter().map(|&e| u[i][e]).collect::<Vec<_>>()) });
            }
        }
        let mut t = format!(
            "Spread measured on {dyes} single-stain tubes over {d} detectors{}: what unmixing leaves over in a tube, followed along the dye's own brightness (residual model of USERM, Cai et al. 2026, doi:10.64898/2026.01.27.701929), then put through unweighted unmixing of this panel.\n",
            if f > dyes { ", autofluorescence taken out" } else { "" }
        );
        let mut order: Vec<usize> = (0..pairs.len()).collect();
        let added = |q: &Pair| (q.lit.powi(2) - q.dark.max(0.0)).max(0.0).sqrt();
        order.sort_by(|&a, &b| added(&pairs[b]).total_cmp(&added(&pairs[a])));
        t.push_str("Where a dye widens another colour most (robust SD; predicted / seen on the brightest tenth of its tube):\n");
        for &q in order.iter().take(15) {
            let q = &pairs[q];
            t.push_str(&format!("  {} on {}: {} without it, {} / {} where it is bright\n", names[q.dye], names[q.on], width(q.dark), fmt_val(q.lit), fmt_val(q.seen)));
        }
        let mut off: Vec<f64> = pairs.iter().filter(|q| q.lit > 0.0 && q.seen > 0.0).map(|q| q.lit / q.seen).collect();
        off.sort_by(f64::total_cmp);
        if !off.is_empty() {
            t.push_str(&format!("Predicted over seen, all {} pairs: median {:.2}, middle 80% {:.2} to {:.2}.\n", off.len(), sf_core::stats::percentile_sorted(&off, 50.0), sf_core::stats::percentile_sorted(&off, 10.0), sf_core::stats::percentile_sorted(&off, 90.0)));
        }
        if let Some(si) = input.get("sample").and_then(Json::as_f64) {
            let si = si as usize;
            if si >= n {
                return Err(format!("samples are numbered 0 to {}", n - 1));
            }
            let path = path_arg(input, "cells")?;
            let node = self.node_at(si, &path)?;
            let rows = self.session.population_rows(si, node)?;
            if rows.len() < 50 {
                return Err(format!("{} holds only {} cells in sample {si}", path_text(&path), rows.len()));
            }
            let ev = crate::spectral_app::detector_matrix_of(self.session.sample(si), &model.detectors, Some(&rows))?;
            let u = unmixed(&ev, &p, f, d);
            let amounts: Vec<f64> = u.iter().map(|v| sf_core::stats::median(v)).collect();
            let var = spread.variance(&amounts);
            let mut fit: Vec<f64> = Vec::new();
            t.push_str(&format!("{} of sample {si} ({}), {} cells. Width the model gives each colour from the other dyes and the detectors, beside the width seen:\n", path_text(&path), self.session.sample(si).name, fmt_count(rows.len())));
            for i in 0..dyes {
                let base = sf_core::stats::median(&(0..f).map(|k| spread.intercept[k * f + i]).collect::<Vec<_>>()).max(0.0);
                let most = (0..f).filter(|&k| k != i).max_by(|&a, &b| (spread.slope[a * f + i] * amounts[a]).total_cmp(&(spread.slope[b * f + i] * amounts[b])));
                let from = most.filter(|&k| spread.slope[k * f + i] * amounts[k] > base).map_or(String::new(), |k| format!(", mostly from {}", names[k]));
                let seen = robust_sd(&u[i]);
                t.push_str(&format!("  {}: median {}, predicted SD {}, seen {}{from}\n", names[i], fmt_val(amounts[i]), width(var[i]), fmt_val(seen)));
                if var[i] > 0.0 && seen > 0.0 {
                    fit.push(var[i].sqrt() / seen);
                }
            }
            fit.sort_by(f64::total_cmp);
            let of = |q: f64| sf_core::stats::percentile_sorted(&fit, q);
            if !fit.is_empty() {
                t.push_str(&format!("Predicted over seen on these cells: median {:.2}, from {:.2} to {:.2}, {} of {dyes} colours without an estimate. The model follows bright dyes; on cells with little dye it reaches below what the tubes measured, so trust it only as far as this line says.\n", of(50.0), of(0.0), of(100.0), dyes - fit.len()));
            }
        }
        if !left_out.is_empty() {
            t.push_str(&format!("Not measured: {}.\n", left_out.join("; ")));
        }
        t.push_str("Changes no sample. A pair that widens much: put markers never seen on the same cell on it, or a dimmer dye on the marker that is always bright.");
        Ok(t)
    }
}
