//! Plate view: the samples of a 96-well (or 384-well) plate laid out as the plate, each well coloured by one
//! statistic of one population (a heat map per well), as plate-based cytometry software shows a run. A sample's
//! well comes from its `$WELLID` keyword (FCS 3.1; also `WELL ID` / `WELL_ID` / `WELL`), else from a well token in
//! the file name (`..._A01_...`, `H12.fcs`; BD's `Specimen_001_A1_A01_001.fcs` gives A01). Two samples on one well,
//! or a well outside the plate, are reported, never silently dropped.

use crate::figure::{Align, Figure, Item, Stroke, Text, VAlign};
use crate::session::Session;
use sf_gating::GateTree;

/// What each well shows.
#[derive(Debug, Clone, PartialEq)]
pub enum PlateMetric {
    Count,
    PercentParent,
    PercentTotal,
    Median(String),
    Mean(String),
}

impl PlateMetric {
    pub fn label(&self, session: &Session) -> String {
        match self {
            PlateMetric::Count => "events".into(),
            PlateMetric::PercentParent => "% of parent".into(),
            PlateMetric::PercentTotal => "% of all events".into(),
            PlateMetric::Median(c) => format!("median {}", session.channel_label(c)),
            PlateMetric::Mean(c) => format!("mean {}", session.channel_label(c)),
        }
    }
}

/// A plate with a value per well.
#[derive(Debug, Clone, PartialEq)]
pub struct PlateMap {
    pub rows: usize,
    pub cols: usize,
    /// `rows * cols`, row-major: `(sample, value)`; the value is `None` when the sample lacks the population.
    pub wells: Vec<Option<(usize, Option<f64>)>>,
    /// Samples with no well, and other things worth saying.
    pub notes: Vec<String>,
}

/// `A1`, `a01`, `H 12`, `P-24` -> `(row, col)` from 0.
pub fn parse_well(s: &str) -> Option<(usize, usize)> {
    let t: String = s.chars().filter(|c| !c.is_whitespace() && *c != '-' && *c != '_').collect();
    let mut ch = t.chars();
    let r = ch.next()?.to_ascii_uppercase();
    if !r.is_ascii_uppercase() || r > 'P' {
        return None;
    }
    let digits: String = ch.collect();
    if digits.is_empty() || digits.len() > 2 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let c: usize = digits.parse().ok()?;
    (1..=24).contains(&c).then_some(((r as u8 - b'A') as usize, c - 1))
}

/// The well of a sample: keyword first, then the last well-shaped token of the file name. In a name only a
/// zero-padded well (A01, H12) counts: an unpadded one ("G1" of a tube named "G1-1", "P3" of "FOX P3 BV421") is far
/// more often a group or a marker than a well, and BD's plate names carry the padded form ("_A1_A01_") anyway.
pub fn well_of(name: &str, keywords: &std::collections::HashMap<String, String>) -> Option<(usize, usize)> {
    for key in ["$WELLID", "WELLID", "WELL ID", "WELL_ID", "WELL"] {
        if let Some(v) = keywords.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v) {
            if let Some(w) = parse_well(v) {
                return Some(w);
            }
        }
    }
    let stem = name.trim_end_matches(".fcs").trim_end_matches(".FCS");
    stem.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| t.len() == 3 && t.as_bytes()[1].is_ascii_digit()).filter_map(parse_well).last()
}

/// The value of `metric` for population `path` of sample `si`.
fn value(session: &mut Session, si: usize, path: &[String], metric: &PlateMetric) -> Option<f64> {
    let refs: Vec<&str> = path.iter().map(String::as_str).collect();
    let node = if refs.is_empty() { GateTree::ROOT } else { session.tree(si).find(&refs)? };
    let n = session.count(si, node);
    Some(match metric {
        PlateMetric::Count => n as f64,
        PlateMetric::PercentParent => {
            let p = session.tree(si).parent(node).ok().flatten().map_or(session.sample(si).n_events, |q| session.count(si, q));
            100.0 * n as f64 / p.max(1) as f64
        }
        PlateMetric::PercentTotal => 100.0 * n as f64 / session.sample(si).n_events.max(1) as f64,
        PlateMetric::Median(c) | PlateMetric::Mean(c) => {
            let v = session.population_values(si, node, c).ok()?;
            if v.is_empty() {
                return None;
            }
            if matches!(metric, PlateMetric::Median(_)) {
                sf_core::stats::median(&v)
            } else {
                v.iter().sum::<f64>() / v.len() as f64
            }
        }
    })
}

/// Lay the samples on the plate: 96 wells (8 x 12) unless a well beyond H or 12 is seen, then 384 (16 x 24).
pub fn plate_map(session: &mut Session, samples: &[usize], path: &[String], metric: &PlateMetric) -> PlateMap {
    let mut placed: Vec<(usize, (usize, usize))> = Vec::new();
    let mut notes = Vec::new();
    for &si in samples {
        let s = session.sample(si);
        match well_of(&s.name, &s.keywords) {
            Some(w) => placed.push((si, w)),
            None => notes.push(format!("{}: no well ($WELLID keyword or a well like A01 in the name)", s.name)),
        }
    }
    let big = placed.iter().any(|(_, (r, c))| *r >= 8 || *c >= 12);
    let (rows, cols) = if big { (16, 24) } else { (8, 12) };
    let mut wells: Vec<Option<(usize, Option<f64>)>> = vec![None; rows * cols];
    for (si, (r, c)) in placed {
        let k = r * cols + c;
        if let Some((other, _)) = wells[k] {
            let name = |i: usize| session.sample(i).name.clone();
            notes.push(format!("{}{}: {} and {} share the well; the first is shown", (b'A' + r as u8) as char, c + 1, name(other), name(si)));
            continue;
        }
        let v = value(session, si, path, metric);
        if v.is_none() {
            notes.push(format!("{}: no population {} (or no events in it)", session.sample(si).name, crate::stats_table::pop_label(path)));
        }
        wells[k] = Some((si, v));
    }
    PlateMap { rows, cols, wells, notes }
}

impl PlateMap {
    /// The smallest and largest value shown.
    pub fn range(&self) -> Option<(f64, f64)> {
        let v: Vec<f64> = self.wells.iter().flatten().filter_map(|w| w.1).filter(|v| v.is_finite()).collect();
        if v.is_empty() {
            return None;
        }
        Some((v.iter().cloned().fold(f64::INFINITY, f64::min), v.iter().cloned().fold(f64::NEG_INFINITY, f64::max)))
    }

    /// Where a value falls on the colour scale, 0..1.
    pub fn t(&self, v: f64) -> f64 {
        match self.range() {
            Some((a, b)) if b > a => ((v - a) / (b - a)).clamp(0.0, 1.0),
            _ => 0.5,
        }
    }

    /// The plate as text, one row per plate row (tab-separated; '.' = no sample, 'n/a' = no value).
    pub fn to_text(&self, fmt: impl Fn(f64) -> String) -> String {
        let mut out = String::from("\t");
        out.push_str(&(1..=self.cols).map(|c| c.to_string()).collect::<Vec<_>>().join("\t"));
        out.push('\n');
        for r in 0..self.rows {
            out.push_str(&crate::index_sort::row_label(r));
            for c in 0..self.cols {
                out.push('\t');
                out.push_str(&match self.wells[r * self.cols + c] {
                    None => ".".into(),
                    Some((_, None)) => "n/a".into(),
                    Some((_, Some(v))) => fmt(v),
                });
            }
            out.push('\n');
        }
        out
    }

    /// The plate as a figure: a circle per well filled by the pseudocolour scale, with the scale bar beneath.
    pub fn figure(&self, title: &str, fmt: impl Fn(f64) -> String) -> Figure {
        let cell = if self.cols > 24 { 12.0 } else if self.cols > 12 { 18.0 } else { 30.0 };
        let (left, top) = (24.0, 34.0);
        let w = left + cell * self.cols as f32 + 12.0;
        let h = top + cell * self.rows as f32 + 46.0;
        let mut fig = Figure::new(w, h);
        fig.push(Item::Text(Text::new(left, 14.0, title, 9.0).align(Align::Left, VAlign::Middle).bold()));
        let grey = [120, 120, 120, 255];
        for c in 0..self.cols {
            fig.push(Item::Text(Text::new(left + cell * (c as f32 + 0.5), top - 8.0, (c + 1).to_string(), 7.0).align(Align::Center, VAlign::Middle).color(grey)));
        }
        for r in 0..self.rows {
            fig.push(Item::Text(Text::new(left - 10.0, top + cell * (r as f32 + 0.5), crate::index_sort::row_label(r), 7.0).align(Align::Center, VAlign::Middle).color(grey)));
            for c in 0..self.cols {
                let (cx, cy) = (left + cell * (c as f32 + 0.5), top + cell * (r as f32 + 0.5));
                let rad = cell * 0.42;
                let pts: Vec<(f32, f32)> = (0..24).map(|k| {
                    let a = k as f32 / 24.0 * std::f32::consts::TAU;
                    (cx + rad * a.cos(), cy + rad * a.sin())
                }).collect();
                let fill = match self.wells[r * self.cols + c] {
                    None => None,
                    Some((_, None)) => Some([225, 225, 225, 255]),
                    Some((_, Some(v))) => {
                        let [r8, g8, b8] = crate::density::pseudocolor(self.t(v));
                        Some([r8, g8, b8, 255])
                    }
                };
                fig.push(Item::Poly { pts, closed: true, fill, stroke: Some(Stroke::new([170, 170, 170, 255], 0.6)) });
            }
        }
        // the scale bar
        if let Some((a, b)) = self.range() {
            let (bx, by, bw) = (left, top + cell * self.rows as f32 + 14.0, cell * self.cols as f32 * 0.6);
            let px = 64u32;
            let rgb: Vec<u8> = (0..px).flat_map(|i| crate::density::pseudocolor(i as f64 / (px - 1) as f64)).collect();
            fig.push(Item::Image { x: bx, y: by, w: bw, h: 8.0, px_w: px, px_h: 1, rgb });
            fig.push(Item::Text(Text::new(bx, by + 18.0, fmt(a), 7.0).align(Align::Left, VAlign::Middle)));
            fig.push(Item::Text(Text::new(bx + bw, by + 18.0, fmt(b), 7.0).align(Align::Right, VAlign::Middle)));
        }
        fig
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;
    use std::collections::HashMap;

    #[test]
    fn wells_are_read_from_keywords_and_file_names() {
        let none = HashMap::new();
        assert_eq!(parse_well("A1"), Some((0, 0)));
        assert_eq!(parse_well("h12"), Some((7, 11)));
        assert_eq!(parse_well("P-24"), Some((15, 23)));
        assert_eq!(parse_well("A25"), None);
        assert_eq!(parse_well("Q1"), None);
        assert_eq!(parse_well("CD4"), None, "a marker name with 1 digit is not a well beyond P: C is a row, but D4 is not a number");
        assert_eq!(well_of("Specimen_001_A1_A01_001.fcs", &none), Some((0, 0)));
        assert_eq!(well_of("Specimen_001_B3_B03_017.fcs", &none), Some((1, 2)));
        assert_eq!(well_of("plate1 H12.fcs", &none), Some((7, 11)));
        assert_eq!(well_of("unstained.fcs", &none), None);
        // tubes, not a plate (Treg-exp01): group names and marker names are not wells
        assert_eq!(well_of("TREG_G1-1_014.fcs", &none), None, "G1 is the group");
        assert_eq!(well_of("TREG_G2-4_019.fcs", &none), None);
        assert_eq!(well_of("TREG_FOX P3 BV421_004.fcs", &none), None, "P3 is FoxP3");
        assert_eq!(well_of("TREG_G1-1_014_C01.fcs", &none), Some((2, 0)), "a padded well still counts");
        let kw: HashMap<String, String> = [("$WELLID".to_string(), "C07".to_string())].into_iter().collect();
        assert_eq!(well_of("Specimen_001_A1_A01_001.fcs", &kw), Some((2, 6)), "the keyword wins over the name");
    }

    #[test]
    fn a_plate_map_puts_each_sample_in_its_well_with_its_value() {
        let mut s = Session::new();
        for (name, n) in [("x_A01.fcs", 100usize), ("x_A02.fcs", 300), ("x_H12.fcs", 50), ("x_A01_again.fcs", 10), ("blank.fcs", 5)] {
            let ev: Vec<f32> = (0..n).flat_map(|i| [i as f32, 1.0]).collect();
            s.add_sample(LoadedSample::synthetic(name, &["FSC-A", "SSC-A"], vec![1024.0; 2], ev));
        }
        let all: Vec<usize> = (0..5).collect();
        let m = plate_map(&mut s, &all, &[], &PlateMetric::Count);
        assert_eq!((m.rows, m.cols), (8, 12));
        assert_eq!(m.wells[0], Some((0, Some(100.0))));
        assert_eq!(m.wells[1], Some((1, Some(300.0))));
        assert_eq!(m.wells[7 * 12 + 11], Some((2, Some(50.0))));
        assert_eq!(m.wells.iter().flatten().count(), 3);
        assert!(m.notes.iter().any(|n| n.contains("share the well")) && m.notes.iter().any(|n| n.starts_with("blank.fcs")), "{:?}", m.notes);
        assert_eq!(m.range(), Some((50.0, 300.0)));
        assert_eq!(m.t(300.0), 1.0);
        let med = plate_map(&mut s, &all, &[], &PlateMetric::Median("FSC-A".into()));
        assert_eq!(med.wells[1], Some((1, Some(149.5))));
        let txt = m.to_text(|v| format!("{v:.0}"));
        assert!(txt.lines().nth(1).unwrap().starts_with("A\t100\t300\t."), "{txt}");
        let fig = m.figure("Count", |v| format!("{v:.0}"));
        assert!(fig.texts().contains(&"H".to_string()) && fig.texts().contains(&"300".to_string()));
        // a well beyond row H makes it a 384-well plate
        s.add_sample(LoadedSample::synthetic("x_P24.fcs", &["FSC-A", "SSC-A"], vec![1024.0; 2], vec![1.0, 1.0]));
        let big = plate_map(&mut s, &[0, 5], &[], &PlateMetric::PercentTotal);
        assert_eq!((big.rows, big.cols), (16, 24));
        assert_eq!(big.wells[15 * 24 + 23], Some((5, Some(100.0))));
    }
}
