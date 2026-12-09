//! Investigative tools for AI agents (plan H, "better tools, not more rules"): instruments an agent uses to look at
//! the data before deciding, each reporting numbers with their uncertainty rather than a verdict.
//!
//! * `inspect_marker_coexpression`: positive/negative calls per marker (FMO level, or the valley on the plotted
//!   axis), every pair's 2 x 2 table with phi and the odds ratio, and the combinations of calls that occur more or
//!   less often than independence predicts (`sf_core::coexpr`).
//! * `detect_rare_populations`: X-Shift (Samusik et al. 2016, `sf_core::xshift`) on a seeded sample of a
//!   population's events; the small clusters it finds, each with exact intervals on its share and count, how
//!   separate it is (its events' nearest neighbours) and what sets it apart (marker shifts in robust SD).
//! * `compare_gate_candidates`: two or more gates drawn for the same population side by side: counts with exact
//!   intervals, how much each count moves when its edge moves, how crowded the edge is, how far the candidates agree
//!   (Jaccard on their events) and how each behaves across samples.

use super::assistant_tools::{fmt_count, path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use crate::session::default_scale;
use sf_core::json::Json;
use sf_core::rng::Rng;
use sf_gating::GateTree;

type R<T> = Result<T, String>;

/// How a positive/negative threshold was found.
struct Cut {
    channel: String,
    name: String,
    level: f64,
    source: String,
    doubtful: bool,
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let m = v.len() / 2;
    if v.len() % 2 == 1 { v[m] } else { (v[m - 1] + v[m]) / 2.0 }
}

fn num(input: &Json, key: &str) -> Option<f64> {
    input.get(key).and_then(Json::as_f64)
}

impl App {
    pub(super) fn run_investigate_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "inspect_marker_coexpression" => self.inv_coexpression(input),
            "detect_rare_populations" => self.inv_rare(input),
            "compare_gate_candidates" => self.inv_candidates(input),
            _ => return None,
        };
        Some(r.unwrap_or_else(ToolOutput::err))
    }

    /// The markers to look at: those named, or every channel with a marker name (a compensated or unmixed channel
    /// standing in for its raw detector).
    fn inv_markers(&self, si: usize, input: &Json, most: usize) -> R<(Vec<String>, Option<String>)> {
        if let Some(a) = input.get("markers").and_then(Json::as_arr).filter(|a| !a.is_empty()) {
            if a.len() > most {
                return Err(format!("at most {most} markers at once ({} given)", a.len()));
            }
            let chans = a.iter().map(|m| self.channel_arg(si, m.as_str().unwrap_or_default())).collect::<R<Vec<_>>>()?;
            return Ok((chans, None));
        }
        let channels = &self.session.sample(si).channels;
        let named: Vec<String> = channels
            .iter()
            .filter(|c| self.session.marker(c).is_some())
            .filter(|c| {
                let processed = [crate::sample::COMP_PREFIX, crate::sample::UNMIX_PREFIX].iter().any(|p| channels.contains(&format!("{p}{c}")));
                !processed
            })
            .cloned()
            .collect();
        if named.is_empty() {
            return Err("no markers: name them in 'markers' or set the panel's marker names (set_panel)".into());
        }
        if named.len() > most {
            let note = format!("the first {most} of the {} named markers were used; name the ones wanted in 'markers'", named.len());
            return Ok((named.into_iter().take(most).collect(), Some(note)));
        }
        Ok((named, None))
    }

    fn inv_label(&self, chan: &str) -> String {
        self.session.marker(chan).unwrap_or_else(|| chan.to_string())
    }

    /// A channel's values on the axis it is plotted on (logicle for fluorescence), and the scale.
    fn inv_scaled(&mut self, si: usize, node: sf_gating::NodeId, chan: &str) -> R<(Vec<f64>, Vec<f64>, Box<dyn sf_core::transforms::Transform + Send + Sync>)> {
        let raw = self.session.population_values(si, node, chan)?;
        let s = self.session.sample(si);
        let range = s.channel_index(chan).and_then(|i| s.ranges.get(i).copied()).unwrap_or(262_144.0);
        let t = default_scale(chan, range).build()?;
        let shown = raw.iter().map(|&v| t.forward(v)).collect();
        Ok((raw, shown, t))
    }

    fn inv_coexpression(&mut self, input: &Json) -> R<ToolOutput> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        let (chans, note) = self.inv_markers(si, input, 12)?;
        if chans.len() < 2 {
            return Err("name at least two markers".into());
        }
        let min_events = num(input, "min_events").map_or(10, |v| v.max(1.0) as usize);
        let given = input.get("thresholds");
        let mut cuts = Vec::new();
        let mut calls: Vec<u32> = Vec::new();
        for (i, ch) in chans.iter().enumerate() {
            let (raw, shown, t) = self.inv_scaled(si, node, ch)?;
            let name = self.inv_label(ch);
            let typed = given.and_then(|g| g.get(&name).or_else(|| g.get(ch))).and_then(Json::as_f64);
            let (level, source, doubtful) = if let Some(v) = typed {
                (v, "given".to_string(), false)
            } else if let Some(f) = self.session.fmo(ch) {
                (f.level, format!("FMO level ({})", f.source), false)
            } else {
                // the deepest valley of the distribution on its plotted axis (as channel_summary describes it); with
                // none, Otsu's split, said so
                let deepest = sf_core::shape::shape(&shown, 1.0, 0.01, 0.1).ok().and_then(|sh| sh.valleys.into_iter().max_by(|a, b| a.depth.partial_cmp(&b.depth).unwrap_or(std::cmp::Ordering::Equal)));
                match deepest {
                    Some(v) => (t.inverse(v.at), format!("valley on the plotted axis (depth {:.2})", v.depth), v.depth < 0.5),
                    None => {
                        let th = sf_core::threshold::threshold(&shown, sf_core::threshold::ThresholdMethod::Otsu)?;
                        (t.inverse(th), "Otsu split: no valley on the plotted axis".to_string(), true)
                    }
                }
            };
            if calls.is_empty() {
                calls = vec![0; raw.len()];
            }
            for (c, v) in calls.iter_mut().zip(&raw) {
                if *v > level {
                    *c |= 1 << i;
                }
            }
            cuts.push(Cut { channel: ch.clone(), name, level, source, doubtful });
        }
        let names: Vec<String> = cuts.iter().map(|c| c.name.clone()).collect();
        let co = sf_core::coexpr::coexpression(&calls, chans.len())?;
        let mut out = format!(
            "Co-expression in {} of sample {si}: {} events, {} markers called positive above the threshold below (an event exactly at it is negative).\n",
            path_text(&path),
            fmt_count(co.n),
            chans.len()
        );
        if let Some(n) = &note {
            out.push_str(&format!("Note: {n}.\n"));
        }
        for (c, p) in cuts.iter().zip(&co.positive) {
            out.push_str(&format!("- {} ({}): threshold {:.0}, {} -> {:.2}% positive{}\n", c.name, c.channel, c.level, c.source, 100.0 * p, if c.doubtful { " (check this threshold on a plot: no clear valley)" } else { "" }));
        }
        let shown_pairs = if co.pairs.len() <= 28 { co.pairs.len() } else { 20 };
        out.push_str(&format!(
            "\nPairs, most associated first{} (phi: -1 exclusive, 0 independent, 1 always together; OR = odds ratio, 95% CI):\n",
            if shown_pairs < co.pairs.len() { format!(" ({shown_pairs} of {})", co.pairs.len()) } else { String::new() }
        ));
        for p in co.pairs.iter().take(shown_pairs) {
            let word = if !p.phi.is_finite() {
                "undefined (one marker is all one call)"
            } else if p.phi >= 0.3 {
                "together"
            } else if p.phi <= -0.3 {
                "exclusive"
            } else if p.phi.abs() < 0.1 {
                "independent"
            } else {
                "weakly linked"
            };
            out.push_str(&format!(
                "- {} / {}: {word}; ++ {:.2}% (independence: {:.2}%), +- {:.2}%, -+ {:.2}%, -- {:.2}%; phi {:+.2}; OR {:.2} ({:.2}-{:.2}); q {:.1e}\n",
                names[p.a],
                names[p.b],
                100.0 * p.both,
                100.0 * p.expected,
                100.0 * p.table[1] as f64 / co.n as f64,
                100.0 * p.table[2] as f64 / co.n as f64,
                100.0 * p.table[3] as f64 / co.n as f64,
                p.phi,
                p.log_or.exp(),
                p.log_or_ci.0.exp(),
                p.log_or_ci.1.exp(),
                p.q
            ));
        }
        let combo_line = |c: &sf_core::coexpr::Combo| format!("{}: {} events ({:.2}%), {:.1} expected", sf_core::coexpr::pattern_text(c.pattern, &names), fmt_count(c.observed), 100.0 * c.observed as f64 / co.n as f64, c.expected);
        out.push_str("\nMost common combinations:\n");
        for c in co.combos.iter().filter(|c| c.observed > 0).take(10) {
            out.push_str(&format!("- {}\n", combo_line(c)));
        }
        let more: Vec<&sf_core::coexpr::Combo> = co.combos.iter().filter(|c| c.q < 0.05 && c.observed >= min_events && c.observed as f64 >= 2.0 * c.expected).collect();
        let fewer: Vec<&sf_core::coexpr::Combo> = co.combos.iter().filter(|c| c.q < 0.05 && c.expected >= min_events as f64 && (c.observed as f64) <= 0.5 * c.expected).collect();
        out.push_str(&format!("\nAt least twice as common as independence predicts (q < 0.05, {min_events}+ events): {}\n", if more.is_empty() { "none".into() } else { String::new() }));
        for c in more.iter().take(10) {
            out.push_str(&format!("- {} (x{:.1}, q {:.1e})\n", combo_line(c), c.observed as f64 / c.expected.max(1e-12), c.q));
        }
        out.push_str(&format!("At most half as common as independence predicts (q < 0.05): {}\n", if fewer.is_empty() { "none".into() } else { String::new() }));
        for c in fewer.iter().take(10) {
            out.push_str(&format!("- {} (q {:.1e})\n", combo_line(c), c.q));
        }
        out.push_str("Independence is rarely the biology (CD4/CD8, CD45RA/CCR7): a strong association describes the population's structure; an unexpected combination is worth a plot (view_plot of the two markers) before it is called a population.");
        let pair_json = |p: &sf_core::coexpr::Pair| {
            Json::obj()
                .with("a", Json::Str(names[p.a].clone()))
                .with("b", Json::Str(names[p.b].clone()))
                .with("pp", Json::num(p.table[0] as f64))
                .with("pn", Json::num(p.table[1] as f64))
                .with("np", Json::num(p.table[2] as f64))
                .with("nn", Json::num(p.table[3] as f64))
                .with("both_pct", Json::num(100.0 * p.both))
                .with("expected_pct", Json::num(100.0 * p.expected))
                .with("phi", if p.phi.is_finite() { Json::num(p.phi) } else { Json::Null })
                .with("odds_ratio", Json::num(p.log_or.exp()))
                .with("odds_ratio_ci", Json::Arr(vec![Json::num(p.log_or_ci.0.exp()), Json::num(p.log_or_ci.1.exp())]))
                .with("q", Json::num(p.q))
        };
        let combo_json = |c: &&sf_core::coexpr::Combo| Json::obj().with("phenotype", Json::Str(sf_core::coexpr::pattern_text(c.pattern, &names))).with("events", Json::num(c.observed as f64)).with("expected", Json::num(c.expected)).with("q", Json::num(c.q));
        let data = Json::obj()
            .with("sample", Json::num(si as f64))
            .with("population", Json::Arr(path.iter().cloned().map(Json::Str).collect()))
            .with("events", Json::num(co.n as f64))
            .with("markers", Json::Arr(cuts.iter().zip(&co.positive).map(|(c, p)| Json::obj().with("marker", Json::Str(c.name.clone())).with("channel", Json::Str(c.channel.clone())).with("threshold", Json::num(c.level)).with("source", Json::Str(c.source.clone())).with("pct_positive", Json::num(100.0 * p))).collect()))
            .with("pairs", Json::Arr(co.pairs.iter().map(pair_json).collect()))
            .with("enriched", Json::Arr(more.iter().map(combo_json).collect()))
            .with("depleted", Json::Arr(fewer.iter().map(combo_json).collect()));
        Ok(ToolOutput::ok(out).with_data(data))
    }

    fn inv_rare(&mut self, input: &Json) -> R<ToolOutput> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        let (chans, note) = self.inv_markers(si, input, 30)?;
        let k = num(input, "k").map_or(20, |v| v.max(2.0) as usize);
        let rare_pct = num(input, "rare_below_pct").unwrap_or(1.0).clamp(0.001, 20.0);
        let min_events = num(input, "min_events").map_or(20, |v| v.max(3.0) as usize);
        let cap = num(input, "max_events").map_or(20_000, |v| (v as usize).clamp(500, 50_000));
        let seed = num(input, "seed").map_or(1, |v| v as u64);
        let metric = match input.get("metric").and_then(Json::as_str) {
            None => sf_core::xshift::Metric::Euclidean,
            Some(m) => sf_core::xshift::Metric::parse(m).ok_or_else(|| format!("metric must be euclidean or angular, not '{m}'"))?,
        };
        let total = self.session.count(si, node);
        if total < 3 * min_events {
            return Err(format!("{} has {} events: too few to look for rare populations", path_text(&path), fmt_count(total)));
        }
        let pick: Vec<usize> = if total > cap { Rng::new(seed).choose_sorted(total, cap) } else { (0..total).collect() };
        let n = pick.len();
        let d = chans.len();
        let mut x = vec![0.0; n * d];
        for (j, ch) in chans.iter().enumerate() {
            let (_, shown, _) = self.inv_scaled(si, node, ch)?;
            for (r, &e) in pick.iter().enumerate() {
                x[r * d + j] = shown[e];
            }
        }
        // events without a finite value on every marker cannot be placed
        let keep: Vec<usize> = (0..n).filter(|&r| x[r * d..(r + 1) * d].iter().all(|v| v.is_finite())).collect();
        if keep.len() < n {
            x = keep.iter().flat_map(|&r| x[r * d..(r + 1) * d].to_vec()).collect();
        }
        let n = keep.len();
        if k >= n {
            return Err(format!("K = {k} needs more than {k} events"));
        }
        let p = sf_core::xshift::Params { k, metric, ..Default::default() };
        let xs = sf_core::xshift::xshift(&x, n, d, &p)?;
        let mut size = vec![0usize; xs.n_clusters];
        for &l in &xs.labels {
            size[l] += 1;
        }
        let limit = rare_pct / 100.0 * n as f64;
        let rare: Vec<usize> = (0..xs.n_clusters).filter(|&c| (size[c] as f64) < limit && size[c] >= min_events).collect();
        let tiny = (0..xs.n_clusters).filter(|&c| size[c] < min_events).count();
        // how separate each rare cluster is: the share of its events' 10 nearest neighbours inside it
        let nb_k = 10.min(n - 1);
        let nb = if rare.is_empty() { Vec::new() } else { sf_core::nndescent::knn_graph(&x, n, d, nb_k)? };
        let scale_note = if total > n { format!("a seeded sample of {} of the {} events (seed {seed})", fmt_count(n), fmt_count(total)) } else { format!("all {} events", fmt_count(n)) };
        let mut out = format!(
            "Rare populations in {} of sample {si}: X-Shift (Samusik et al. 2016; K = {k}, {} distance, Z = {}, density valleys and Mahalanobis merging at 2.0) on {scale_note}, {} markers on their plotted axes (logicle for fluorescence).\n{} clusters in all; {} below {rare_pct}% of the events with at least {min_events} events{}.\n",
            path_text(&path),
            metric.label(),
            xs.z,
            d,
            xs.n_clusters,
            rare.len(),
            if tiny > 0 { format!(" ({tiny} smaller clusters, under {min_events} events, are not reported)") } else { String::new() }
        );
        if let Some(t) = &note {
            out.push_str(&format!("Note: {t}.\n"));
        }
        let names: Vec<String> = chans.iter().map(|c| self.inv_label(c)).collect();
        let mut found = Vec::new();
        for (rank, &c) in rare.iter().enumerate() {
            let members: Vec<usize> = (0..n).filter(|&i| xs.labels[i] == c).collect();
            let m = members.len();
            let (lo, hi) = sf_core::ptest::clopper_pearson(m as u64, n as u64, 0.95);
            let pct = 100.0 * m as f64 / n as f64;
            let purity = members.iter().map(|&i| nb[i * nb_k..(i + 1) * nb_k].iter().filter(|&&j| xs.labels[j as usize] == c).count() as f64 / nb_k as f64).sum::<f64>() / m as f64;
            // what sets it apart: each marker's median against the rest, in robust SD of the rest
            let mut shifts: Vec<(usize, f64, f64, f64)> = Vec::new();
            for j in 0..d {
                let mut inside: Vec<f64> = members.iter().map(|&i| x[i * d + j]).collect();
                let mut rest: Vec<f64> = (0..n).filter(|&i| xs.labels[i] != c).map(|i| x[i * d + j]).collect();
                let (mi, mr) = (median(&mut inside), median(&mut rest));
                let mut dev: Vec<f64> = rest.iter().map(|v| (v - mr).abs()).collect();
                let sd = (1.4826 * median(&mut dev)).max(1e-9);
                shifts.push((j, mi, mr, (mi - mr) / sd));
            }
            shifts.sort_by(|a, b| b.3.abs().partial_cmp(&a.3.abs()).unwrap_or(std::cmp::Ordering::Equal));
            let pheno: Vec<String> = shifts.iter().filter(|s| s.3.abs() >= 1.0).take(6).map(|s| format!("{}{} ({:+.1} SD)", names[s.0], if s.3 > 0.0 { "high" } else { "low" }, s.3)).collect();
            let (est, est_lo, est_hi) = (pct / 100.0 * total as f64, lo * total as f64, hi * total as f64);
            let count_text = if total > n {
                format!("about {:.0} of the population's {} events (95% CI {:.0}-{:.0})", est, fmt_count(total), est_lo, est_hi)
            } else {
                let (plo, phi) = sf_core::ptest::garwood(m as u64, 0.95);
                format!("{m} events (Poisson 95% CI {plo:.0}-{phi:.0})")
            };
            out.push_str(&format!(
                "\nRare {}: {} analysed events = {:.3}% (95% CI {:.3}-{:.3}%, Clopper-Pearson); {count_text}. Separation: {:.0}% of its events' {nb_k} nearest neighbours are its own{}. Differs by: {}.\n",
                rank + 1,
                m,
                pct,
                100.0 * lo,
                100.0 * hi,
                100.0 * purity,
                if purity >= 0.8 { " (a distinct island)" } else if purity < 0.5 { " (it blends into its neighbours: may be the edge of a larger population)" } else { "" },
                if pheno.is_empty() { "no marker by 1 SD or more".into() } else { pheno.join(", ") }
            ));
            found.push(
                Json::obj()
                    .with("events", Json::num(m as f64))
                    .with("pct", Json::num(pct))
                    .with("pct_ci", Json::Arr(vec![Json::num(100.0 * lo), Json::num(100.0 * hi)]))
                    .with("estimated_count", Json::num(est))
                    .with("estimated_count_ci", Json::Arr(vec![Json::num(est_lo), Json::num(est_hi)]))
                    .with("neighbour_purity", Json::num(purity))
                    .with("markers", Json::Arr(shifts.iter().map(|s| Json::obj().with("marker", Json::Str(names[s.0].clone())).with("median", Json::num(s.1)).with("rest_median", Json::num(s.2)).with("shift_sd", Json::num(s.3))).collect())),
            );
        }
        if rare.is_empty() {
            out.push_str("\nNo rare cluster at these settings. A smaller K finds smaller populations (and more noise); the markers that would set a rare population apart must be among those analysed.");
        } else {
            out.push_str("\nMedians are on the plotted axes. A rare cluster is a lead, not a population: view_plot it on its top markers, then gate it, and check it is not debris, doublets or a staining artefact.");
        }
        let data = Json::obj()
            .with("sample", Json::num(si as f64))
            .with("population", Json::Arr(path.iter().cloned().map(Json::Str).collect()))
            .with("population_events", Json::num(total as f64))
            .with("analysed_events", Json::num(n as f64))
            .with("method", Json::obj().with("requested", Json::Str("xshift".into())).with("actual", Json::Str("xshift".into())).with("k", Json::num(k as f64)).with("z", Json::num(xs.z as f64)).with("metric", Json::Str(metric.label().into())).with("seed", Json::num(seed as f64)))
            .with("clusters", Json::num(xs.n_clusters as f64))
            .with("rare", Json::Arr(found));
        Ok(ToolOutput::ok(out.trim_end().to_string()).with_data(data))
    }

    fn inv_candidates(&mut self, input: &Json) -> R<ToolOutput> {
        let si = self.sample_arg(input)?;
        let list = input.get("candidates").and_then(Json::as_arr).ok_or("'candidates' is required: two or more population paths, e.g. [[\"Lymphocytes\"], [\"Lymphocytes v2\"]]")?;
        if list.len() < 2 || list.len() > 8 {
            return Err(format!("compare 2 to 8 candidates ({} given)", list.len()));
        }
        let mut paths = Vec::new();
        for item in list {
            let p = path_arg(&Json::obj().with("p", item.clone()), "p")?;
            if p.is_empty() {
                return Err("All Events is not a gate candidate".into());
            }
            paths.push(p);
        }
        let mut reviews = Vec::new();
        let mut rows = Vec::new();
        let mut parents = Vec::new();
        for p in &paths {
            let node = self.node_at(si, p)?;
            reviews.push(self.review_report(si, p)?);
            let mut r = self.session.population_rows(si, node)?;
            r.sort_unstable();
            rows.push(r);
            parents.push(self.session.tree(si).parent(node).ok().flatten().unwrap_or(GateTree::ROOT));
        }
        let same_parent = parents.iter().all(|&q| q == parents[0]);
        // the count's sensitivity: % of parent with the edge 2% of the axis out minus 2% in, as a share of the count
        let swing = |r: &super::assistant_tools::GateReview| {
            let at = |m: f64| r.moved.iter().find(|x| (x.0 - m).abs() < 1e-9).map(|x| x.1);
            match (at(0.02), at(-0.02)) {
                (Some(o), Some(i)) if r.pct > 0.0 => 100.0 * (o - i).abs() / 2.0 / r.pct,
                _ => f64::NAN,
            }
        };
        let mut out = format!("Gate candidates in sample {si}{}:\n", if same_parent { format!(" (all under {})", path_text(&self.session.tree(si).path(parents[0]).unwrap_or_default())) } else { " (under different parents: % of parent has a different base for each)".to_string() });
        let mut cands = Vec::new();
        for (p, r) in paths.iter().zip(&reviews) {
            let s = swing(r);
            let across = r.spread.map(|(med, sd)| format!("; across {} samples median {:.2}% (robust SD {:.2})", r.freqs.len(), med, sd)).unwrap_or_default();
            out.push_str(&format!(
                "- {}: {} of {} = {:.2}% of parent (95% CI {:.2}-{:.2}%); edge moved 2% of the axis changes the count by +/-{:.1}%; {:.2}% of parent events lie within 1% of the edge inside, {:.2}% outside; {}{across}\n",
                path_text(p),
                fmt_count(r.n_in),
                fmt_count(r.n_parent),
                r.pct,
                r.ci.0,
                r.ci.1,
                s,
                r.edge_inside,
                r.edge_outside,
                r.verdict
            ));
            cands.push(
                Json::obj()
                    .with("population", Json::Arr(p.iter().cloned().map(Json::Str).collect()))
                    .with("events", Json::num(r.n_in as f64))
                    .with("parent_events", Json::num(r.n_parent as f64))
                    .with("pct_parent", Json::num(r.pct))
                    .with("pct_ci", Json::Arr(vec![Json::num(r.ci.0), Json::num(r.ci.1)]))
                    .with("edge_sensitivity_pct", if s.is_finite() { Json::num(s) } else { Json::Null })
                    .with("edge_inside_pct", Json::num(r.edge_inside))
                    .with("edge_outside_pct", Json::num(r.edge_outside))
                    .with("verdict", Json::Str(r.verdict.clone()))
                    .with("samples", Json::num(r.freqs.len() as f64))
                    .with("cross_sample_robust_sd", r.spread.map_or(Json::Null, |s| Json::num(s.1))),
            );
        }
        out.push_str("\nAgreement (Jaccard: events in both / events in either; only-in counts):\n");
        let mut pairs = Vec::new();
        for a in 0..paths.len() {
            for b in a + 1..paths.len() {
                let (x, y) = (&rows[a], &rows[b]);
                let (mut i, mut j, mut both) = (0, 0, 0usize);
                while i < x.len() && j < y.len() {
                    match x[i].cmp(&y[j]) {
                        std::cmp::Ordering::Less => i += 1,
                        std::cmp::Ordering::Greater => j += 1,
                        std::cmp::Ordering::Equal => {
                            both += 1;
                            i += 1;
                            j += 1;
                        }
                    }
                }
                let either = x.len() + y.len() - both;
                let jac = if either > 0 { both as f64 / either as f64 } else { 1.0 };
                out.push_str(&format!("- {} / {}: Jaccard {:.3}; {} in both, {} only in the first, {} only in the second\n", path_text(&paths[a]), path_text(&paths[b]), jac, fmt_count(both), fmt_count(x.len() - both), fmt_count(y.len() - both)));
                pairs.push(Json::obj().with("a", Json::num(a as f64)).with("b", Json::num(b as f64)).with("jaccard", Json::num(jac)).with("both", Json::num(both as f64)).with("only_a", Json::num((x.len() - both) as f64)).with("only_b", Json::num((y.len() - both) as f64)));
            }
        }
        // the steadiest: the smallest swing, then the emptiest edge
        let mut order: Vec<usize> = (0..paths.len()).collect();
        order.sort_by(|&a, &b| {
            let (sa, sb) = (swing(&reviews[a]), swing(&reviews[b]));
            sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal).then((reviews[a].edge_inside + reviews[a].edge_outside).partial_cmp(&(reviews[b].edge_inside + reviews[b].edge_outside)).unwrap_or(std::cmp::Ordering::Equal))
        });
        let (lo, hi) = reviews.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), r| (l.min(r.pct), h.max(r.pct)));
        out.push_str(&format!(
            "\nSteadiest edge: {} (smallest change when its edge moves, then the fewest events at the edge). The candidates' counts span {:.2}-{:.2}% of parent: the choice of gate alone moves the result by {:.2} points{}.",
            path_text(&paths[order[0]]),
            lo,
            hi,
            hi - lo,
            {
                let overlap = reviews.windows(2).all(|w| w[0].ci.0 <= w[1].ci.1 && w[1].ci.0 <= w[0].ci.1);
                if reviews.len() == 2 && overlap { ", within the counting error" } else if reviews.len() == 2 { ", more than the counting error" } else { "" }
            }
        ));
        let data = Json::obj().with("sample", Json::num(si as f64)).with("same_parent", Json::Bool(same_parent)).with("candidates", Json::Arr(cands)).with("pairs", Json::Arr(pairs)).with("steadiest", Json::num(order[0] as f64));
        Ok(ToolOutput::ok(out).with_data(data))
    }
}
