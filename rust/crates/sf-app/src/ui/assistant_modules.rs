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
            "compare_unmixing" => self.m_compare_unmixing(input),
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
            Some(Json::Arr(a)) => a.iter().map(|g| self.one_group(g)).collect::<R<_>>()?,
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
        // the response of each sample in numbers (sf_core::kinetics): stimulus from the longest pause in acquisition
        let stim = input.get("stimulus_time").and_then(Json::as_f64);
        let (chan, time_ch, bins, restrict) = (self.cmp.k_channel.clone(), self.cmp.k_time.clone(), self.cmp.k_bins, self.cmp.restrict.clone());
        t.push_str(&format!(
            "\nResponse per sample ({}; baseline = median before it; curve = bin medians after it; % responding = events after it above the baseline's 95th percentile, 5% by chance):\nsample\tstimulus\tbaseline\tpeak\tfold\ttime to peak\thalf-max time\tAUC\t% responding\n",
            if stim.is_some() { "stimulus at the time given" } else { "stimulus = the longest pause in acquisition when it stands out, else none and the first 10% of the run is the baseline" }
        ));
        for &si in &sel {
            let name = self.session.sample(si).name.clone();
            let row = (|| -> R<String> {
                let node = self.node_at(si, &restrict)?;
                let tv = self.session.population_values(si, node, &time_ch)?;
                let vv = self.session.population_values(si, node, &chan)?;
                let k = sf_core::kinetics::kinetics(&tv, &vv, bins, stim)?;
                let f = |v: f64| if v.is_finite() { format!("{v:.2}") } else { "-".into() };
                let from = match k.stimulus_from.as_str() {
                    "pause" => format!(" (pause {:.1})", k.pause),
                    "given" => " (given)".into(),
                    _ => " (none found)".into(),
                };
                Ok(format!("{si} {name}\t{}{from}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.1}\n", f(k.stimulus), f(k.baseline), f(k.peak), f(k.fold), f(k.time_to_peak), f(k.half_max_time), f(k.auc), k.pct_responding))
            })();
            t.push_str(&row.unwrap_or_else(|e| format!("{si} {name}\t{e}\n")));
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
    /// The control table for a spectral command: guessed from file names, then `controls` / `unstained` if given.
    pub(super) fn spectral_roles(&mut self, input: &Json) -> R<()> {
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
        self.spec.population = super::assistant_tools::path_arg(input, "population")?;
        self.spec.sig = match text(input, "signature").unwrap_or("medians") {
            "medians" => crate::spectral_app::SigMethod::Medians,
            "slope" => crate::spectral_app::SigMethod::Slope,
            "brightest" => crate::spectral_app::SigMethod::Brightest,
            "af_matched" => crate::spectral_app::SigMethod::AfMatched,
            m => return Err(format!("signature must be medians, slope, brightest or af_matched, not '{m}'")),
        };
        Ok(())
    }

    fn m_spectral(&mut self, input: &Json) -> R<String> {
        use super::spectral_view::Assign;
        self.spectral_roles(input)?;
        let n = self.session.samples().len();
        let truols = text(input, "method") == Some("truols");
        self.spec.method = match text(input, "method").unwrap_or("wls") {
            "ols" | "truols" => sf_core::spectral::Method::Ols,
            "wls" => sf_core::spectral::Method::Wls,
            "nnls" => sf_core::spectral::Method::Nnls,
            m => return Err(format!("method must be wls, ols, nnls or truols, not '{m}'")),
        };
        if truols && input.get("autofluorescence").and_then(Json::as_bool) == Some(true) {
            return Err("TRU-OLS is run here without per-cell autofluorescence (the unstained tube sets the cutoffs and is still subtracted from every signature); leave autofluorescence out".into());
        }
        if truols {
            self.spec.use_af = false;
        }
        if let Some(b) = input.get("autofluorescence").and_then(Json::as_bool) {
            self.spec.use_af = b;
        }
        let mut af_note = String::new();
        match input.get("af_signatures") {
            Some(v) if v.as_str() == Some("auto") => {
                let u = self.spec.roles.iter().position(|r| *r == Assign::Unstained).ok_or("af_signatures auto needs an unstained tube (give 'unstained')")?;
                let first = self.spec.roles.iter().position(|r| matches!(r, Assign::Single(_))).ok_or("no single-stain control")?;
                let detectors = crate::spectral_app::spectral_detectors(self.session.sample(first));
                let only = self.spectral_cells()?;
                let c = crate::spectral_app::auto_af_count(&self.session, u, &detectors, 42, &only)?;
                self.spec.af_k = c.k;
                af_note = format!("Autofluorescence: {} signature(s), chosen from the unstained tube (unexplained energy with 1, 2, ... signatures: {}).
", c.k, crate::spectral_app::misfit_text(&c));
            }
            Some(v) => match v.as_f64() {
                Some(k) if (1.0..=12.0).contains(&k) && k.fract() == 0.0 => self.spec.af_k = k as usize,
                _ => return Err("af_signatures is a whole number 1 to 12, or \"auto\"".into()),
            },
            None => {}
        }
        self.spectral_build()?;
        let m = self.spec.model.clone().unwrap();
        let mut t = format!("Signatures of {} dyes over {} detectors; condition number {:.1} (lower is better; above ~10 the panel amplifies noise).\n", m.f(), m.d(), m.qc.condition);
        if !self.spec.population.is_empty() {
            t.push_str(&format!("The controls were read on {}.\n", self.spec.population.join(" > ")));
        }
        t.push_str(&af_note);
        for (k, i) in m.infos.iter().enumerate() {
            t.push_str(&format!("  {}: from {}, peak {}, {} positive / {} negative events{}, collinearity {:.2}{}; {}\n", i.fluor, i.sample, i.peak_detector, i.n_pos, i.n_neg, if i.n_saturated > 0 { format!(", {} saturated", i.n_saturated) } else { String::new() }, m.qc.collinearity.get(k).copied().unwrap_or(f64::NAN), i.crosstalk.map(|c| format!(", crosstalk {c:.1}%")).unwrap_or_default() + &i.brightness_cosine.map(|c| format!(", dim/bright cosine {c:.3}")).unwrap_or_default(), i.method));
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
        let uneven: Vec<String> = m.infos.iter().filter_map(|i| i.brightness_cosine.filter(|&c| c < 0.98).map(|c| format!("{} {c:.3}", i.fluor))).collect();
        if !uneven.is_empty() {
            t.push_str(&format!("Spectrum changes with brightness (cosine between the dimmest and brightest third of positives below 0.98): {}. Such a control is not one spectrum: a tandem dye breaking down, dim positives whose own autofluorescence is a large part of their signal (the dim third then shows the cells' autofluorescence in the other detectors), or more than one dye or cell type in the tube; its signature is an average, and unmixing will leave the difference as spread. Check the control (fresh tandem from the samples' lot, brighter staining, beads, or the brightest-events signature).\n", uneven.join(", ")));
        }
        t.push_str(&panel_diagnostics_text(&m));
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => a.iter().filter_map(|v| v.as_f64()).filter(|&x| x >= 0.0 && (x as usize) < n).map(|x| x as usize).collect(),
            None => (0..n).filter(|&i| self.spec.roles[i] == Assign::None).collect(),
        };
        if samples.is_empty() {
            t.push_str("No samples to unmix (give 'samples').");
            return Ok(t);
        }
        if truols {
            // TRU-OLS: cutoffs from the unstained tube, then every event with only the dyes it carries
            let reference = self.spec.roles.iter().position(|r| *r == Assign::Unstained).ok_or("TRU-OLS needs an unstained tube (give 'unstained'): its cutoffs say how much of each dye noise alone produces")?;
            let only = self.spectral_cells()?;
            let cut = crate::spectral_app::truols_cutoffs(&self.session, reference, &m, 99.5, &only)?;
            t.push_str(&format!(
                "TRU-OLS (Kmet & Novo 2025): a dye counts as present on an event only above the 99.5th percentile of its amount in the unstained tube ({} events): {}.\n",
                cut.n_reference,
                m.fluors.iter().zip(&cut.cutoff).map(|(f, c)| format!("{f} {}", super::assistant_tools::fmt_val(*c))).collect::<Vec<_>>().join(", ")
            ));
            let mut done = Vec::new();
            for &i in &samples {
                match crate::spectral_app::unmix_sample_truols(&mut self.session, i, &m, &cut) {
                    Ok((r, sum)) => {
                        done.push(i);
                        let dropped: Vec<String> = m.fluors.iter().zip(&sum.dropped_fraction).map(|(f, p)| format!("{f} {:.0}%", 100.0 * p)).collect();
                        t.push_str(&format!("  {}: {} events, median residual {:.1}; {:.1} dyes kept per event on average; judged absent: {}\n", r.sample, r.n_events, r.median_residual, sum.mean_relevant, dropped.join(", ")));
                        if i == reference {
                            t.push_str("    (the reference tube: about 99.5% of its events are below every cutoff by construction)\n");
                        } else {
                            for note in &sum.notes {
                                let mut named = note.clone();
                                for (k, f) in m.fluors.iter().enumerate().rev() {
                                    named = named.replace(&format!("Dye {k} "), &format!("{f} "));
                                }
                                t.push_str(&format!("    note: {named}\n"));
                            }
                        }
                    }
                    Err(e) => t.push_str(&format!("  {}: {e}\n", self.session.sample(i).name)),
                }
            }
            if let Some(&first) = done.first() {
                let _ = self.open_unmixed_plot(first, false);
            }
            self.spec.done = done;
            t.push_str("A dye judged absent is reported as exactly 0, so negative populations show a spike at 0, and a dim population close to its cutoff can be cut. Gate and analyse on the Unmix- channels.");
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

    /// `compare_unmixing`: every unmixing model on the control tubes, judged by how tightly each keeps a dye at zero
    /// on events that do not carry it (`sf_core::spectral_compare`). Changes no sample.
    fn m_compare_unmixing(&mut self, input: &Json) -> R<String> {
        use super::spectral_view::Assign;
        use sf_core::spectral_compare::{compare_unmixing, thin, Model, Tube};
        self.spectral_roles(input)?;
        let n = self.session.samples().len();
        let refs: Vec<crate::spectral_app::Reference> = (0..n).filter_map(|i| if let Assign::Single(l) = &self.spec.roles[i] { Some(crate::spectral_app::Reference { sample: i, label: l.clone() }) } else { None }).collect();
        if refs.len() < 2 {
            return Err("name at least two single-stain controls ('controls', or file names such as 'FITC alone.fcs')".into());
        }
        let unstained = (0..n).find(|&i| self.spec.roles[i] == Assign::Unstained);
        let detectors = crate::spectral_app::spectral_detectors(self.session.sample(refs[0].sample));
        let only = self.spectral_cells()?;
        let mut af_note = String::new();
        let af_k = match (input.get("af_signatures").and_then(Json::as_f64), unstained) {
            (Some(k), _) => k.clamp(1.0, 12.0) as usize,
            (None, Some(u)) => match crate::spectral_app::auto_af_count(&self.session, u, &detectors, 42, &only) {
                Ok(c) => {
                    af_note = format!("Autofluorescence: {} signature(s), chosen from the unstained tube (unexplained energy with 1, 2, ... signatures: {}; one more is added only while it removes at least 10% of what is left).
", c.k, crate::spectral_app::misfit_text(&c));
                    c.k
                }
                Err(e) => {
                    af_note = format!("Autofluorescence: could not choose the number of signatures ({e}); using {}.
", self.spec.af_k.max(1));
                    self.spec.af_k.max(1)
                }
            },
            (None, None) => 0,
        };
        let model = crate::spectral_app::build_model_with(&self.session, &refs, unstained, &detectors, if unstained.is_some() { af_k } else { 0 }, 42, self.spec.sig, &only)?;
        let (d, f) = (model.d(), model.f());
        let max_events = input.get("max_events").and_then(Json::as_f64).map(|v| v.clamp(200.0, 50_000.0) as usize).unwrap_or(3000);
        // the tubes: the unstained one (no dye) and every control whose signature was kept (only its own dye)
        let mut tubes_data: Vec<(String, Vec<f64>, usize, Vec<bool>)> = Vec::new();
        if let Some(u) = unstained {
            let s = self.session.sample(u);
            let ev = crate::spectral_app::detector_matrix_of(s, &model.detectors, only.get(&u))?;
            let (t, k) = thin(&ev, ev.len() / d, d, max_events);
            tubes_data.push((s.name.clone(), t, k, vec![true; f]));
        }
        for r in &refs {
            let Some(k) = model.fluors.iter().position(|x| *x == r.label) else { continue };
            let s = self.session.sample(r.sample);
            let ev = crate::spectral_app::detector_matrix_of(s, &model.detectors, only.get(&r.sample))?;
            let (t, nk) = thin(&ev, ev.len() / d, d, max_events);
            tubes_data.push((s.name.clone(), t, nk, (0..f).map(|j| j != k).collect()));
        }
        let tubes: Vec<Tube> = tubes_data.iter().map(|(_, e, k, a)| Tube { events: e, n: *k, absent: a.clone() }).collect();
        let mut models: Vec<Model> = Model::ALL.to_vec();
        let mut skipped = Vec::new();
        if !model.af_possible() {
            models.retain(|m| !m.uses_af());
            skipped.push(if unstained.is_none() {
                "the autofluorescence models (no unstained tube to learn autofluorescence from: give 'unstained')".to_string()
            } else {
                format!("the autofluorescence models ({f} dyes already use all {d} detectors, so autofluorescence would be one unknown too many)")
            });
        }
        let lib = model.af_library.as_ref().map(|(l, c)| (l.as_slice(), c.len()));
        let scores = compare_unmixing(&tubes, d, &model.m, f, lib, &models).map_err(|e| e.to_string())?;
        let mut order: Vec<usize> = (0..scores.len()).collect();
        order.sort_by(|&a, &b| scores[a].ratio.total_cmp(&scores[b].ratio));
        let best = order[0];
        let mut t = format!(
            "Unmixing models compared on {} tube(s) ({}; up to {max_events} events each), {f} dyes over {d} detectors. Each model is judged by a dye's unmixed amount on events that do not carry it (should be 0): its spread (robust SD, p84.13 - p50) relative to OLS, geometric mean over dyes; lower is better.\n",
            tubes_data.len(),
            tubes_data.iter().map(|x| x.0.as_str()).collect::<Vec<_>>().join(", ")
        );
        t.push_str(&af_note);
        let fmt = super::assistant_tools::fmt_val;
        // the verdict among models that report negatives as measured; a clipping model is named separately
        let open_best = order.iter().copied().find(|&i| !scores[i].model.clips()).unwrap_or(best);
        let mut report = super::spectral_view::UnmixCompare { tubes: tubes_data.len(), af: af_note.trim().to_string(), ..Default::default() };
        for &i in &order {
            let s = &scores[i];
            let mut flags = Vec::new();
            if s.model.clips() {
                flags.push("cannot go below 0, so its spread is read from a clipped distribution".to_string());
            }
            if s.bright_residual.is_finite() && s.bright_residual > 1.5 {
                flags.push(format!("the brightest events fit {:.1}x worse than under OLS", s.bright_residual));
            }
            if i != best && (s.ratio / scores[best].ratio - 1.0).abs() < 0.03 {
                flags.push("about equal to the best (within 3%)".into());
            }
            let off: Vec<f64> = s.offset.iter().copied().filter(|x| x.is_finite()).map(f64::abs).collect();
            t.push_str(&format!(
                "  {}: {:.2}x the OLS spread; median offset from 0 up to {}{}\n",
                s.model.label(),
                s.ratio,
                fmt(off.iter().cloned().fold(0.0, f64::max)),
                if flags.is_empty() { String::new() } else { format!(" ({})", flags.join("; ")) }
            ));
            report.rows.push(super::spectral_view::UnmixModelRow { label: s.model.label().to_string(), ratio: s.ratio, offset: off.iter().cloned().fold(0.0, f64::max), caveats: flags, recommended: i == open_best });
        }
        let ols = scores.iter().find(|s| s.model == Model::Ols).unwrap();
        let b = &scores[best];
        if b.model != Model::Ols {
            let per: Vec<String> = (0..f).filter(|&k| b.spread[k].is_finite()).map(|k| format!("{} {} -> {}", model.fluors[k], fmt(ols.spread[k]), fmt(b.spread[k]))).collect();
            t.push_str(&format!("Spread per dye, OLS -> {}: {}.\n", b.model.label(), per.join(", ")));
            report.per_dye = Some((b.model.label().to_string(), (0..f).filter(|&k| b.spread[k].is_finite()).map(|k| (model.fluors[k].clone(), ols.spread[k], b.spread[k])).collect()));
        }
        let how = |m: Model| -> &'static str {
            match m {
                Model::Ols => "spectral_unmix with method ols",
                Model::WlsFixed => "spectral_unmix with method wls",
                Model::Nnls => "spectral_unmix with method nnls",
                Model::OlsCellAf => "spectral_unmix with method ols and autofluorescence true",
                Model::NnlsCellAf => "spectral_unmix with method nnls and autofluorescence true",
                Model::OlsAf => "spectral_unmix with method ols, autofluorescence true and one signature (not offered there yet; per-cell autofluorescence is the nearest)",
                Model::WlsPerEvent => "not offered by spectral_unmix yet; method wls (one weight per detector) is the nearest",
            }
        };
        if f == d {
            t.push_str(&format!("With as many dyes as detectors ({d}) every least-squares model has exactly one answer, so OLS and both WLS give the same result; only a constraint (NNLS) or fewer dyes changes it.\n"));
        }
        let ob = &scores[open_best];
        report.verdict = if ob.ratio > 0.97 {
            "Verdict: no model that reports negative values as measured beats OLS by more than 3% here; OLS is the simplest choice.".to_string()
        } else {
            format!("Verdict: {} keeps absent dyes tightest ({:.0}% less spread than OLS): {}.", ob.model.label(), 100.0 * (1.0 - ob.ratio), how(ob.model))
        };
        t.push_str(&report.verdict);
        t.push('\n');
        if b.model.clips() && b.ratio < ob.ratio * 0.97 {
            t.push_str(&format!(
                "{} shows {:.0}% less spread than OLS, but partly because it cannot report a value below 0: negatives pile up at 0 instead of spreading around it, which hides spread rather than removing it, and a dim population close to 0 can be squeezed onto the negatives. Use it ({}) when negative values themselves are the problem.\n",
                b.model.label(),
                100.0 * (1.0 - b.ratio),
                how(b.model)
            ));
        }
        if !skipped.is_empty() {
            t.push_str(&format!("Not compared: {}.\n", skipped.join("; ")));
        }
        report.skipped = skipped;
        self.spec.compare = Some(report);
        t.push_str("The controls are what these models are judged on; a fully stained sample has no events known to lack a dye. Nothing was changed.");
        Ok(t)
    }
}

/// Design diagnostics of a measured signature set (`sf_core::panel`): how much independent information the dyes
/// carry, how much each one's unmixed amount is inflated by the others, and which dyes are predicted to spread most
/// into which (from the signatures alone, OLS, Poisson-like noise).
fn panel_diagnostics_text(m: &crate::spectral_app::SpectralModel) -> String {
    let (f, d) = (m.f(), m.d());
    // the panel module works on detectors x dyes
    let mt: Vec<f64> = (0..d).flat_map(|j| (0..f).map(move |k| (j, k))).map(|(j, k)| m.m[k * d + j]).collect();
    let diag = match sf_core::panel::diagnose(&mt, d, f, None, Some(&m.fluors)) {
        Ok(x) => x,
        Err(e) => return format!("Panel diagnostics not possible: {}.\n", e.0),
    };
    let mut t = format!("Panel: effective rank {:.2} of {f} dyes (1 per fully independent dye); ", diag.effective_rank);
    let mut vif: Vec<(f64, &String)> = diag.vif.iter().copied().zip(&m.fluors).collect();
    vif.sort_by(|a, b| b.0.total_cmp(&a.0));
    t.push_str(&format!(
        "variance inflation (how much the other dyes widen each one's unmixed amount; 1 = none, above 10 = severe): {}.\n",
        vif.iter().map(|(v, n)| if v.is_finite() { format!("{n} {v:.1}") } else { format!("{n} unbounded") }).collect::<Vec<_>>().join(", ")
    ));
    if let Ok(h) = sf_core::panel::hotspots(&mt, d, f) {
        let mut hot: Vec<usize> = (0..f).filter(|&j| h.sif[j] >= sf_core::panel::SIF_MODERATE).collect();
        hot.sort_by(|&a, &b| h.sif[b].total_cmp(&h.sif[a]));
        t.push_str(&if hot.is_empty() {
            "Hotspots (Mage et al. 2026): none; no dye's spread grows 3 times or more in this panel.\n".to_string()
        } else {
            format!(
                "Hotspots (Mage et al. 2026; how many times wider a dye spreads in this panel than alone, 3 to 8 moderate, above 8 severe; predicted, and often up to twice what is measured): {}.\n",
                hot.iter()
                    .map(|&j| {
                        let with: Vec<&str> = h.with[j].iter().take(3).map(|&k| m.fluors[k].as_str()).collect();
                        format!("{} {}{}", m.fluors[j], if h.sif[j].is_finite() { format!("{:.1}x", h.sif[j]) } else { "cannot be unmixed".into() }, if with.is_empty() { String::new() } else { format!(" (with {})", with.join(", ")) })
                    })
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        });
    }
    if let Ok(sp) = sf_core::panel::predict_spread(&mt, d, f, sf_core::panel::Estimator::Ols, &vec![0.0; d], 1.0, &vec![1.0; f]) {
        let mut pairs: Vec<(f64, usize, usize)> = (0..f).flat_map(|k| (0..f).filter(move |&i| i != k).map(move |i| (k, i))).map(|(k, i)| (sp.spreading[k * f + i], k, i)).collect();
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
        t.push_str(&format!(
            "Predicted spreading from the signatures (SD added per square root of the spilling dye's amount, OLS): {}. Measured spreading can differ: signature errors and autofluorescence add to it.\n",
            pairs.iter().take(5).map(|(v, k, i)| format!("{} into {} {v:.2}", m.fluors[*k], m.fluors[*i])).collect::<Vec<_>>().join(", ")
        ));
    }
    t
}
