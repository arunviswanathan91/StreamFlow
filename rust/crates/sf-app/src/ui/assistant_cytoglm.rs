//! `conditional_markers` for AI agents: which markers of one cell type tell two conditions apart, each given all
//! the others, with subjects (donors) as the unit of evidence. The bootstrapped-GLM strategy of CytoGLMM (Seiler et
//! al. 2021); see `sf_core::cytoglm` for the model, the bootstrap and its small-sample correction.

use super::assistant_tools::{path_arg, path_text};
use super::diff_view::{CgReport, CgRow};
use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_core::rng::Rng;

type R<T> = Result<T, String>;

impl App {
    pub(super) fn run_cytoglm_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "conditional_markers" => self.cg_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn cg_run(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let groups = self.parse_groups(input, 2)?;
        if groups.len() != 2 {
            return Err("give exactly two groups; the first is the reference (a positive effect is higher in the second)".into());
        }
        let path = path_arg(input, "population")?;
        let first = groups[0].1.first().copied().ok_or("the first group is empty")?;
        let chans: Vec<String> = match input.get("markers").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().map(|m| self.find_channel(first, m.as_str().unwrap_or_default())).collect::<R<_>>()?,
            _ => self.session.sample(first).channels.iter().filter(|c| self.session.marker(c).is_some()).cloned().collect(),
        };
        if chans.is_empty() {
            return Err("no markers: name them in 'markers' or set the panel's marker names (set_panel)".into());
        }
        let cofactor = input.get("cofactor").and_then(Json::as_f64).unwrap_or(150.0);
        if cofactor.is_nan() || cofactor <= 0.0 {
            return Err("the cofactor must be above 0 (150 for flow, 5 for mass cytometry)".into());
        }
        let per = input.get("cells_per_sample").and_then(Json::as_f64).map_or(1000, |v| (v as usize).clamp(50, 20_000));
        let boots = input.get("bootstrap").and_then(Json::as_f64).map_or(300, |v| (v as usize).clamp(50, 5000));
        let seed = input.get("seed").and_then(Json::as_f64).map_or(1, |v| v as u64);
        // subjects: {"sample (number or name)": "donor"}; a sample not named is its own subject
        let mut subject_of: std::collections::BTreeMap<usize, String> = Default::default();
        if let Some(Json::Obj(m)) = input.get("subjects") {
            for (k, v) in m.iter() {
                let si = self.sample_by_name(k)?;
                let id = match v {
                    Json::Str(s) => s.clone(),
                    Json::Num(f) => format!("{f}"),
                    _ => return Err(format!("subject of sample {k} must be a name or number")),
                };
                subject_of.insert(si, id);
            }
        }
        let mut ids: Vec<String> = Vec::new();
        let (mut x, mut y, mut subj) = (Vec::new(), Vec::new(), Vec::new());
        let p = chans.len();
        let mut per_sample = Vec::new();
        for (g, (_, members)) in groups.iter().enumerate() {
            for &si in members {
                let node = self.node_at(si, &path)?;
                let cols: Vec<Vec<f64>> = chans.iter().map(|c| self.session.population_values(si, node, c)).collect::<R<_>>()?;
                let n = cols[0].len();
                let mut idx: Vec<usize> = (0..n).filter(|&i| cols.iter().all(|c| c[i].is_finite())).collect();
                if idx.len() < 20 {
                    return Err(format!("sample {si} ({}) has {} event(s) in {}; at least 20 are needed", self.session.sample(si).name, idx.len(), path_text(&path)));
                }
                // a seeded subset, the same for the same seed
                let mut rng = Rng::new(seed ^ (si as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                let take = per.min(idx.len());
                for i in 0..take {
                    let j = i + rng.below(idx.len() - i);
                    idx.swap(i, j);
                }
                idx.truncate(take);
                let sid = subject_of.get(&si).cloned().unwrap_or_else(|| format!("sample {si}"));
                let s = match ids.iter().position(|v| *v == sid) {
                    Some(k) => k,
                    None => {
                        ids.push(sid);
                        ids.len() - 1
                    }
                };
                for &i in &idx {
                    for c in &cols {
                        x.push((c[i] / cofactor).asinh());
                    }
                    y.push(g as f64);
                    subj.push(s);
                }
                per_sample.push(take);
            }
        }
        let res = sf_core::cytoglm::cytoglm(&x, y.len(), p, &y, &subj, boots, seed)?;
        let mut order: Vec<usize> = (0..p).collect();
        order.sort_by(|&a, &b| res.effects[a].p.total_cmp(&res.effects[b].p));
        let alpha = input.get("alpha").and_then(Json::as_f64).unwrap_or(0.05);
        let hits = res.effects.iter().filter(|e| e.q < alpha).count();
        let mut out = format!(
            "Conditional marker analysis in {} ({} vs {}): logistic regression of the condition on all {p} markers at once (arcsinh, cofactor {cofactor}), {} cells from {} sample(s) of {} subject(s); two-stage bootstrap (subjects, then their cells; {} refits), SE corrected for few subjects with t({}) (Seiler et al. 2021, doi:10.1186/s12859-021-04067-x).\n{hits} marker(s) at q < {alpha}. Effect = change in log-odds of {} per SD of the marker, given the other markers:\n",
            path_text(&path),
            groups[1].0,
            groups[0].0,
            res.n_cells,
            per_sample.len(),
            res.n_subjects,
            res.boots,
            res.df,
            groups[1].0
        );
        let report = CgReport {
            population: path_text(&path),
            reference: groups[0].0.clone(),
            other: groups[1].0.clone(),
            alpha,
            cells: res.n_cells,
            subjects: res.n_subjects,
            rows: order.iter().map(|&j| { let e = &res.effects[j]; CgRow { marker: self.session.channel_label(&chans[j]), beta: e.beta, lo: e.lo, hi: e.hi, p: e.p, q: e.q } }).collect(),
        };
        self.cmp.diff.cg = Some(report);
        for &j in &order {
            let e = &res.effects[j];
            out.push_str(&format!(
                "  {}: {:+.3} (95% {:+.3} to {:+.3}), p {}, q {}{}\n",
                self.session.channel_label(&chans[j]),
                e.beta,
                e.lo,
                e.hi,
                fmt_p(e.p),
                fmt_p(e.q),
                if e.q < alpha { if e.beta > 0.0 { "  higher in ".to_string() + &groups[1].0 } else { "  lower in ".to_string() + &groups[1].0 } } else { String::new() }
            ));
        }
        if let Some(&j) = order.first() {
            let e = &res.effects[j];
            if e.naive_se > 0.0 {
                out.push_str(&format!("Counting every cell as independent would give {} an interval {:.0} times narrower; the subjects are the evidence.\n", self.session.channel_label(&chans[j]), (e.hi - e.lo) / (2.0 * 1.96 * e.naive_se)));
            }
        }
        if res.failed > 0 {
            out.push_str(&format!("{} bootstrap refit(s) did not converge and were left out.\n", res.failed));
        }
        if res.n_subjects < 10 {
            out.push_str("Few subjects: treat these as leads. Unpaired designs especially need many subjects (Seiler et al. 2021).");
        }
        Ok(out.trim_end().to_string())
    }
}

fn fmt_p(p: f64) -> String {
    if p < 1e-4 { format!("{p:.1e}") } else { format!("{p:.4}") }
}
