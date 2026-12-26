//! `fit_dose_response` for AI agents: one statistic per sample (a population's % of parent, a channel's median,
//! ...) against each sample's dose, fitted with the 4- or 5-parameter log-logistic model (`sf_core::dose`), with the
//! EC50 and its confidence interval, and the plate's Z' factor when positive and negative control wells are given.
//! Doses come from the agent, from an FCS keyword, or from the well ($WELLID) with a dose per well.

use super::App;
use crate::assist::ToolOutput;
use crate::stats_table::node_stat;
use sf_core::dose::{fit_dose_response, predict, stain_index, titration_fit, z_prime, DoseModel};
use sf_core::json::Json;
use sf_gating::GateTree;

type R<T> = Result<T, String>;

fn text<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

pub(super) fn g(v: f64) -> String {
    if v != 0.0 && (v.abs() < 1e-3 || v.abs() >= 1e5) { format!("{v:.4e}") } else { format!("{v:.4}") }
}

impl App {
    pub(super) fn run_dose_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "fit_dose_response" => self.dr_run(input),
            "analyze_titration" => self.ti_run(input),
            "voltage_walk" => self.vw_run(input),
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
        // the curve runs from d to c with rising dose when b > 0, from c to d when b < 0
        let (c_name, d_name) = if p[0] < 0.0 { ("c (plateau at zero dose)", "d (plateau at high dose)") } else { ("c (plateau at high dose)", "d (plateau at zero dose)") };
        let names = ["b (slope)", c_name, d_name, "e (inflection dose)", "g (asymmetry)"];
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
        let mut zr = None;
        if !pos_ctl.is_empty() || !neg_ctl.is_empty() {
            let pv: Vec<f64> = pos_ctl.iter().map(|&s| value(self, s)).filter(|v| v.is_finite()).collect();
            let nv: Vec<f64> = neg_ctl.iter().map(|&s| value(self, s)).filter(|v| v.is_finite()).collect();
            let zv = z_prime(&pv, &nv);
            zr = Some(zv.map(|z| (z, pv.len(), nv.len())).ok_or_else(|| "Z' needs at least two positive and two negative control samples with a value.".to_string()));
            match zv {
                Some(z) => out.push_str(&format!("Z' factor (Zhang 1999) from {} positive and {} negative control(s): {z:.3} ({}).\n", pv.len(), nv.len(), if z >= 0.5 { "excellent assay window" } else if z > 0.0 { "marginal: the controls are close for their spread" } else { "the controls overlap: no usable window" })),
                None => out.push_str("Z' needs at least two positive and two negative control samples with a value.\n"),
            }
        }
        self.assays.dose = Some(super::assays_view::DoseReport { what, model, fit: fit.clone(), points: table, left_out, range: (lo, hi), z: zr });
        Ok(out.trim_end().to_string())
    }

    /// Detector voltage walk (plan D5): the robust CV of the population at each voltage the samples record for the
    /// channel ($PnV), and the lowest voltage on the plateau (`sf_core::voltwalk`).
    fn vw_run(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let mut samples = self.dr_samples(input, "samples")?;
        if samples.is_empty() {
            samples = (0..self.session.samples().len()).collect();
        }
        let chan_in = text(input, "channel").ok_or("'channel' is required (the detector walked)")?;
        let chan = self.find_channel(samples[0], chan_in)?;
        // the voltage is the detector's, recorded on the raw parameter
        let det = chan.strip_prefix(crate::sample::COMP_PREFIX).unwrap_or(&chan).to_string();
        let path: Vec<String> = input.get("population").and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect()).unwrap_or_default();
        let tol = input.get("tolerance_pct").and_then(Json::as_f64).filter(|t| (1.0..=50.0).contains(t)).unwrap_or(10.0) / 100.0;
        let (mut steps, mut skipped) = (Vec::new(), Vec::new());
        let mut names: Vec<(f64, String)> = Vec::new();
        let mut shown: Vec<(f64, Vec<f32>)> = Vec::new();
        for &si in &samples {
            let s = self.session.sample(si);
            let kw = |k: &str| s.keywords.iter().find(|(key, _)| key.trim().eq_ignore_ascii_case(k)).map(|(_, v)| v.trim().to_string());
            let par: usize = kw("$PAR").and_then(|v| v.parse().ok()).unwrap_or(s.n_base);
            let volt = (1..=par).find(|j| kw(&format!("$P{j}N")).as_deref() == Some(det.as_str())).and_then(|j| kw(&format!("$P{j}V"))).and_then(|v| v.parse::<f64>().ok());
            let Some(volt) = volt else {
                skipped.push(format!("{si} ({}: no $PnV for {det})", s.name));
                continue;
            };
            let Some(c) = s.channel_index(&chan) else {
                skipped.push(format!("{si} ({}: no channel {chan})", s.name));
                continue;
            };
            let sat = s.saturation_level(c, 0.999);
            let name = s.name.clone();
            let node = match self.node_at(si, &path) {
                Ok(n) => n,
                Err(_) => {
                    skipped.push(format!("{si} ({name}: no population {})", path.join(" > ")));
                    continue;
                }
            };
            let v: Vec<f64> = self.session.population_values(si, node, &chan)?.into_iter().filter(|x| x.is_finite()).collect();
            match sf_core::voltwalk::step(volt, &v, sat) {
                Some(st) => {
                    steps.push(st);
                    names.push((volt, format!("{si} {name}")));
                    shown.push((volt, v.iter().step_by((v.len() / 5000).max(1)).map(|&x| x as f32).collect()));
                }
                None => skipped.push(format!("{si} ({name}: fewer than 50 events)")),
            }
        }
        let w = sf_core::voltwalk::walk(steps, tol, 0.01);
        let mut out = format!(
            "Voltage walk of {det} on {} (Maecker & Trotter 2006, the peak 2 method): robust CV = (p84.13 - p15.87) / 2 / median; the plateau is the lowest voltage within {:.0} % of the smallest robust CV at it or above.\n  volts   events     median      rSD     rCV %   saturated  sample\n",
            if path.is_empty() { "All Events".to_string() } else { path.join(" > ") },
            100.0 * tol
        );
        for st in &w.steps {
            let who = names.iter().filter(|(v, _)| *v == st.voltage).map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(", ");
            out.push_str(&format!("  {:>5}  {:>7}  {:>9}  {:>7}  {:>7.2}  {:>8.2} %  {who}\n", st.voltage, st.n, g(st.median), g(st.rsd), st.rcv, 100.0 * st.saturated));
        }
        match w.recommended {
            Some(v) => out.push_str(&format!("Minimum voltage on the plateau: {v} V. Higher voltages widen the dynamic range only if nothing bright saturates; check the brightest stained sample at the chosen voltage.\n")),
            None => out.push_str("No voltage can be recommended from this walk.\n"),
        }
        // unsaturated steps only: a clipped population is narrower than the detector made it
        let on: Vec<_> = w.steps.iter().filter(|s| s.saturated <= 0.01).collect();
        let noise = sf_core::stain::electronic_noise(&on.iter().map(|s| (s.median, s.rsd)).collect::<Vec<_>>());
        self.assays.volt = Some(super::measure_view::VoltReport::new(&det, if path.is_empty() { "All Events".into() } else { path.join(" > ") }, &w, &shown, &noise, skipped.clone()));
        match noise {
            Ok(en) => {
                let at = |y: &dyn Fn(&sf_core::voltwalk::WalkStep) -> f64, t: f64| sf_core::stain::voltage_reaching(&on.iter().map(|s| (s.voltage, y(s))).collect::<Vec<_>>(), t).map_or("not crossed in this walk".to_string(), |v| format!("{v:.0} V"));
                out.push_str(&format!(
                    "Electronic noise SDen {} (from rCV^2 = floor^2 + SDen^2 / median^2; worst step {:.0} % off the fit). Robust SD reaches 2.5 x SDen (electronic noise 16 % of the variance) at: {}. Median reaches 10 x SDen at: {}.\n",
                    g(en.sd),
                    100.0 * en.worst,
                    at(&|s| s.rsd, 2.5 * en.sd),
                    at(&|s| s.median, 10.0 * en.sd)
                ));
                if en.worst > 0.25 {
                    out.push_str("Note: the walk does not follow that model well, so take these voltages as rough.\n");
                }
            }
            Err(e) => out.push_str(&format!("Electronic noise: {e}.\n")),
        }
        for n in &w.notes {
            out.push_str(&format!("Note: {n}.\n"));
        }
        if !skipped.is_empty() {
            out.push_str(&format!("Not used: {}.\n", skipped.join("; ")));
        }
        Ok(out.trim_end().to_string())
    }

    /// Antibody titration: per concentration the stain index (Maecker et al. 2004) on a positive / negative split,
    /// the saturation fit SI = SImax c / (K + c), and the lowest concentration that reaches 90% of SImax.
    fn ti_run(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let mut samples = self.dr_samples(input, "samples")?;
        if samples.is_empty() {
            samples = (0..self.session.samples().len()).collect();
        }
        let chan_in = text(input, "channel").ok_or("'channel' is required (the titrated antibody's detector)")?;
        let chan = self.find_channel(samples[0], chan_in)?;
        let path: Vec<String> = input.get("population").and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect()).unwrap_or_default();
        let fixed = input.get("threshold").and_then(Json::as_f64);
        let conc_of = |si: usize| -> Option<f64> {
            match input.get("concentrations") {
                Some(Json::Obj(m)) => m.get(&si.to_string()).and_then(Json::as_f64),
                _ => text(input, "concentration_keyword").and_then(|k| {
                    let s = self.session.sample(si);
                    s.keywords.iter().find(|(key, _)| key.trim_start_matches('$').eq_ignore_ascii_case(k.trim_start_matches('$'))).and_then(|(_, v)| v.split_whitespace().next()?.parse().ok())
                }),
            }
        };
        if input.get("concentrations").is_none() && text(input, "concentration_keyword").is_none() {
            return Err("give 'concentrations' {\"sample number\": concentration} or 'concentration_keyword'".into());
        }
        let concs: Vec<Option<f64>> = samples.iter().map(|&si| conc_of(si)).collect();
        let mut rows: Vec<(usize, f64, f64, f64, f64, f64, f64, f64)> = Vec::new(); // sample, conc, cut, %pos, med+, med-, rsd-, si
        let mut skipped = Vec::new();
        for (&si, conc) in samples.iter().zip(&concs) {
            let Some(c) = conc.filter(|c| *c > 0.0) else {
                skipped.push(format!("{si} (no concentration)"));
                continue;
            };
            let node = self.node_at(si, &path)?;
            let v: Vec<f64> = self.session.population_values(si, node, &chan)?.into_iter().filter(|x| x.is_finite()).collect();
            let cut = fixed.unwrap_or_else(|| crate::comp_wizard::auto_cut(&v, crate::comp_wizard::SplitMethod::Auto));
            let (pos, neg): (Vec<f64>, Vec<f64>) = v.iter().filter(|x| x.is_finite()).partition(|&&x| x > cut);
            match stain_index(&pos, &neg) {
                Some((si_v, mp, mn, rsd)) => rows.push((si, c, cut, 100.0 * pos.len() as f64 / v.len().max(1) as f64, mp, mn, rsd, si_v)),
                None => skipped.push(format!("{si} (no positive or negative events at the cut {cut:.0})")),
            }
        }
        rows.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut out = format!("Titration of {chan} in {}: stain index SI = (median+ - median-) / (2 rSD-), rSD = (p84.13 - p15.87)/2 of the negatives (Maecker et al. 2004); positives above {}.\n", if path.is_empty() { "All Events".to_string() } else { path.join(" > ") }, if fixed.is_some() { "the threshold given" } else { "each sample's automatic cut (mixture valley, Otsu)" });
        out.push_str("  conc        cut       % pos   median+    median-   rSD-      SI\n");
        let mn0 = rows.first().map_or(f64::NAN, |r| r.5);
        let nonspecific = |r: &(usize, f64, f64, f64, f64, f64, f64, f64)| mn0 > 0.0 && r.5 > 1.5 * mn0;
        for r in &rows {
            out.push_str(&format!("  {:<10}  {:<8.0}  {:>5.1}  {:>9.1}  {:>9.1}  {:>7.1}  {:>6.2}{}\n", g(r.1), r.2, r.3, r.4, r.5, r.6, r.7, if nonspecific(r) { "  negatives brighter (non-specific binding?)" } else { "" }));
        }
        if !skipped.is_empty() {
            out.push_str(&format!("Left out: {}.\n", skipped.join(", ")));
        }
        let conc: Vec<f64> = rows.iter().map(|r| r.1).collect();
        let sis: Vec<f64> = rows.iter().map(|r| r.7).collect();
        let best = rows.iter().max_by(|a, b| a.7.total_cmp(&b.7)).ok_or("no titration point could be measured")?;
        let tfit = titration_fit(&conc, &sis);
        let at = |r: &(usize, f64, f64, f64, f64, f64, f64, f64)| rows.iter().position(|x| std::ptr::eq(x, r)).unwrap_or(0);
        let (rec_i, none_reach, unsat) = match &tfit {
            Ok((smax, _, c90)) => {
                let hit = rows.iter().find(|r| r.7 >= 0.9 * smax);
                (at(hit.unwrap_or(best)), hit.is_none(), *c90 > conc.iter().cloned().fold(0.0, f64::max))
            }
            Err(_) => (at(best), true, false),
        };
        let report = super::assays_view::TitrReport {
            channel: chan.clone(),
            population: if path.is_empty() { "All Events".to_string() } else { path.join(" > ") },
            rows: rows.iter().map(|r| super::assays_view::TitrRow { sample: r.0, conc: r.1, cut: r.2, pct_pos: r.3, med_pos: r.4, med_neg: r.5, rsd_neg: r.6, si: r.7, nonspecific: nonspecific(r) }).collect(),
            skipped: skipped.clone(),
            fit: tfit.clone(),
            rec: rec_i,
            best: at(best),
            none_reach,
            unsaturated: unsat,
        };
        match tfit {
            Ok((smax, k, c90)) => {
                out.push_str(&format!("Saturation fit SI = SImax c / (K + c): SImax {smax:.2}, K {}, 90% of SImax at c90 = {}.\n", g(k), g(c90)));
                let rec = rows.iter().find(|r| r.7 >= 0.9 * smax).unwrap_or(best);
                out.push_str(&format!(
                    "Recommendation: {} (the lowest concentration tested whose SI reaches 90% of SImax{}); highest SI measured at {} (SI {:.2}).",
                    g(rec.1),
                    if rows.iter().any(|r| r.7 >= 0.9 * smax) { "" } else { "; none does, so the best measured" },
                    g(best.1),
                    best.7
                ));
                if c90 > conc.iter().cloned().fold(0.0, f64::max) {
                    out.push_str(" The fit has not saturated within the range tested: a higher concentration may still separate better.");
                }
            }
            Err(e) => out.push_str(&format!("No saturation fit ({e}); highest SI at {} (SI {:.2}).", g(best.1), best.7)),
        }
        self.assays.titr = Some(report);
        Ok(out)
    }
}
