//! Batch effects for AI agents: `check_batches` (does one batch stand out? CytoBatchFlagR-style flags on medians,
//! MFIs and distribution distances) and `normalize_batches` (CytoNorm-style quantile splines, added as `Norm-`
//! channels next to the originals, with the distance between batches before and after).

use super::App;
use crate::assist::ToolOutput;
use crate::batch_norm::{back, forward, transformed, How, NormSetup, NORM_PREFIX};
use sf_core::batchnorm::{emd_before_after, emd_flags, marker_flags, BatchData, BatchFlagOptions, ControlSample, Design, EmdOptions, Goal, NormModel, NormOptions};
use sf_core::json::Json;
use sf_gating::GateTree;
use std::collections::BTreeMap;

type R<T> = Result<T, String>;

fn text<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn path_of(input: &Json, key: &str) -> Vec<String> {
    input.get(key).and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).filter(|s| s != "All Events").collect()).unwrap_or_default()
}

/// How much nearer the batches came; nothing to say when they were together already.
fn change(reduction_pct: Option<f64>) -> String {
    reduction_pct.map_or(String::new(), |r| if r >= 0.0 { format!("  ({r:.0}% less)") } else { format!("  ({:.0}% MORE)", -r) })
}

/// At most `n` of `rows`, seeded (all of them when there are fewer).
fn subsample(rows: Vec<usize>, n: usize, seed: u64) -> Vec<usize> {
    if rows.len() <= n {
        return rows;
    }
    let mut rng = sf_core::rng::Rng::new(seed);
    rng.choose_sorted(rows.len(), n).into_iter().map(|i| rows[i]).collect()
}

/// Replace "channel 3" in a note from the engine by the channel's label (highest index first, so 1 never eats 10).
fn named(note: &str, labels: &[String]) -> String {
    let mut s = note.to_string();
    for (i, l) in labels.iter().enumerate().rev() {
        s = s.replace(&format!("channel {i}:"), &format!("{l}:")).replace(&format!("channel {i},"), &format!("{l},")).replace(&format!("Channel {i}:"), &format!("{l}:"));
    }
    s
}

impl App {
    pub(super) fn run_batch_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "check_batches" => self.b_check(input),
            "normalize_batches" => self.b_normalize(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    /// batches as {"name": [samples]} or sample-group names, at least two; the channels (default: the markers the
    /// map would use); the population (checked on every sample); the cofactor.
    fn batch_setup(&self, input: &Json) -> R<(Vec<(String, Vec<usize>)>, Vec<String>, Vec<String>, f64)> {
        if self.session.samples().is_empty() {
            return Err("No samples are loaded.".into());
        }
        let mut g = Json::obj();
        if let Some(b) = input.get("batches") {
            g = g.with("groups", b.clone());
        }
        let batches = self.parse_groups(&g, 2).map_err(|e| e.replace("'groups'", "'batches'").replace("group(s)", "batch(es)"))?;
        let mut seen = BTreeMap::new();
        for (b, members) in &batches {
            for &s in members {
                if let Some(other) = seen.insert(s, b.clone()) {
                    return Err(format!("sample {s} is in two batches ({other} and {b})"));
                }
            }
        }
        let first = batches[0].1[0];
        let channels: Vec<String> = match input.get("channels").and_then(Json::as_arr) {
            Some(list) => list.iter().filter_map(Json::as_str).map(|c| self.find_channel(first, c)).collect::<R<_>>()?,
            None => super::discover_view::default_features(self.session.sample(first)).into_iter().filter(|c| !c.starts_with(NORM_PREFIX)).collect(),
        };
        if channels.is_empty() {
            return Err("no channels to compare: name them in 'channels'".into());
        }
        let path = path_of(input, "population");
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        for (_, members) in &batches {
            for &s in members {
                if !path.is_empty() && self.session.tree(s).find(&refs).is_none() {
                    return Err(format!("sample {s} ({}) has no population {}", self.session.sample(s).name, path.join(" > ")));
                }
                if let Some(c) = channels.iter().find(|c| self.session.sample(s).channel_index(c).is_none()) {
                    return Err(format!("sample {s} ({}) has no channel {c}", self.session.sample(s).name));
                }
            }
        }
        let cofactor = input.get("cofactor").and_then(Json::as_f64).filter(|c| *c > 0.0).unwrap_or(150.0);
        Ok((batches, channels, path, cofactor))
    }

    /// Transformed values of the population in one sample (at most `max` events, seeded).
    fn batch_values(&mut self, si: usize, path: &[String], channels: &[String], cofactor: f64, max: usize, seed: u64) -> R<Vec<Vec<f64>>> {
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let node = if path.is_empty() { GateTree::ROOT } else { self.session.tree(si).find(&refs).ok_or("population vanished")? };
        let rows = subsample(self.session.population_rows(si, node)?, max, seed);
        transformed(self.session.sample(si), channels, Some(&rows), cofactor)
    }

    fn labels_of(&self, channels: &[String]) -> Vec<String> {
        channels.iter().map(|c| self.session.channel_label(c)).collect()
    }

    fn b_check(&mut self, input: &Json) -> R<String> {
        let (batches, channels, path, cofactor) = self.batch_setup(input)?;
        let labels = self.labels_of(&channels);
        let opts = BatchFlagOptions::default();
        // one control per batch: the batch's samples pooled (CytoBatchFlagR compares the same control across batches)
        let mut samples = Vec::new();
        for (bi, (b, members)) in batches.iter().enumerate() {
            let mut vals = vec![Vec::new(); channels.len()];
            for (k, &s) in members.iter().enumerate() {
                let v = self.batch_values(s, &path, &channels, cofactor, opts.emd_max_cells, 1 + (bi * 1000 + k) as u64)?;
                for (c, col) in v.into_iter().enumerate() {
                    vals[c].extend(col);
                }
            }
            if vals[0].is_empty() {
                return Err(format!("batch {b} has no events in {}", if path.is_empty() { "All Events".to_string() } else { path.join(" > ") }));
            }
            samples.push(ControlSample { batch_id: b.clone(), control_id: "pooled".into(), values: vals });
        }
        let mut thresholds = vec![None; channels.len()];
        if let Some(Json::Obj(m)) = input.get("thresholds") {
            for (name, v) in m {
                let c = self.find_channel(batches[0].1[0], name)?;
                let k = channels.iter().position(|x| *x == c).ok_or(format!("threshold for {name}: it is not one of the channels compared"))?;
                thresholds[k] = Some(forward(v.as_f64().ok_or(format!("threshold for {name}: a number in data units"))?, cofactor));
            }
        }
        let mf = marker_flags(&samples, &thresholds, &opts)?;
        let ef = emd_flags(&samples, &opts)?;
        let where_ = if path.is_empty() { "All Events".to_string() } else { path.join(" > ") };
        let mut out = format!("Batches compared on {where_} ({} batches, {} channels, arcsinh cofactor {cofactor}):\n", batches.len(), channels.len());
        // the table: per channel, each batch's median in data units and its distance to the others
        out.push_str("Median per batch (data units):\n");
        out.push_str(&format!("  {:<14}", "channel"));
        for (b, _) in &batches {
            out.push_str(&format!(" {:>10}", b.chars().take(10).collect::<String>()));
        }
        out.push('\n');
        for (c, l) in labels.iter().enumerate() {
            out.push_str(&format!("  {:<14}", l.chars().take(14).collect::<String>()));
            for (b, _) in &batches {
                let v = mf.metrics.iter().find(|m| m.batch_id == *b && m.channel == c && m.metric == "median").and_then(|m| m.value);
                out.push_str(&format!(" {:>10}", v.map_or("-".to_string(), |v| super::assistant_tools::fmt_val(back(v, cofactor)))));
            }
            out.push('\n');
        }
        let flags: Vec<_> = mf.flags.iter().chain(&ef.flags).collect();
        if flags.is_empty() {
            out.push_str("No batch stands out: no median or MFI outside the other batches' Tukey fences, and no batch's distribution is 5 or more bins (0.1 arcsinh units) from the others.\n");
        } else {
            out.push_str(&format!("{} flag(s):\n", flags.len()));
            for f in &flags {
                let ch = f.channel.map_or(String::new(), |c| labels[c].clone());
                let shown = match f.metric.as_str() {
                    "median" | "-MFI" | "+MFI" => format!("{} {} (limit {})", f.metric, super::assistant_tools::fmt_val(back(f.value, cofactor)), super::assistant_tools::fmt_val(back(f.limit, cofactor))),
                    "%pos" => format!("% positive {:.1} (limit {:.1})", f.value, f.limit),
                    _ => format!("{} {:.2} bins (flag at {:.0})", f.metric, f.value, f.limit),
                };
                out.push_str(&format!("  batch {} on {ch}: {shown}\n", f.batch_id));
            }
        }
        for n in mf.notes.iter().chain(&ef.notes).filter(|n| !n.starts_with("No batch")) {
            out.push_str(&format!("Note: {}\n", named(n, &labels)));
        }
        if batches.len() < 4 {
            out.push_str("With fewer than 4 batches no median can be called an outlier (Tukey fences need 4); the distribution distances still apply from 3 batches.\n");
        }
        // with the groups: is batch tangled with group? (then a batch effect reads as a group difference)
        let mut cramer = None;
        if input.get("groups").is_some() {
            let groups = self.parse_groups(input, 2)?;
            let (mut bi, mut gi) = (Vec::new(), Vec::new());
            for (b, (_, members)) in batches.iter().enumerate() {
                for s in members {
                    if let Some(g) = groups.iter().position(|(_, m)| m.contains(s)) {
                        bi.push(b);
                        gi.push(g);
                    }
                }
            }
            match super::batches_view::cramers_v(&bi, &gi) {
                Some(v) => {
                    out.push_str(&format!(
                        "Batch and group: Cramér's V {v:.2} over {} samples (0 = every batch holds the groups in the same mix, 1 = each group in its own batch){}\n",
                        bi.len(),
                        if v >= 0.5 { ": tangled, a batch effect would look like a group difference" } else { "" }
                    ));
                    cramer = Some((v, bi.len()));
                }
                None => out.push_str(&format!("Batch and group: only one batch or one group among the {} grouped samples, no Cramér's V.\n", bi.len())),
            }
        }
        // the Batches tab reads these numbers, not its own
        let medians: Vec<Vec<Option<f64>>> = (0..labels.len()).map(|c| batches.iter().map(|(b, _)| mf.metrics.iter().find(|m| m.batch_id == *b && m.channel == c && m.metric == "median").and_then(|m| m.value).map(|v| back(v, cofactor))).collect()).collect();
        let flag_lines: Vec<String> = flags
            .iter()
            .map(|f| {
                let ch = f.channel.map_or(String::new(), |c| labels[c].clone());
                let shown = match f.metric.as_str() {
                    "median" | "-MFI" | "+MFI" => format!("{} {} (limit {})", f.metric, super::assistant_tools::fmt_val(back(f.value, cofactor)), super::assistant_tools::fmt_val(back(f.limit, cofactor))),
                    "%pos" => format!("% positive {:.1} (limit {:.1})", f.value, f.limit),
                    _ => format!("{} {:.2} bins (flag at {:.0})", f.metric, f.value, f.limit),
                };
                format!("batch {} on {ch}: {shown}", f.batch_id)
            })
            .collect();
        self.xs.batch = Some(super::batches_view::BatchReport { batches: batches.clone(), population: crate::stats_table::pop_label(&path), labels: labels.clone(), medians, flags: flag_lines, cramer });
        out.push_str("A flagged batch is worth a look (view_plot of the same population in a sample of each batch) before normalize_batches: a real biological difference must not be normalised away.");
        Ok(out)
    }

    /// ComBat on every event of the batches' files, inside groups of similar cells or on all of them.
    fn b_combat(&mut self, input: &Json, by_cluster: bool, batches: Vec<(String, Vec<usize>)>, channels: Vec<String>, path: Vec<String>, cofactor: f64) -> R<String> {
        let labels = self.labels_of(&channels);
        let used: Vec<usize> = batches.iter().flat_map(|b| b.1.iter().copied()).collect();
        let mut condition = BTreeMap::new();
        if let Some(c) = input.get("condition") {
            for (name, members) in self.parse_groups(&Json::obj().with("groups", c.clone()), 2).map_err(|e| e.replace("'groups'", "'condition'").replace("group(s)", "condition(s)"))? {
                for s in members.into_iter().filter(|s| used.contains(s)) {
                    condition.insert(self.session.sample(s).name.clone(), name.clone());
                }
            }
            // a condition that sits in one batch cannot be told from it
            let of = |s: usize| condition.get(&self.session.sample(s).name);
            if batches.iter().all(|b| b.1.iter().all(|&s| of(s) == of(b.1[0]))) {
                return Err("every batch holds one condition only, so ComBat cannot tell the batch from the biology: nothing was changed".into());
            }
        }
        let seed = input.get("seed").and_then(Json::as_f64).map_or(1, |v| v as u64);
        let batch_of: BTreeMap<String, String> = batches.iter().flat_map(|(b, m)| m.iter().map(move |&s| (s, b.clone()))).map(|(s, b)| (self.session.sample(s).name.clone(), b)).collect();
        let description = format!(
            "Batch effects were removed with ComBat (Johnson et al. 2007) on arcsinh-transformed values (cofactor {cofactor}){}{}.",
            if by_cluster { format!(", separately in groups of similar cells found by an 8 x 8 self-organizing map on batch-wise z-scores (the cyCombine approach, Pedersen et al. 2022; seed {seed})") } else { " of all cells of each batch".into() },
            if condition.is_empty() { "" } else { ", with the condition of each sample as a covariate" }
        );
        let measure = |app: &mut App, ch: &[String]| -> R<Vec<(String, Vec<Vec<f64>>)>> {
            let mut out = Vec::new();
            for (bi, (b, members)) in batches.iter().enumerate() {
                let mut pooled = vec![Vec::new(); ch.len()];
                for (k, &s) in members.iter().enumerate() {
                    for (p, col) in pooled.iter_mut().zip(app.batch_values(s, &path, ch, cofactor, 10_000, 7 + (bi * 1000 + k) as u64)?) {
                        p.extend(col);
                    }
                }
                out.push((b.clone(), pooled));
            }
            Ok(out)
        };
        let before = measure(self, &channels)?;
        let notes = self.session.set_normalization(NormSetup { how: How::Combat { by_cluster, condition, seed }, channels: channels.clone(), cofactor, batch_of, description: description.clone() });
        if self.session.norm.is_none() {
            return Err(notes.join("; "));
        }
        let after = measure(self, &channels.iter().map(|c| format!("{NORM_PREFIX}{c}")).collect::<Vec<_>>())?;
        let emd = emd_before_after(&before, &after, &EmdOptions::default())?;
        let mut out = format!("Corrected {} channel(s) across {} batches with ComBat{}; {} sample(s) now carry Norm- channels (e.g. {NORM_PREFIX}{}), next to the originals, which are unchanged. Gate on the Norm- channels to use the corrected values.\n", channels.len(), batches.len(), if by_cluster { " inside groups of similar cells" } else { "" }, used.len(), channels[0]);
        for n in &notes {
            out.push_str(n);
            out.push('\n');
        }
        out.push_str(&format!("Largest distance between two batches on {} (bins of 0.1 arcsinh units), before -> after:\n", if path.is_empty() { "All Events".to_string() } else { path.join(" > ") }));
        for ch in &emd.channels {
            out.push_str(&format!("  {:<14} {:>6.2} -> {:>5.2}{}\n", labels[ch.channel].chars().take(14).collect::<String>(), ch.max_before, ch.max_after, change(ch.reduction_pct)));
        }
        let worse: Vec<&str> = emd.channels.iter().filter(|c| c.max_after > c.max_before + 1.0 || c.reduction_pct.is_some_and(|r| r < -10.0)).map(|c| labels[c.channel].as_str()).collect();
        if !worse.is_empty() {
            out.push_str(&format!("Caution: the batches lie further apart than before on {}. Do not use the Norm- channel there.\n", worse.join(", ")));
        }
        out.push_str(&description);
        Ok(out)
    }

    fn b_normalize(&mut self, input: &Json) -> R<String> {
        if input.get("clear").and_then(Json::as_bool) == Some(true) {
            let had = self.session.norm.is_some();
            self.session.clear_normalization();
            return Ok(if had { "The Norm- channels were removed from every sample.".into() } else { "No batch normalisation was in place.".into() });
        }
        let (batches, channels, path, cofactor) = self.batch_setup(input)?;
        match text(input, "method") {
            None | Some("quantile") => {}
            Some(m @ ("cluster_combat" | "combat")) => return self.b_combat(input, m == "cluster_combat", batches, channels, path, cofactor),
            Some(m) => return Err(format!("method '{m}': use 'quantile' (default), 'cluster_combat' or 'combat'")),
        }
        let labels = self.labels_of(&channels);
        // training samples: the reference controls named per batch, else every sample of the batch (CytoNorm 2.0)
        let train: BTreeMap<String, Vec<usize>> = match input.get("train_on") {
            Some(Json::Obj(m)) => {
                let mut t = BTreeMap::new();
                for (b, v) in m {
                    let members = batches.iter().find(|x| &x.0 == b).ok_or(format!("train_on names batch {b}, which is not in 'batches'"))?;
                    let list: Vec<usize> = v.as_arr().ok_or(format!("train_on {b}: a list of sample numbers"))?.iter().filter_map(Json::as_f64).map(|x| x as usize).collect();
                    if let Some(s) = list.iter().find(|s| !members.1.contains(s)) {
                        return Err(format!("train_on {b}: sample {s} is not in that batch"));
                    }
                    t.insert(b.clone(), list);
                }
                if let Some((b, _)) = batches.iter().find(|x| !t.contains_key(&x.0)) {
                    return Err(format!("train_on gives no control for batch {b}: give one for every batch (or leave train_on out to learn from all files)"));
                }
                t
            }
            Some(_) => return Err("train_on: {\"batch\": [sample numbers of its reference control], ...}".into()),
            None => batches.iter().cloned().collect(),
        };
        let design = if input.get("train_on").is_some() { Design::Controls } else { Design::AllFiles };
        let per_file = input.get("cells_per_file").and_then(Json::as_f64).map(|v| v as usize).filter(|&v| v >= 100).unwrap_or(10_000);
        let goal = match text(input, "goal") {
            None | Some("mean") => Goal::Mean,
            Some(b) if batches.iter().any(|x| x.0 == b) => Goal::Batch(b.to_string()),
            Some(b) => return Err(format!("goal must be 'mean' or one of the batches, not '{b}'")),
        };
        let n_quantiles = input.get("n_quantiles").and_then(Json::as_f64).map(|v| v as usize).filter(|&v| (5..=1000).contains(&v)).unwrap_or(99);
        let mut data = Vec::new();
        let mut train_vals: Vec<(String, Vec<Vec<f64>>)> = Vec::new();
        for (bi, (b, members)) in train.iter().enumerate() {
            let mut pooled = vec![Vec::new(); channels.len()];
            for (k, &s) in members.iter().enumerate() {
                let v = self.batch_values(s, &path, &channels, cofactor, per_file, 7 + (bi * 1000 + k) as u64)?;
                for (c, col) in v.iter().enumerate() {
                    pooled[c].extend_from_slice(col);
                }
                data.push(BatchData { batch_id: b.clone(), values: v, cluster_labels: None });
            }
            train_vals.push((b.clone(), pooled));
        }
        let opts = NormOptions { n_quantiles, goal: goal.clone(), cells_per_file: None, seed: 1, design, ..Default::default() };
        let model = NormModel::train(&data, &opts)?;
        // how far apart the batches were, and are, on the training cells
        let after: Vec<(String, Vec<Vec<f64>>)> = train_vals
            .iter()
            .map(|(b, v)| Ok((b.clone(), v.iter().enumerate().map(|(c, col)| model.apply(b, c, 0, col)).collect::<R<Vec<_>>>()?)))
            .collect::<R<_>>()?;
        let emd = emd_before_after(&train_vals, &after, &EmdOptions::default())?;
        let mut batch_of = BTreeMap::new();
        for (b, members) in &batches {
            for &s in members {
                batch_of.insert(self.session.sample(s).name.clone(), b.clone());
            }
        }
        let where_ = if path.is_empty() { "All Events".to_string() } else { path.join(" > ") };
        let description = format!(
            "Batch effects were removed with per-channel monotone quantile splines (CytoNorm method, Van Gassen et al. 2020; {} quantiles, Fritsch-Carlson monotone cubic) on arcsinh-transformed data (cofactor {cofactor}), learned on {where_} of {} and mapped onto {}.",
            n_quantiles,
            if design == Design::Controls { "each batch's reference control" } else { "all files of each batch (CytoNorm 2.0 design, up to the per-file limit)" },
            match &goal {
                Goal::Batch(b) => format!("batch {b}"),
                _ => "the mean of the batches' quantiles".to_string(),
            }
        );
        let setup = NormSetup { how: How::Quantile(model.clone()), channels: channels.clone(), cofactor, batch_of, description: description.clone() };
        let notes = self.session.set_normalization(setup);
        let n_norm = self.session.samples().iter().filter(|s| s.channels.iter().any(|c| c.starts_with(NORM_PREFIX))).count();
        let mut out = format!(
            "Normalised {} channel(s) across {} batches; {n_norm} sample(s) now carry Norm- channels (e.g. {}{}), next to the originals, which are unchanged. Gate on the Norm- channels to use the normalised values.\n",
            channels.len(),
            batches.len(),
            NORM_PREFIX,
            channels[0]
        );
        out.push_str(&format!("Learned on {where_} ({}), goal {}.\n", if design == Design::Controls { "reference controls" } else { "all files of each batch" }, model.goal_description));
        out.push_str("Largest distance between two batches (bins of 0.1 arcsinh units), before -> after, on the training cells:\n");
        for ch in &emd.channels {
            out.push_str(&format!("  {:<14} {:>6.2} -> {:>5.2}{}\n", labels[ch.channel].chars().take(14).collect::<String>(), ch.max_before, ch.max_after, change(ch.reduction_pct)));
        }
        if let Some(r) = emd.mean_reduction_pct {
            out.push_str(&format!("Mean reduction {r:.0}% over the channels that differed (distance above 2 bins).\n"));
        }
        for n in emd.notes.iter().chain(&model.notes) {
            out.push_str(&format!("Note: {}\n", named(n, &labels)));
        }
        for f in model.fallbacks.iter().take(8) {
            out.push_str(&format!("Left unchanged: batch {}{}: {}\n", f.batch_id, f.channel.map_or(String::new(), |c| format!(", {}", labels[c])), f.reason));
        }
        for n in notes.iter().take(8) {
            out.push_str(&format!("Note: {n}\n"));
        }
        if design == Design::AllFiles {
            out.push_str("Caution: learned from all files, which assumes every batch holds the same mix of conditions; if a condition sits in one batch only, its real effect is normalised away.\n");
        }
        out.push_str("These distances are on the cells the model was learned from; check_batches with channels set to the Norm- channels checks every sample. Methods: ");
        out.push_str(&description);
        Ok(out)
    }
}
