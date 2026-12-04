//! More analysis modules for AI agents: Cross-Sample (population frequencies across samples, their consistency, MFI
//! drift), Classifier (PCA and a random forest on those frequencies), Kinetics (a signal over acquisition time, e.g.
//! calcium flux) and Longitudinal (a statistic across timepoints per subject). Each sets the module's own settings and
//! runs its own code, so the screen shows the same result when the user opens it.

use super::App;
use crate::assist::ToolOutput;
use crate::stats_table::pop_label;
use sf_core::json::Json;

type R<T> = Result<T, String>;

fn text<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn path_of(input: &Json, key: &str) -> Vec<String> {
    input.get(key).and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect()).unwrap_or_default()
}

impl App {
    pub(super) fn run_module_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "cross_sample_matrix" => self.m_cross(input),
            "classify_samples" => self.m_classify(input),
            "run_kinetics" => self.m_kinetics(input),
            "run_longitudinal" => self.m_longitudinal(input),
            "spectral_unmix" => self.m_spectral(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn m_samples(&self, input: &Json) -> R<Vec<usize>> {
        let n = self.session.samples().len();
        if n == 0 {
            return Err("No samples are loaded.".into());
        }
        match input.get("samples").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().map(|v| v.as_f64().filter(|&x| x >= 0.0 && (x as usize) < n && x.fract() == 0.0).map(|x| x as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect(),
            _ => Ok((0..n).collect()),
        }
    }

    /// Group label of every sample: `{"name": [samples]}`, a list of sample group names, or (default) the sample groups.
    fn m_groups(&mut self, input: &Json) -> R<Vec<String>> {
        let n = self.session.samples().len();
        let mut labels = vec![String::new(); n];
        let named: Vec<(String, Vec<usize>)> = match input.get("groups") {
            Some(Json::Obj(m)) => m.iter().map(|(k, v)| Ok((k.clone(), v.as_arr().ok_or(format!("group {k}: a list of sample numbers"))?.iter().map(|x| x.as_f64().filter(|&i| i >= 0.0 && (i as usize) < n).map(|i| i as usize).ok_or(format!("group {k}: samples are numbered 0 to {}", n - 1))).collect::<R<Vec<_>>>()?))).collect::<R<_>>()?,
            Some(Json::Arr(a)) => a.iter().filter_map(Json::as_str).map(|g| (g.to_string(), self.session.member_indices(g))).collect(),
            _ => self.session.groups.iter().map(|g| (g.name.clone(), self.session.member_indices(&g.name))).collect(),
        };
        for (g, members) in named {
            for m in members {
                if m < n && labels[m].is_empty() {
                    labels[m] = g.clone();
                }
            }
        }
        Ok(labels)
    }

    fn m_cross(&mut self, input: &Json) -> R<String> {
        let sel = self.m_samples(input)?;
        let n = self.session.samples().len();
        self.xs.sel = (0..n).map(|i| sel.contains(&i)).collect();
        self.status.clear();
        self.run_cross_sample();
        let m = self.xs.matrix.clone().ok_or_else(|| self.status.clone())?;
        let mut t = format!("Each population as % of all events of each sample ({} samples x {} populations), tab-separated:\npopulation\t{}\n", m.samples.len(), m.populations.len(), m.sample_names.join("\t"));
        for (p, row) in m.populations.iter().zip(&m.freq) {
            t.push_str(&format!("{}\t{}\n", pop_label(p), row.iter().map(|v| if v.is_finite() { format!("{v:.3}") } else { String::new() }).collect::<Vec<_>>().join("\t")));
        }
        t.push_str(&format!("\nConsistency across the samples (CV above {:.0}% is flagged):\n", crate::cross_sample::CV_LIMIT));
        for c in crate::cross_sample::consistency(&m) {
            t.push_str(&format!("  {}: mean {:.3}%, SD {:.3}, CV {:.1}% over {} samples{}\n", pop_label(&c.population), c.mean, c.sd, c.cv, c.n, if c.consistent { "" } else { "  <- inconsistent" }));
        }
        if let Some(p) = input.get("drift_population").and_then(Json::as_arr) {
            let want: Vec<String> = p.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
            let i = m.populations.iter().position(|q| *q == want).ok_or(format!("no population {want:?} in the matrix"))?;
            self.xs.drift_pop = i;
            self.run_drift();
            if let Some((chans, d)) = &self.xs.drift {
                t.push_str(&format!("\nMedian fluorescence of {} per sample (drift across the run):\nchannel\t{}\n", pop_label(&want), m.sample_names.join("\t")));
                // `d` is one row per SAMPLE (each a value per channel); the table is one row per channel
                for (ci, c) in chans.iter().enumerate() {
                    let row: Vec<String> = d.iter().map(|per_sample| per_sample.get(ci).copied().filter(|v| v.is_finite()).map_or(String::new(), |v| format!("{v:.1}"))).collect();
                    t.push_str(&format!("{}\t{}\n", self.session.channel_label(c), row.join("\t")));
                }
            }
        }
        Ok(t)
    }

    fn m_classify(&mut self, input: &Json) -> R<String> {
        let n = self.session.samples().len();
        let labels = self.m_groups(input)?;
        // without a sample list: the grouped samples when groups are given, otherwise every sample but the control
        // tubes (unstained, FMO, single stains): those dominated the PCA's first components
        let explicit = input.get("samples").and_then(Json::as_arr).is_some_and(|a| !a.is_empty());
        let sel: Vec<usize> = if explicit {
            self.m_samples(input)?
        } else if input.get("groups").is_some() {
            (0..n).filter(|&i| !labels[i].is_empty()).collect()
        } else {
            (0..n).filter(|&i| !crate::positivity::is_control_sample(self.session.sample(i))).collect()
        };
        self.cmp.groups.resize(n, String::new());
        for i in 0..n {
            self.cmp.groups[i] = labels[i].clone();
        }
        self.xs.sel = (0..n).map(|i| sel.contains(&i)).collect();
        if let Some(s) = input.get("seed").and_then(Json::as_f64) {
            self.xs.seed = s.max(0.0) as u64;
        }
        self.status.clear();
        // first a matrix, so the populations can be chosen
        self.run_cross_sample();
        if let (Some(m), Some(p)) = (self.xs.matrix.clone(), input.get("populations").and_then(Json::as_arr)) {
            let want: Vec<Vec<String>> = p.iter().map(|q| q.as_arr().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()).collect();
            self.xs.use_pop = m.populations.iter().map(|q| want.contains(q)).collect();
        } else if let Some(m) = self.xs.matrix.clone() {
            // the map's pool ("Map events") is the share of events drawn for the map, not biology
            let pool = crate::embed::MAP_POPULATION;
            self.xs.use_pop = m.populations.iter().map(|q| !q.iter().any(|x| x == pool)).collect();
        }
        self.run_classifier();
        let r = self.xs.class.clone().ok_or_else(|| self.status.clone())?;
        let mut t = format!("{} on {} samples, {} features (population frequencies).\n", r.method, r.n_samples, r.feature_names.len());
        t.push_str(&format!("PCA: PC1 explains {:.1}%, PC2 {:.1}%.\n", 100.0 * r.var_explained.first().copied().unwrap_or(0.0), 100.0 * r.var_explained.get(1).copied().unwrap_or(0.0)));
        t.push_str("Sample scores (PC1, PC2, group):\n");
        for (i, s) in r.sample_names.iter().enumerate() {
            t.push_str(&format!("  {s}: {:.3}, {:.3}, {}\n", r.scores[i].first().copied().unwrap_or(f64::NAN), r.scores[i].get(1).copied().unwrap_or(f64::NAN), r.groups[i].clone().unwrap_or_else(|| "no group".into())));
        }
        t.push_str("Largest loadings (feature: PC1, PC2):\n");
        for &f in &r.top_loading {
            t.push_str(&format!("  {}: {:.3}, {:.3}\n", r.feature_names[f], r.loadings[f].first().copied().unwrap_or(0.0), r.loadings[f].get(1).copied().unwrap_or(0.0)));
        }
        match r.oob_accuracy {
            Some(a) => {
                t.push_str(&format!("Random forest: out-of-bag accuracy {:.0}% (on {} of {} samples). With few samples per group this is a rough guide, not a validated classifier.\n", 100.0 * a, r.oob_counted, r.rf_samples));
                if !r.importance.is_empty() && r.importance.iter().all(|(_, v)| v.abs() < 1e-12) {
                    t.push_str("Population importance: every value is 0 (removing any one population does not change the out-of-bag accuracy: with so few samples the forest does not depend on one population, or several populations carry the same information).\n");
                } else if !r.importance.is_empty() {
                    t.push_str(&format!("Most informative populations (mean accuracy drop): {}.\n", r.importance.iter().map(|(f, v)| format!("{f} {v:.3}")).collect::<Vec<_>>().join(", ")));
                }
            }
            None => t.push_str("No random forest: give the samples groups (at least two, with 2+ samples each) to train one.\n"),
        }
        Ok(t)
    }

    fn m_kinetics(&mut self, input: &Json) -> R<String> {
        let sel = self.m_samples(input)?;
        let n = self.session.samples().len();
        let labels = self.m_groups(input)?;
        self.cmp.groups.resize(n, String::new());
        for i in 0..n {
            self.cmp.groups[i] = labels[i].clone();
        }
        // both channels must name the same channel in EVERY selected sample (never measured on another channel)
        self.cmp.k_channel = self.channel_in_all(&sel, text(input, "channel").ok_or("'channel' is required (the signal, e.g. the calcium dye)")?)?;
        self.cmp.k_time = self.channel_in_all(&sel, text(input, "time_channel").unwrap_or("Time"))?;
        if let Some(b) = input.get("bins").and_then(Json::as_f64) {
            self.cmp.k_bins = (b as usize).clamp(5, 1000);
        }
        self.cmp.restrict = path_of(input, "population");
        self.cmp.k_sel = (0..n).map(|i| sel.contains(&i)).collect();
        self.status.clear();
        self.run_kinetics();
        let k = self.cmp.k_result.as_ref().ok_or_else(|| self.status.clone())?;
        let mut t = format!("Median {} over {} ({} time bins) for {}; mean of the samples' medians per group, with SD:\n", self.session.channel_label(&k.channel), self.cmp.k_time, self.cmp.k_bins, pop_label(&self.cmp.restrict));
        for s in &k.series {
            t.push_str(&format!("\n{} ({} samples)\ntime\tmedian\tSD\n", s.group, s.n_samples));
            for i in 0..s.times.len() {
                t.push_str(&format!("{:.2}\t{}\t{}\n", s.times[i], if s.mfi[i].is_finite() { format!("{:.1}", s.mfi[i]) } else { String::new() }, if s.sd[i].is_finite() { format!("{:.1}", s.sd[i]) } else { String::new() }));
            }
        }
        if !k.skipped.is_empty() {
            t.push_str(&format!("\nSkipped: {}\n", k.skipped.join("; ")));
        }
        Ok(t)
    }

    /// `name` (a channel or marker) resolved in every sample of `samples`; an error names the samples that lack it
    /// or call it something else.
    fn channel_in_all(&self, samples: &[usize], name: &str) -> R<String> {
        let first = *samples.first().ok_or("no samples are chosen")?;
        let ch = self.channel_arg(first, name)?;
        let bad: Vec<String> = samples
            .iter()
            .filter_map(|&si| match self.channel_arg(si, name) {
                Ok(c) if c == ch => None,
                Ok(c) => Some(format!("sample {si} ({}) has it as {c}", self.session.sample(si).name)),
                Err(_) => Some(format!("sample {si} ({}) has no such channel", self.session.sample(si).name)),
            })
            .collect();
        if !bad.is_empty() {
            return Err(format!("\"{name}\" is {ch} in sample {first} but {}; choose the samples that share it", bad.join("; ")));
        }
        Ok(ch)
    }

    fn m_longitudinal(&mut self, input: &Json) -> R<String> {
        let n = self.session.samples().len();
        if n == 0 {
            return Err("No samples are loaded.".into());
        }
        let rows = input.get("timepoints").and_then(Json::as_arr).ok_or("'timepoints' is required: [{sample, subject, time}, ...]")?;
        self.long.assigns = vec![Default::default(); n];
        for r in rows {
            let si = r.get("sample").and_then(Json::as_f64).filter(|&x| x >= 0.0 && (x as usize) < n).map(|x| x as usize).ok_or(format!("every timepoint needs a sample number 0 to {}", n - 1))?;
            let subject = text(r, "subject").ok_or("every timepoint needs a subject")?.to_string();
            let time = r.get("time").and_then(|v| v.as_f64().map(|f| f.to_string()).or_else(|| v.as_str().map(str::to_string))).ok_or("every timepoint needs a numeric time")?;
            self.long.assigns[si] = crate::longitudinal::Assign { subject, time };
        }
        self.long.path = path_of(input, "population");
        self.long.metric = super::assistant_tools::parse_metric(text(input, "metric").unwrap_or("pct_total"))?;
        if self.long.metric.needs_channel() {
            let assigned: Vec<usize> = (0..n).filter(|&i| !self.long.assigns[i].subject.is_empty()).collect();
            let assigned = if assigned.is_empty() { vec![0] } else { assigned };
            self.long.channel = self.channel_in_all(&assigned, text(input, "channel").ok_or("this metric needs a 'channel'")?)?;
        }
        self.status.clear();
        self.run_longitudinal();
        let (series, notes, what) = self.long.result.clone().ok_or_else(|| self.status.clone())?;
        if series.is_empty() {
            return Err(self.status.clone());
        }
        let mut t = format!("{what} of {} by subject and timepoint (tab-separated):\n", pop_label(&self.long.path));
        t.push_str(&crate::longitudinal::series_text(&series, &what));
        if !notes.is_empty() {
            t.push_str(&format!("Notes: {}\n", notes.join("; ")));
        }
        Ok(t)
    }

    /// Spectral unmixing: signatures from single-stain controls (and an unstained tube for autofluorescence), their
    /// quality, then the samples unmixed into Unmix- channels.
    fn m_spectral(&mut self, input: &Json) -> R<String> {
        use super::spectral_view::Assign;
        let n = self.session.samples().len();
        if n == 0 {
            return Err("No samples are loaded.".into());
        }
        self.spectral_guess_roles();
        if let Some(c) = input.get("controls").and_then(Json::as_arr) {
            if !c.is_empty() {
                self.spec.roles = vec![Assign::None; n];
                for r in c {
                    let si = r.get("sample").and_then(Json::as_f64).filter(|&x| x >= 0.0 && (x as usize) < n).map(|x| x as usize).ok_or(format!("every control needs a sample number 0 to {}", n - 1))?;
                    self.spec.roles[si] = Assign::Single(text(r, "dye").ok_or("every control needs its dye")?.to_string());
                }
            }
        }
        if let Some(u) = input.get("unstained") {
            for r in self.spec.roles.iter_mut().filter(|r| **r == Assign::Unstained) {
                *r = Assign::None;
            }
            if let Some(si) = u.as_f64().filter(|&x| x >= 0.0 && (x as usize) < n) {
                self.spec.roles[si as usize] = Assign::Unstained;
            }
        }
        self.spec.method = match text(input, "method").unwrap_or("wls") {
            "ols" => sf_core::spectral::Method::Ols,
            "wls" => sf_core::spectral::Method::Wls,
            "nnls" => sf_core::spectral::Method::Nnls,
            m => return Err(format!("method must be ols, wls or nnls, not '{m}'")),
        };
        self.spec.sig = match text(input, "signature").unwrap_or("medians") {
            "medians" => crate::spectral_app::SigMethod::Medians,
            "slope" => crate::spectral_app::SigMethod::Slope,
            "brightest" => crate::spectral_app::SigMethod::Brightest,
            m => return Err(format!("signature must be medians, slope or brightest, not '{m}'")),
        };
        if let Some(b) = input.get("autofluorescence").and_then(Json::as_bool) {
            self.spec.use_af = b;
        }
        self.spectral_build()?;
        let m = self.spec.model.clone().unwrap();
        let mut t = format!("Signatures of {} dyes over {} detectors; condition number {:.1} (lower is better; above ~10 the panel amplifies noise).\n", m.f(), m.d(), m.qc.condition);
        for (k, i) in m.infos.iter().enumerate() {
            t.push_str(&format!("  {}: from {}, peak {}, {} positive / {} negative events{}, collinearity {:.2}{}; {}\n", i.fluor, i.sample, i.peak_detector, i.n_pos, i.n_neg, if i.n_saturated > 0 { format!(", {} saturated", i.n_saturated) } else { String::new() }, m.qc.collinearity.get(k).copied().unwrap_or(f64::NAN), i.crosstalk.map(|c| format!(", crosstalk {c:.1}%")).unwrap_or_default(), i.method));
        }
        let f = m.f();
        let mut similar = Vec::new();
        for a in 0..f {
            for b in a + 1..f {
                let c = m.qc.cosine[a * f + b];
                if c > 0.9 {
                    similar.push(format!("{} / {} {c:.2}", m.fluors[a], m.fluors[b]));
                }
            }
        }
        if !similar.is_empty() {
            t.push_str(&format!("Very similar signatures (cosine > 0.9, hard to separate): {}.\n", similar.join(", ")));
        }
        if !m.rejected.is_empty() {
            t.push_str(&format!("Controls not used: {}.\n", m.rejected.join("; ")));
        }
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => a.iter().filter_map(|v| v.as_f64()).filter(|&x| x >= 0.0 && (x as usize) < n).map(|x| x as usize).collect(),
            None => (0..n).filter(|&i| self.spec.roles[i] == Assign::None).collect(),
        };
        if samples.is_empty() {
            t.push_str("No samples to unmix (give 'samples').");
            return Ok(t);
        }
        self.spectral_unmix(&samples);
        t.push_str(&format!("{}\n", self.status));
        for l in &self.spec.log {
            t.push_str(&format!("  {l}\n"));
        }
        t.push_str("Gate and analyse on the Unmix- channels (view_plot, create_gate, run_dim_reduction use them like any other).");
        Ok(t)
    }
}
