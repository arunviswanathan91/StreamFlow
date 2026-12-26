//! Longitudinal tracking: one population's statistic across user-assigned numeric timepoints, one line per subject
//! (donor, patient, mouse). The old app plotted % of all events; any statistic of the statistics table can be used
//! (`stats_table::node_stat`, the single maths source).

use crate::session::Session;
use crate::stats_table::{node_stat, Metric};
use sf_gating::GateTree;

/// What the user assigned to one sample.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Assign {
    pub subject: String,
    /// Typed by the user; blank = not used.
    pub time: String,
}

impl Assign {
    pub fn time_value(&self) -> Option<f64> {
        self.time.trim().replace(',', ".").parse::<f64>().ok().filter(|t| t.is_finite())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub time: f64,
    pub value: f64,
    pub sample: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub subject: String,
    /// Sorted by time.
    pub points: Vec<Point>,
}

/// The series of every subject. Samples without a subject or a numeric timepoint are left out (counted in the notes),
/// as is a sample without the population or with an undefined statistic (named).
pub fn series(session: &mut Session, assigns: &[Assign], path: &[String], metric: Metric, channel: &str) -> (Vec<Series>, Vec<String>) {
    let mut out: Vec<Series> = Vec::new();
    let mut notes = Vec::new();
    let mut unassigned = 0usize;
    let refs: Vec<&str> = path.iter().map(String::as_str).collect();
    for (s, a) in assigns.iter().enumerate().take(session.samples().len()) {
        let (subject, Some(time)) = (a.subject.trim(), a.time_value()) else {
            unassigned += 1;
            continue;
        };
        if subject.is_empty() {
            unassigned += 1;
            continue;
        }
        let name = session.sample(s).name.clone();
        let node = if refs.is_empty() { Some(GateTree::ROOT) } else { session.tree(s).find(&refs) };
        let Some(node) = node else {
            notes.push(format!("{name}: has no population '{}'", path.join(" ▸ ")));
            continue;
        };
        let Some(value) = node_stat(session, s, node, metric, channel) else {
            notes.push(format!("{name}: {} is not defined there", metric.label()));
            continue;
        };
        let p = Point { time, value, sample: name };
        match out.iter_mut().find(|x| x.subject == subject) {
            Some(x) => x.points.push(p),
            None => out.push(Series { subject: subject.to_string(), points: vec![p] }),
        }
    }
    for x in &mut out {
        x.points.sort_by(|a, b| a.time.total_cmp(&b.time));
        let dup = x.points.windows(2).filter(|w| w[0].time == w[1].time).count();
        if dup > 0 {
            notes.push(format!("{}: {dup} timepoint(s) appear more than once; both values are drawn", x.subject));
        }
    }
    out.sort_by(|a, b| a.subject.cmp(&b.subject));
    if unassigned > 0 {
        notes.push(format!("{unassigned} sample(s) without a subject or a numeric timepoint are not plotted"));
    }
    (out, notes)
}

/// A name as one cell of a table: no tab or line break to split it, and no first character a spreadsheet would run as
/// a formula.
fn cell(name: &str) -> String {
    let t = name.replace(['\t', '\n', '\r'], " ");
    if t.starts_with(['=', '+', '-', '@']) && t.parse::<f64>().is_err() { format!("'{t}") } else { t }
}

/// The series as tab-separated text.
pub fn series_text(series: &[Series], what: &str) -> String {
    let mut t = format!("subject\ttimepoint\tsample\t{}\n", cell(what));
    for s in series {
        for p in &s.points {
            t += &format!("{}\t{}\t{}\t{}\n", cell(&s.subject), p.time, cell(&p.sample), p.value);
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_stays_in_its_cell_and_is_never_a_formula() {
        assert_eq!((cell("a\tb\nc").as_str(), cell("=1+1").as_str(), cell("-7").as_str(), cell("P01").as_str()), ("a b c", "'=1+1", "-7", "P01"));
    }
    use crate::drawing::Shape;
    use crate::sample::LoadedSample;

    /// Four samples (two subjects x two timepoints); the gated fraction is 20 %, 40 %, 30 %, 60 % of all events.
    fn session() -> Session {
        let mut s = Session::new();
        for (k, frac) in [0.2, 0.4, 0.3, 0.6].iter().enumerate() {
            let ev: Vec<f32> = (0..100).flat_map(|i| [if (i as f64) < frac * 100.0 { 10.0 } else { 1.0 }, 1.0]).collect();
            let i = s.add_sample(LoadedSample::synthetic(&format!("s{k}.fcs"), &["A-A", "B-A"], vec![100.0; 2], ev));
            let w = s.open_population(i, GateTree::ROOT).unwrap();
            {
                let win = s.window_mut(w).unwrap();
                win.x_scale = sf_core::scale::ScaleSpec::Identity;
                win.y_scale = sf_core::scale::ScaleSpec::Identity;
            }
            s.commit_shape(w, &Shape::Rect { x0: 5.0, x1: 20.0, y0: 0.0, y1: 5.0 }, "Pos").unwrap();
        }
        s
    }

    fn a(subject: &str, time: &str) -> Assign {
        Assign { subject: subject.into(), time: time.into() }
    }

    #[test]
    fn each_subject_is_a_line_sorted_by_time_and_unassigned_samples_are_counted() {
        let mut s = session();
        // given out of order; one sample without a timepoint
        let assigns = vec![a("Donor B", "7"), a("Donor A", "0"), a("Donor A", "7,5"), a("Donor B", "")];
        let (lines, notes) = series(&mut s, &assigns, &["Pos".into()], Metric::PctTotal, "");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].subject, "Donor A");
        assert_eq!(lines[0].points.iter().map(|p| (p.time, p.value)).collect::<Vec<_>>(), vec![(0.0, 40.0), (7.5, 30.0)], "comma decimal accepted");
        assert_eq!(lines[1].points.len(), 1);
        assert!(notes.iter().any(|n| n.starts_with("1 sample(s) without")), "{notes:?}");
        let txt = series_text(&lines, "% of total");
        assert_eq!(txt.lines().count(), 4);
        // a population a sample lacks is named
        let (_, notes) = series(&mut s, &assigns, &["Nope".into()], Metric::PctTotal, "");
        assert!(notes.iter().any(|n| n.contains("has no population 'Nope'")));
    }
}
