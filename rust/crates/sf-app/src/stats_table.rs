//! The Statistics module's engine: one row per (sample, population), one column per statistic.
//! All numerics come from `sf_core::stats` (one place, by project convention): population SD, type-7
//! percentiles, geometric mean over x > 0 with the excluded count reported.

use crate::session::Session;
use sf_core::stats;
use sf_gating::GateTree;

/// A statistic shown under a gate's name on the plot (chosen per population, saved with the workspace).
#[derive(Debug, Clone, PartialEq)]
pub struct GateStat {
    pub metric: Metric,
    pub channel: String,
}

impl GateStat {
    pub fn label(&self) -> String {
        if self.metric.needs_channel() {
            format!("{} {}", self.metric.label(), self.channel)
        } else {
            self.metric.label()
        }
    }
}

impl Metric {
    /// A short name for files and agents (`median`, `pct_parent`, `p95`); `None` for the statistics that need
    /// more than a channel (`PctOf`, `Correlation`).
    pub fn code(self) -> Option<String> {
        Some(match self {
            Metric::Count => "count".into(),
            Metric::PctParent => "pct_parent".into(),
            Metric::PctTotal => "pct_total".into(),
            Metric::PctGrandparent => "pct_grandparent".into(),
            Metric::Median => "median".into(),
            Metric::Mean => "mean".into(),
            Metric::GeoMean => "geomean".into(),
            Metric::Mode => "mode".into(),
            Metric::Sd => "sd".into(),
            Metric::Cv => "cv".into(),
            Metric::RobustCv => "robust_cv".into(),
            Metric::RobustSd => "robust_sd".into(),
            Metric::Mad => "mad".into(),
            Metric::Min => "min".into(),
            Metric::Max => "max".into(),
            Metric::Percentile(p) => format!("p{p}"),
            Metric::PctOf | Metric::Correlation => return None,
        })
    }

    /// Read a [`Metric::code`] (and a few spellings people use).
    pub fn from_code(m: &str) -> Result<Metric, String> {
        let k = m.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        Ok(match k.as_str() {
            "count" => Metric::Count,
            "pct_parent" | "%parent" | "percent_parent" | "freq_parent" => Metric::PctParent,
            "pct_total" | "%total" | "percent_total" => Metric::PctTotal,
            "pct_grandparent" => Metric::PctGrandparent,
            "median" => Metric::Median,
            "mean" => Metric::Mean,
            "geomean" | "geo_mean" | "geometric_mean" => Metric::GeoMean,
            "mode" => Metric::Mode,
            "sd" => Metric::Sd,
            "cv" => Metric::Cv,
            "robust_cv" | "rcv" => Metric::RobustCv,
            "robust_sd" | "rsd" => Metric::RobustSd,
            "mad" => Metric::Mad,
            "min" => Metric::Min,
            "max" => Metric::Max,
            p if p.starts_with('p') && p[1..].parse::<f64>().map_or(false, |v| (0.0..=100.0).contains(&v)) => Metric::Percentile(p[1..].parse().unwrap()),
            _ => return Err(format!("unknown metric \"{m}\"; use count, pct_parent, pct_total, median, mean, geomean, sd, cv, robust_cv, robust_sd, mad, min, max or pNN")),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Metric {
    Count,
    PctParent,
    PctTotal,
    Median,
    Mean,
    GeoMean,
    Mode,
    Sd,
    Cv,
    RobustCv,
    Mad,
    Min,
    Max,
    Percentile(f64),
    /// rSD = (P84.13 − P15.87) / 2 (FlowJo's and the old app's definition).
    RobustSd,
    /// Count as a percentage of the parent's parent (undefined for a population directly under All Events' child level).
    PctGrandparent,
    /// Count as a percentage of a named population (`Extras::of`), found by path in each sample.
    PctOf,
    /// Pearson r between the channel and a second channel (`Extras::vs`); 0 when either is constant.
    Correlation,
}

/// What two statistics need besides a channel: the second channel of a correlation, the population of "% of".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Extras {
    pub vs: Option<String>,
    pub of: Option<Vec<String>>,
}

impl Metric {
    /// Statistics that need a channel (everything but the counts).
    pub fn needs_channel(self) -> bool {
        !matches!(self, Metric::Count | Metric::PctParent | Metric::PctTotal | Metric::PctGrandparent | Metric::PctOf)
    }

    /// Statistics on the Statistics screen beyond [`Metric::COMMON`].
    pub const MORE: [Metric; 4] = [Metric::RobustSd, Metric::PctGrandparent, Metric::PctOf, Metric::Correlation];

    pub fn label(self) -> String {
        match self {
            Metric::Count => "Count".into(),
            Metric::PctParent => "% of parent".into(),
            Metric::PctTotal => "% of total".into(),
            Metric::Median => "Median".into(),
            Metric::Mean => "Mean".into(),
            Metric::GeoMean => "Geo. mean".into(),
            Metric::Mode => "Mode".into(),
            Metric::Sd => "SD".into(),
            Metric::Cv => "CV %".into(),
            Metric::RobustCv => "rCV %".into(),
            Metric::Mad => "MAD".into(),
            Metric::Min => "Min".into(),
            Metric::Max => "Max".into(),
            Metric::Percentile(p) => format!("P{p}"),
            Metric::RobustSd => "rSD".into(),
            Metric::PctGrandparent => "% of grandparent".into(),
            Metric::PctOf => "% of".into(),
            Metric::Correlation => "Correlation".into(),
        }
    }

    /// What the statistic is, exactly as computed (for the Definitions sheet of an exported workbook).
    pub fn definition(self) -> String {
        match self {
            Metric::Count => "Number of events in the population.".into(),
            Metric::PctParent => "Count as a percentage of the parent population's count.".into(),
            Metric::PctTotal => "Count as a percentage of all events in the file (All Events).".into(),
            Metric::Median => "50th percentile of the channel's values in the population (type-7 interpolation).".into(),
            Metric::Mean => "Arithmetic mean of the channel's values.".into(),
            Metric::GeoMean => "Geometric mean, exp(mean(ln x)), over the values x > 0; values <= 0 are left out and their number is reported with the table.".into(),
            Metric::Mode => "Peak of the smoothed distribution (256 bins over the values' range, three box-blur passes of width 5).".into(),
            Metric::Sd => "Population standard deviation, sqrt(mean((x - mean)^2)) (divides by n).".into(),
            Metric::Cv => "100 x SD / mean (0 when the mean is 0).".into(),
            Metric::RobustCv => "100 x rSD / median, rSD = (P84.13 - P15.87) / 2.".into(),
            Metric::Mad => "Median absolute deviation from the median, unscaled.".into(),
            Metric::Min => "Smallest value.".into(),
            Metric::Max => "Largest value.".into(),
            Metric::Percentile(p) => format!("{p}th percentile (type-7: linear interpolation between order statistics, as R's default and numpy's)."),
            Metric::RobustSd => "rSD = (P84.13 - P15.87) / 2, the SD a normal distribution with the same central 68% would have.".into(),
            Metric::PctGrandparent => "Count as a percentage of the parent's parent population.".into(),
            Metric::PctOf => "Count as a percentage of the named population's count in the same sample.".into(),
            Metric::Correlation => "Pearson correlation between the channel and the second channel over the population's events (0 when either is constant).".into(),
        }
    }

    /// The column header, with what the statistic refers to (`% of Lymphocytes`, `Correlation vs PE-A`).
    pub fn header(self, extras: &Extras) -> String {
        match self {
            Metric::PctOf => format!("% of {}", extras.of.as_ref().map_or("?".to_string(), |p| pop_label(p))),
            Metric::Correlation => format!("Correlation vs {}", extras.vs.clone().unwrap_or_else(|| "?".into())),
            m => m.label(),
        }
    }

    pub const COMMON: [Metric; 13] = [
        Metric::Count,
        Metric::PctParent,
        Metric::PctTotal,
        Metric::Median,
        Metric::Mean,
        Metric::GeoMean,
        Metric::Mode,
        Metric::Sd,
        Metric::Cv,
        Metric::RobustCv,
        Metric::Mad,
        Metric::Min,
        Metric::Max,
    ];
}

#[derive(Debug, Clone)]
pub struct Row {
    pub sample: String,
    /// Population path, e.g. `["Lymphocytes", "CD3+"]` (empty = All Events).
    pub population: Vec<String>,
    /// One value per requested metric; `None` = not defined (empty population, missing channel...).
    pub values: Vec<Option<f64>>,
}

#[derive(Debug, Clone)]
pub struct Table {
    pub metrics: Vec<Metric>,
    pub channel: Option<String>,
    pub rows: Vec<Row>,
    /// Things the reader must know to interpret the numbers (geometric-mean exclusions, missing channels).
    pub notes: Vec<String>,
    /// One header per value column (`Median (CD4-A)`, `% of Lymphocytes`), in the order of `Row::values`.
    pub headers: Vec<String>,
}

pub fn pop_label(path: &[String]) -> String {
    if path.is_empty() {
        "All Events".into()
    } else {
        path.join(" ▸ ")
    }
}

/// One statistic of one population. `values` are the channel's values for its events (empty when there is no
/// channel or no events); `parent_count` is `None` for the root, whose parent is all events. Undefined (empty
/// population, no usable value) is `None`, never zero. All the maths is in `Stats`.
pub fn apply_metric(m: Metric, values: &[f64], count: usize, parent_count: Option<usize>, total: usize) -> Option<f64> {
    // events without a value do not count: a median over them would be too high, a mean no number at all
    let values = &*stats::finite(values);
    let have = !values.is_empty();
    let v = match m {
        Metric::Count => Some(count as f64),
        Metric::PctParent => {
            let denom = parent_count.unwrap_or(total);
            (denom > 0).then(|| 100.0 * count as f64 / denom as f64)
        }
        Metric::PctTotal => (total > 0).then(|| 100.0 * count as f64 / total as f64),
        _ if !have => None,
        Metric::Median => Some(stats::median(values)),
        Metric::Mean => Some(stats::mean(values)),
        Metric::GeoMean => {
            let g = stats::geo_mean(values);
            (g.excluded < g.total).then_some(g.value)
        }
        Metric::Mode => Some(stats::mode(values)),
        Metric::Sd => Some(stats::sd(values)),
        // around zero a CV has no meaning: blank, not 0
        Metric::Cv => (stats::mean(values) != 0.0).then(|| stats::cv(values)),
        Metric::RobustCv => (stats::median(values) != 0.0).then(|| stats::rcv(values)),
        Metric::Mad => Some(stats::mad(values)),
        Metric::Min => Some(stats::min(values)),
        Metric::Max => Some(stats::max(values)),
        Metric::Percentile(p) => Some(stats::percentile(values, p)),
        Metric::RobustSd => Some(stats::rsd(values)),
        // these need more than one population's values: see `compute_ext`
        Metric::PctGrandparent | Metric::PctOf | Metric::Correlation => None,
    };
    v.filter(|x| x.is_finite())
}

/// One statistic of one population of one sample (for a label on a plot). `None` when it is not defined.
pub fn node_stat(session: &mut Session, sample: usize, node: usize, metric: Metric, channel: &str) -> Option<f64> {
    let total = session.sample(sample).n_events;
    let parent = session.tree(sample).parent(node).ok().flatten();
    let (count, parent_count) = {
        let c = session.count(sample, node);
        (c, parent.map(|p| session.count(sample, p)))
    };
    let values = if metric.needs_channel() { session.population_values(sample, node, channel).unwrap_or_default() } else { Vec::new() };
    apply_metric(metric, &values, count, parent_count, total)
}

/// Compute the table for `samples` (all populations of each tree, parents before children).
pub fn compute(session: &mut Session, samples: &[usize], metrics: &[Metric], channel: Option<&str>) -> Table {
    compute_ext(session, samples, metrics, channel, &Extras::default())
}

/// [`compute`] with what correlation and "% of" need. Every statistic of a population that cannot be defined
/// (empty population, missing channel, no such named population in that sample) is blank, never zero.
pub fn compute_ext(session: &mut Session, samples: &[usize], metrics: &[Metric], channel: Option<&str>, extras: &Extras) -> Table {
    let mut rows = Vec::new();
    let mut notes = Vec::new();
    for &si in samples {
        let sname = session.sample(si).name.clone();
        let nodes = session.tree(si).self_and_descendants(GateTree::ROOT).unwrap_or_default();
        let total = session.sample(si).n_events;
        let col = channel.and_then(|c| session.sample(si).channel_index(c));
        if channel.is_some() && col.is_none() && metrics.iter().any(|m| m.needs_channel()) {
            notes.push(format!("{sname}: channel '{}' is not in this sample; channel statistics are blank", channel.unwrap()));
        }
        let vs_col = extras.vs.as_deref().and_then(|c| session.sample(si).channel_index(c));
        if metrics.contains(&Metric::Correlation) && vs_col.is_none() {
            notes.push(format!("{sname}: no second channel '{}' for the correlation", extras.vs.clone().unwrap_or_default()));
        }
        let of_node = extras.of.as_ref().and_then(|p| {
            let refs: Vec<&str> = p.iter().map(String::as_str).collect();
            if refs.is_empty() { Some(GateTree::ROOT) } else { session.tree(si).find(&refs) }
        });
        if metrics.contains(&Metric::PctOf) && of_node.is_none() {
            notes.push(format!("{sname}: has no population '{}' for '% of'", extras.of.as_ref().map_or(String::new(), |p| pop_label(p))));
        }
        // evaluate once; collect masks' rows per node
        let Ok(ev) = session.evaluation(si) else { continue };
        let counts = ev.counts.clone();
        let rows_of: Vec<Option<Vec<usize>>> = ev.masks.iter().map(|m| m.as_ref().map(|m| m.indices())).collect();
        let parent_of = |n: usize| session.tree(si).parent(n).ok().flatten();
        let parents: Vec<Option<usize>> = nodes.iter().map(|&n| parent_of(n)).collect();
        let grandparents: Vec<Option<usize>> = parents.iter().map(|p| p.and_then(parent_of)).collect();
        let s = session.sample(si);
        let d = s.channels.len();
        for (k, &node) in nodes.iter().enumerate() {
            let path = session.tree(si).path(node).unwrap_or_default();
            let values: Vec<f64> = match (col, &rows_of[node]) {
                (Some(c), Some(r)) => r.iter().map(|&i| s.events[i * d + c] as f64).collect(),
                _ => Vec::new(),
            };
            let out: Vec<Option<f64>> = metrics
                .iter()
                .map(|m| match m {
                    Metric::PctGrandparent => grandparents[k].map(|g| counts[g]).filter(|&g| g > 0).map(|g| 100.0 * counts[node] as f64 / g as f64),
                    Metric::PctOf => of_node.map(|o| counts[o]).filter(|&o| o > 0).map(|o| 100.0 * counts[node] as f64 / o as f64),
                    Metric::Correlation => match (vs_col, &rows_of[node]) {
                        (Some(vc), Some(r)) if !values.is_empty() => {
                            let ys: Vec<f64> = r.iter().map(|&i| s.events[i * d + vc] as f64).collect();
                            let (a, b): (Vec<f64>, Vec<f64>) = values.iter().zip(&ys).filter(|(a, b)| a.is_finite() && b.is_finite()).map(|(a, b)| (*a, *b)).unzip();
                            (a.len() > 1).then(|| stats::correlation(&a, &b)).filter(|x| x.is_finite())
                        }
                        _ => None,
                    },
                    m => apply_metric(*m, &values, counts[node], parents[k].map(|p| counts[p]), total),
                })
                .collect();
            let real = stats::finite(&values);
            if real.len() < values.len() {
                notes.push(format!("{sname} / {}: {} of {} events have no value in {} and were left out", pop_label(&path), values.len() - real.len(), values.len(), channel.unwrap_or("the channel")));
            }
            if metrics.contains(&Metric::GeoMean) && !real.is_empty() {
                let g = stats::geo_mean(&real);
                if g.excluded > 0 {
                    notes.push(format!("{sname} / {}: geometric mean ignored {} of {} events with value <= 0", pop_label(&path), g.excluded, g.total));
                }
            }
            rows.push(Row { sample: sname.clone(), population: path, values: out });
        }
    }
    let headers = metrics
        .iter()
        .map(|m| match (channel, m.needs_channel()) {
            (Some(c), true) => format!("{} ({c})", m.header(extras)),
            _ => m.header(extras),
        })
        .collect();
    Table { metrics: metrics.to_vec(), channel: channel.map(str::to_string), rows, notes, headers }
}

/// One table for several channels: each count statistic once, then each channel statistic for every channel
/// (`Median (CD4-A)`, `Median (PE-A)`). With no channel, only the count statistics.
pub fn compute_channels(session: &mut Session, samples: &[usize], metrics: &[Metric], channels: &[String], extras: &Extras) -> Result<Table, String> {
    let counts: Vec<Metric> = metrics.iter().copied().filter(|m| !m.needs_channel()).collect();
    let per: Vec<Metric> = metrics.iter().copied().filter(|m| m.needs_channel()).collect();
    if counts.is_empty() && (per.is_empty() || channels.is_empty()) {
        return Err("choose at least one statistic (and a channel for the channel statistics)".into());
    }
    let mut base = compute_ext(session, samples, &counts, None, extras);
    if per.is_empty() {
        return Ok(base);
    }
    for c in channels {
        let t = compute_ext(session, samples, &per, Some(c), extras);
        if t.rows.len() != base.rows.len() || t.rows.iter().zip(&base.rows).any(|(a, b)| a.sample != b.sample || a.population != b.population) {
            return Err("internal: the per-channel tables do not line up with the population rows".into());
        }
        for (r, tr) in base.rows.iter_mut().zip(t.rows) {
            r.values.extend(tr.values);
        }
        base.metrics.extend(t.metrics);
        base.headers.extend(t.headers);
        for n in t.notes {
            if !base.notes.contains(&n) {
                base.notes.push(n);
            }
        }
    }
    base.channel = (channels.len() == 1).then(|| channels[0].clone());
    Ok(base)
}

/// One CSV text cell (a sample, population, channel or marker name; never a number). A cell that a
/// spreadsheet would run as a formula (`=`, `+`, `-`, `@`, tab or carriage return first) gets a
/// leading `'`, and a cell holding a separator, quote or line break is quoted. Every CSV writer in
/// the app routes names through here; [`csv_split_line`] reads such a line back.
pub fn csv_field(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

/// Split one CSV line written with [`csv_field`] (or by a spreadsheet) on `sep`: quoted cells may hold
/// the separator and doubled quotes, and the formula guard `'` added by [`csv_field`] is removed.
pub fn csv_split_line(line: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    quoted = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' && cur.trim().is_empty() {
            cur.clear();
            quoted = true;
        } else if c == sep {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out.into_iter()
        .map(|c| {
            let c = c.trim();
            match c.strip_prefix('\'') {
                Some(rest) if rest.starts_with(['=', '+', '-', '@', '\t', '\r']) => rest.to_string(),
                _ => c.to_string(),
            }
        })
        .collect()
}

/// CSV with a header row; blanks for undefined values; full float precision (no display rounding).
pub fn to_csv(t: &Table) -> String {
    let mut out = String::from("Sample,Population");
    for h in &t.headers {
        out.push(',');
        out.push_str(&csv_field(h));
    }
    out.push('\n');
    for r in &t.rows {
        out.push_str(&csv_field(&r.sample));
        out.push(',');
        out.push_str(&csv_field(&pop_label(&r.population)));
        for v in &r.values {
            out.push(',');
            if let Some(v) = v {
                out.push_str(&format!("{v}"));
            }
        }
        out.push('\n');
    }
    out
}

/// One CSV for every sample and population: the count statistics once, then each channel statistic for each
/// channel, labelled `Median (CD4-A)`. With no channel chosen, only the counts are written: a channel is never
/// picked on the user's behalf. Returns the CSV and the notes (missing channels, geometric-mean exclusions).
pub fn wide_csv(session: &mut Session, samples: &[usize], counts: &[Metric], per_channel: &[Metric], channels: &[String]) -> Result<(String, Vec<String>), String> {
    let metrics: Vec<Metric> = counts.iter().chain(per_channel.iter()).copied().collect();
    let channels = if per_channel.is_empty() { &[][..] } else { channels };
    let t = compute_channels(session, samples, &metrics, channels, &Extras::default())?;
    Ok((to_csv(&t), t.notes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::Shape;
    use crate::sample::LoadedSample;

    /// 10 events: x = 0..9 (FITC), y = 1 (PE).
    fn session() -> (Session, usize) {
        let events: Vec<f32> = (0..10).flat_map(|i| [i as f32, 1.0]).collect();
        let mut s = Session::new();
        let i = s.add_sample(LoadedSample::synthetic("a.fcs", &["FITC-A", "PE-A"], vec![1024.0; 2], events));
        let w = s.open_population(i, GateTree::ROOT).unwrap();
        // "High" = FITC in [5, 10): 5 events (5..9)
        {
            let win = s.window_mut(w).unwrap();
            win.x_scale = sf_core::scale::ScaleSpec::Identity;
            win.y_scale = sf_core::scale::ScaleSpec::Identity;
        }
        s.commit_shape(w, &Shape::Rect { x0: 5.0, x1: 10.0, y0: -1.0, y1: 5.0 }, "High").unwrap();
        (s, i)
    }

    #[test]
    fn events_without_a_value_are_left_out_and_a_cv_around_zero_is_blank() {
        let of = |m: Metric, v: &[f64]| apply_metric(m, v, v.len(), None, v.len());
        let v = [f64::NAN, 1.0, 2.0, 3.0, f64::INFINITY];
        assert_eq!(of(Metric::Median, &v), Some(2.0));
        assert_eq!(of(Metric::Mean, &v), Some(2.0));
        assert_eq!(of(Metric::Mean, &[f64::NAN]), None);
        assert_eq!(of(Metric::Cv, &[-1.0, 1.0]), None);
        assert_eq!(of(Metric::RobustCv, &[-1.0, 0.0, 1.0]), None);
        assert!(of(Metric::Cv, &[1.0, 3.0]).unwrap() > 0.0);
    }

    fn val(t: &Table, pop: &str, m: Metric) -> Option<f64> {
        let k = t.metrics.iter().position(|x| *x == m).unwrap();
        t.rows.iter().find(|r| pop_label(&r.population) == pop).unwrap().values[k]
    }

    #[test]
    fn counts_percentages_and_channel_statistics_match_hand_values() {
        let (mut s, i) = session();
        let t = compute(&mut s, &[i], &[Metric::Count, Metric::PctParent, Metric::PctTotal, Metric::Median, Metric::Mean, Metric::Sd, Metric::Min, Metric::Max, Metric::Percentile(50.0)], Some("FITC-A"));
        assert_eq!(t.rows.len(), 2);
        assert_eq!((val(&t, "All Events", Metric::Count), val(&t, "High", Metric::Count)), (Some(10.0), Some(5.0)));
        assert_eq!(val(&t, "High", Metric::PctParent), Some(50.0));
        assert_eq!(val(&t, "All Events", Metric::PctParent), Some(100.0));
        assert_eq!(val(&t, "High", Metric::PctTotal), Some(50.0));
        // High = {5,6,7,8,9}
        assert_eq!(val(&t, "High", Metric::Median), Some(7.0));
        assert_eq!(val(&t, "High", Metric::Mean), Some(7.0));
        assert!((val(&t, "High", Metric::Sd).unwrap() - 2.0f64.sqrt()).abs() < 1e-12, "population SD, not sample SD");
        assert_eq!((val(&t, "High", Metric::Min), val(&t, "High", Metric::Max)), (Some(5.0), Some(9.0)));
        assert_eq!(val(&t, "All Events", Metric::Percentile(50.0)), Some(4.5), "type-7 percentile of 0..9");
    }

    #[test]
    fn robust_sd_grandparent_named_population_and_correlation_match_hand_values() {
        let (mut s, i) = session();
        // "Top" under High: FITC in [8, 10): 2 events
        let high = s.tree(i).find(&["High"]).unwrap();
        let w = s.open_population(i, high).unwrap();
        {
            let win = s.window_mut(w).unwrap();
            win.x_scale = sf_core::scale::ScaleSpec::Identity;
            win.y_scale = sf_core::scale::ScaleSpec::Identity;
        }
        s.commit_shape(w, &Shape::Rect { x0: 8.0, x1: 10.0, y0: -1.0, y1: 5.0 }, "Top").unwrap();
        let extras = Extras { vs: Some("FITC-A".into()), of: Some(vec!["High".into()]) };
        let t = compute_ext(&mut s, &[i], &[Metric::RobustSd, Metric::PctGrandparent, Metric::PctOf, Metric::Correlation], Some("FITC-A"), &extras);
        // High = {5,6,7,8,9}: type-7 P84.13 = 8.3652, P15.87 = 5.6348 -> rSD 1.3652
        assert!((val(&t, "High", Metric::RobustSd).unwrap() - 1.3652).abs() < 1e-9);
        assert_eq!(val(&t, "High ▸ Top", Metric::PctGrandparent), Some(20.0), "2 of All Events' 10");
        assert_eq!(val(&t, "High", Metric::PctGrandparent), None, "All Events has no parent: undefined, not 0");
        assert_eq!(val(&t, "High ▸ Top", Metric::PctOf), Some(40.0));
        assert_eq!(val(&t, "High", Metric::PctOf), Some(100.0));
        assert!((val(&t, "High", Metric::Correlation).unwrap() - 1.0).abs() < 1e-12, "a channel with itself");
        assert_eq!(t.headers, vec!["rSD (FITC-A)", "% of grandparent", "% of High", "Correlation vs FITC-A (FITC-A)"]);
        // "% of" a population a sample lacks: blank and said so
        let none = compute_ext(&mut s, &[i], &[Metric::PctOf], None, &Extras { vs: None, of: Some(vec!["Nope".into()]) });
        assert_eq!(val(&none, "High", Metric::PctOf), None);
        assert!(none.notes.iter().any(|n| n.contains("Nope")));
        // one table, two channels: counts once, channel statistics per channel
        let multi = compute_channels(&mut s, &[i], &[Metric::Count, Metric::Median], &["FITC-A".into(), "PE-A".into()], &Extras::default()).unwrap();
        assert_eq!(multi.headers, vec!["Count", "Median (FITC-A)", "Median (PE-A)"]);
        assert_eq!(multi.rows.iter().find(|r| pop_label(&r.population) == "High").unwrap().values, vec![Some(5.0), Some(7.0), Some(1.0)]);
    }

    #[test]
    fn the_wide_csv_has_counts_once_and_each_statistic_per_chosen_channel() {
        let (mut s, i) = session();
        let (csv, notes) = wide_csv(&mut s, &[i], &[Metric::Count, Metric::PctParent], &[Metric::Median], &["FITC-A".into(), "PE-A".into()]).unwrap();
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "Sample,Population,Count,% of parent,Median (FITC-A),Median (PE-A)");
        assert_eq!(lines.len(), 3);
        // High = FITC {5..9}, PE all 1
        assert!(lines.iter().any(|l| l.ends_with("High,5,50,7,1")), "{csv}");
        assert!(notes.is_empty(), "{notes:?}");
        // no channel chosen: only the counts, never a channel picked for the user
        let (counts_only, _) = wide_csv(&mut s, &[i], &[Metric::Count], &[Metric::Median], &[]).unwrap();
        assert_eq!(counts_only.lines().next().unwrap(), "Sample,Population,Count");
        assert!(wide_csv(&mut s, &[i], &[], &[Metric::Median], &[]).is_err());
    }

    #[test]
    fn geometric_mean_reports_what_it_dropped() {
        let (mut s, i) = session();
        let t = compute(&mut s, &[i], &[Metric::GeoMean], Some("FITC-A"));
        // All Events contains one zero: dropped and said so
        assert!(t.notes.iter().any(|n| n.contains("All Events") && n.contains("1 of 10")), "{:?}", t.notes);
        let all = val(&t, "All Events", Metric::GeoMean).unwrap();
        let want = ((1..10).map(|x| (x as f64).ln()).sum::<f64>() / 9.0).exp();
        assert!((all - want).abs() < 1e-9);
        assert!(!t.notes.iter().any(|n| n.contains("High")), "High has no non-positive values: {:?}", t.notes);
    }

    #[test]
    fn a_missing_channel_blanks_channel_statistics_but_keeps_counts() {
        let (mut s, i) = session();
        let t = compute(&mut s, &[i], &[Metric::Count, Metric::Median], Some("BV421-A"));
        assert_eq!(val(&t, "High", Metric::Count), Some(5.0));
        assert_eq!(val(&t, "High", Metric::Median), None);
        assert!(t.notes.iter().any(|n| n.contains("BV421-A")));
        let none = compute(&mut s, &[i], &[Metric::Count], None);
        assert!(none.notes.is_empty());
    }

    #[test]
    fn an_empty_population_has_counts_but_no_channel_statistics() {
        let (mut s, i) = session();
        let w = s.open_population(i, GateTree::ROOT).unwrap();
        s.commit_shape(w, &Shape::Rect { x0: 100.0, x1: 200.0, y0: -1.0, y1: 5.0 }, "Nothing").unwrap();
        let t = compute(&mut s, &[i], &[Metric::Count, Metric::PctParent, Metric::Mean], Some("FITC-A"));
        assert_eq!(val(&t, "Nothing", Metric::Count), Some(0.0));
        assert_eq!(val(&t, "Nothing", Metric::PctParent), Some(0.0));
        assert_eq!(val(&t, "Nothing", Metric::Mean), None);
    }

    #[test]
    fn csv_has_a_header_escapes_fields_and_leaves_blanks() {
        let (mut s, i) = session();
        let w = s.open_population(i, GateTree::ROOT).unwrap();
        s.commit_shape(w, &Shape::Rect { x0: 100.0, x1: 200.0, y0: -1.0, y1: 5.0 }, "Has, comma").unwrap();
        let t = compute(&mut s, &[i], &[Metric::Count, Metric::Mean], Some("FITC-A"));
        let csv = to_csv(&t);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "Sample,Population,Count,Mean (FITC-A)");
        assert_eq!(lines[1], "a.fcs,All Events,10,4.5");
        assert!(lines.iter().any(|l| l.starts_with("a.fcs,\"Has, comma\",0,")) && lines.iter().any(|l| l.ends_with(",0,")), "{csv}");
        assert_eq!(csv_field("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn text_cells_cannot_become_spreadsheet_formulas() {
        assert_eq!(csv_field("=HYPERLINK(\"x\")"), "\"'=HYPERLINK(\"\"x\"\")\"");
        assert_eq!(csv_field("+1"), "'+1");
        assert_eq!(csv_field("-2+3"), "'-2+3");
        assert_eq!(csv_field("@SUM(A1)"), "'@SUM(A1)");
        assert_eq!(csv_field("\tx"), "'\tx");
        assert_eq!(csv_field("a\rb"), "\"a\rb\"");
        assert_eq!(csv_field("CD4-A"), "CD4-A");
        // and they read back unchanged
        for s in ["=1+1", "-x", "a,b", "q\"q", "plain", "'kept"] {
            assert_eq!(csv_split_line(&format!("{},{}", csv_field(s), csv_field("n")), ','), vec![s.to_string(), "n".into()], "{s}");
        }
        let (mut s, i) = session();
        let w = s.open_population(i, GateTree::ROOT).unwrap();
        s.commit_shape(w, &Shape::Rect { x0: 100.0, x1: 200.0, y0: -1.0, y1: 5.0 }, "=cmd|' /C calc'!A0").unwrap();
        let csv = to_csv(&compute(&mut s, &[i], &[Metric::Count], None));
        assert!(csv.lines().all(|l| !l.split(',').any(|c| c.starts_with('='))), "{csv}");
    }

    #[test]
    fn statistics_follow_compensated_channels() {
        let (mut s, i) = session();
        let info = crate::sample::CompInfo { detectors: vec!["FITC-A".into(), "PE-A".into()], spill: vec![1.0, 0.0, 0.0, 1.0], source: "t".into() };
        s.set_compensation(i, &info, sf_core::compensation::Mode::Standard).unwrap();
        let t = compute(&mut s, &[i], &[Metric::Mean], Some("Comp-FITC-A"));
        assert_eq!(val(&t, "All Events", Metric::Mean), Some(4.5));
    }
}
