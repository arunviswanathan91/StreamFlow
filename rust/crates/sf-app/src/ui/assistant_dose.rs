//! `fit_dose_response` for AI agents: one statistic per sample (a population's % of parent, a channel's median,
//! ...) against each sample's dose, fitted with the 4- or 5-parameter log-logistic model (`sf_core::dose`), with the
//! EC50 and its confidence interval, and the plate's Z' factor when positive and negative control wells are given.
//! Doses come from the agent, from an FCS keyword, or from the well ($WELLID) with a dose per well.

use super::App;
use crate::assist::ToolOutput;
use crate::stats_table::node_stat;
use sf_core::dose::{fit_dose_response, predict, z_prime, DoseModel};
use sf_core::json::Json;
use sf_gating::GateTree;

type R<T> = Result<T, String>;

fn text<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn g(v: f64) -> String {
    if v != 0.0 && (v.abs() < 1e-3 || v.abs() >= 1e5) { format!("{v:.4e}") } else { format!("{v:.4}") }
}

impl App {
    pub(super) fn run_dose_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "fit_dose_response" => self.dr_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn dr_samples(&self, input: &Json, key: &str) -> R<Vec<usize>> {
        let n = self.session.samples().len();
        match input.get(key).and_then(Json::as_arr) {
            Some(a) => a.iter().map(|v| v.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n && i.fract() == 0.0).map(|i| i as usize).ok_or(format!("{key}: samples are numbered 0 to {}", n - 1))).collect(),
            None => Ok(vec![]),
        }
    }

    /// The dose of sample `si`: from 'doses', else the keyword, else the well map.
    fn dr_dose(&self, input: &Json, si: usize) -> R<Option<f64>> {
        let s = self.session.sample(si);
        if let Some(Json::Obj(m)) = input.get("doses") {
            return Ok(m.get(&si.to_string()).and_then(Json::as_f64));
        }
        let kw = |k: &str| s.keywords.iter().find(|(key, _)| key.trim_start_matches('$').eq_ignore_ascii_case(k.trim_start_matches('$'))).map(|(_, v)| v.trim().to_string());
        if let Some(k) = text(input, "dose_keyword") {
            return Ok(kw(k).and_then(|v| v.split_whitespace().next().and_then(|t| t.parse::<f64>().ok())));
        }
        if let Some(Json::Obj(m)) = input.get("doses_by_well") {
            let well = kw("WELLID").or_else(|| kw("WELL ID")).or_else(|| kw("WELL")).ok_or(format!("sample {si} ({}) has no $WELLID keyword", s.name))?;
            return Ok(m.iter().find(|(w, _)| w.eq_ignore_ascii_case(&well)).and_then(|(_, v)| v.as_f64()));
        }
        Err("give the doses: 'doses' {\"sample number\": dose}, 'dose_keyword' (an FCS keyword holding the dose), or 'doses_by_well' {\"A1\": dose} with $WELLID".into())
    }

    fn dr_run(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let mut samples = self.dr_samples(input, "samples")?;
        if samples.is_empty() {
            samples = (0..self.session.samples().len()).collect();
        }
        let pos_ctl = self.dr_samples(input, "positive_controls")?;
        let neg_ctl = self.dr_samples(input, "negative_controls")?;
        samples.retain(|s| !pos_ctl.contains(s) && !neg_ctl.contains(s));
        let metric = super::assistant_tools::parse_metric(text(input, "metric").unwrap_or("pct_parent"))?;
        let chan = match text(input, "channel") {
            Some(c) => self.find_channel(samples.first().copied().unwrap_or(0), c)?,
            None if metric.needs_channel() => return Err("this metric needs a 'channel'".into()),
            None => String::new(),
        };
        let path: Vec<String> = input.get("population").and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect()).unwrap_or_default();
        let model = match text(input, "model").unwrap_or("4pl") {
            "4pl" | "ll4" => DoseModel::Ll4,
            "5pl" | "ll5" => DoseModel::Ll5,
            m => return Err(format!("model must be 4pl or 5pl, not '{m}'")),
        };
        let value = |app: &mut Self, si: usize| -> f64 {
            let refs: Vec<&str> = path.iter().map(String::as_str).collect();
            let node = if path.is_empty() { Some(GateTree::ROOT) } else { app.session.tree(si).find(&refs) };
            node.and_then(|nd| node_stat(&mut app.session, si, nd, metric, &chan)).unwrap_or(f64::NAN)
        };
        let (mut xs, mut ys, mut table, mut left_out) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for &si in &samples {
            let dose = self.dr_dose(input, si)?;
            let v = value(self, si);
            match dose {
                Some(dv) if dv >= 0.0 && dv.is_finite() && v.is_finite() => {
                    xs.push(dv);
                    ys.push(v);
                    table.push((si, dv, v));
                }
                _ => left_out.push(format!("{} ({})", si, if dose.is_none() { "no dose" } else { "no value" })),
            }
        }
        let what = format!("{} of {}", metric.label(), if path.is_empty() { "All Events".to_string() } else { path.join(" > ") }) + &if chan.is_empty() { String::new() } else { format!(" on {chan}") };
        let fit = fit_dose_response(&xs, &ys, model, 0.95)?;
        let p = &fit.params;
        let mut out = format!("Dose-response of {what}: {} sample(s), {} fit (Ritz et al. 2015 parameterisation), least squares.\n", xs.len(), model.label());
        let names = ["b (slope)", "c (plateau at high dose)", "d (plateau at zero dose)", "e (inflection dose)", "g (asymmetry)"];
        for j in 0..p.len() {
            out.push_str(&format!("  {:<26} {:>12}  SE {}\n", names[j], g(p[j]), g(fit.se[j])));
        }
        out.push_str(&format!(
            "EC50 (dose giving the response half-way between the plateaus) {} (SE {}); 95% CI {} to {} (delta method, as drc's ED), {} to {} on the log scale. Residual SD {} on {} df, R² {:.4}{}.\n",
            g(fit.ec50),
            g(fit.ec50_se),
            g(fit.ec50_ci.0),
            g(fit.ec50_ci.1),
            g(fit.ec50_ci_log.0),
            g(fit.ec50_ci_log.1),
            g(fit.residual_sd),
            fit.df,
            fit.r_squared,
            if fit.converged { "" } else { "; the fitter stopped before converging: treat the numbers with care" }
        ));
        let (lo, hi) = (xs.iter().copied().filter(|&v| v > 0.0).fold(f64::INFINITY, f64::min), xs.iter().copied().fold(0.0, f64::max));
        if fit.ec50 < lo || fit.ec50 > hi {
            out.push_str(&format!("Caution: the EC50 lies outside the doses tested ({} to {}); it is an extrapolation.\n", g(lo), g(hi)));
        }
        out.push_str("  sample  dose        response    fitted\n");
        table.sort_by(|a, b| a.1.total_cmp(&b.1));
        for (si, dv, v) in &table {
            out.push_str(&format!("  {:<6}  {:<10}  {:<10}  {}\n", si, g(*dv), g(*v), g(predict(model, p, *dv))));
        }
        if !left_out.is_empty() {
            out.push_str(&format!("Left out: {}.\n", left_out.join(", ")));
        }
        if !pos_ctl.is_empty() || !neg_ctl.is_empty() {
            let pv: Vec<f64> = pos_ctl.iter().map(|&s| value(self, s)).filter(|v| v.is_finite()).collect();
            let nv: Vec<f64> = neg_ctl.iter().map(|&s| value(self, s)).filter(|v| v.is_finite()).collect();
            match z_prime(&pv, &nv) {
                Some(z) => out.push_str(&format!("Z' factor (Zhang 1999) from {} positive and {} negative control(s): {z:.3} ({}).\n", pv.len(), nv.len(), if z >= 0.5 { "excellent assay window" } else if z > 0.0 { "marginal: the controls are close for their spread" } else { "the controls overlap: no usable window" })),
                None => out.push_str("Z' needs at least two positive and two negative control samples with a value.\n"),
            }
        }
        Ok(out.trim_end().to_string())
    }
}
