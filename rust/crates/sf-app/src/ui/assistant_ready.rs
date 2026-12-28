//! Analyses that end in ordinary gates or in one plain answer:
//!
//! * `gate_cell_cycle`: DNA content against BrdU or EdU, with or without a mitosis marker (`sf_core::cyclegates`).
//! * `gate_singlets`: single cells, multiplets and debris (`sf_core::singlets`).
//! * `gate_by_value`: one population per value of a channel that holds only a few (sample, cluster, donor numbers).
//! * `check_cluster_separation`: how far apart clusters or populations are, and which hold more than one group
//!   (`sf_core::separation`).
//! * `population_tree`: clusters or populations joined to the ones they are most like (`sf_core::poptree`).
//! * `correlate`: two measurements against each other, per cell, per sample or per channel (`sf_core::correlate`).

use super::assistant_tools::{fmt_count, fmt_val, parse_metric, path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use crate::stats_table::node_stat;
use sf_core::cyclegates::{self, Phase};
use sf_core::json::Json;
use sf_core::rng::Rng;
use sf_core::scale::ScaleSpec;
use sf_core::{correlate, separation, singlets};
use sf_gating::{Gate, GateKind, NodeId};

type R<T> = Result<T, String>;

fn num(input: &Json, key: &str) -> Option<f64> {
    input.get(key).and_then(Json::as_f64)
}

fn word<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn between(input: &Json, key: &str, default: f64, lo: f64, hi: f64) -> R<f64> {
    match num(input, key) {
        None => Ok(default),
        Some(v) if v >= lo && v <= hi => Ok(v),
        Some(v) => Err(format!("'{key}' is {v}; it must be between {lo} and {hi}")),
    }
}

/// A range on one channel, on `scale`. `None` = open on that side.
fn range_gate(chan: &str, scale: ScaleSpec, lo: Option<f64>, hi: Option<f64>) -> R<Gate> {
    const FAR: f64 = 1e12;
    Ok(Gate::new(GateKind::Interval, chan, None, vec![lo.unwrap_or(-FAR), hi.unwrap_or(FAR)], vec![]).map_err(|e| e.to_string())?.with_scales(scale, ScaleSpec::Identity))
}

impl App {
    pub(super) fn run_ready_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "gate_cell_cycle" => self.rd_cycle(input),
            "gate_singlets" => self.rd_singlets(input),
            "gate_by_value" => self.rd_by_value(input),
            "check_cluster_separation" => self.rd_separation(input),
            "correlate" => self.rd_correlate(input),
            "population_tree" => self.rd_tree(input),
            "cluster_paths" => self.rd_paths(input),
            "debarcode" => self.rd_debarcode(input),
            _ => return None,
        };
        Some(r.unwrap_or_else(ToolOutput::err))
    }

    /// Put `gates` (each under `parent`, or under an earlier one of them) into a sample as one undo step. A gate of that
    /// name on the same channels is moved, so what is gated below it stays; one on other channels is never touched.
    fn rd_put(&mut self, si: usize, parent: NodeId, gates: &[(Option<usize>, String, Gate)]) -> R<Vec<NodeId>> {
        let there = |s: &crate::session::Session, at: NodeId, name: &str| s.tree(si).children(at).ok().and_then(|c| c.iter().copied().find(|&k| s.tree(si).name(k).ok() == Some(name)));
        for (_, name, gate) in gates.iter().filter(|g| g.0.is_none()) {
            if let Some(old) = there(&self.session, parent, name) {
                if !self.session.gate_of(si, old).is_some_and(|g| g.kind == gate.kind && g.x_chan == gate.x_chan && g.y_chan == gate.y_chan) {
                    return Err(format!("there is already another population '{name}' there; rename or delete it first"));
                }
            }
        }
        self.session.as_one_step(|s| {
            let mut made: Vec<NodeId> = Vec::new();
            for (under, name, gate) in gates {
                let at = under.map_or(parent, |u| made[u]);
                made.push(match there(s, at, name) {
                    Some(old) => {
                        s.edit_gate(si, old, gate.clone())?;
                        there(s, at, name).ok_or("the moved gate is gone")?
                    }
                    None => s.paste_gate_chain(si, at, &[(name.clone(), gate.clone())])?[0],
                });
            }
            Ok(made)
        })
    }

    /// The first channel of the sample whose name or marker holds one of `words`.
    fn rd_guess(&self, si: usize, words: &[&str]) -> Option<String> {
        let s = self.session.sample(si);
        let area = |c: &String| !(c.ends_with("-H") || c.ends_with("-W"));
        words.iter().find_map(|w| s.channels.iter().rev().filter(|c| area(c)).find(|c| self.session.channel_label(c).to_ascii_uppercase().contains(w)).cloned())
    }

    /// The picture of a plot, as view_plot draws it.
    fn rd_picture(&mut self, si: usize, path: &[String], x: &str, y: &str) -> Option<Vec<u8>> {
        let q = Json::obj().with("sample", Json::num(si as f64)).with("population", Json::Arr(path.iter().cloned().map(Json::Str).collect())).with("x_channel", Json::Str(x.into())).with("y_channel", Json::Str(y.into()));
        let said = self.status.clone();
        let png = self.run_tool("view_plot", &q).png;
        self.status = said;
        png
    }

    fn rd_cycle(&mut self, input: &Json) -> R<ToolOutput> {
        let samples = self.an_samples(input)?;
        let path = path_arg(input, "population")?;
        let s0 = samples[0];
        let ask = |app: &App, key: &str, words: &[&str], what: &str| -> R<String> {
            match word(input, key) {
                Some(c) => app.channel_arg(s0, c),
                None => app.rd_guess(s0, words).ok_or(format!("no channel looks like {what}; give '{key}'")),
            }
        };
        let dna = ask(self, "dna_channel", &["DNA", "DAPI", "HOECHST", "DYECYCLE", "FXCYCLE", "7-AAD", "7AAD", "DRAQ", "PROPIDIUM", "PI-A", "PI"], "a DNA dye")?;
        let label = ask(self, "label_channel", &["BRDU", "EDU"], "BrdU or EdU")?;
        let mitosis = word(input, "mitosis_channel").map(|c| self.channel_arg(s0, c)).transpose()?;
        if dna == label || mitosis.as_ref().is_some_and(|m| *m == dna || *m == label) {
            return Err("the DNA, label and mitosis channels must be different".into());
        }
        let opt = cyclegates::Options { label_sd: between(input, "strictness", 3.0, 0.5, 10.0)?, dna_sd: between(input, "dna_width", 2.5, 1.0, 5.0)?, s_parts: between(input, "s_parts", 1.0, 1.0, 5.0)? as usize, g1: num(input, "g1_position") };
        let make = input.get("make_gates").and_then(Json::as_bool).unwrap_or(true);
        // DNA content is read on a linear axis, whatever the dye is used for elsewhere
        let mut opened = String::new();
        if !matches!(self.scale_of(s0, &dna), ScaleSpec::Identity) {
            self.session.scale_defaults.insert(dna.clone(), ScaleSpec::Identity);
            self.session.scale_guessed.remove(&dna);
            opened = format!("\n{dna} now opens on a linear axis in this workspace, as DNA content is read.");
        }
        let mut out = format!(
            "Cell cycle of {} from DNA ({dna}) and {} ({label}){}. Percentages are of the cells between 2N and 4N; each sample's gates follow its own G0/G1 and G2/M peaks.",
            path_text(&path),
            self.session.gate_word(&label),
            mitosis.as_ref().map_or(String::new(), |m| format!(", mitosis marker {m}"))
        );
        let (mut rows, mut failed, mut first) = (Vec::new(), Vec::new(), None);
        for &si in &samples {
            let name = self.session.sample(si).name.clone();
            match self.rd_cycle_one(si, &path, &dna, &label, mitosis.as_deref(), &opt, make) {
                Ok((text, row)) => {
                    out.push_str(&format!("\nSample {si} ({name}): {text}"));
                    rows.push(row.with("sample", Json::num(si as f64)).with("name", Json::Str(name)));
                    first.get_or_insert(si);
                }
                Err(e) => failed.push(format!("sample {si} ({name}): {e}")),
            }
        }
        if !failed.is_empty() {
            let e = failed.join("; ");
            if rows.is_empty() {
                return Err(e);
            }
            out.push_str(&format!("\nNot done: {e}"));
        }
        // 2N cells of one stain lie at one place: a file whose G0/G1 lies elsewhere had another peak taken for it, or
        // was stained or recorded differently
        let at: Vec<f64> = rows.iter().filter_map(|r| r.get("g1_peak").and_then(Json::as_f64)).collect();
        let middle = sf_core::stats::median(&at);
        let odd: Vec<String> = rows.iter().zip(&at).filter(|(_, v)| !(0.7..1.4).contains(&(*v / middle))).map(|(r, v)| format!("sample {} ({} times)", r.get("sample").and_then(Json::as_f64).unwrap_or(0.0), (v / middle * 100.0).round() / 100.0)).collect();
        if !odd.is_empty() {
            out.push_str(&format!(
                "\nCheck these: the G0/G1 peak lies away from the middle of all samples ({}) in {}. With one cell line, stain and voltage it lies at one place; near 2 times or half, another peak was taken for G0/G1: look at the plot and give 'g1_position'.",
                fmt_val(middle),
                odd.join(", ")
            ));
        }
        out.push_str(&opened);
        if make {
            out.push_str("\nThe phases are ordinary gates: open the population on these two channels and drag any edge. One undo step per sample. BrdU against DNA: Dolbeare et al. 1983.");
            self.status = format!("Cell-cycle gates in {} sample(s). Ctrl+Z to undo.", rows.len());
        }
        let png = first.and_then(|si| self.rd_picture(si, &path, &dna, &label));
        Ok(ToolOutput { text: out, png, is_error: false, data: Some(Json::obj().with("dna", Json::Str(dna)).with("label", Json::Str(label)).with("samples", Json::Arr(rows))) })
    }

    #[allow(clippy::too_many_arguments)]
    fn rd_cycle_one(&mut self, si: usize, path: &[String], dna: &str, label: &str, mitosis: Option<&str>, opt: &cyclegates::Options, make: bool) -> R<(String, Json)> {
        let node = self.node_at(si, path)?;
        for c in [Some(dna), Some(label), mitosis].into_iter().flatten() {
            if self.session.sample(si).channel_index(c).is_none() {
                return Err(format!("no channel '{c}'"));
            }
        }
        let on = |app: &mut App, c: &str| -> R<(Vec<f64>, ScaleSpec)> {
            let spec = app.scale_of(si, c);
            let t = spec.build()?;
            Ok((app.session.population_values(si, node, c)?.into_iter().map(|v| t.forward(v)).collect(), spec))
        };
        let d = self.session.population_values(si, node, dna)?;
        let (l, l_spec) = on(self, label)?;
        let m = mitosis.map(|c| on(self, c)).transpose()?;
        // The background is measured on an arcsinh axis whose linear part fits it: on the default one a background near zero
        // splits into two false humps. The line is then carried over to the plotted axis, where the gates are drawn.
        let raw = self.session.population_values(si, node, label)?;
        let plotted = l_spec.build()?;
        let cut = sf_core::stats::otsu(&l);
        let low: Vec<f64> = raw.iter().zip(&l).filter(|(_, l)| **l <= cut).map(|(v, _)| *v).collect();
        // three spreads of the unlabelled cells, from their lower half, where no labelled cell falls
        let fit = 3.0 * (sf_core::stats::percentile(&low, 50.0) - sf_core::stats::percentile(&low, 16.0));
        let fit = if fit.is_finite() && fit > 0.0 { fit } else { 150.0 };
        let on_fitted: Vec<f64> = raw.iter().map(|&v| (v / fit).asinh()).collect();
        let mut g = cyclegates::find(&d, &on_fitted, m.as_ref().map(|m| m.0.as_slice()), opt)?;
        let from = g.line.map(|v| v.sinh() * fit);
        g.line = from.map(|v| plotted.forward(v));
        let mut count: std::collections::BTreeMap<Phase, usize> = Default::default();
        for i in 0..d.len() {
            if let Some(p) = g.phase(d[i], l[i], m.as_ref().map(|m| m.0[i]), opt.s_parts) {
                *count.entry(p).or_default() += 1;
            }
        }
        let n = |p: Phase| count.get(&p).copied().unwrap_or(0);
        let s: Vec<usize> = (0..opt.s_parts).map(|k| n(Phase::S(k))).collect();
        let s_all: usize = s.iter().sum();
        let cycling = n(Phase::G1) + s_all + n(Phase::Unlabelled) + n(Phase::G2) + n(Phase::M);
        let pct = |c: usize| 100.0 * c as f64 / cycling.max(1) as f64;
        let part = |k: usize| match (opt.s_parts, k) {
            (2, 0) | (3, 0) => "S early".to_string(),
            (3, 1) => "S middle".into(),
            (2, 1) | (3, 2) => "S late".into(),
            _ => format!("S {}", k + 1),
        };
        let mut text = format!("G0/G1 {:.1} %, S {:.1} %", pct(n(Phase::G1)), pct(s_all));
        if opt.s_parts > 1 {
            text.push_str(&format!(" ({})", (0..opt.s_parts).map(|k| format!("{} {:.1}", part(k), pct(s[k]))).collect::<Vec<_>>().join(", ")));
        }
        match g.mitotic {
            Some(_) => text.push_str(&format!(", G2 {:.1} %, M {:.1} %", pct(n(Phase::G2)), pct(n(Phase::M)))),
            None => text.push_str(&format!(", G2/M {:.1} %", pct(n(Phase::G2)))),
        }
        text.push_str(&format!(
            "; {:.1} % between G0/G1 and G2/M without label. Labelled = above {} at G0/G1 and {} at G2/M. G0/G1 peak {} (CV {:.1} %), G2/M peak {} (ratio {:.2}). {} cells below 2N and {} above 4N are left out.",
            pct(n(Phase::Unlabelled)),
            fmt_val(from[0]),
            fmt_val(from[1]),
            fmt_val(g.g1.dna),
            100.0 * g.g1.sd / g.g1.dna,
            fmt_val(g.g2.dna),
            g.g2.dna / g.g1.dna,
            fmt_count(n(Phase::Below2N)),
            fmt_count(n(Phase::Above4N))
        ));
        for w in &g.notes {
            text.push_str(&format!(" Note: {w}."));
        }
        if make {
            let finite = || l.iter().copied().filter(|v| v.is_finite());
            let (low, high) = (finite().fold(f64::INFINITY, f64::min), finite().fold(f64::NEG_INFINITY, f64::max));
            let pad = 0.05 * (high - low).max(1e-6);
            let poly = |from: f64, to: f64, far: f64| -> R<Gate> { Ok(Gate::polygon(dna, label, &g.outline(from, to, far)).map_err(|e| e.to_string())?.with_scales(ScaleSpec::Identity, l_spec.clone())) };
            let [a, b, c, e] = g.edges;
            let mut gates = vec![(None, "G0/G1".to_string(), poly(a, b, low - pad)?), (None, "S".to_string(), poly(a, e, high + pad)?), (None, "G2/M".to_string(), poly(c, e, low - pad)?)];
            if opt.s_parts > 1 {
                let cuts = g.s_cuts(opt.s_parts);
                for k in 0..opt.s_parts {
                    gates.push((Some(1), part(k), range_gate(dna, ScaleSpec::Identity, (k > 0).then_some(cuts[k]), (k + 1 < opt.s_parts).then_some(cuts[k + 1]))?));
                }
            }
            if let (Some(t), Some((_, spec)), Some(chan)) = (g.mitotic, &m, mitosis) {
                gates.push((Some(2), "G2".into(), range_gate(chan, spec.clone(), None, Some(t))?));
                gates.push((Some(2), "M".into(), range_gate(chan, spec.clone(), Some(t), None)?));
            }
            self.rd_put(si, node, &gates)?;
        }
        let row = Json::obj()
            .with("cells", Json::num(cycling as f64))
            .with("g1_pct", Json::num(pct(n(Phase::G1))))
            .with("s_pct", Json::num(pct(s_all)))
            .with("s_parts_pct", Json::Arr(s.iter().map(|&c| Json::num(pct(c))).collect()))
            .with("unlabelled_s_pct", Json::num(pct(n(Phase::Unlabelled))))
            .with("g2_pct", Json::num(pct(n(Phase::G2))))
            .with("m_pct", if g.mitotic.is_some() { Json::num(pct(n(Phase::M))) } else { Json::Null })
            .with("labelled_above", Json::Arr(from.iter().map(|&v| Json::num(v)).collect()))
            .with("g1_peak", Json::num(g.g1.dna))
            .with("g2_peak", Json::num(g.g2.dna))
            .with("separation", if g.separation.is_finite() { Json::num(g.separation) } else { Json::Null })
            .with("notes", Json::Arr(g.notes.iter().cloned().map(Json::Str).collect()));
        Ok((text, row))
    }

    fn rd_singlets(&mut self, input: &Json) -> R<ToolOutput> {
        let samples = self.an_samples(input)?;
        let path = path_arg(input, "population")?;
        let s0 = samples[0];
        let area = self.channel_arg(s0, word(input, "area_channel").unwrap_or("FSC-A"))?;
        let height = match word(input, "height_channel") {
            Some(c) => self.channel_arg(s0, c)?,
            None => {
                let h = area.strip_suffix("-A").map(|b| format!("{b}-H")).ok_or("give 'height_channel'")?;
                self.channel_arg(s0, &h).map_err(|_| format!("there is no {h}; give 'height_channel' (the height of the same pulse)"))?
            }
        };
        if area == height {
            return Err("the area and the height must be two channels".into());
        }
        let width = between(input, "width", 3.0, 0.5, 10.0)?;
        let make = input.get("make_gates").and_then(Json::as_bool).unwrap_or(true);
        let mut out = format!("Single cells of {} on {area} against {height}: the dense ridge, {width} spreads wide on each side.", path_text(&path));
        let (mut rows, mut failed, mut first) = (Vec::new(), Vec::new(), None);
        for &si in &samples {
            let name = self.session.sample(si).name.clone();
            let one = (|| -> R<(String, Json)> {
                let node = self.node_at(si, &path)?;
                let (top_a, top_h) = (self.session.sample(si).range_of(&area), self.session.sample(si).range_of(&height));
                let (a, h) = (self.session.population_values(si, node, &area)?, self.session.population_values(si, node, &height)?);
                // events at the top of the range hold no true area or height
                let (fa, fh): (Vec<f64>, Vec<f64>) = a.iter().zip(&h).filter(|(a, h)| **a < 0.995 * top_a && **h < 0.995 * top_h).unzip();
                let g = singlets::find(&fa, &fh, width)?;
                let mut c = [0usize; 4];
                a.iter().zip(&h).for_each(|(a, h)| c[g.kind(*a, *h) as usize] += 1);
                let pct = |k: singlets::Kind| 100.0 * c[k as usize] as f64 / a.len().max(1) as f64;
                use singlets::Kind::*;
                if make {
                    let poly = |v: Vec<(f64, f64)>| -> R<Gate> { Gate::polygon(&area, &height, &v).map_err(|e| e.to_string()) };
                    let mut gates = vec![(None, "Singlets".to_string(), poly(g.singlets())?), (None, "Multiplets".to_string(), poly(g.multiplets())?)];
                    if let Some(d) = g.debris_below {
                        gates.push((None, "Debris".into(), range_gate(&area, ScaleSpec::Identity, None, Some(d))?));
                    }
                    self.rd_put(si, node, &gates)?;
                }
                let debris = if g.debris_below.is_some() { format!("{:.1} %", pct(Debris)) } else { "no group apart".into() };
                // many cells under the band with no gap between: as likely single cells of another shape
                let doubt = if !g.apart && pct(Multiplet) > 5.0 { " The cells below the band form no group of their own: they may be single cells; look at the plot, or widen the band." } else { "" };
                Ok((
                    format!("singlets {:.1} %, multiplets {:.1} %, debris {debris}; height = {} + {:.3} x area, spread {:.1} %.{doubt}", pct(Singlet), pct(Multiplet), fmt_val(g.intercept), g.slope, 100.0 * g.spread),
                    Json::obj().with("singlets_pct", Json::num(pct(Singlet))).with("multiplets_pct", Json::num(pct(Multiplet))).with("debris_pct", Json::num(pct(Debris))).with("debris_below", g.debris_below.map_or(Json::Null, Json::num)).with("multiplets_apart", Json::Bool(g.apart)),
                ))
            })();
            match one {
                Ok((t, row)) => {
                    out.push_str(&format!("\nSample {si} ({name}): {t}"));
                    rows.push(row.with("sample", Json::num(si as f64)));
                    first.get_or_insert(si);
                }
                Err(e) => failed.push(format!("sample {si} ({name}): {e}")),
            }
        }
        if !failed.is_empty() {
            let e = failed.join("; ");
            if rows.is_empty() {
                return Err(e);
            }
            out.push_str(&format!("\nNot done: {e}"));
        }
        if make {
            out.push_str("\nMade as ordinary gates (Singlets, Multiplets, Debris where there is any): drag an edge to change one. One undo step per sample.");
            self.status = format!("Single-cell gates in {} sample(s). Ctrl+Z to undo.", rows.len());
        }
        let png = first.and_then(|si| self.rd_picture(si, &path, &area, &height));
        Ok(ToolOutput { text: out, png, is_error: false, data: Some(Json::obj().with("samples", Json::Arr(rows))) })
    }

    fn rd_by_value(&mut self, input: &Json) -> R<ToolOutput> {
        let samples = self.an_samples(input)?;
        let path = path_arg(input, "population")?;
        let chan = self.channel_arg(samples[0], word(input, "channel").ok_or("'channel' is required: the one that holds numbers such as sample, cluster or donor")?)?;
        let most = between(input, "max_values", 60.0, 2.0, 500.0)? as usize;
        // the same values in every sample, so population names mean the same everywhere
        let mut seen: std::collections::BTreeMap<u64, f64> = Default::default();
        let key = |v: f64| ((v + 0.0).to_bits() ^ if v < 0.0 { u64::MAX } else { 1 << 63 }, v);
        for &si in &samples {
            let node = self.node_at(si, &path)?;
            for v in self.session.population_values(si, node, &chan)? {
                if v.is_finite() {
                    let (k, v) = key(v);
                    seen.insert(k, v);
                    if seen.len() > most {
                        return Err(format!("{chan} holds more than {most} different values, so it is a measurement, not a list of numbers. Raise 'max_values' if it really is one."));
                    }
                }
            }
        }
        let v: Vec<f64> = seen.into_values().collect();
        if v.len() < 2 {
            return Err(format!("{chan} has the same value in every event"));
        }
        let word = self.session.gate_word(&chan);
        let mut out = format!("{} values of {chan} in {}:", v.len(), path_text(&path));
        let mut gates = Vec::new();
        for (i, &x) in v.iter().enumerate() {
            let lo = (i > 0).then(|| (v[i - 1] + x) / 2.0);
            let hi = v.get(i + 1).map(|n| (x + n) / 2.0);
            gates.push((None, format!("{word} {x}"), range_gate(&chan, ScaleSpec::Identity, lo, hi)?));
        }
        for &si in &samples {
            let node = self.node_at(si, &path)?;
            for (_, name, _) in &gates {
                self.an_free_name(si, node, name)?;
            }
            let made = self.rd_put(si, node, &gates)?;
            let counts: Vec<String> = made.iter().zip(&gates).map(|(&n, g)| Ok(format!("{} {}", g.1, fmt_count(self.session.population_rows(si, n)?.len())))).collect::<R<_>>()?;
            out.push_str(&format!("\nSample {si}: {}", counts.join(", ")));
        }
        out.push_str("\nOne population per value, as ordinary range gates. One undo step per sample.");
        self.status = format!("{} populations by {word} in {} sample(s). Ctrl+Z to undo.", v.len(), samples.len());
        Ok(ToolOutput::ok(out).with_data(Json::obj().with("channel", Json::Str(chan)).with("values", Json::Arr(v.into_iter().map(Json::num).collect()))))
    }

    /// The groups to judge: the clusters of the map, or populations of one sample on given markers. Returns the group
    /// names, the marker names, the values (row-major) and each row's group.
    #[allow(clippy::type_complexity)]
    fn rd_groups(&mut self, input: &Json) -> R<(Vec<String>, Vec<String>, Vec<f64>, Vec<Option<usize>>, String)> {
        if let Some(pops) = input.get("populations").and_then(Json::as_arr).filter(|p| !p.is_empty()) {
            let si = self.sample_arg(input)?;
            let paths: Vec<Vec<String>> = pops.iter().map(|p| path_arg(&Json::obj().with("p", p.clone()), "p")).collect::<R<_>>()?;
            if paths.len() < 2 {
                return Err("give two or more populations".into());
            }
            let chans: Vec<String> = match input.get("markers").and_then(Json::as_arr).filter(|m| !m.is_empty()) {
                Some(m) => m.iter().map(|c| self.channel_arg(si, c.as_str().ok_or("'markers' are channel names")?)).collect::<R<_>>()?,
                None => return Err("give 'markers': the channels on which the populations are compared".into()),
            };
            let (mut x, mut l) = (Vec::new(), Vec::new());
            for (k, p) in paths.iter().enumerate() {
                let node = self.node_at(si, p)?;
                let cols: Vec<Vec<f64>> = chans
                    .iter()
                    .map(|c| {
                        let t = self.scale_of(si, c).build()?;
                        Ok(self.session.population_values(si, node, c)?.into_iter().map(|v| t.forward(v)).collect())
                    })
                    .collect::<R<_>>()?;
                for i in 0..cols[0].len() {
                    x.extend(cols.iter().map(|c| c[i]));
                    l.push(Some(k));
                }
            }
            let names = paths.iter().map(|p| p.last().cloned().unwrap_or_else(|| "All Events".into())).collect();
            let markers = chans.iter().map(|c| self.session.channel_label(c)).collect();
            return Ok((names, markers, x, l, format!("populations of sample {si}, each marker on its plotted axis")));
        }
        let (Some(inp), Some(c)) = (self.disc.input.clone(), self.disc.clus.clone()) else { return Err("there are no clusters yet; run_clustering first, or give 'populations'".into()) };
        let names = (0..c.n_clusters).map(|k| self.disc.names.get(k).cloned().filter(|n| !n.is_empty()).map_or(format!("Cluster {}", k + 1), |n| format!("{} \"{n}\"", k + 1))).collect();
        let markers = inp.request.features.iter().map(|f| self.session.channel_label(f)).collect();
        Ok((names, markers, inp.feats.to_vec(), c.labels.to_vec(), format!("clusters of {}, on the {} markers and the scale they were made on", c.actual.label(), inp.d())))
    }

    fn rd_separation(&mut self, input: &Json) -> R<ToolOutput> {
        let (names, markers, x, labels, what) = self.rd_groups(input)?;
        let (k, d) = (names.len(), markers.len());
        let a = separation::apart(&x, d, &labels, k)?;
        // more than one group inside? the dip of every marker in every group, on at most 500 events each
        const USED: usize = 500;
        let mut rng = Rng::new(num(input, "seed").map_or(1, |s| s as u64));
        let mut nulls: std::collections::BTreeMap<usize, Vec<f64>> = Default::default();
        let mut tests: Vec<(usize, usize, separation::Dip)> = Vec::new();
        for g in 0..k {
            let rows: Vec<usize> = (0..labels.len()).filter(|&i| labels[i] == Some(g)).collect();
            if rows.len() < 30 {
                continue;
            }
            let use_: Vec<usize> = if rows.len() > USED { rng.choose_sorted(rows.len(), USED).into_iter().map(|i| rows[i]).collect() } else { rows };
            let null = nulls.entry(use_.len()).or_insert_with(|| separation::dip_null(use_.len(), 1000, 1));
            for j in 0..d {
                tests.push((g, j, separation::dip(&use_.iter().map(|&i| x[i * d + j]).collect::<Vec<_>>(), null)));
            }
        }
        // Benjamini-Hochberg over every group and marker, at 5 %
        let mut p: Vec<f64> = tests.iter().map(|t| t.2.p).collect();
        p.sort_by(f64::total_cmp);
        let cut = p.iter().enumerate().filter(|(i, v)| **v <= 0.05 * (i + 1) as f64 / p.len() as f64).map(|(_, v)| *v).fold(0.0, f64::max);
        let mut two: Vec<&(usize, usize, separation::Dip)> = tests.iter().filter(|t| t.2.p <= cut).collect();
        two.sort_by(|a, b| b.2.dip.total_cmp(&a.2.dip));
        let mut out = format!("Separation of {k} {what}. Separation = distance between the two centres divided by the sum of their spreads along the line between them: below 1 the two overlap, above 2 they stand apart.\nNearest neighbour of each:");
        let mut order: Vec<usize> = (0..k).filter(|&g| a.nearest[g].is_some()).collect();
        let near = |g: usize| a.index[g * k + a.nearest[g].unwrap_or(g)];
        order.sort_by(|&g, &h| near(g).total_cmp(&near(h)));
        for &g in &order {
            let v = near(g);
            out.push_str(&format!("\n  {} and {}: {v:.2}{}", names[g], names[a.nearest[g].unwrap_or(g)], if v < 1.0 { ", they overlap" } else if v > 2.0 { ", apart" } else { "" }));
        }
        if two.is_empty() {
            out.push_str("\nNone holds two groups on any one marker (Hartigan's dip test, 5 % false discovery rate).");
        } else {
            out.push_str("\nThese hold more than one group on a marker (Hartigan's dip test, 5 % false discovery rate; the largest dip first):");
            for t in two.iter().take(20) {
                out.push_str(&format!("\n  {}: {} (dip {:.3})", names[t.0], markers[t.1], t.2.dip));
            }
            if two.len() > 20 {
                out.push_str(&format!("\n  and {} more", two.len() - 20));
            }
            out.push_str("\nLook at them on that marker before you name them: a finer clustering or a gate may be needed.");
        }
        let data = Json::obj()
            .with("groups", Json::Arr(names.iter().cloned().map(Json::Str).collect()))
            .with("separation", Json::Arr((0..k).map(|g| Json::Arr((0..k).map(|h| if a.index[g * k + h].is_finite() { Json::num(a.index[g * k + h]) } else { Json::Null }).collect())).collect()))
            .with("more_than_one_group", Json::Arr(two.iter().map(|t| Json::obj().with("group", Json::Str(names[t.0].clone())).with("marker", Json::Str(markers[t.1].clone())).with("dip", Json::num(t.2.dip)).with("p", Json::num(t.2.p))).collect()));
        Ok(ToolOutput::ok(out).with_data(data))
    }

    fn rd_tree(&mut self, input: &Json) -> R<ToolOutput> {
        let (names, markers, x, labels, what) = self.rd_groups(input)?;
        let d = markers.len();
        let shown = match word(input, "color_by") {
            None => None,
            Some(c) => Some(markers.iter().position(|m| m.eq_ignore_ascii_case(c) || m.split(" :: ").any(|p| p.eq_ignore_ascii_case(c))).ok_or(format!("'color_by' is one of the markers used: {}", markers.join(", ")))?),
        };
        let mut nodes = Vec::new();
        let mut mid = Vec::new();
        for (k, name) in names.iter().enumerate() {
            let rows: Vec<usize> = (0..labels.len()).filter(|&i| labels[i] == Some(k)).collect();
            if rows.is_empty() {
                continue;
            }
            let m: Vec<f64> = (0..d).map(|j| sf_core::stats::median(&rows.iter().map(|&i| x[i * d + j]).collect::<Vec<_>>())).collect();
            nodes.push(crate::tree_plot::Node { name: name.clone(), cells: rows.len(), value: shown.map(|j| m[j]) });
            mid.extend(m);
        }
        if nodes.len() < 3 {
            return Err("a tree needs three or more populations with cells".into());
        }
        let links = sf_core::poptree::tree(&mid, d)?;
        let at = sf_core::poptree::layout(nodes.len(), &links);
        let mut text = format!("Tree of {} {what}: each joined to those whose medians are nearest, by the shortest set of links that joins them all.", nodes.len());
        let mut order: Vec<&(usize, usize, f64)> = links.iter().collect();
        order.sort_by(|a, b| a.2.total_cmp(&b.2));
        for l in order {
            text.push_str(&format!("\n  {} - {}: {:.3}", nodes[l.0].name, nodes[l.1].name, l.2));
        }
        text.push_str("\nPlaces on the paper follow the links only; the angle between branches means nothing.");
        let data = Json::obj().with("links", Json::Arr(links.iter().map(|l| Json::obj().with("a", Json::Str(nodes[l.0].name.clone())).with("b", Json::Str(nodes[l.1].name.clone())).with("distance", Json::num(l.2))).collect()));
        let fig = crate::tree_plot::figure(&nodes, &links, &at, shown.map(|j| format!("Median {}", markers[j])).as_deref());
        let png = crate::raster::to_png(&crate::raster::rasterize(&fig, 150.0, false)?, 150.0)?;
        Ok(ToolOutput { text, png: Some(png), is_error: false, data: Some(data) })
    }

    /// The barcode key: "name: channel channel; name: channel" (also one per line), or every choice of `stains` of the
    /// channels. Names in order, and which channels each sample carries.
    fn rd_key(&self, si: usize, input: &Json, chans: &[String]) -> R<(Vec<String>, Vec<Vec<bool>>)> {
        if let Some(text) = word(input, "key") {
            let mut names = Vec::new();
            let mut key = Vec::new();
            for line in text.split([';', '\n']).map(str::trim).filter(|l| !l.is_empty()) {
                let (name, on) = line.split_once(':').ok_or(format!("key: \"{line}\" is not \"sample: channel channel\""))?;
                let mut row = vec![false; chans.len()];
                for c in on.split([' ', ',']).map(str::trim).filter(|c| !c.is_empty()) {
                    let c = self.channel_arg(si, c).map_err(|e| format!("key, {}: {e}", name.trim()))?;
                    row[chans.iter().position(|x| *x == c).ok_or(format!("key, {}: {c} is not one of the barcode channels", name.trim()))?] = true;
                }
                names.push(name.trim().to_string());
                key.push(row);
            }
            return Ok((names, key));
        }
        let take = num(input, "stains").ok_or("give the 'key' (\"sample: channel channel; ...\"), or 'stains', the number of barcode stains every sample carries")? as usize;
        if take == 0 || take >= chans.len() || chans.len() > 12 {
            return Err(format!("'stains' must be between 1 and {} for these {} channels", chans.len() - 1, chans.len()));
        }
        let key = sf_core::debarcode::choose(chans.len(), take);
        let names = key.iter().map(|k| k.iter().zip(chans).filter(|(on, _)| **on).map(|(_, c)| self.session.gate_word(c)).collect::<Vec<_>>().join("+")).collect();
        Ok((names, key))
    }

    fn rd_debarcode(&mut self, input: &Json) -> R<ToolOutput> {
        let samples = self.an_samples(input)?;
        let path = path_arg(input, "population")?;
        let s0 = samples[0];
        let chans: Vec<String> = input.get("channels").and_then(Json::as_arr).filter(|c| c.len() >= 2).ok_or("'channels': the two or more barcode channels")?.iter().map(|c| self.channel_arg(s0, c.as_str().ok_or("'channels' are channel names")?)).collect::<R<_>>()?;
        let (names, key) = self.rd_key(s0, input, &chans)?;
        let cut = between(input, "separation", 0.3, 0.0, 1.0)?;
        let far = between(input, "distance", 30.0, 1.0, 1e6)?;
        let make = input.get("make_populations").and_then(Json::as_bool).unwrap_or(true);
        let d = chans.len();
        let mut out = format!("Pooled samples told apart by {} barcode channels, {} samples in the key. A cell is kept when its stained and unstained channels are {cut} apart (0 to 1) and it lies near its sample's centre (squared distance up to {far}).", d, key.len());
        let mut data = Vec::new();
        let mut png = None;
        for &si in &samples {
            let node = self.node_at(si, &path)?;
            // arcsinh fits both kinds of instrument: counts of a mass cytometer (5), fluorescence (150)
            let mass = crate::session::is_mass_channel(&chans[0]);
            let co = between(input, "cofactor", if mass { 5.0 } else { 150.0 }, 0.1, 1e6)?;
            let cols: Vec<Vec<f64>> = chans.iter().map(|c| self.session.population_values(si, node, c)).collect::<R<_>>()?;
            let rows = self.session.population_rows(si, node)?;
            let x: Vec<f64> = (0..rows.len()).flat_map(|i| cols.iter().map(move |c| (c[i] / co).asinh())).collect();
            let r = sf_core::debarcode::debarcode(&x, d, &key, cut, far)?;
            let n = rows.len().max(1);
            let got = r.sample.iter().flatten().count();
            let near = |i: usize| r.separation[i] >= cut;
            let no_code = (0..rows.len()).filter(|&i| r.meant[i].is_none() && near(i)).count();
            let weak = (0..rows.len()).filter(|&i| !near(i)).count();
            out.push_str(&format!(
                "\nSample {si} ({}): {} of {} cells assigned ({:.1} %); {:.1} % clear but no sample's barcode (mostly doublets), {:.1} % not clear enough, {:.1} % too far from the centre. Arcsinh cofactor {co}.",
                self.session.sample(si).name,
                fmt_count(got),
                fmt_count(rows.len()),
                100.0 * got as f64 / n as f64,
                100.0 * no_code as f64 / n as f64,
                100.0 * weak as f64 / n as f64,
                100.0 * (n - got - no_code - weak) as f64 / n as f64
            ));
            let mut table = Vec::new();
            for (s, name) in names.iter().enumerate() {
                let c = r.sample.iter().filter(|v| **v == Some(s)).count();
                out.push_str(&format!("\n  {name}\t{}\t{:.2} %\tkept at separation 0.1 / 0.2 / 0.3 / 0.5: {:.0} / {:.0} / {:.0} / {:.0} %", fmt_count(c), 100.0 * c as f64 / n as f64, 100.0 * r.reached(s, 0.1), 100.0 * r.reached(s, 0.2), 100.0 * r.reached(s, 0.3), 100.0 * r.reached(s, 0.5)));
                table.push(Json::obj().with("name", Json::Str(name.clone())).with("cells", Json::num(c as f64)).with("reach_0_3", Json::num(r.reached(s, 0.3))));
            }
            if make {
                let mut groups: Vec<(String, Vec<u32>)> = names.iter().map(|n| (n.clone(), vec![])).collect();
                groups.push(("Unassigned".into(), vec![]));
                r.sample.iter().zip(&rows).for_each(|(s, &row)| groups[s.unwrap_or(names.len())].1.push(row as u32));
                for (name, _) in &groups {
                    self.an_free_name(si, node, name)?;
                }
                self.session.add_index_populations(si, node, groups)?;
            }
            data.push(Json::obj().with("sample", Json::num(si as f64)).with("assigned", Json::num(got as f64)).with("cells", Json::num(rows.len() as f64)).with("samples", Json::Arr(table)));
            if png.is_none() {
                png = self.rd_picture(si, &path, &chans[0], &chans[1]);
            }
        }
        if make {
            out.push_str("\nEvery barcode is now a population (event sets of these files), with an Unassigned one. One undo step per sample.");
            self.status = format!("Pooled samples told apart: {} barcodes in {} file(s). Ctrl+Z to undo.", names.len(), samples.len());
        }
        Ok(ToolOutput { text: out, png, is_error: false, data: Some(Json::Arr(data)) })
    }

    fn rd_paths(&mut self, input: &Json) -> R<ToolOutput> {
        use sf_core::lineages;
        self.d_need_clusters()?;
        let (names, markers, x, labels, what) = self.rd_groups(&Json::obj())?;
        let (g, d) = (names.len(), markers.len());
        let start = num(input, "start").filter(|s| s.fract() == 0.0 && *s >= 1.0 && *s <= g as f64).ok_or(format!("'start' is the number of a cluster, 1 to {g}"))? as usize - 1;
        let least = between(input, "least", 0.05, 0.0, 1.0)?;
        let most = between(input, "cells", 5000.0, 500.0, 20_000.0)? as usize;
        let on: Vec<usize> = (0..labels.len()).filter(|&i| labels[i].is_some()).collect();
        let mut rng = Rng::new(num(input, "seed").map_or(1, |s| s as u64));
        let rows: Vec<usize> = if on.len() > most { rng.choose_sorted(on.len(), most).into_iter().map(|i| on[i]).collect() } else { on };
        let sub: Vec<f64> = rows.iter().flat_map(|&i| x[i * d..(i + 1) * d].to_vec()).collect();
        let lab: Vec<Option<usize>> = rows.iter().map(|&i| labels[i]).collect();
        let (n, k) = (rows.len(), 15usize);
        let knn = sf_core::graphcluster::knn(&sub, n, d, k)?;
        let joined = lineages::paga(&knn, n, k, &lab, g)?;
        let kept: Vec<f64> = joined.iter().map(|&v| if v >= least { v } else { 0.0 }).collect();
        // clusters too small for a curve are not walked through
        let mut size = vec![0usize; g];
        lab.iter().flatten().for_each(|&l| size[l] += 1);
        let kept: Vec<f64> = (0..g * g).map(|q| if size[q / g] < 5 || size[q % g] < 5 { 0.0 } else { kept[q] }).collect();
        let mut paths = lineages::lineages(&kept, g, start)?;
        paths.sort_by_key(|p| std::cmp::Reverse(p.len()));
        let c = lineages::curves(&sub, d, &lab, &paths, 15)?;
        let m = paths.len();
        let short = |c: usize| names[c].trim_start_matches("Cluster ").to_string();
        let mut out = format!("Paths over {g} {what} ({} cells, {k} neighbours). Links are 0 to 1: 1 = as joined as cells mixed at random.\n{m} path(s) from cluster {}:", fmt_count(n), short(start));
        let mut list = Vec::new();
        for (l, p) in paths.iter().enumerate() {
            out.push_str(&format!("\n  Path {}: {}", l + 1, p.iter().enumerate().map(|(i, &c)| if i == 0 { short(c) } else { format!(" -({:.2})- {}", joined[p[i - 1] * g + c], short(c)) }).collect::<String>()));
            let cells: Vec<usize> = (0..n).filter(|&i| c.weight[i * m + l] > 0.5).collect();
            let t: Vec<f64> = cells.iter().map(|&i| c.time[i * m + l]).collect();
            let mut rho: Vec<(usize, f64)> = (0..d).filter_map(|j| Some((j, correlate::line(&t, &cells.iter().map(|&i| sub[i * d + j]).collect::<Vec<_>>()).ok()?.rho))).collect();
            rho.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
            let say: Vec<String> = rho.iter().filter(|r| r.1.abs() >= 0.3).take(6).map(|r| format!("{} {} ({:+.2})", markers[r.0], if r.1 > 0.0 { "rises" } else { "falls" }, r.1)).collect();
            out.push_str(&format!("; {} cells. {}", fmt_count(cells.len()), if say.is_empty() { "No marker changes steadily along it.".into() } else { say.join(", ") }));
            list.push(Json::obj().with("clusters", Json::Arr(p.iter().map(|&c| Json::num(c as f64 + 1.0)).collect())).with("cells", Json::num(cells.len() as f64)).with("marker_rho", Json::Arr(rho.iter().map(|r| Json::obj().with("marker", Json::Str(markers[r.0].clone())).with("rho", Json::num(r.1))).collect())));
        }
        let left: Vec<String> = (0..g).filter(|c| !paths.iter().any(|p| p.contains(c))).map(short).collect();
        if !left.is_empty() {
            out.push_str(&format!("\nNot joined to the start above {least}: cluster {}.", left.join(", ")));
        }
        out.push_str("\nA path is a row of ever more similar cells; whether one becomes the next is for the biology to say.");
        // the clusters on a path, drawn as the tree the paths follow, coloured by the mean place of their cells
        let place = |cl: usize| {
            let t: Vec<f64> = (0..n).filter(|&i| lab[i] == Some(cl)).flat_map(|i| (0..m).map(move |l| (i, l))).map(|(i, l)| c.time[i * m + l]).filter(|t| t.is_finite()).collect();
            (!t.is_empty()).then(|| t.iter().sum::<f64>() / t.len() as f64)
        };
        let shown: Vec<usize> = (0..g).filter(|c| paths.iter().any(|p| p.contains(c))).collect();
        let index = |c: usize| shown.iter().position(|&s| s == c).unwrap_or(0);
        let mut links: Vec<(usize, usize, f64)> = Vec::new();
        for p in &paths {
            for w in p.windows(2) {
                let e = (index(w[0]), index(w[1]), joined[w[0] * g + w[1]]);
                if !links.contains(&e) {
                    links.push(e);
                }
            }
        }
        let at = sf_core::poptree::layout(shown.len(), &links);
        let nodes: Vec<crate::tree_plot::Node> = shown.iter().map(|&c| crate::tree_plot::Node { name: names[c].clone(), cells: size[c], value: place(c) }).collect();
        let png = crate::raster::to_png(&crate::raster::rasterize(&crate::tree_plot::figure(&nodes, &links, &at, Some("Place on the path")), 150.0, false)?, 150.0)?;
        let data = Json::obj().with("paths", Json::Arr(list)).with("connectivity", Json::Arr(joined.chunks(g).map(|r| Json::Arr(r.iter().map(|&v| Json::num(v)).collect())).collect()));
        Ok(ToolOutput { text: out, png: Some(png), is_error: false, data: Some(data) })
    }

    fn rd_correlate(&mut self, input: &Json) -> R<ToolOutput> {
        self.need_samples()?;
        let path = path_arg(input, "population")?;
        let y_path = match input.get("y_population") {
            None | Some(Json::Null) => path.clone(),
            Some(_) => path_arg(input, "y_population")?,
        };
        let say = |l: &correlate::Line, of: &str| {
            format!(
                "n = {} {of}. Pearson r = {:.3}{}, p = {}; Spearman rho = {:.3}, p = {}. Line: y = {} + {} x, R2 = {:.3}.",
                fmt_count(l.n),
                l.r,
                if l.r_ci.0.is_finite() { format!(" (95 % interval {:.3} to {:.3})", l.r_ci.0, l.r_ci.1) } else { String::new() },
                p_word(l.p),
                l.rho,
                p_word(l.rho_p),
                fmt_val(l.intercept),
                fmt_val(l.slope),
                l.r2
            )
        };
        let data = |l: &correlate::Line| {
            Json::obj().with("n", Json::num(l.n as f64)).with("r", Json::num(l.r)).with("p", Json::num(l.p)).with("rho", Json::num(l.rho)).with("rho_p", Json::num(l.rho_p)).with("slope", Json::num(l.slope)).with("intercept", Json::num(l.intercept)).with("r2", Json::num(l.r2))
        };
        match word(input, "between").unwrap_or("samples") {
            "cells" => {
                let si = self.sample_arg(input)?;
                let node = self.node_at(si, &path)?;
                let x = self.channel_arg(si, word(input, "x_channel").ok_or("'x_channel' is required")?)?;
                let y = self.channel_arg(si, word(input, "y_channel").ok_or("'y_channel' is required")?)?;
                let mut on = |c: &str| -> R<Vec<f64>> {
                    let t = self.scale_of(si, c).build()?;
                    Ok(self.session.population_values(si, node, c)?.into_iter().map(|v| t.forward(v)).collect())
                };
                let l = correlate::line(&on(&x)?, &on(&y)?)?;
                let text = format!(
                    "{} against {} in the cells of {} (sample {si}), each on its plotted axis. {} With many cells any relation is significant: read r, not p.",
                    self.session.channel_label(&y),
                    self.session.channel_label(&x),
                    path_text(&path),
                    say(&l, "cells")
                );
                let png = self.rd_picture(si, &path, &x, &y);
                Ok(ToolOutput { text, png, is_error: false, data: Some(data(&l)) })
            }
            "samples" => {
                let samples = if input.get("samples").is_some() { self.an_samples(input)? } else { (0..self.session.samples().len()).collect() };
                let side = |app: &App, m: &str, c: &str, p: &[String]| -> R<(crate::stats_table::Metric, String, String)> {
                    let metric = parse_metric(word(input, m).unwrap_or("pct_parent"))?;
                    let chan = match word(input, c) {
                        Some(c) => app.channel_arg(samples[0], c)?,
                        None if metric.needs_channel() => return Err(format!("this '{m}' needs '{c}'")),
                        None => String::new(),
                    };
                    let name = format!("{} of {}{}", metric.label(), path_text(p), if chan.is_empty() { String::new() } else { format!(", {}", app.session.channel_label(&chan)) });
                    Ok((metric, chan, name))
                };
                let (mx, cx, nx) = side(self, "x_metric", "x_channel", &path)?;
                let (my, cy, ny) = side(self, "y_metric", "y_channel", &y_path)?;
                if (mx, &cx, &path) == (my, &cy, &y_path) {
                    return Err("both sides are the same measurement; choose another population, measure or channel for one of them".into());
                }
                let mut points = Vec::new();
                for &si in &samples {
                    let (Ok(a), Ok(b)) = (self.node_at(si, &path), self.node_at(si, &y_path)) else { continue };
                    if let (Some(x), Some(y)) = (node_stat(&mut self.session, si, a, mx, &cx), node_stat(&mut self.session, si, b, my, &cy)) {
                        if x.is_finite() && y.is_finite() {
                            points.push((self.session.sample(si).name.trim_end_matches(".fcs").to_string(), x, y));
                        }
                    }
                }
                self.rd_relation(points, nx, ny, "samples", samples.len(), say, data)
            }
            "channels" => {
                if path == y_path {
                    return Err("give 'y_population': the second population, compared with the first over the channels".into());
                }
                let si = self.sample_arg(input)?;
                let (a, b) = (self.node_at(si, &path)?, self.node_at(si, &y_path)?);
                let chans: Vec<String> = match input.get("channels").and_then(Json::as_arr).filter(|c| !c.is_empty()) {
                    Some(c) => c.iter().map(|c| self.channel_arg(si, c.as_str().ok_or("'channels' are channel names")?)).collect::<R<_>>()?,
                    None => super::discover_view::default_features(self.session.sample(si)),
                };
                let mut points = Vec::new();
                for c in &chans {
                    let t = self.scale_of(si, c).build()?;
                    let mid = |app: &mut App, n: NodeId| -> R<f64> { Ok(t.forward(sf_core::stats::median(&app.session.population_values(si, n, c)?))) };
                    points.push((self.session.channel_label(c), mid(self, a)?, mid(self, b)?));
                }
                self.rd_relation(points, format!("Median of {} (plotted axis)", path_text(&path)), format!("Median of {} (plotted axis)", path_text(&y_path)), "channels", chans.len(), say, data)
            }
            o => Err(format!("'between' is samples, cells or channels, not '{o}'")),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn rd_relation(&self, points: Vec<(String, f64, f64)>, nx: String, ny: String, of: &str, asked: usize, say: impl Fn(&correlate::Line, &str) -> String, data: impl Fn(&correlate::Line) -> Json) -> R<ToolOutput> {
        let (x, y): (Vec<f64>, Vec<f64>) = points.iter().map(|p| (p.1, p.2)).unzip();
        let l = correlate::line(&x, &y)?;
        let mut text = format!("{ny} against {nx}. {}", say(&l, of));
        if points.len() < asked {
            text.push_str(&format!(" {} of {asked} {of} had both values.", points.len()));
        }
        if l.n < 6 {
            text.push_str(" So few points say little: look at the graph.");
        }
        for p in &points {
            text.push_str(&format!("\n{}\t{}\t{}", p.0, fmt_val(p.1), fmt_val(p.2)));
        }
        let d = data(&l).with("points", Json::Arr(points.iter().map(|p| Json::obj().with("name", Json::Str(p.0.clone())).with("x", Json::num(p.1)).with("y", Json::num(p.2))).collect()));
        let r = crate::relation_plot::Relation { title: format!("{ny} against {nx}"), note: format!("r = {:.3}, p = {}, n = {}", l.r, p_word(l.p), l.n), x_label: nx, y_label: ny, points, line: (l.slope, l.intercept) };
        let png = crate::raster::to_png(&crate::raster::rasterize(&crate::relation_plot::figure(&r), 150.0, false)?, 150.0)?;
        Ok(ToolOutput { text, png: Some(png), is_error: false, data: Some(d) })
    }
}

fn p_word(p: f64) -> String {
    if !p.is_finite() {
        "not defined".into()
    } else if p < 1e-4 {
        "below 0.0001".into()
    } else {
        format!("{p:.4}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;

    fn j(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    fn normal(r: &mut Rng) -> f64 {
        (-2.0 * (1.0 - r.next_f64()).ln()).sqrt() * (std::f64::consts::TAU * r.next_f64()).cos()
    }

    /// A culture: 50 % G1, 30 % S, 15 % G2, 5 % M; `g1` is where the G1 peak lies in this sample.
    fn culture(name: &str, g1: f64, seed: u64) -> LoadedSample {
        let mut r = Rng::new(seed);
        let mut ev = Vec::new();
        for i in 0..8000 {
            let (dna, label, mit) = match i % 20 {
                0..=9 => (1.0, false, false),
                10..=15 => (1.0 + r.next_f64(), true, false),
                16..=18 => (2.0, false, false),
                _ => (2.0, false, true),
            };
            let b = if label { 20_000.0 * (0.25 * normal(&mut r)).exp() } else { 150.0 * dna + 120.0 * normal(&mut r) };
            let p = if mit { 15_000.0 * (0.2 * normal(&mut r)).exp() } else { 100.0 * normal(&mut r) };
            let d = g1 * dna * (1.0 + 0.04 * normal(&mut r));
            ev.extend([d, 0.9 * d * (1.0 + 0.01 * normal(&mut r)), b, p].map(|v| v as f32));
        }
        LoadedSample::synthetic(name, &["DAPI-A", "DAPI-H", "BrdU-A", "pH3-A"], vec![262_144.0; 4], ev)
    }

    fn pct(app: &mut App, si: usize, path: &[&str], of: &[&str]) -> f64 {
        let n = |app: &mut App, p: &[&str]| {
            let node = if p.is_empty() { sf_gating::GateTree::ROOT } else { app.session.tree(si).find(p).unwrap_or_else(|| panic!("no {p:?}")) };
            app.session.population_rows(si, node).unwrap().len() as f64
        };
        100.0 * n(app, path) / n(app, of)
    }

    #[test]
    fn the_phases_become_gates_that_follow_each_samples_own_peaks() {
        let mut app = App::new();
        app.session.add_sample(culture("a.fcs", 50_000.0, 1));
        app.session.add_sample(culture("b.fcs", 33_000.0, 2));
        let r = app.run_tool("gate_cell_cycle", &j(r#"{"samples":"all","mitosis_channel":"pH3-A","s_parts":3}"#));
        assert!(!r.is_error && r.png.is_some(), "{}", r.text);
        assert!(r.text.contains("opens on a linear axis") && matches!(app.scale_of(0, "DAPI-A"), ScaleSpec::Identity));
        for si in 0..2 {
            for (path, want) in [(vec!["G0/G1"], 50.0), (vec!["S"], 30.0), (vec!["S", "S early"], 10.0), (vec!["S", "S late"], 10.0), (vec!["G2/M", "G2"], 15.0), (vec!["G2/M", "M"], 5.0)] {
                let got = pct(&mut app, si, &path, &[]);
                assert!((got - want).abs() < 1.6, "sample {si} {path:?}: {got}");
            }
        }
        // the numbers reported are the gates' own
        let row = &r.data.as_ref().unwrap().get("samples").unwrap().as_arr().unwrap()[1];
        let cells = row.get("cells").unwrap().as_f64().unwrap();
        let all = app.session.sample(1).n_events as f64;
        assert!((row.get("s_pct").unwrap().as_f64().unwrap() * cells / all - pct(&mut app, 1, &["S"], &[])).abs() < 0.05);
        // again with other settings: the gate moves and what was gated below it stays
        assert!(!app.run_tool("create_gate", &j(r#"{"sample":1,"parent":["G0/G1"],"name":"Mine","type":"interval","x_channel":"pH3-A","x_min":0,"x_max":200}"#)).is_error);
        let before = pct(&mut app, 1, &["G0/G1"], &[]);
        let again = app.run_tool("gate_cell_cycle", &j(r#"{"sample":1,"mitosis_channel":"pH3-A","s_parts":3,"strictness":1}"#));
        assert!(!again.is_error, "{}", again.text);
        let after = pct(&mut app, 1, &["G0/G1"], &[]);
        assert!(after < before - 2.0, "{before} -> {after}\n{}", again.text);
        assert!(app.session.tree(1).find(&["G0/G1", "Mine"]).is_some());
        app.session.undo(1);
        app.session.undo(1);
        app.session.undo(1);
        assert!(app.session.tree(1).find(&["S"]).is_none() && app.session.tree(1).find(&["G0/G1"]).is_none(), "one undo step");
        assert!(app.run_tool("gate_cell_cycle", &j(r#"{"label_channel":"DAPI-A"}"#)).is_error);
        assert!(app.run_tool("gate_cell_cycle", &j(r#"{"strictness":99}"#)).is_error);
    }

    #[test]
    fn only_what_was_done_is_cited() {
        let mut app = App::new();
        app.session.add_sample(culture("Debarcoded_leiden.fcs", 50_000.0, 6));
        assert!(app.run_tool("cluster_paths", &j(r#"{}"#)).is_error);
        assert!(!app.run_tool("gate_cell_cycle", &j(r#"{}"#)).is_error);
        let m = app.methods_text();
        let refs = &m[m.find("References:").unwrap_or_else(|| panic!("{m}"))..];
        assert!(refs.contains("Dolbeare") && !refs.contains("Street K") && !refs.contains("Zunder") && !refs.contains("Traag"), "{refs}");
        assert!(m.starts_with("Flow cytometry"));
    }

    #[test]
    fn a_sample_whose_g1_lies_elsewhere_is_named() {
        let mut app = App::new();
        for (i, g1) in [44_000.0, 46_000.0, 90_000.0].into_iter().enumerate() {
            app.session.add_sample(culture(&format!("{i}.fcs"), g1, 3 + i as u64));
        }
        let r = app.run_tool("gate_cell_cycle", &j(r#"{"samples":"all"}"#));
        let line = r.text.lines().find(|l| l.starts_with("Check these")).unwrap_or_else(|| panic!("{}", r.text));
        assert!(line.contains("sample 2 (") && !line.contains("sample 0") && !line.contains("sample 1 "), "{line}");
        let two = app.run_tool("gate_cell_cycle", &j(r#"{"samples":[0,1]}"#));
        assert!(!two.is_error && !two.text.contains("Check these"), "{}", two.text);
    }

    #[test]
    fn singlets_multiplets_and_debris_are_gated_on_the_ridge() {
        let mut r = Rng::new(3);
        let mut ev = Vec::new();
        for i in 0..9000 {
            let a = 60_000.0 * (0.15 * normal(&mut r)).exp();
            let k = 0.7 * (1.0 + 0.03 * normal(&mut r));
            ev.extend(match i % 9 {
                0 => [2.0 * a, k * a],
                1 => [0.1 * a, 0.1 * k * a],
                _ => [a, k * a],
            }
            .map(|v| v as f32));
        }
        let mut app = App::new();
        app.session.add_sample(LoadedSample::synthetic("a.fcs", &["FSC-A", "FSC-H"], vec![262_144.0; 2], ev));
        let r = app.run_tool("gate_singlets", &j("{}"));
        assert!(!r.is_error, "{}", r.text);
        for (p, want) in [("Singlets", 77.8), ("Multiplets", 11.1), ("Debris", 11.1)] {
            let got = pct(&mut app, 0, &[p], &[]);
            assert!((got - want).abs() < 1.0, "{p}: {got}\n{}", r.text);
        }
        assert!(app.run_tool("gate_singlets", &j(r#"{"area_channel":"FSC-H"}"#)).is_error, "no height of a height");
        // a population of that name on other channels is somebody's work
        app.session.undo(0);
        assert!(!app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Singlets","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":90000}"#)).is_error);
        assert!(app.run_tool("gate_singlets", &j("{}")).text.contains("already another population"));
    }

    #[test]
    fn a_channel_of_numbers_gives_a_population_per_number() {
        let mut app = App::new();
        for s in 0..2 {
            let ev: Vec<f32> = (0..600).flat_map(|i| [i as f32, [1.0, 2.0, 7.0, -1.0][(i + s) % if s == 0 { 4 } else { 3 }]]).collect();
            app.session.add_sample(LoadedSample::synthetic("a.fcs", &["FSC-A", "Donor"], vec![1024.0; 2], ev));
        }
        let r = app.run_tool("gate_by_value", &j(r#"{"channel":"Donor","samples":"all"}"#));
        assert!(!r.is_error, "{}", r.text);
        assert!(r.text.contains("Donor -1 150, Donor 1 150, Donor 2 150, Donor 7 150"), "{}", r.text);
        assert!(r.text.contains("Donor -1 0, Donor 1 200, Donor 2 200, Donor 7 200"), "{}", r.text);
        assert!(app.run_tool("gate_by_value", &j(r#"{"channel":"FSC-A"}"#)).text.contains("a measurement"));
    }

    /// Two groups far apart and a third that is really two (CD4 low and high).
    fn groups() -> App {
        let mut r = Rng::new(6);
        let mut ev = Vec::new();
        for i in 0..6000 {
            let (a, b) = match i % 4 {
                0 | 1 => (300.0, 300.0),
                2 => (60_000.0, 300.0),
                _ => (60_000.0, 40_000.0),
            };
            ev.extend([a * (0.3 * normal(&mut r)).exp(), b * (0.3 * normal(&mut r)).exp()].map(|v| v as f32));
        }
        let mut app = App::new();
        app.session.add_sample(LoadedSample::synthetic("a.fcs", &["CD3-A", "CD4-A"], vec![262_144.0; 2], ev));
        for (n, lo, hi) in [("T", 5000.0, 200_000.0), ("Other", 0.0, 5000.0)] {
            assert!(!app.run_tool("create_gate", &j(&format!(r#"{{"parent":[],"name":"{n}","type":"interval","x_channel":"CD3-A","x_min":{lo},"x_max":{hi}}}"#))).is_error);
        }
        app
    }

    #[test]
    fn a_group_that_is_two_is_found_and_the_distance_is_given() {
        let mut app = groups();
        let r = app.run_tool("check_cluster_separation", &j(r#"{"populations":[["T"],["Other"]],"markers":["CD3-A","CD4-A"]}"#));
        assert!(!r.is_error, "{}", r.text);
        assert!(r.text.contains("T: ") && r.text.contains("CD4") && !r.text.contains("Other: CD"), "{}", r.text);
        let t = app.run_tool("population_tree", &j(r#"{"populations":[["T"],["Other"],[]],"markers":["CD3-A","CD4-A"],"color_by":"CD4-A"}"#));
        assert!(!t.is_error && t.png.is_some(), "{}", t.text);
        assert_eq!(t.data.unwrap().get("links").unwrap().as_arr().unwrap().len(), 2);
        assert!(app.run_tool("population_tree", &j(r#"{"populations":[["T"],["Other"]],"markers":["CD3-A"]}"#)).text.contains("three or more"));
        assert!(app.run_tool("check_cluster_separation", &j("{}")).is_error, "no clusters yet");
        assert!(app.run_tool("check_cluster_separation", &j(r#"{"populations":[["T"]],"markers":["CD3-A"]}"#)).is_error);
    }

    #[test]
    fn a_pooled_tube_is_split_by_its_barcodes() {
        let mut r = Rng::new(12);
        let key = sf_core::debarcode::choose(4, 2);
        let mut ev = Vec::new();
        for i in 0..6000 {
            let k = &key[i % 6];
            ev.extend((0..4).map(|c| if k[c] { (15_000.0 * (0.3 * normal(&mut r)).exp()) as f32 } else { (150.0 * normal(&mut r)) as f32 }));
        }
        let mut app = App::new();
        app.session.add_sample(LoadedSample::synthetic("pool.fcs", &["B1-A", "B2-A", "B3-A", "B4-A"], vec![262_144.0; 4], ev));
        let named = app.run_tool("debarcode", &j(r#"{"channels":["B1-A","B2-A","B3-A","B4-A"],"key":"Donor 1: B1-A B2-A; Donor 2: B3-A, B4-A; Donor 3: B1-A B3-A"}"#));
        assert!(!named.is_error, "{}", named.text);
        for (p, want) in [("Donor 1", 16.7), ("Donor 2", 16.7), ("Donor 3", 16.7), ("Unassigned", 50.0)] {
            let got = pct(&mut app, 0, &[p], &[]);
            assert!((got - want).abs() < 1.0, "{p} {got}\n{}", named.text);
        }
        app.session.undo(0);
        assert!(app.session.tree(0).find(&["Donor 1"]).is_none());
        let all = app.run_tool("debarcode", &j(r#"{"channels":["B1-A","B2-A","B3-A","B4-A"],"stains":2,"make_populations":false}"#));
        assert!(all.text.contains("6 samples in the key") && app.session.tree(0).find(&["Unassigned"]).is_none(), "{}", all.text);
        for bad in [r#"{"channels":["B1-A","B2-A"]}"#, r#"{"channels":["B1-A","B2-A"],"key":"A: B3-A; B: B1-A"}"#, r#"{"channels":["B1-A"],"stains":1}"#] {
            assert!(app.run_tool("debarcode", &j(bad)).is_error, "{bad}");
        }
    }

    /// Cells along a stem that forks into a CD4 and a CD8 arm.
    #[test]
    fn a_fork_in_the_map_gives_two_paths() {
        let mut r = Rng::new(8);
        let mut ev = Vec::new();
        for i in 0..6000 {
            let u = r.next_f64() * 2.0;
            let arm = (u - 1.0).max(0.0);
            let v = [3.0 * u.min(1.0), if i % 2 == 0 { 4.0 * arm } else { 0.0 }, if i % 2 == 1 { 4.0 * arm } else { 0.0 }];
            ev.extend(v.map(|v| (150.0 * (v + 0.15 * normal(&mut r)).sinh()) as f32));
        }
        let mut app = App::new();
        app.set_headless();
        app.session.add_sample(LoadedSample::synthetic("a.fcs", &["CD3-A", "CD4-A", "CD8-A"], vec![262_144.0; 3], ev));
        for (tool, q) in [("run_dim_reduction", r#"{"method":"umap","samples":[0],"markers":["CD3-A","CD4-A","CD8-A"],"max_events":3000}"#), ("wait_for_job", "{}"), ("run_clustering", r#"{"method":"kmeans","k":7}"#), ("wait_for_job", "{}")] {
            let o = app.run_tool(tool, &j(q));
            assert!(!o.is_error, "{tool}: {}", o.text);
        }
        // start at the cluster lowest in everything
        let (inp, c) = (app.disc.input.clone().unwrap(), app.disc.clus.clone().unwrap());
        let mean = |k: usize| {
            let v: Vec<f64> = (0..c.labels.len()).filter(|&i| c.labels[i] == Some(k)).map(|i| (0..3).map(|q| inp.feats[i * 3 + q] as f64).sum()).collect();
            v.iter().sum::<f64>() / v.len() as f64
        };
        let start = (0..c.n_clusters).min_by(|&a, &b| mean(a).total_cmp(&mean(b))).unwrap() + 1;
        let o = app.run_tool("cluster_paths", &j(&format!(r#"{{"start":{start}}}"#)));
        assert!(!o.is_error && o.png.is_some(), "{}", o.text);
        let data = o.data.unwrap();
        let paths = data.get("paths").unwrap().as_arr().unwrap();
        let top: Vec<String> = paths.iter().map(|p| p.get("marker_rho").unwrap().as_arr().unwrap().iter().filter(|r| r.get("rho").unwrap().as_f64().unwrap() > 0.5).map(|r| r.get("marker").unwrap().as_str().unwrap().to_string()).collect::<Vec<_>>().join("+")).collect();
        assert!(top.iter().any(|t| t.contains("CD4") && !t.contains("CD8")) && top.iter().any(|t| t.contains("CD8") && !t.contains("CD4")), "{top:?}\n{}", o.text);
        assert!(app.run_tool("cluster_paths", &j(r#"{"start":99}"#)).is_error);
        let t = app.run_tool("population_tree", &j(r#"{"color_by":"CD4-A"}"#));
        assert!(!t.is_error && t.text.contains("Tree of 7"), "{}", t.text);
        let s = app.run_tool("check_cluster_separation", &j("{}"));
        assert!(!s.is_error && s.text.contains("Nearest neighbour"), "{}", s.text);
    }

    #[test]
    fn planned_comparisons_are_reported_with_their_intervals() {
        let mut app = App::new();
        let mut r = Rng::new(2);
        for i in 0..12 {
            let share = 0.2 + 0.1 * (i / 4) as f64 + 0.03 * r.next_f64();
            let ev: Vec<f32> = (0..1000).flat_map(|k| [if (k as f64) < 1000.0 * share { 60_000.0 } else { 300.0 }, 1.0]).collect();
            app.session.add_sample(LoadedSample::synthetic(&format!("s{i}.fcs"), &["CD3-A", "Time"], vec![262_144.0; 2], ev));
        }
        assert!(!app.run_tool("create_gate", &j(r#"{"sample":0,"parent":[],"name":"T","type":"interval","x_channel":"CD3-A","x_min":5000,"x_max":200000,"apply_to":"all_samples"}"#)).is_error);
        let ask = |app: &mut App, more: &str| app.run_tool("compare_groups", &j(&format!(r#"{{"groups":{{"A":[0,1,2,3],"B":[4,5,6,7],"C":[8,9,10,11]}},"population":["T"]{more}}}"#)));
        let t = ask(&mut app, r#","posthoc":"tukey""#);
        assert!(!t.is_error && t.text.contains("+ Tukey") && t.text.matches("post hoc").count() == 3 && t.text.contains("95% CI"), "{}", t.text);
        let d = ask(&mut app, r#","posthoc":"dunnett","control":"B""#);
        assert!(d.text.contains("A vs B") && d.text.contains("C vs B") && !d.text.contains("A vs C"), "{}", d.text);
        assert!(ask(&mut app, r#","posthoc":"holm_sidak""#).text.contains("+ Holm-Sidak"));
        assert!(ask(&mut app, r#","posthoc":"dunnett","control":"Z""#).is_error && ask(&mut app, r#","posthoc":"tukey","paired":true"#).is_error);
        assert!(ask(&mut app, "").text.contains("Dunn (Bonferroni)"), "the default is as before");
    }

    #[test]
    fn correlation_per_cell_per_sample_and_per_channel() {
        let mut app = groups();
        let c = app.run_tool("correlate", &j(r#"{"between":"cells","x_channel":"CD3-A","y_channel":"CD4-A"}"#));
        assert!(!c.is_error && c.png.is_some() && c.text.contains("read r, not p"), "{}", c.text);
        assert!(app.run_tool("correlate", &j(r#"{"population":["T"]}"#)).is_error, "the same on both sides");
        // T against Other over the samples: two shares that add up to 100 %
        for s in 1..5u32 {
            let ev: Vec<f32> = (0..1000u32).flat_map(|i| [if i % 10 < s { 60_000.0 } else { 300.0 }, 300.0 + i as f32]).collect();
            app.session.add_sample(LoadedSample::synthetic(&format!("s{s}.fcs"), &["CD3-A", "CD4-A"], vec![262_144.0; 2], ev));
        }
        for p in ["T", "Other"] {
            assert!(!app.run_tool("apply_to_samples", &j(&format!(r#"{{"sample":0,"population":["{p}"]}}"#))).is_error);
        }
        let s = app.run_tool("correlate", &j(r#"{"population":["T"],"y_population":["Other"]}"#));
        assert!(!s.is_error && s.png.is_some(), "{}", s.text);
        assert!((s.data.unwrap().get("r").unwrap().as_f64().unwrap() + 1.0).abs() < 1e-3, "{}", s.text);
        let k = app.run_tool("correlate", &j(r#"{"between":"channels","population":["T"],"y_population":["Other"],"channels":["CD3-A","CD4-A"]}"#));
        assert!(k.is_error && k.text.contains("at least 3"), "{}", k.text);
    }
}
