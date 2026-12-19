//! `absolute_counts` for AI agents: cells per microlitre of each population, either from counting beads (a known
//! number of beads per tube: cells/uL = cell events / bead events x beads per test / sample volume x dilution, the
//! single-platform bead method) or from the acquired volume ($VOL, nanolitres in FCS 3.1, or a volume given per
//! sample). Each count carries its Poisson counting CV, sqrt(1/cells + 1/beads), so a small bead gate shows up as
//! an imprecise count rather than a confident wrong one.

use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;

type R<T> = Result<T, String>;

fn path_list(v: &Json) -> Option<Vec<String>> {
    v.as_arr().map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_string)).filter(|s| s != "All Events").collect())
}

/// A number given once for every sample, or per sample as {"0": .., "1": ..}.
fn per_sample(input: &Json, key: &str, si: usize) -> Option<f64> {
    match input.get(key)? {
        Json::Obj(m) => m.get(&si.to_string()).and_then(Json::as_f64),
        v => v.as_f64(),
    }
}

impl App {
    pub(super) fn run_counts_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "absolute_counts" => self.ac_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn ac_run(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let n = self.session.samples().len();
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => a.iter().map(|v| v.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n && i.fract() == 0.0).map(|i| i as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect::<R<_>>()?,
            None => (0..n).collect(),
        };
        let pops: Vec<Vec<String>> = input.get("populations").and_then(Json::as_arr).ok_or("'populations' is required: a list of population paths, e.g. [[\"Lymphocytes\",\"CD3+\"]]")?.iter().map(|p| path_list(p).ok_or("each population is a list of names".to_string())).collect::<R<_>>()?;
        if pops.is_empty() {
            return Err("'populations' is empty".into());
        }
        let beads = input.get("beads").and_then(path_list);
        let dilution = input.get("dilution").and_then(Json::as_f64).unwrap_or(1.0);
        if !(dilution > 0.0) {
            return Err("dilution must be positive (1 = undiluted)".into());
        }
        let label = |p: &[String]| if p.is_empty() { "All Events".to_string() } else { p.join(" > ") };
        let mut out = match &beads {
            Some(b) => format!("Absolute counts by counting beads ({}): cells/uL = cell events / bead events x beads per test / sample volume (uL){}.\n", label(b), if dilution != 1.0 { format!(" x dilution {dilution}") } else { String::new() }),
            None => format!("Absolute counts by acquired volume: cells/uL = cell events / volume (uL){}; the volume from 'volume_ul' or the $VOL keyword (nL).\n", if dilution != 1.0 { format!(" x dilution {dilution}") } else { String::new() }),
        };
        out.push_str("CV is the Poisson counting error of the events behind each number.\n");
        let mut low_beads = Vec::new();
        let mut rows = 0;
        let mut report = super::assays_view::CountsReport { beads: beads.as_deref().map(label), dilution, samples: Vec::new(), low_beads: Vec::new() };
        let none = |report: &mut super::assays_view::CountsReport, si: usize, name: &str, why: &str| report.samples.push(super::assays_view::CountSample { sample: si, name: name.to_string(), how: String::new(), rows: vec![], none: Some(why.to_string()) });
        for &si in &samples {
            let name = self.session.sample(si).name.clone();
            // the volume of sample acquired: from the fraction of the beads seen, or measured
            let (acquired_ul, denom_events, how) = match &beads {
                Some(b) => {
                    let bt = per_sample(input, "beads_per_test", si).ok_or("'beads_per_test' is required with 'beads' (the number of beads in the tube, from the lot's label)")?;
                    let vol = per_sample(input, "sample_volume_ul", si).ok_or("'sample_volume_ul' is required with 'beads' (uL of sample in the tube)")?;
                    if !(bt > 0.0 && vol > 0.0) {
                        return Err("beads_per_test and sample_volume_ul must be positive".into());
                    }
                    let node = self.node_at(si, b)?;
                    let nb = self.session.count(si, node);
                    if nb == 0 {
                        out.push_str(&format!("  {si} {name}: no events in the bead gate; no count.\n"));
                        none(&mut report, si, &name, "no events in the bead gate; no count");
                        continue;
                    }
                    if nb < 1000 {
                        low_beads.push(format!("{si} ({nb})"));
                    }
                    // the uL of sample behind one event: bead events / beads per test is the fraction of the tube
                    // acquired, so the volume acquired is vol x nb / bt
                    (vol * nb as f64 / bt, Some(nb), format!("{nb} bead events"))
                }
                None => {
                    let vol_ul = match per_sample(input, "volume_ul", si) {
                        Some(v) => v,
                        None => {
                            let s = self.session.sample(si);
                            let kv = s.keywords.iter().find(|(k, _)| k.trim_start_matches('$').eq_ignore_ascii_case("VOL")).and_then(|(_, v)| v.trim().parse::<f64>().ok());
                            match kv {
                                Some(nl) => nl / 1000.0,
                                None => {
                                    out.push_str(&format!("  {si} {name}: no $VOL keyword and no volume_ul; no count.\n"));
                                    none(&mut report, si, &name, "no $VOL keyword and no volume; no count");
                                    continue;
                                }
                            }
                        }
                    };
                    if !(vol_ul > 0.0) {
                        out.push_str(&format!("  {si} {name}: volume {vol_ul} uL is not positive; no count.\n"));
                        none(&mut report, si, &name, &format!("volume {vol_ul} uL is not positive; no count"));
                        continue;
                    }
                    (vol_ul, None, format!("{vol_ul:.2} uL acquired"))
                }
            };
            out.push_str(&format!("  {si} {name} ({how}):\n"));
            let mut cs = super::assays_view::CountSample { sample: si, name: name.clone(), how: how.clone(), rows: vec![], none: None };
            for p in &pops {
                let node = self.node_at(si, p)?;
                let nc = self.session.count(si, node);
                let conc = nc as f64 / acquired_ul * dilution;
                let cv = match denom_events {
                    Some(nb) if nc > 0 => 100.0 * (1.0 / nc as f64 + 1.0 / nb as f64).sqrt(),
                    None if nc > 0 => 100.0 / (nc as f64).sqrt(),
                    _ => f64::INFINITY,
                };
                out.push_str(&format!("    {:<40} {:>8} events  {:>12.1} cells/uL  CV {}\n", label(p), nc, conc, if cv.is_finite() { format!("{cv:.1}%") } else { "-".into() }));
                cs.rows.push(super::assays_view::CountRow { population: label(p), events: nc, per_ul: conc, cv });
                rows += 1;
            }
            report.samples.push(cs);
        }
        if rows == 0 {
            return Err(format!("no count could be made:\n{}", out.trim_end()));
        }
        report.low_beads = low_beads.clone();
        self.assays.counts = Some(report);
        if !low_beads.is_empty() {
            out.push_str(&format!("Fewer than 1000 bead events in sample(s) {}: acquire more beads for a precise count (the bead gate should sit on All Events, not inside a cell gate).\n", low_beads.join(", ")));
        }
        Ok(out.trim_end().to_string())
    }
}
