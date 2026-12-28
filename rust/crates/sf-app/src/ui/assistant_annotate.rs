//! Cell-type annotation and automatic gate refinement for AI agents.
//!
//! * `annotate_cells`: GateMeClass (Caligola et al. 2024; `sf_core::gatemeclass`, ported from the MIT R package):
//!   a marker table (cell type -> marker + / - / mid / any) annotates the events of a population; each marker split by
//!   StreamFLOW's own mixture EM (`sf_core::mixture`) on its plotted axis. Counts per type and unassigned; the types
//!   become event-set populations only when asked (one undo step per sample).
//! * `dafi_refine_gate`: DAFi (Lee et al. 2018; `sf_core::dafi`, ported from the MIT C program): the parent of a
//!   gate is clustered on many channels at once and the clusters whose centres lie inside the gate are kept, so the
//!   gate follows the population rather than the drawn outline. Reports what changed; a population only on request.

use super::assistant_tools::{fmt_count, fmt_val, path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use sf_core::gatemeclass::{self, Sign, SplitRule};
use sf_core::json::Json;
use sf_core::mixture::Covariance;
use sf_gating::{GateKind, GateTree, NodeId};

type R<T> = Result<T, String>;

fn num(input: &Json, key: &str) -> Option<f64> {
    input.get(key).and_then(Json::as_f64)
}

fn flag(input: &Json, key: &str) -> bool {
    input.get(key).and_then(Json::as_bool).unwrap_or(false)
}

/// A whole number argument at least `min`, or the default.
fn count_arg(input: &Json, key: &str, default: usize, min: usize) -> R<usize> {
    match num(input, key) {
        None => Ok(default),
        Some(v) if v.fract() == 0.0 && v >= min as f64 => Ok(v as usize),
        Some(v) => Err(format!("'{key}' must be a whole number of at least {min}, not {v}")),
    }
}

/// Split one CSV/TSV line (quotes allowed).
fn csv_fields(line: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c == sep && !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_string()).collect()
}

/// The rows of a marker table: inline JSON or a CSV/TSV file (wide: type, then one column per marker; narrow: type
/// and a "CD3+CD4-" signature).
fn table_rows(input: &Json, known: &[String]) -> R<Vec<(String, Vec<(String, Sign)>)>> {
    let sig_row = |name: &str, v: &Json| -> R<(String, Vec<(String, Sign)>)> {
        match v {
            Json::Str(s) => Ok((name.to_string(), gatemeclass::parse_narrow(s, known).map_err(|e| format!("{name}: {e}"))?)),
            Json::Obj(m) => Ok((
                name.to_string(),
                m.iter().map(|(k, s)| s.as_str().ok_or_else(|| format!("{name}: the sign of {k} must be a string such as \"+\"")).and_then(|s| Sign::parse(s).map_err(|e| format!("{name}, {k}: {e}"))).map(|s| (k.clone(), s))).collect::<R<Vec<_>>>()?,
            )),
            _ => Err(format!("{name}: give the markers as {{\"CD3\": \"+\"}} or as \"CD3+CD4-\"")),
        }
    };
    if let Some(t) = input.get("marker_table") {
        return match t {
            Json::Obj(m) => m.iter().map(|(k, v)| sig_row(k, v)).collect(),
            Json::Arr(a) => a
                .iter()
                .map(|row| {
                    let name = ["name", "type", "cell", "cell_type"].iter().find_map(|k| row.get(k).and_then(Json::as_str)).ok_or("each row of 'marker_table' needs a \"name\"")?;
                    let v = ["markers", "signature", "gate"].iter().find_map(|k| row.get(k)).ok_or_else(|| format!("{name}: give \"markers\""))?;
                    sig_row(name, v)
                })
                .collect(),
            _ => Err("'marker_table' must be an object {\"Treg\": {\"CD4\": \"+\", \"CD25\": \"+\"}} or a list of rows".into()),
        };
    }
    let Some(path) = input.get("path").and_then(Json::as_str) else {
        return Err("give the cell types: 'marker_table' (inline) or 'path' (a .csv/.tsv file)".into());
    };
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    let lines: Vec<&str> = text.lines().map(|l| l.trim_start_matches('\u{feff}')).filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')).collect();
    let Some(head) = lines.first() else { return Err(format!("{path} is empty")) };
    let sep = if head.contains('\t') { '\t' } else if head.contains(';') && !head.contains(',') { ';' } else { ',' };
    let header = csv_fields(head, sep);
    if header.len() < 2 {
        return Err(format!("{path}: the first line must name the columns (type, then markers; or type and a signature)"));
    }
    let narrow = header.len() == 2 && ["gate", "signature", "markers", "phenotype"].contains(&header[1].to_ascii_lowercase().as_str());
    lines[1..]
        .iter()
        .map(|l| {
            let f = csv_fields(l, sep);
            let name = f.first().cloned().unwrap_or_default();
            if narrow {
                sig_row(&name, &Json::Str(f.get(1).cloned().unwrap_or_default()))
            } else {
                let signs = header[1..].iter().zip(f.iter().skip(1).chain(std::iter::repeat(&String::new()))).map(|(m, s)| Sign::parse(s).map(|s| (m.clone(), s)).map_err(|e| format!("{name}, {m}: {e}"))).collect::<R<Vec<_>>>()?;
                Ok((name, signs))
            }
        })
        .collect()
}

impl App {
    pub(super) fn run_annotate_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "annotate_cells" => self.an_annotate(input),
            "dafi_refine_gate" => self.an_dafi(input),
            _ => return None,
        };
        Some(r.unwrap_or_else(ToolOutput::err))
    }

    /// The samples a command works on: 'samples' (a list, or "all"), else 'sample', else the one shown.
    pub(super) fn an_samples(&self, input: &Json) -> R<Vec<usize>> {
        self.need_samples()?;
        let n = self.session.samples().len();
        match input.get("samples") {
            None | Some(Json::Null) => Ok(vec![self.sample_arg(input)?]),
            Some(Json::Str(s)) if s.eq_ignore_ascii_case("all") => Ok((0..n).collect()),
            Some(Json::Arr(a)) if !a.is_empty() => {
                let mut v: Vec<usize> = a.iter().map(|x| x.as_f64().filter(|&x| x >= 0.0 && (x as usize) < n && x.fract() == 0.0).map(|x| x as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect::<R<_>>()?;
                v.dedup();
                Ok(v)
            }
            _ => Err("'samples' must be a list of sample numbers or \"all\"".into()),
        }
    }

    /// The axis transform of a channel and the 0-1 span of its axis (bottom, top on the display scale).
    fn an_axis(&self, si: usize, chan: &str) -> R<(Box<dyn sf_core::transforms::Transform + Send + Sync>, f64, f64)> {
        let t = self.scale_of(si, chan).build()?;
        let range = self.session.sample(si).range_of(chan);
        let (lo, hi) = (t.forward(0.0).min(0.0), t.forward(range));
        if !(hi > lo) {
            return Err(format!("the axis of {chan} has no span"));
        }
        Ok((t, lo, hi))
    }

    /// No event-set population may replace a hand-drawn gate of the same name.
    pub(super) fn an_free_name(&self, si: usize, parent: NodeId, name: &str) -> R<()> {
        let t = self.session.tree(si);
        for &k in t.children(parent).map_err(|e| e.to_string())? {
            if t.name(k).ok() == Some(name) && self.session.gate_of(si, k).is_some_and(|g| !matches!(g.kind, GateKind::Indexed(_))) {
                return Err(format!("sample {si} already has a drawn gate '{name}' there; choose another name (name_prefix / name)"));
            }
        }
        Ok(())
    }

    fn an_annotate(&mut self, input: &Json) -> R<ToolOutput> {
        let samples = self.an_samples(input)?;
        let path = path_arg(input, "population")?;
        let s0 = samples[0];
        // names a narrow signature may use: every marker name and channel name of the first sample
        let mut known: Vec<String> = Vec::new();
        for c in &self.session.sample(s0).channels {
            known.push(c.clone());
            if let Some(m) = self.session.marker(c) {
                known.push(m);
            }
        }
        let mut rows = table_rows(input, &known)?;
        // The same table gives the same result however it was written (an inline object, whose keys arrive sorted,
        // or a CSV in the file's order): rows by name, markers by name, and '*' (any) the same as leaving it out.
        for (_, r) in rows.iter_mut() {
            r.retain(|(_, s)| *s != Sign::Any);
            r.sort_by_key(|(m, _)| m.to_ascii_lowercase());
        }
        rows.sort_by_key(|(n, _)| n.trim().to_ascii_lowercase());
        let table = gatemeclass::Table::from_rows(&rows)?;
        let covariance = match input.get("variances").and_then(Json::as_str).unwrap_or("equal") {
            "equal" | "E" | "e" => Covariance::Tied,
            "unequal" | "V" | "v" => Covariance::Full,
            o => return Err(format!("'variances' is equal (GateMeClass's default, mclust \"E\") or unequal (\"V\"), not '{o}'")),
        };
        let split_rule = match input.get("split_rule").and_then(Json::as_str).unwrap_or("occupied") {
            "occupied" => SplitRule::Occupied,
            "bic" => SplitRule::Bic,
            o => return Err(format!("'split_rule' is occupied (GateMeClass) or bic, not '{o}'")),
        };
        let refine = if flag(input, "refine_unassigned") { Some(count_arg(input, "k", 20, 1)?) } else { None };
        let settings = gatemeclass::Settings {
            covariance,
            split_rule,
            min_events: count_arg(input, "min_events", 50, 2)?,
            fit_events: count_arg(input, "fit_events", 20_000, 100)?,
            refine,
            refine_train: 10_000,
            seed: num(input, "seed").map_or(1, |v| v as u64),
        };
        let pooled = flag(input, "pooled");
        let m = table.markers.len();
        // resolve the markers and read every sample's population on the plotted axes
        struct Part {
            si: usize,
            node: NodeId,
            rows: Vec<usize>,
            chans: Vec<String>,
            x: Vec<f64>,
        }
        let mut parts = Vec::new();
        for &si in &samples {
            let node = self.node_at(si, &path)?;
            let chans: Vec<String> = table.markers.iter().map(|mk| self.channel_arg(si, mk)).collect::<R<_>>()?;
            let rows = self.session.population_rows(si, node)?;
            let mut x = vec![0.0; rows.len() * m];
            for (j, ch) in chans.iter().enumerate() {
                let (t, _, _) = self.an_axis(si, ch)?;
                let vals = self.session.population_values(si, node, ch)?;
                for (i, v) in vals.iter().enumerate() {
                    let y = t.forward(*v);
                    x[i * m + j] = if y.is_finite() { y } else { 0.0 };
                }
            }
            parts.push(Part { si, node, rows, chans, x });
        }
        if parts.iter().all(|p| p.rows.is_empty()) {
            return Err(format!("{} holds no events", path_text(&path)));
        }
        // annotate: each sample alone, or all pooled (one set of splits)
        let mut results: Vec<(usize, gatemeclass::Annotation)> = Vec::new();
        if pooled {
            let n: usize = parts.iter().map(|p| p.rows.len()).sum();
            let x: Vec<f64> = parts.iter().flat_map(|p| p.x.iter().copied()).collect();
            let a = gatemeclass::annotate(&x, n, &table, &settings)?;
            let mut at = 0;
            for (pi, p) in parts.iter().enumerate() {
                let len = p.rows.len();
                let mut counts = vec![0; table.types.len()];
                let labels: Vec<Option<usize>> = a.labels[at..at + len].to_vec();
                labels.iter().flatten().for_each(|&t| counts[t] += 1);
                let unassigned = labels.iter().filter(|l| l.is_none()).count();
                let part = gatemeclass::Annotation { labels, signatures: a.signatures[at..at + len].to_vec(), counts, unassigned, ambiguous: 0, refined: 0, steps: if pi == 0 { a.steps.clone() } else { vec![] } };
                results.push((pi, part));
                at += len;
            }
            if let Some(first) = results.first_mut() {
                first.1.ambiguous = a.ambiguous;
                first.1.refined = a.refined;
            }
        } else {
            for (pi, p) in parts.iter().enumerate() {
                if p.rows.is_empty() {
                    results.push((pi, gatemeclass::Annotation { labels: vec![], signatures: vec![], counts: vec![0; table.types.len()], unassigned: 0, ambiguous: 0, refined: 0, steps: vec![] }));
                    continue;
                }
                results.push((pi, gatemeclass::annotate(&p.x, p.rows.len(), &table, &settings).map_err(|e| format!("sample {}: {e}", p.si))?));
            }
        }
        // the text
        let table_text: Vec<String> = table.types.iter().map(|t| format!("{} = {}", t.name, table.markers.iter().zip(&t.signs).filter(|(_, s)| **s != Sign::Any).map(|(mk, s)| format!("{mk}{}", s.text())).collect::<Vec<_>>().join(" "))).collect();
        let mut out = format!(
            "GateMeClass annotation (Caligola et al. 2024) of {} in {} sample(s){}.\nTable: {}.\nMarkers on their plotted axes: {}.\n",
            path_text(&path),
            samples.len(),
            if pooled { ", pooled (one set of splits for all)" } else { ", each sample on its own" },
            table_text.join("; "),
            table.markers.iter().zip(&parts[0].chans).map(|(mk, c)| if mk == c { mk.clone() } else { format!("{mk} ({c})") }).collect::<Vec<_>>().join(", ")
        );
        out.push_str(&format!(
            "Settings: variances {} (requested {}), split rule {}, a group needs {} events to be split, mixtures fitted on at most {} events per group (seed {}), unassigned events {}.\n",
            if covariance == Covariance::Tied { "equal" } else { "unequal" },
            input.get("variances").and_then(Json::as_str).unwrap_or("default"),
            if split_rule == SplitRule::Bic { "BIC (2 components must beat 1)" } else { "occupied (GateMeClass: both classes hold events)" },
            settings.min_events,
            fmt_count(settings.fit_events),
            settings.seed,
            match refine {
                Some(k) => format!("refined by their {k} nearest assigned events (at most 10,000 of them)"),
                None => "left unassigned".into(),
            }
        ));
        let mut sample_json = Vec::new();
        for (pi, a) in &results {
            let p = &parts[*pi];
            let n = p.rows.len();
            let pct = |c: usize| if n > 0 { 100.0 * c as f64 / n as f64 } else { 0.0 };
            out.push_str(&format!("\nSample {} ({}): {} events.\n", p.si, self.session.sample(p.si).name, fmt_count(n)));
            let mut order: Vec<usize> = (0..table.types.len()).collect();
            order.sort_by(|&x, &y| a.counts[y].cmp(&a.counts[x]));
            for t in order {
                out.push_str(&format!("- {}: {} ({:.2}%)\n", table.types[t].name, fmt_count(a.counts[t]), pct(a.counts[t])));
            }
            out.push_str(&format!("- unassigned: {} ({:.2}%){}\n", fmt_count(a.unassigned), pct(a.unassigned), if a.ambiguous > 0 { format!(", of which {} matched several types without a winner", fmt_count(a.ambiguous)) } else { String::new() }));
            if a.refined > 0 {
                out.push_str(&format!("  ({} unassigned events were given the type of their nearest neighbours)\n", fmt_count(a.refined)));
            }
            // how each marker was split
            let mut split_json = Vec::new();
            for st in &a.steps {
                let (t, _, _) = self.an_axis(p.si, &p.chans[st.marker])?;
                let group = if st.group.is_empty() { "all events".to_string() } else { st.group.iter().map(|(j, c)| format!("{}{}", table.markers[*j], *c as char)).collect::<Vec<_>>().join(" ") };
                let line = match &st.outcome {
                    gatemeclass::Outcome::Split { boundaries, counts } => format!(
                        "split at {} (data values): {} -{}, {} +",
                        boundaries.iter().map(|b| fmt_val(t.inverse(*b))).collect::<Vec<_>>().join(" and "),
                        fmt_count(counts[0]),
                        if counts[1] > 0 { format!(", {} mid", fmt_count(counts[1])) } else { String::new() },
                        fmt_count(counts[2])
                    ),
                    gatemeclass::Outcome::NotSplit(why) => format!("not split ({why})"),
                    gatemeclass::Outcome::TooFew => format!("not split (fewer than {} events)", settings.min_events),
                    gatemeclass::Outcome::Failed(why) => format!("not split: the mixture failed ({why})"),
                };
                split_json.push(Json::obj().with("marker", Json::Str(table.markers[st.marker].clone())).with("group", Json::Str(group.clone())).with("events", Json::num(st.events as f64)).with("result", Json::Str(line.clone())));
                if a.steps.len() <= 24 || st.group.is_empty() || matches!(st.outcome, gatemeclass::Outcome::Failed(_)) {
                    out.push_str(&format!("  {} in {} ({} events): {line}\n", table.markers[st.marker], group, fmt_count(st.events)));
                }
            }
            if a.steps.len() > 24 {
                out.push_str(&format!("  ({} more splits inside groups: in the data)\n", a.steps.iter().filter(|s| !s.group.is_empty()).count()));
            }
            sample_json.push(
                Json::obj()
                    .with("sample", Json::num(p.si as f64))
                    .with("events", Json::num(n as f64))
                    .with("types", Json::Arr(table.types.iter().zip(&a.counts).map(|(t, &c)| Json::obj().with("type", Json::Str(t.name.clone())).with("count", Json::num(c as f64)).with("pct", Json::num(pct(c)))).collect()))
                    .with("unassigned", Json::num(a.unassigned as f64))
                    .with("ambiguous", Json::num(a.ambiguous as f64))
                    .with("refined", Json::num(a.refined as f64))
                    .with("splits", Json::Arr(split_json)),
            );
        }
        // populations, only when asked
        let mut made = Vec::new();
        if flag(input, "make_populations") {
            let prefix = input.get("name_prefix").and_then(Json::as_str).unwrap_or("GMC").trim().to_string();
            let name_of = |t: &str| if prefix.is_empty() { t.to_string() } else { format!("{prefix}: {t}") };
            let with_unassigned = flag(input, "include_unassigned");
            for (pi, a) in &results {
                let p = &parts[*pi];
                let mut groups: Vec<(String, Vec<u32>)> = table.types.iter().map(|t| (name_of(&t.name), Vec::new())).collect();
                let mut none = Vec::new();
                for (l, &r) in a.labels.iter().zip(&p.rows) {
                    match l {
                        Some(t) => groups[*t].1.push(r as u32),
                        None => none.push(r as u32),
                    }
                }
                if with_unassigned {
                    groups.push((name_of("unassigned"), none));
                }
                for (nm, _) in &groups {
                    self.an_free_name(p.si, p.node, nm)?;
                }
                let k = groups.len();
                self.session.add_index_populations(p.si, p.node, groups)?;
                made.push((p.si, k));
            }
            out.push_str(&format!(
                "\nMade {} population(s) per sample under {} ({}), one undo step per sample; they are event sets of these files (not drawn gates).",
                made.first().map_or(0, |m| m.1),
                path_text(&path),
                if prefix.is_empty() { "named after the types".to_string() } else { format!("named '{prefix}: <type>'") }
            ));
            self.status = format!("AI agent annotated cell types in {} sample(s). Ctrl+Z to undo.", made.len());
        } else {
            out.push_str("\nNothing was changed: pass make_populations true to make each type a population.");
        }
        let data = Json::obj()
            .with("population", Json::Arr(path.iter().cloned().map(Json::Str).collect()))
            .with("markers", Json::Arr(table.markers.iter().zip(&parts[0].chans).map(|(mk, c)| Json::obj().with("marker", Json::Str(mk.clone())).with("channel", Json::Str(c.clone()))).collect()))
            .with("pooled", Json::Bool(pooled))
            .with(
                "settings",
                Json::obj()
                    .with("variances", Json::Str(if covariance == Covariance::Tied { "equal" } else { "unequal" }.into()))
                    .with("split_rule", Json::Str(if split_rule == SplitRule::Bic { "bic" } else { "occupied" }.into()))
                    .with("min_events", Json::num(settings.min_events as f64))
                    .with("fit_events", Json::num(settings.fit_events as f64))
                    .with("refine_k", refine.map_or(Json::Null, |k| Json::num(k as f64)))
                    .with("seed", Json::num(settings.seed as f64)),
            )
            .with("samples", Json::Arr(sample_json))
            .with("populations_made", Json::Bool(!made.is_empty()));
        Ok(ToolOutput::ok(out).with_data(data))
    }

    fn an_dafi(&mut self, input: &Json) -> R<ToolOutput> {
        let samples = self.an_samples(input)?;
        let gpath = path_arg(input, "gate")?;
        if gpath.is_empty() {
            return Err("'gate' is required: the path of the gate to refine".into());
        }
        let ppath = gpath[..gpath.len() - 1].to_vec();
        let gname = gpath.last().cloned().unwrap_or_default();
        let settings = sf_core::dafi::Settings {
            k: count_arg(input, "k", 200, 1)?,
            max_iter: count_arg(input, "max_iter", 100, 1)?,
            fit_events: count_arg(input, "fit_events", 50_000, 100)?,
            seed: num(input, "seed").map_or(2, |v| v as u64),
        };
        let new_name = input.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| format!("DAFi {gname}"));
        let make = flag(input, "make_population");
        let requested_channels: Vec<String> = input.get("channels").and_then(Json::as_arr).map(|a| a.iter().filter_map(Json::as_str).map(str::to_string).collect()).unwrap_or_default();
        let mut out = format!("DAFi (Lee et al. 2018) refinement of {}: the parent's events clustered on many channels at once; the clusters whose centres lie inside the gate are kept whole.\n", path_text(&gpath));
        let mut sample_json = Vec::new();
        for &si in &samples {
            let gnode = self.node_at(si, &gpath)?;
            let parent = self.session.tree(si).parent(gnode).ok().flatten().unwrap_or(GateTree::ROOT);
            let gate = self.session.gate_of(si, gnode).ok_or_else(|| format!("{} is not a gate", path_text(&gpath)))?;
            if matches!(gate.kind, GateKind::Indexed(_)) || gate.is_dynamic() {
                return Err(format!("{} is {}: DAFi needs a drawn gate (rectangle, polygon, ellipse, interval or quadrant) to test cluster centres against", path_text(&gpath), if gate.is_dynamic() { "a percentile/tethered gate" } else { "an event set" }));
            }
            // the channels: those asked for (or every named marker), always with the gate's own
            let mut chans: Vec<String> = Vec::new();
            if requested_channels.is_empty() {
                let all = self.session.sample(si).channels.clone();
                for c in &all {
                    let processed = [crate::sample::COMP_PREFIX, crate::sample::UNMIX_PREFIX].iter().any(|p| all.contains(&format!("{p}{c}")));
                    if self.session.marker(c).is_some() && !processed {
                        chans.push(c.clone());
                    }
                }
            } else {
                for c in &requested_channels {
                    chans.push(self.channel_arg(si, c)?);
                }
            }
            let mut added = Vec::new();
            for g in std::iter::once(&gate.x_chan).chain(gate.y_chan.iter()) {
                if !chans.contains(g) {
                    chans.push(g.clone());
                    added.push(g.clone());
                }
            }
            let d = chans.len();
            let rows = self.session.population_rows(si, parent)?;
            let n = rows.len();
            if n < 20 {
                return Err(format!("sample {si}: the parent {} has {} events, too few to cluster", path_text(&ppath), n));
            }
            let mut x = vec![0.0; n * d];
            let mut axes = Vec::new();
            for (j, ch) in chans.iter().enumerate() {
                let (t, lo, hi) = self.an_axis(si, ch)?;
                let vals = self.session.population_values(si, parent, ch)?;
                for (i, v) in vals.iter().enumerate() {
                    let y = (t.forward(*v) - lo) / (hi - lo);
                    x[i * d + j] = if y.is_finite() { y } else { 0.0 };
                }
                axes.push((t, lo, hi));
            }
            // a centre is inside when the gate (its own shape and scales) holds the centre's raw values
            let gx = chans.iter().position(|c| *c == gate.x_chan).expect("added above");
            let gy = gate.y_chan.as_ref().map(|y| chans.iter().position(|c| c == y).expect("added above"));
            let names: Vec<String> = std::iter::once(gate.x_chan.clone()).chain(gate.y_chan.clone()).collect();
            let raw = |j: usize, v: f64| {
                let (t, lo, hi) = &axes[j];
                t.inverse(lo + v * (hi - lo))
            };
            let inside = |c: &[f64]| {
                let mut row = vec![raw(gx, c[gx]) as f32];
                if let Some(gy) = gy {
                    row.push(raw(gy, c[gy]) as f32);
                }
                sf_gating::EventView::new(&row, names.len(), &names).ok().and_then(|v| gate.mask(&v).ok()).is_some_and(|m| m.get(0))
            };
            let r = sf_core::dafi::refine(&x, n, d, &settings, &inside)?;
            let in_gate: std::collections::HashSet<usize> = self.session.population_rows(si, gnode)?.into_iter().collect();
            let kept_rows: Vec<usize> = rows.iter().zip(&r.kept).filter(|&(_, &k)| k).map(|(&row, _)| row).collect();
            let both = kept_rows.iter().filter(|r| in_gate.contains(r)).count();
            let gained = kept_rows.len() - both;
            let lost = in_gate.len() - both;
            let union = in_gate.len() + gained;
            let jaccard = if union > 0 { both as f64 / union as f64 } else { 1.0 };
            let n_kept = r.kept_clusters.iter().filter(|&&k| k).count();
            let pct = |c: usize| 100.0 * c as f64 / n.max(1) as f64;
            out.push_str(&format!(
                "\nSample {si} ({}): parent {} has {} events.\n- Settings: k requested {}, used {}{}; centres found on {} events{}; at most {} Lloyd iterations; seed {}; k-means++ start (DAFi's C draws random coordinates).\n- Channels ({}), each on its plotted axis scaled 0-1: {}{}.\n- Kept {} of {} clusters: {} events ({:.2}% of parent); the drawn gate holds {} ({:.2}%).\n- Changed: {} events added (in kept clusters, outside the outline), {} removed (inside the outline, in clusters centred outside); {} in both; Jaccard {:.3}.\n",
                self.session.sample(si).name,
                path_text(&ppath),
                fmt_count(n),
                r.k_requested,
                r.k_used,
                if r.k_used < r.k_requested { format!(" (capped at one cluster per {} fitted events)", sf_core::dafi::MIN_PER_CLUSTER) } else { String::new() },
                fmt_count(r.fitted_events),
                if r.fitted_events < n { " (a seeded sample; every event then joins its nearest centre)" } else { "" },
                settings.max_iter,
                settings.seed,
                d,
                chans.iter().map(|c| self.session.channel_label(c)).collect::<Vec<_>>().join(", "),
                if added.is_empty() { String::new() } else { format!(" (the gate's {} added to those requested)", added.join(", ")) },
                n_kept,
                r.k_used,
                fmt_count(kept_rows.len()),
                pct(kept_rows.len()),
                fmt_count(in_gate.len()),
                pct(in_gate.len()),
                fmt_count(gained),
                fmt_count(lost),
                fmt_count(both),
                jaccard
            ));
            let mut made = Json::Null;
            if make {
                self.an_free_name(si, parent, &new_name)?;
                self.session.set_index_population(si, parent, &new_name, kept_rows.iter().map(|&r| r as u32).collect())?;
                made = Json::Str(new_name.clone());
            }
            sample_json.push(
                Json::obj()
                    .with("sample", Json::num(si as f64))
                    .with("parent_events", Json::num(n as f64))
                    .with("gate_events", Json::num(in_gate.len() as f64))
                    .with("dafi_events", Json::num(kept_rows.len() as f64))
                    .with("added", Json::num(gained as f64))
                    .with("removed", Json::num(lost as f64))
                    .with("both", Json::num(both as f64))
                    .with("jaccard", Json::num(jaccard))
                    .with("k_requested", Json::num(r.k_requested as f64))
                    .with("k_used", Json::num(r.k_used as f64))
                    .with("clusters_kept", Json::num(n_kept as f64))
                    .with("fitted_events", Json::num(r.fitted_events as f64))
                    .with("channels", Json::Arr(chans.iter().cloned().map(Json::Str).collect()))
                    .with("channels_added", Json::Arr(added.into_iter().map(Json::Str).collect()))
                    .with("population", made),
            );
        }
        if make {
            out.push_str(&format!("\nMade '{new_name}' under {} in {} sample(s) (an event set of each file; one undo step per sample).", path_text(&ppath), samples.len()));
            self.status = format!("AI agent added the DAFi population '{new_name}'. Ctrl+Z to undo.");
        } else {
            out.push_str("\nNothing was changed: pass make_population true to add the refined population.");
        }
        let data = Json::obj()
            .with("gate", Json::Arr(gpath.iter().cloned().map(Json::Str).collect()))
            .with("settings", Json::obj().with("k", Json::num(settings.k as f64)).with("max_iter", Json::num(settings.max_iter as f64)).with("fit_events", Json::num(settings.fit_events as f64)).with("seed", Json::num(settings.seed as f64)))
            .with("samples", Json::Arr(sample_json));
        Ok(ToolOutput::ok(out).with_data(data))
    }
}
