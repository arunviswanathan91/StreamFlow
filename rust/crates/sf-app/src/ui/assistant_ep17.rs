//! `detection_limits` for AI agents (plan A11): limit of blank, detection and quantitation of a rare population's
//! frequency, after CLSI EP17 (Armbruster & Pry 2008). See `sf_core::ep17` for the formulas.

use super::assistant_tools::{path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;

type R<T> = Result<T, String>;

/// A frequency (a fraction of the parent) as % with enough digits for rare events.
pub(crate) fn pct(f: f64) -> String {
    let v = 100.0 * f;
    if v == 0.0 {
        "0%".into()
    } else if v >= 1.0 {
        format!("{v:.2}%")
    } else {
        let d = (2 - v.log10().floor() as i32).clamp(2, 8) as usize;
        format!("{v:.d$}%")
    }
}

impl App {
    pub(super) fn run_ep17_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "detection_limits" => self.ep_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn ep_samples(&self, v: &Json) -> R<Vec<usize>> {
        let n = self.session.samples().len();
        let one = |x: &Json| -> R<usize> {
            let i = match x {
                Json::Num(f) if *f >= 0.0 && f.fract() == 0.0 => *f as usize,
                Json::Str(s) => self.sample_by_name(s)?,
                _ => return Err("samples are numbers or names".into()),
            };
            if i < n { Ok(i) } else { Err(format!("sample {i} does not exist; samples are numbered 0 to {}", n.saturating_sub(1))) }
        };
        v.as_arr().ok_or("a list of samples is expected")?.iter().map(one).collect()
    }

    fn ep_run(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let path = path_arg(input, "population")?;
        if path.is_empty() {
            return Err("'population' is required: the rare population whose frequency is measured".into());
        }
        let blanks = self.ep_samples(input.get("blanks").ok_or("'blanks' is required: samples without the population (e.g. healthy donors or unstained-for-target tubes)")?)?;
        // low-level samples: a list of replicate groups, or one flat list (one group)
        let low: Vec<Vec<usize>> = match input.get("low") {
            None | Some(Json::Null) => vec![],
            Some(Json::Arr(a)) if a.iter().all(|x| matches!(x, Json::Arr(_))) => a.iter().map(|g| self.ep_samples(g)).collect::<R<_>>()?,
            Some(v) => vec![self.ep_samples(v)?],
        };
        let cv = input.get("cv_target").and_then(Json::as_f64).unwrap_or(20.0);
        let rep = self.limits_report(&path, &blanks, &low, cv)?;
        let (fb, fl, parent, l) = (&rep.blanks, &rep.low, rep.parent, &rep.limits);
        let mut out = format!("Detection limits for {} (% of parent), after CLSI EP17 (Armbruster & Pry 2008):\n", path_text(&path));
        out.push_str(&format!("  Blanks ({}): {}\n", fb.len(), fb.iter().map(|&v| pct(v)).collect::<Vec<_>>().join(", ")));
        out.push_str(&format!(
            "  LoB {} ({}{})\n",
            pct(l.lob),
            l.lob_method,
            if l.lob_method == "parametric" { ": mean + 1.645 SD; with 20 or more blanks the 95th percentile is used instead".to_string() } else { format!(": 95th percentile of the blanks; parametric would be {}", pct(l.lob_parametric)) }
        ));
        match (l.lod, l.sd_low) {
            (Some(lod), Some(sd)) => out.push_str(&format!("  LoD {} (LoB + c_p x SD of the low-level replicates, SD {})\n", pct(lod), pct(sd))),
            _ => out.push_str("  LoD: not computed; give 'low' (replicates of samples with a little of the population, 2 or more per group).\n"),
        }
        match l.loq {
            Some(q) => out.push_str(&format!(
                "  LoQ {} at CV <= {cv}%{}{}\n",
                pct(q),
                l.loq_replicates.map(|r| format!("; replicates reach it at {}", pct(r))).unwrap_or_else(|| if fl.is_empty() { String::new() } else { "; no low-level group reached the CV target".into() }),
                l.loq_counting.zip(parent).map(|(c, p)| format!("; counting alone needs {:.0} events, {} of a parent of {p:.0} events", (100.0 / cv).powi(2), pct(c))).unwrap_or_default()
            )),
            None => out.push_str("  LoQ: not computed.\n"),
        }
        out.push_str("A result below the LoB is 'not detected'; between LoB and LoD 'detected, below the limit of detection'; between LoD and LoQ 'detected, not quantifiable'; at or above the LoQ it can be reported as a number.");
        Ok(out)
    }

    /// `detection_limits`'s numbers: each blank's and low-level replicate's frequency (fractions of the parent),
    /// the median parent count, and EP17's LoB / LoD / LoQ.
    pub(crate) fn limits_report(&mut self, path: &[String], blanks: &[usize], low: &[Vec<usize>], cv: f64) -> R<LimitsReport> {
        let mut parents: Vec<f64> = Vec::new();
        let mut freq = |app: &mut App, si: usize| -> R<f64> {
            let node = app.node_at(si, path)?;
            let (c, p) = app.pct_of_parent(si, node);
            parents.push(if p > 0.0 { 100.0 * c as f64 / p } else { 0.0 });
            // fractions of the parent, the units sf_core::ep17 counts in (its Poisson LoQ is events / parent)
            Ok(p / 100.0)
        };
        let fb: Vec<f64> = blanks.iter().map(|&s| freq(self, s)).collect::<R<_>>()?;
        let fl: Vec<Vec<f64>> = low.iter().map(|g| g.iter().map(|&s| freq(self, s)).collect::<R<Vec<f64>>>()).collect::<R<_>>()?;
        parents.retain(|&p| p > 0.0);
        parents.sort_by(f64::total_cmp);
        let parent = (!parents.is_empty()).then(|| parents[parents.len() / 2]);
        let limits = sf_core::ep17::limits(&fb, &fl, cv, parent)?;
        Ok(LimitsReport { blanks: fb, low: fl, parent, limits })
    }
}

/// `detection_limits`: frequencies are fractions of the parent; `parent` is the median parent count.
#[derive(Debug, Clone)]
pub(crate) struct LimitsReport {
    pub blanks: Vec<f64>,
    pub low: Vec<Vec<f64>>,
    pub parent: Option<f64>,
    pub limits: sf_core::ep17::Limits,
}
