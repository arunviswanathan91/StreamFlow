//! `analyze_bead_array` for AI agents: cytometric bead array concentrations. Each analyte is a gated bead population;
//! its reporter median in the standard tubes gives the standard curve, and its median in the other tubes is read off
//! that curve (`sf_core::beadarray`). Changes nothing.

use super::assistant_dose::g;
use super::{App, BeadCurve};
use crate::assist::ToolOutput;
use sf_core::beadarray::{standard_curve, Place};
use sf_core::dose::{predict, DoseModel};
use sf_core::json::Json;

type R<T> = Result<T, String>;

/// Fewer beads than this give a median too loose to trust; said, not refused.
const FEW_BEADS: usize = 50;

impl App {
    pub(super) fn run_beadarray_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        (name == "analyze_bead_array").then(|| self.ba_run(input).map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    /// {"sample number or name": value} as (sample, value), sorted by sample.
    fn ba_by_sample(&self, input: &Json, key: &str) -> R<Vec<(usize, f64)>> {
        let m = match input.get(key) {
            None | Some(Json::Null) => return Ok(vec![]),
            Some(Json::Obj(m)) => m,
            Some(_) => return Err(format!("'{key}' must be an object: {{\"sample number\": value}}")),
        };
        let samples = self.session.samples();
        let mut out: Vec<(usize, f64)> = Vec::new();
        for (k, v) in m {
            let si = samples.iter().position(|s| &s.name == k).or_else(|| k.trim().parse::<usize>().ok().filter(|&i| i < samples.len())).ok_or(format!("{key}: no sample '{k}'; samples are numbered 0 to {}", samples.len() - 1))?;
            let v = v.as_f64().filter(|v| v.is_finite() && *v >= 0.0).ok_or(format!("{key}: the value of sample {k} must be a number of 0 or more"))?;
            if out.iter().any(|(s, _)| *s == si) {
                return Err(format!("{key}: sample {si} is given twice"));
            }
            out.push((si, v));
        }
        out.sort_by_key(|x| x.0);
        Ok(out)
    }

    fn ba_run(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let n = self.session.samples().len();
        let standards = self.ba_by_sample(input, "standards")?;
        if standards.is_empty() {
            return Err("'standards' is required: {\"sample number\": concentration}, 0 for a zero standard".into());
        }
        let is_standard = |s: usize| standards.iter().any(|(k, _)| *k == s);
        let unknowns: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => a.iter().map(|v| v.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n && i.fract() == 0.0).map(|i| i as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect::<R<_>>()?,
            None => (0..n).filter(|&s| !is_standard(s)).collect(),
        };
        let dilutions = self.ba_by_sample(input, "dilutions")?;
        if let Some((s, _)) = dilutions.iter().find(|(_, d)| *d < 1.0) {
            return Err(format!("dilutions: sample {s} has a factor under 1; give the fold dilution (10 for 1:10)"));
        }
        let model = match input.get("model").and_then(Json::as_str).unwrap_or("4pl") {
            "4pl" => DoseModel::Ll4,
            "5pl" => DoseModel::Ll5,
            m => return Err(format!("model must be 4pl or 5pl, not '{m}'")),
        };
        let unit = input.get("unit").and_then(Json::as_str).map(|u| format!(" {}", u.trim())).unwrap_or_default();
        let reporter = input.get("channel").and_then(Json::as_str).ok_or("name the reporter channel ('channel', usually PE)")?.to_string();
        let first = standards[0].0;
        let Some(Json::Obj(m)) = input.get("analytes") else {
            return Err("'analytes' is required: {\"IL-2\": [\"Beads\", \"IL-2\"], ...}, each analyte's bead population".into());
        };
        let analytes: Vec<(String, Vec<String>)> = m
            .iter()
            .map(|(k, v)| match v {
                Json::Str(t) => Ok((k.clone(), self.path_from_text(t, first))),
                Json::Arr(a) => Ok((k.clone(), a.iter().filter_map(|x| x.as_str().map(str::to_string)).filter(|s| s != "All Events").collect())),
                _ => Err(format!("analytes: '{k}' needs a population path")),
            })
            .collect::<R<_>>()?;
        if analytes.is_empty() {
            return Err("'analytes' names no analyte".into());
        }

        let mut out = format!(
            "Bead array: reporter {reporter}, {} standard tube(s), {}, fitted to log10 of the bead medians. Concentrations are in the standards' unit{}.\n",
            standards.len(),
            model.label(),
            if unit.is_empty() { String::new() } else { format!(" ({})", unit.trim()) }
        );
        self.bead_curves.clear();
        let mut failed = 0;
        for (name, path) in &analytes {
            out.push_str(&format!("\n{name} ({}):\n", if path.is_empty() { "All Events".to_string() } else { path.join(" > ") }));
            match self.ba_analyte(name, path, &reporter, &standards, &unknowns, &dilutions, model, &unit) {
                Ok(t) => out.push_str(&t),
                Err(e) => {
                    failed += 1;
                    out.push_str(&format!("  no curve: {e}\n"));
                }
            }
        }
        if failed == analytes.len() {
            return Err(out.trim_end().to_string());
        }
        out.push_str("\nRecovery = 100 x the concentration read back / the standard's own. The quantitative range is the longest run of neighbouring standards within 80-120 % (75-125 % at its lowest; FDA bioanalytical guidance 2018). The intervals are 95 %, for one measurement; they do not cover pipetting or differences between runs.");
        Ok(out)
    }

    /// A bead population's reporter median and its number of beads.
    fn ba_median(&mut self, si: usize, path: &[String], reporter: &str) -> R<(f64, usize)> {
        let node = self.node_at(si, path)?;
        let chan = self.channel_arg(si, reporter)?;
        let v: Vec<f64> = self.session.population_values(si, node, &chan)?.into_iter().filter(|x| x.is_finite()).collect();
        if v.is_empty() {
            return Err("no beads in the gate".into());
        }
        Ok((sf_core::stats::median(&v), v.len()))
    }

    #[allow(clippy::too_many_arguments)]
    fn ba_analyte(&mut self, name: &str, path: &[String], reporter: &str, standards: &[(usize, f64)], unknowns: &[usize], dilutions: &[(usize, f64)], model: DoseModel, unit: &str) -> R<String> {
        let (mut conc, mut mfi, mut few) = (Vec::new(), Vec::new(), Vec::new());
        for &(si, c) in standards {
            let (m, n) = self.ba_median(si, path, reporter).map_err(|e| format!("standard tube {si}: {e}"))?;
            conc.push(c);
            mfi.push(m);
            if n < FEW_BEADS {
                few.push(format!("{si} ({n})"));
            }
        }
        let curve = standard_curve(&conc, &mfi, model, 0.95)?;
        let dots: Vec<(f64, f64)> = conc.iter().copied().zip(mfi.iter().copied()).filter(|d| d.0 > 0.0).collect();
        let (lo, hi) = dots.iter().fold((f64::INFINITY, 0.0f64), |m, d| (m.0.min(d.0), m.1.max(d.0)));
        if hi > lo {
            // the fit is to log10 of the medians
            let line = (0..=80).map(|k| lo * (hi / lo).powf(k as f64 / 80.0)).map(|x| (x, 10f64.powf(predict(curve.fit.model, &curve.fit.params, x)))).collect();
            self.bead_curves.push(BeadCurve { name: name.to_string(), line, dots, range: curve.range });
        }
        let mut out = format!("  curve: R² {:.4} on log10 medians, residual SD {:.4}, {} df\n", curve.fit.r_squared, curve.fit.residual_sd, curve.fit.df);
        out.push_str(&format!("  parameters: {}\n", curve.fit.model.param_names().iter().zip(&curve.fit.params).map(|(k, v)| format!("{k} {}", g(*v))).collect::<Vec<_>>().join(", ")));
        out.push_str("  standard    tubes  median      read back   recovery  in range\n");
        for l in &curve.levels {
            out.push_str(&format!(
                "  {:<10}  {:<5}  {:<10}  {:<10}  {:<8}  {}\n",
                g(l.conc),
                l.n,
                g(l.mfi),
                l.back.map_or("off curve".into(), g),
                l.recovery.map_or("-".into(), |r| format!("{r:.1} %")),
                if l.in_range { "yes" } else { "no" }
            ));
        }
        match curve.range {
            Some((lo, hi)) => out.push_str(&format!("  quantitative range {} to {}{unit}\n", g(lo), g(hi))),
            None => out.push_str("  no quantitative range\n"),
        }
        match (curve.blank_limit, curve.lod) {
            (Some((m, n)), Some(l)) => out.push_str(&format!("  detection limit {}{unit} (blank mean + 2 SD = median {}, from {n} zero standards{})\n", g(l), g(m), if n < 10 { "; few, so the SD is rough" } else { "" })),
            (None, _) => out.push_str("  no detection limit: it needs at least three zero standards\n"),
            _ => {}
        }
        for t in &curve.notes {
            out.push_str(&format!("  Note: {t}.\n"));
        }
        if !unknowns.is_empty() {
            out.push_str("  sample  median      concentration  95 % interval           where\n");
        }
        for &si in unknowns {
            let (m, n) = match self.ba_median(si, path, reporter) {
                Ok(x) => x,
                Err(e) => {
                    out.push_str(&format!("  {si:<6}  not read: {e}\n"));
                    continue;
                }
            };
            if n < FEW_BEADS {
                few.push(format!("{si} ({n})"));
            }
            let fold = dilutions.iter().find(|(s, _)| *s == si).map_or(1.0, |d| d.1);
            let r = curve.read(m);
            let place = match r.place {
                Place::InRange => "in range",
                Place::BelowRange => "below the quantitative range: an estimate only",
                Place::AboveRange => "above the quantitative range: an estimate only; dilute and measure again",
                Place::OffLow => "below the curve: not detected",
                Place::OffHigh => "above the curve: dilute and measure again",
            };
            // the limit is the tube's own, so it is compared before the dilution is multiplied in
            let undetected = r.conc.zip(curve.lod).is_some_and(|(c, l)| c < l);
            out.push_str(&format!(
                "  {si:<6}  {:<10}  {:<13}  {:<22}  {place}{}{}  {}\n",
                g(m),
                r.conc.map_or("-".into(), |c| g(c * fold)),
                r.ci.map_or("-".into(), |(a, b)| format!("{} to {}", g(a * fold), g(b * fold))),
                if undetected { "; under the detection limit" } else { "" },
                if fold != 1.0 { format!("; x{fold} for the dilution") } else { String::new() },
                self.session.sample(si).name
            ));
        }
        if !few.is_empty() {
            out.push_str(&format!("  Note: fewer than {FEW_BEADS} beads in sample {} (beads in brackets), so the medians are loose.\n", few.join(", ")));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;

    fn j(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    /// Tubes of 400 beads whose PE median follows 10 + 5000 c / (400 + c); half of them are the analyte's beads.
    fn app(concs: &[f64]) -> App {
        let mut app = App::new();
        for (k, c) in concs.iter().enumerate() {
            let m = (10.0 + 5000.0 * c / (400.0 + c)) * [1.0, 1.02, 0.98][k % 3];
            let ev = (0..400).flat_map(|i| [if i % 2 == 0 { 50_000.0 } else { 1000.0 }, (m * (0.9 + 0.2 * (i / 2) as f64 / 199.0)) as f32]).collect();
            app.session.add_sample(LoadedSample::synthetic(&format!("t{k}.fcs"), &["APC-A", "PE-A"], vec![262_144.0; 2], ev));
        }
        app.set_headless();
        let g = app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"IL-2","type":"interval","x_channel":"APC-A","x_min":20000,"x_max":100000}"#));
        assert!(!g.is_error, "{}", g.text);
        let g = app.run_tool("apply_to_samples", &j(r#"{"sample":0,"population":["IL-2"]}"#));
        assert!(!g.is_error, "{}", g.text);
        app
    }

    #[test]
    fn unknowns_come_back_at_their_concentration_and_off_curve_ones_do_not() {
        let mut a = app(&[0.0, 0.0, 0.0, 10.0, 30.0, 100.0, 300.0, 1000.0, 3000.0, 10_000.0, 200.0, 0.0, 5000.0]);
        let std = r#""standards":{"0":0,"1":0,"2":0,"3":10,"4":30,"5":100,"6":300,"7":1000,"8":3000,"9":10000}"#;
        let r = a.run_tool("analyze_bead_array", &j(&format!(r#"{{"channel":"PE-A","analytes":{{"IL-2":["IL-2"]}},{std},"dilutions":{{"10":10}},"unit":"pg/mL"}}"#)));
        assert!(!r.is_error, "{}", r.text);
        let row = |s: &str| r.text.lines().find(|l| l.starts_with(&format!("  {s} ")) && l.ends_with(&format!("t{s}.fcs"))).unwrap_or_else(|| panic!("{}", r.text)).to_string();
        let conc: f64 = row("10").split_whitespace().nth(2).unwrap().parse().unwrap();
        assert!((conc - 2000.0).abs() < 200.0 && row("10").contains("in range") && row("10").contains("x10"), "{}", r.text);
        assert!(!row("11").contains("  in range"), "a blank is not a measured concentration: {}", r.text);
        assert!(r.text.contains("quantitative range") && r.text.contains("pg/mL"), "{}", r.text);

        for bad in [r#"{"channel":"PE-A","analytes":{"IL-2":["IL-2"]}}"#.to_string(), format!(r#"{{"channel":"PE-A","analytes":{{"IL-2":["Nope"]}},{std}}}"#), format!(r#"{{"channel":"PE-A","analytes":{{"IL-2":["IL-2"]}},{std},"dilutions":{{"10":0.1}}}}"#), r#"{"channel":"PE-A","analytes":{"IL-2":["IL-2"]},"standards":{"99":1}}"#.to_string()] {
            assert!(a.run_tool("analyze_bead_array", &j(&bad)).is_error, "{bad}");
        }
    }
}
