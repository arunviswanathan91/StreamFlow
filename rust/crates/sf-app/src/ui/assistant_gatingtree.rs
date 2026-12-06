//! `gating_tree` for AI agents (plan G3): marker positivity paths whose frequency sets one group of samples apart
//! from another (Ono 2025, Gating Tree; see `sf_core::gatingtree`), and, on request, one path as nested 1-D gates
//! in every sample, so the finding is a gating strategy at once.

use super::assistant_tools::{path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_gating::Gate;

type R<T> = Result<T, String>;

impl App {
    pub(super) fn run_gatingtree_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "gating_tree" => self.gt_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn gt_run(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let groups = self.parse_groups(input, 2)?;
        if groups.len() != 2 {
            return Err("give exactly two groups; the first is the control (enrichment is second over first)".into());
        }
        let path = path_arg(input, "population")?;
        let samples: Vec<usize> = groups.iter().flat_map(|g| g.1.iter().copied()).collect();
        let exp: Vec<bool> = groups.iter().enumerate().flat_map(|(g, (_, m))| m.iter().map(move |_| g == 1)).collect();
        let first = samples[0];
        let chans: Vec<String> = match input.get("markers").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().map(|m| self.find_channel(first, m.as_str().unwrap_or_default())).collect::<R<_>>()?,
            _ => self.session.sample(first).channels.iter().filter(|c| self.session.marker(c).is_some()).cloned().collect(),
        };
        if chans.is_empty() || chans.len() > 64 {
            return Err("give 1 to 64 markers in 'markers', or name the panel's markers (set_panel)".into());
        }
        let label = |app: &App, c: &str| app.session.marker(c).map(|m| m.to_string()).unwrap_or_else(|| c.to_string());
        // every sample's population values, per channel
        let mut vals: Vec<Vec<Vec<f64>>> = Vec::with_capacity(samples.len());
        for &si in &samples {
            let node = self.node_at(si, &path)?;
            vals.push(chans.iter().map(|c| self.session.population_values(si, node, c)).collect::<R<_>>()?);
        }
        // one threshold per marker: given, else the channel's FMO level, else the valley of the pooled events
        let given = input.get("thresholds");
        let mut thresholds = Vec::with_capacity(chans.len());
        let mut how = Vec::with_capacity(chans.len());
        let mut spans = Vec::with_capacity(chans.len());
        for (k, c) in chans.iter().enumerate() {
            let tx = self.scale_of(first, c).build()?;
            let pooled: Vec<f64> = vals.iter().flat_map(|v| v[k].iter().step_by((v[k].len() / 20_000).max(1))).map(|&a| tx.forward(a)).filter(|a| a.is_finite()).collect();
            let fin_lo = sf_core::stats::percentile(&pooled, 0.1);
            let fin_hi = sf_core::stats::percentile(&pooled, 99.9);
            let pad = 0.05 * (fin_hi - fin_lo).max(1e-9);
            spans.push((fin_lo - pad, fin_hi + pad, tx));
            let explicit = given.and_then(|g| g.get(c).or_else(|| self.session.marker(c).and_then(|m| g.get(&m)))).and_then(Json::as_f64);
            let (t, src) = match (explicit, self.session.fmo(c)) {
                (Some(t), _) => (t, "given".to_string()),
                (None, Some(f)) => (f.level, format!("FMO level ({})", f.source)),
                (None, None) => {
                    let v = sf_core::wand::valley_1d(&pooled, fin_lo - pad, fin_hi + pad)?;
                    (spans[k].2.inverse(v.threshold), if v.peaks.is_some() { "valley of the pooled events".to_string() } else { "Otsu (one peak; check it)".to_string() })
                }
            };
            thresholds.push(t);
            how.push(format!("{} > {} ({src})", label(self, c), super::assistant_tools::fmt_val(t)));
        }
        let (mut bits, mut sample, mut totals) = (Vec::new(), Vec::new(), Vec::new());
        for (s, v) in vals.iter().enumerate() {
            let n = v[0].len();
            totals.push(n as f64);
            #[allow(clippy::needless_range_loop)]
            for i in 0..n {
                let mut b = 0u64;
                for (k, t) in thresholds.iter().enumerate() {
                    if v[k][i] > *t {
                        b |= 1 << k;
                    }
                }
                bits.push(b);
                sample.push(s);
            }
        }
        let mut opt = sf_core::gatingtree::Options::default();
        if let Some(d) = input.get("max_depth").and_then(Json::as_f64) {
            opt.max_depth = (d as usize).clamp(1, 6);
        }
        if let Some(m) = input.get("min_events").and_then(Json::as_f64) {
            opt.min_events = (m as usize).max(1);
        }
        let t = sf_core::gatingtree::gating_tree(&bits, &sample, &totals, &exp, chans.len(), &opt)?;
        let state_text = |app: &App, st: &[(usize, bool)]| st.iter().map(|(k, p)| format!("{}{}", label(app, &chans[*k]), if *p { "+" } else { "-" })).collect::<Vec<_>>().join(" ");
        let top = input.get("top").and_then(Json::as_f64).map_or(15, |v| (v as usize).max(1));
        let mut out = format!(
            "Gating Tree on {} ({} vs {}; Ono 2025, doi:10.1002/cyto.a.24948): {} node(s) searched, depth up to {}, baseline entropy {:.3}{}.\nThresholds: {}.\n",
            path_text(&path),
            groups[1].0,
            groups[0].0,
            t.nodes,
            opt.max_depth,
            t.baseline_entropy,
            if t.capped { " (node cap reached: raise min_events or lower max_depth)" } else { "" },
            how.join("; ")
        );
        if t.rows.is_empty() {
            out.push_str("No path passes (entropy <= 0.9, enrichment >= 0.1, mean share > 0.1%): no combination of these markers sets the groups apart.");
            return Ok(out);
        }
        out.push_str(&format!("{} path(s), highest enrichment first (E = log2 of {} over {}; H 0 = the frequency sorts every sample into its group):\n", t.rows.len(), groups[1].0, groups[0].0));
        for (i, r) in t.rows.iter().take(top).enumerate() {
            out.push_str(&format!(
                "  {}. {}: E {:+.2}, H {:.3}, {:.2}% vs {:.2}% of {}, p {:.4}, q {:.4}\n",
                i + 1,
                state_text(self, &r.states),
                r.enrichment,
                r.entropy,
                100.0 * r.mean_ctrl,
                100.0 * r.mean_exp,
                path_text(&path),
                r.p,
                r.q
            ));
        }
        if let Some(k) = input.get("apply").and_then(Json::as_f64) {
            let k = k as usize;
            let row = t.rows.get(k.wrapping_sub(1)).ok_or_else(|| format!("'apply' is a row number from 1 to {}", t.rows.len()))?.clone();
            let final_name = input.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| state_text(self, &row.states));
            let mut chain = Vec::new();
            for (step, &(m, pos)) in row.states.iter().enumerate() {
                let (lo, hi, tx) = &spans[m];
                let far = 10.0 * (hi - lo);
                let td = tx.forward(thresholds[m]);
                let (a, b) = if pos { (td, hi + far) } else { (lo - far, td) };
                let g = Gate::interval(&chans[m], a, b).map_err(|e| e.to_string())?.with_scales(self.scale_of(first, &chans[m]), sf_core::scale::ScaleSpec::Identity);
                let name = if step + 1 == row.states.len() { final_name.clone() } else { state_text(self, &row.states[..=step]) };
                chain.push((name, g));
            }
            let mut done = Vec::new();
            for &si in &samples {
                let parent = self.node_at(si, &path)?;
                let saved = std::mem::replace(&mut self.session.draw_target, crate::session::DrawTarget::ThisSample);
                let made = self.session.paste_gate_chain(si, parent, &chain);
                self.session.draw_target = saved;
                if let Some(&last) = made?.last() {
                    done.push(format!("{si}: {}", self.session.count(si, last)));
                }
            }
            out.push_str(&format!("Added path {k} as {} nested 1-D gate(s) ending in \"{final_name}\" under {} in {} sample(s); events: {}. One undo step per sample.", chain.len(), path_text(&path), done.len(), done.join(", ")));
            self.status = format!("AI agent added Gating Tree path {k} as gates.");
        } else {
            out.push_str("Nothing was changed: pass apply with a row number to add that path as gates in every sample.");
        }
        Ok(out)
    }
}
